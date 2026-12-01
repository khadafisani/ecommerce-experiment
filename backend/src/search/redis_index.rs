use std::{sync::Arc, time::Duration};

use redis::{
    AsyncCommands,
    aio::{ConnectionManager, ConnectionManagerConfig},
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::OnceCell;

use crate::setting;

#[derive(Clone)]
pub(super) struct Redis {
    client: redis::Client,
    connection: Arc<OnceCell<ConnectionManager>>,
    prefix: String,
}

const UPDATE_SUGGESTIONS: &str = r#"
    local dictionary, marker = KEYS[1], KEYS[2]
    local prefix = dictionary .. ':'
    local changed = {}
    for i = 1, #ARGV, 2 do
        local source, replacement = ARGV[i], ARGV[i + 1]
        local key = prefix .. 'source:' .. source
        local previous = redis.call('GET', key)
        if previous then
            for _, entry in ipairs(cjson.decode(previous)) do
                redis.call('ZREM', prefix .. 'owners:' .. entry[1], source .. '|' .. entry[2])
                changed[entry[1]] = true
            end
        end
        local entries = cjson.decode(replacement)
        for _, entry in ipairs(entries) do
            redis.call('ZADD', prefix .. 'owners:' .. entry[1], entry[3], source .. '|' .. entry[2])
            changed[entry[1]] = true
        end
        if #entries > 0 then
            redis.call('SET', key, replacement)
        else
            redis.call('DEL', key)
        end
    end
    for phrase in pairs(changed) do
        local top = redis.call('ZREVRANGE', prefix .. 'owners:' .. phrase, 0, 0, 'WITHSCORES')
        if #top == 0 then
            redis.call('FT.SUGDEL', dictionary, phrase)
        else
            redis.call('FT.SUGADD', dictionary, phrase, top[2])
        end
    end
    redis.call('SET', marker, redis.call('FT.SUGLEN', dictionary))
    return 1
"#;

pub(super) type Entry = (String, String, u64);

impl Redis {
    pub(super) fn new(namespace: &str) -> anyhow::Result<Self> {
        Ok(Self {
            client: redis::Client::open(setting("REDIS_URL", "redis://127.0.0.1:6379/"))?,
            connection: Arc::new(OnceCell::new()),
            prefix: format!("{namespace}:search:v1"),
        })
    }

    async fn connection(&self) -> redis::RedisResult<ConnectionManager> {
        self.connection
            .get_or_try_init(|| {
                ConnectionManager::new_with_config(
                    self.client.clone(),
                    ConnectionManagerConfig::new()
                        .set_connection_timeout(Some(Duration::from_millis(500)))
                        .set_response_timeout(Some(Duration::from_millis(900)))
                        .set_number_of_retries(1),
                )
            })
            .await
            .cloned()
    }

    fn dictionary(&self, group: &str) -> String {
        format!("{}:{group}", self.prefix)
    }

    pub(super) async fn ready(&self, group: &str) -> anyhow::Result<bool> {
        let dictionary = self.dictionary(group);
        let mut connection = self.connection().await?;
        let (expected, actual): (Option<u64>, u64) = redis::pipe()
            .get(format!("{dictionary}:ready"))
            .cmd("FT.SUGLEN")
            .arg(&dictionary)
            .query_async(&mut connection)
            .await?;
        Ok(expected == Some(actual))
    }

    pub(super) async fn publish(
        &self,
        group: &str,
        rows: &[(String, Vec<Entry>)],
    ) -> anyhow::Result<()> {
        let dictionary = self.dictionary(group);
        let script = redis::Script::new(UPDATE_SUGGESTIONS);
        let mut command = script.prepare_invoke();
        command.key(&dictionary).key(format!("{dictionary}:ready"));
        for (source, entries) in rows {
            command.arg(source).arg(serde_json::to_string(entries)?);
        }
        let _: i32 = command.invoke_async(&mut self.connection().await?).await?;
        Ok(())
    }

    pub(super) async fn exact(
        &self,
        group: &str,
        phrase: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let dictionary = self.dictionary(group);
        let members: Vec<String> = self
            .connection()
            .await?
            .zrevrange(
                format!("{dictionary}:owners:{phrase}"),
                0,
                limit as isize - 1,
            )
            .await?;
        Ok(targets(members))
    }

    async fn matches(
        &self,
        group: &str,
        query: &str,
        limit: usize,
        fuzzy: bool,
    ) -> anyhow::Result<Vec<String>> {
        if query.is_empty() || query.chars().count() > 100 || query.len() > 200 {
            return Ok(Vec::new());
        }
        let dictionary = self.dictionary(group);
        let mut connection = self.connection().await?;
        let mut pipe = redis::pipe();
        pipe.cmd("FT.SUGGET")
            .arg(&dictionary)
            .arg(query)
            .arg("MAX")
            .arg(limit);
        if fuzzy {
            pipe.cmd("FT.SUGGET")
                .arg(&dictionary)
                .arg(query)
                .arg("FUZZY")
                .arg("MAX")
                .arg(limit);
        }
        let groups: Vec<Option<Vec<String>>> = pipe.query_async(&mut connection).await?;
        let mut phrases = Vec::new();
        for phrase in groups.into_iter().flatten().flatten() {
            if !phrases.contains(&phrase) {
                phrases.push(phrase);
            }
        }
        Ok(phrases)
    }

    pub(super) async fn suggest(
        &self,
        group: &str,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let phrases = self
            .matches(group, query, limit, query.chars().count() >= 3)
            .await?;
        if phrases.is_empty() {
            return Ok(Vec::new());
        }
        let dictionary = self.dictionary(group);
        let mut pipe = redis::pipe();
        for phrase in phrases {
            if !numeric_prefix_matches(query, &phrase) {
                continue;
            }
            pipe.cmd("ZREVRANGE")
                .arg(format!("{dictionary}:owners:{phrase}"))
                .arg(0)
                .arg(limit - 1);
        }
        if pipe.is_empty() {
            return Ok(Vec::new());
        }
        let groups: Vec<Vec<String>> = pipe.query_async(&mut self.connection().await?).await?;
        let mut results = Vec::new();
        for target in targets(groups.into_iter().flatten()) {
            if !results.contains(&target) {
                results.push(target);
            }
        }
        Ok(results)
    }

    pub(super) async fn cached<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let mut connection = self.connection().await.ok()?;
        let value: Option<Vec<u8>> = connection
            .get(format!("{}:cache:{key}", self.prefix))
            .await
            .ok()?;
        serde_json::from_slice(&value?).ok()
    }

    pub(super) async fn cache(&self, key: &str, value: &impl Serialize) -> anyhow::Result<()> {
        self.connection()
            .await?
            .set_ex::<_, _, ()>(
                format!("{}:cache:{key}", self.prefix),
                serde_json::to_vec(value)?,
                60,
            )
            .await?;
        Ok(())
    }

    pub(super) async fn invalidate_cache(&self, key: &str) -> anyhow::Result<()> {
        self.connection()
            .await?
            .del::<_, ()>(format!("{}:cache:{key}", self.prefix))
            .await?;
        Ok(())
    }
}

fn targets(members: impl IntoIterator<Item = String>) -> Vec<String> {
    members
        .into_iter()
        .filter_map(|member| member.split_once('|').map(|(_, target)| target.to_owned()))
        .collect()
}

fn numeric_prefix_matches(query: &str, phrase: &str) -> bool {
    fn numbers(value: &str) -> impl Iterator<Item = &str> {
        value
            .split(|ch: char| !ch.is_ascii_digit())
            .filter(|part| !part.is_empty())
    }
    let mut candidates = numbers(phrase);
    let ends_in_digit = query.ends_with(|ch: char| ch.is_ascii_digit());
    let mut query = numbers(query).peekable();
    while let Some(number) = query.next() {
        let Some(candidate) = candidates.next() else {
            return false;
        };
        if candidate != number
            && !(ends_in_digit && query.peek().is_none() && candidate.starts_with(number))
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::numeric_prefix_matches;

    #[test]
    fn fuzzy_autocomplete_preserves_numeric_model_details() {
        assert!(numeric_prefix_matches("iphon 15", "iphone 15 pro max"));
        assert!(numeric_prefix_matches("iphone 1", "iphone 15"));
        assert!(numeric_prefix_matches("iphone 15 25", "iphone 15 256gb"));
        assert!(!numeric_prefix_matches("iphone 15", "iphone 16"));
        assert!(!numeric_prefix_matches("iphone 15 pro", "iphone 150 pro"));
        assert!(!numeric_prefix_matches("iphone 15 256", "iphone 16 256"));
    }
}
