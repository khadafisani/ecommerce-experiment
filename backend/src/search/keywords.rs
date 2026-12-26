use std::{collections::BTreeSet, time::Duration};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{MySql, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{Value, embeddings, json};

use super::{
    Search, canonical,
    extractor::{Extractor, Task},
    meili,
};

const MAX_ALIASES: usize = 5;
const MIN_ALIAS_SEARCHES: u64 = 3;
const MAX_SUGGESTION_CHARS: usize = 72;
const MAX_SUGGESTION_WORDS: usize = 8;

pub(super) fn normalize(value: &str) -> String {
    let lowered: String = value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect();
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn id(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn digit_runs(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
}

pub(super) fn numeric_prefix_matches(query: &str, phrase: &str) -> bool {
    let mut candidates = digit_runs(phrase);
    let ends_in_digit = query.ends_with(|ch: char| ch.is_ascii_digit());
    let mut query = digit_runs(query).peekable();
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

pub(super) async fn record(db: &MySqlPool, value: &str) -> anyhow::Result<()> {
    let phrase = normalize(value);
    if phrase.chars().count() < 2
        || phrase.chars().count() > 150
        || !phrase.chars().any(char::is_alphabetic)
        || value.contains('@')
        || value.contains("://")
        || digit_runs(&phrase).any(|n| n.len() >= 8)
    {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO search_query_cleanup(id,phrase) VALUES (?,?)
         ON DUPLICATE KEY UPDATE submissions=submissions+1,ready=TRUE",
    )
    .bind(id(&phrase))
    .bind(phrase)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Deserialize, Serialize)]
pub(super) struct Hit {
    pub(super) phrase: String,
}

pub(super) fn compact_phrase(phrase: &str) -> bool {
    !phrase.is_empty()
        && phrase.chars().count() <= MAX_SUGGESTION_CHARS
        && phrase.split_whitespace().count() <= MAX_SUGGESTION_WORDS
}

fn settings() -> Value {
    json!({
        "searchableAttributes":["phrase","aliases"],
        "filterableAttributes":["phrase","aliases"],
        "rankingRules":["words","typo","proximity","attribute","sort","exactness","demand:desc"],
        "typoTolerance":{"disableOnNumbers":true,"minWordSizeForTypos":{"oneTypo":4}},
    })
}

pub(super) async fn ensure_index(
    conn: &mut MySqlConnection,
    search: &Search,
) -> anyhow::Result<()> {
    let mut desired = settings();
    let current = search.meili.index_settings(&search.keywords).await?;
    if let Some(current) = current {
        if meili::contains_settings(&current, &desired) {
            return Ok(());
        }
    } else {
        sqlx::query("UPDATE search_keyword_terms SET dirty=TRUE")
            .execute(conn)
            .await?;
        desired["embedders"] = embedder_settings()["embedders"].clone();
    }
    search.meili.configure(&search.keywords, &desired).await
}

fn embedder_settings() -> Value {
    json!({"embedders":{embeddings::MODEL:{
        "source":"userProvided","dimensions":embeddings::DIMENSIONS,
    }}})
}

pub(super) async fn legacy_embedders(search: &Search) -> anyhow::Result<Vec<String>> {
    let Some(settings) = search.meili.index_settings(&search.keywords).await? else {
        return Ok(Vec::new());
    };
    Ok(settings["embedders"]
        .as_object()
        .map(|embedders| {
            embedders
                .keys()
                .filter(|name| name.as_str() != embeddings::MODEL)
                .cloned()
                .collect()
        })
        .unwrap_or_default())
}

pub(super) async fn prepare_embedder(search: &Search, offset: &mut usize) -> anyhow::Result<bool> {
    let mut desired = embedder_settings();
    if *offset == 0 {
        if !search
            .meili
            .needs_settings(&search.keywords, &desired)
            .await?
        {
            return Ok(true);
        }
        tracing::info!(index = %search.keywords, "preparing existing keywords for embeddings");
    }
    if let Some(next) = search
        .meili
        .prepare_user_vectors_page(&search.keywords, embeddings::MODEL, *offset)
        .await?
    {
        *offset = next;
        return Ok(false);
    }
    // Start a fresh pass if writes during pagination left a document unprepared.
    *offset = 0;
    if let Some(settings) = search.meili.index_settings(&search.keywords).await?
        && let Some(embedders) = settings["embedders"].as_object()
    {
        for name in embedders.keys() {
            if name != embeddings::MODEL {
                desired["embedders"][name] = Value::Null;
            }
        }
    }
    search.meili.configure(&search.keywords, &desired).await?;
    tracing::info!(index = %search.keywords, "keyword embedder ready");
    Ok(true)
}

#[derive(Deserialize)]
struct Suggestion {
    phrase: String,
    aliases: Vec<String>,
}

async fn matches(search: &Search, query: &str, limit: usize) -> anyhow::Result<Vec<String>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let hits: Vec<Suggestion> = search
        .meili
        .search(&search.keywords, meili::text_query(query, limit, true))
        .await?;
    let mut phrases: Vec<_> = hits
        .into_iter()
        .filter_map(|hit| {
            if !numeric_prefix_matches(query, &hit.phrase) {
                return None;
            }
            let prefix = hit.phrase.starts_with(query)
                || hit.aliases.iter().any(|alias| alias.starts_with(query));
            Some((hit.phrase, prefix))
        })
        .collect();
    phrases.sort_by_key(|(_, prefix)| !prefix);
    Ok(phrases.into_iter().map(|(phrase, _)| phrase).collect())
}

pub(super) async fn suggest(search: &Search, query: &str) -> anyhow::Result<Vec<Hit>> {
    let phrases = matches(search, query, 18).await?;
    if phrases.is_empty()
        && search.hybrid
        && compact_phrase(query)
        && query.split_whitespace().count() >= 2
        && let Ok(Ok(hits)) = tokio::time::timeout(
            Duration::from_millis(650),
            semantic_suggestions(search, query),
        )
        .await
    {
        return Ok(hits);
    }
    Ok(phrases
        .into_iter()
        .take(6)
        .map(|phrase| Hit { phrase })
        .collect())
}

async fn semantic_suggestions(search: &Search, query: &str) -> anyhow::Result<Vec<Hit>> {
    let Some(vector) = search.embedder.query(query).await else {
        return Ok(Vec::new());
    };
    let hits: Vec<Hit> = search
        .meili
        .search(
            &search.keywords,
            json!({
                "vector":vector,"hybrid":{"embedder":embeddings::MODEL,"semanticRatio":1.0},
            "rankingScoreThreshold":0.90,"limit":12,"attributesToRetrieve":["phrase"],
            }),
        )
        .await?;
    Ok(hits
        .into_iter()
        .filter(|hit| numeric_prefix_matches(query, &hit.phrase))
        .take(3)
        .collect())
}

pub(super) async fn correction(search: &Search, query: &str) -> Option<String> {
    let normalized = normalize(query);
    if !compact_phrase(&normalized) {
        return None;
    }
    let filter = format!("phrase = {0} OR aliases = {0}", json!(normalized));
    let hits: Vec<Hit> = tokio::time::timeout(
        Duration::from_millis(250),
        search.meili.search(
            &search.keywords,
            json!({
                "filter":filter,"limit":2,"attributesToRetrieve":["phrase"],
            }),
        ),
    )
    .await
    .ok()?
    .ok()?;
    match hits.as_slice() {
        [hit] if hit.phrase != normalized && compact_phrase(&hit.phrase) => {
            Some(hit.phrase.clone())
        }
        _ => None,
    }
}

async fn candidates(search: &Search, value: &str) -> Vec<String> {
    let mut results = catalog_matches(search, value).await;
    if results
        .iter()
        .any(|candidate| candidate == value || plausible_typo(value, candidate))
    {
        return results;
    }
    let words: Vec<_> = value.split_whitespace().collect();
    if let [first, _, rest @ ..] = words.as_slice()
        && let Some(last) = rest.last()
        && first.chars().count() >= 4
        && last.chars().count() >= 3
    {
        results.extend(catalog_matches(search, &format!("{first} {last}")).await);
        results.sort_unstable();
        results.dedup();
    }
    results
}

async fn catalog_matches(search: &Search, value: &str) -> Vec<String> {
    tokio::time::timeout(Duration::from_millis(250), matches(search, value, 18))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

fn dictionary_correction(raw: &str, candidates: &[String]) -> Option<String> {
    let words = raw.split_whitespace().count();
    let prefixes: BTreeSet<_> = candidates
        .iter()
        .filter(|phrase| compact_phrase(phrase))
        .map(|phrase| {
            phrase
                .split_whitespace()
                .take(words)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    if prefixes.contains(raw) {
        return None;
    }
    let mut plausible = prefixes
        .into_iter()
        .filter(|candidate| plausible_typo(raw, candidate));
    let first = plausible.next()?;
    plausible.next().is_none().then_some(first)
}

pub(super) async fn spelling_hint(search: &Search, original: &str, core: &str) -> Option<String> {
    let original = normalize(original);
    let core = normalize(core);
    if core.is_empty() {
        return None;
    }
    let corrected = dictionary_correction(&core, &candidates(search, &core).await)?;
    restore_query_details(&original, &core, &corrected)
}

fn restore_query_details(original: &str, core: &str, corrected: &str) -> Option<String> {
    let mut terms = core
        .split_whitespace()
        .zip(corrected.split_whitespace())
        .peekable();
    let result: Vec<_> = original
        .split_whitespace()
        .map(|word| {
            if terms.peek().is_some_and(|(source, _)| *source == word) {
                terms.next().map_or(word, |(_, replacement)| replacement)
            } else {
                word
            }
        })
        .collect();
    terms.peek().is_none().then(|| result.join(" "))
}

#[derive(sqlx::FromRow)]
struct QueryJob {
    id: String,
    phrase: String,
}

#[derive(Deserialize, Serialize)]
struct Alias {
    phrase: String,
    submissions: u64,
}

pub(super) async fn clean_queries(
    conn: &mut MySqlConnection,
    extractor: &mut Extractor,
    search: &Search,
) -> anyhow::Result<()> {
    sqlx::query(
        "DELETE FROM search_query_cleanup WHERE created_at < CURRENT_TIMESTAMP(6)-INTERVAL 7 DAY
         ORDER BY created_at,id LIMIT 2000",
    )
    .execute(&mut *conn)
    .await?;
    let jobs: Vec<QueryJob> = sqlx::query_as(
        "SELECT id,phrase FROM search_query_cleanup
         WHERE ready ORDER BY created_at,id LIMIT 12",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut batch = Vec::new();
    for job in jobs {
        if active_keyword(conn, &job.id).await? {
            apply_query(conn, &job, Some(&job.id)).await?;
            continue;
        }
        let suggestion = catalog_hint(search, &job.phrase).await;
        if let Some(key) = active_suggestion(conn, suggestion.as_deref()).await? {
            apply_query(conn, &job, Some(&key)).await?;
            continue;
        }
        batch.push(job);
    }
    if batch.is_empty() {
        return Ok(());
    }
    let inputs: Vec<_> = batch.iter().map(|job| job.phrase.clone()).collect();
    let results = extractor.extract(Task::Query, &inputs).await?;
    for (job, entities) in batch.iter().zip(results) {
        let core = entities
            .product
            .or(entities.product_type)
            .or(entities.brand)
            .map(|span| normalize(&span))
            .filter(|core| !core.is_empty() && *core != job.phrase && job.phrase.contains(core));
        let suggestion = match core {
            Some(core) => spelling_hint(search, &job.phrase, &core).await,
            None => None,
        };
        let corrected_id = active_suggestion(conn, suggestion.as_deref()).await?;
        apply_query(conn, job, corrected_id.as_deref()).await?;
    }
    Ok(())
}

async fn catalog_hint(search: &Search, phrase: &str) -> Option<String> {
    if let Some(alias) = correction(search, phrase).await {
        return Some(alias);
    }
    if let Some(hint) = spelling_hint(search, phrase, phrase).await {
        return Some(hint);
    }
    let filters = canonical::offer_filters(phrase);
    if filters.constrained() && filters.terms != phrase {
        return spelling_hint(search, phrase, &filters.terms).await;
    }
    None
}

async fn active_suggestion(
    conn: &mut MySqlConnection,
    phrase: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let Some(phrase) = phrase else {
        return Ok(None);
    };
    let key = id(phrase);
    Ok(active_keyword(conn, &key).await?.then_some(key))
}

async fn active_keyword(conn: &mut MySqlConnection, key: &str) -> anyhow::Result<bool> {
    Ok(
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM search_catalog_sources WHERE keyword_id=?)",
        )
        .bind(key)
        .fetch_one(conn)
        .await?,
    )
}

async fn apply_query(
    conn: &mut MySqlConnection,
    job: &QueryJob,
    canonical: Option<&str>,
) -> anyhow::Result<()> {
    use sqlx::Connection;

    let mut tx = conn.begin().await?;
    let (submissions, counted): (u64, u64) = sqlx::query_as(
        "SELECT submissions,counted FROM search_query_cleanup WHERE id=? FOR UPDATE",
    )
    .bind(&job.id)
    .fetch_one(&mut *tx)
    .await?;
    let mut remove = false;
    if let Some(canonical) = canonical {
        let sqlx::types::Json(mut aliases): sqlx::types::Json<Vec<Alias>> =
            sqlx::query_scalar("SELECT aliases FROM search_keyword_terms WHERE id=? FOR UPDATE")
                .bind(canonical)
                .fetch_one(&mut *tx)
                .await?;
        if canonical == job.id {
            remove = true;
        } else if let Some(existing) = aliases.iter_mut().find(|alias| alias.phrase == job.phrase) {
            existing.submissions += submissions - counted;
            remove = true;
        } else if submissions >= MIN_ALIAS_SEARCHES {
            aliases.push(Alias {
                phrase: job.phrase.clone(),
                submissions,
            });
            aliases.sort_by_key(|alias| std::cmp::Reverse(alias.submissions));
            aliases.truncate(MAX_ALIASES);
            remove = aliases.iter().any(|alias| alias.phrase == job.phrase);
        }
        sqlx::query(
            "UPDATE search_keyword_terms SET demand=demand+?,aliases=?,dirty=TRUE WHERE id=?",
        )
        .bind(submissions - counted)
        .bind(sqlx::types::Json(aliases))
        .bind(canonical)
        .execute(&mut *tx)
        .await?;
    }
    if remove {
        sqlx::query("DELETE FROM search_query_cleanup WHERE id=?")
            .bind(&job.id)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("UPDATE search_query_cleanup SET ready=FALSE,counted=IF(?,submissions,counted) WHERE id=?")
            .bind(canonical.is_some())
            .bind(&job.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

fn plausible_typo(raw: &str, cleaned: &str) -> bool {
    if raw == cleaned
        || raw.split_whitespace().count() != cleaned.split_whitespace().count()
        || raw
            .split_whitespace()
            .zip(cleaned.split_whitespace())
            .any(|(a, b)| {
                a != b
                    && (a.bytes().any(|byte| byte.is_ascii_digit())
                        || b.bytes().any(|byte| byte.is_ascii_digit()))
            })
    {
        return false;
    }
    let left: Vec<_> = raw.chars().collect();
    let right: Vec<_> = cleaned.chars().collect();
    let budget = if left.len() == 4 && right.first().is_some_and(|&first| raw.starts_with(first)) {
        2
    } else {
        (left.len() / 4).clamp(1, 4)
    };
    if left.len().abs_diff(right.len()) > budget {
        return false;
    }
    let mut earlier = vec![0; right.len() + 1];
    let mut previous: Vec<_> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];
    for (i, a) in left.iter().enumerate() {
        current[0] = i + 1;
        for (j, b) in right.iter().enumerate() {
            current[j + 1] = (previous[j] + usize::from(a != b))
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
            if i > 0 && j > 0 && left[i - 1] == *b && right[j - 1] == *a {
                current[j + 1] = current[j + 1].min(earlier[j - 1] + 1);
            }
        }
        std::mem::swap(&mut earlier, &mut previous);
        std::mem::swap(&mut current, &mut previous);
    }
    previous[right.len()] <= budget
}

#[derive(sqlx::FromRow)]
struct KeywordDocument {
    id: String,
    phrase: String,
    demand: u64,
    aliases: sqlx::types::Json<Vec<Alias>>,
    active: bool,
    embedding_zstd: Option<Vec<u8>>,
}

pub(super) async fn embed_pending(
    conn: &mut MySqlConnection,
    search: &Search,
) -> anyhow::Result<bool> {
    // Keep the pending-index scan ordered and make each catalog check a point lookup.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT k.id,k.phrase FROM search_keyword_terms k FORCE INDEX (keyword_embedding_pending)
         WHERE k.needs_embedding=TRUE AND (
             SELECT 1 FROM search_catalog_sources s WHERE s.keyword_id=k.id LIMIT 1
         )=1 ORDER BY k.id LIMIT 32",
    )
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(false);
    }
    let passages = rows
        .iter()
        .map(|(_, phrase)| format!("passage: {phrase}"))
        .collect();
    let Some(vectors) = search.embedder.background_batch(passages).await? else {
        return Ok(false);
    };
    let mut compressor = embeddings::storage::compressor()?;
    let mut tx = sqlx::Connection::begin(conn).await?;
    for ((id, phrase), vector) in rows.into_iter().zip(vectors) {
        sqlx::query("UPDATE search_keyword_terms SET embedding_zstd=?,embedding_model=?,dirty=TRUE WHERE id=? AND phrase=?")
            .bind(embeddings::storage::encode(&mut compressor, &vector)?)
            .bind(embeddings::MODEL)
            .bind(id)
            .bind(phrase)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn publish(
    conn: &mut MySqlConnection,
    search: &Search,
    legacy_embedders: &[String],
) -> anyhow::Result<bool> {
    let rows: Vec<KeywordDocument> = sqlx::query_as(
        "SELECT k.id,k.phrase,k.demand,k.aliases,
         CASE WHEN k.embedding_model=? THEN k.embedding_zstd END AS embedding_zstd,
         EXISTS(SELECT 1 FROM search_catalog_sources s WHERE s.keyword_id=k.id) active
         FROM search_keyword_terms k WHERE k.dirty=TRUE ORDER BY k.id LIMIT 256",
    )
    .bind(embeddings::MODEL)
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(false);
    }

    let mut documents = Vec::new();
    let mut removed = Vec::new();
    let mut decoder = zstd::bulk::Decompressor::new()?;
    for row in &rows {
        if row.active && compact_phrase(&row.phrase) {
            let aliases: Vec<_> = row
                .aliases
                .0
                .iter()
                .filter(|alias| alias.phrase != row.phrase && compact_phrase(&alias.phrase))
                .map(|alias| &alias.phrase)
                .collect();
            let mut document =
                json!({"id":row.id,"phrase":row.phrase,"demand":row.demand,"aliases":aliases});
            let embedding =
                embeddings::storage::restore(&mut decoder, row.embedding_zstd.as_deref(), None)?;
            document["_vectors"] = json!({embeddings::MODEL:{
                "embeddings":embedding.map(|vector| vec![vector]).unwrap_or_default(),
                "regenerate":false,
            }});
            for name in legacy_embedders {
                document["_vectors"][name] = Value::Null;
            }
            documents.push(document);
        } else {
            removed.push(json!(row.id));
        }
    }
    search
        .meili
        .publish(&search.keywords, documents, removed)
        .await?;

    // A bound ID list lets MariaDB use the primary key for this batch.
    let mut update =
        QueryBuilder::<MySql>::new("UPDATE search_keyword_terms SET dirty=FALSE WHERE id IN (");
    let mut ids = update.separated(",");
    for row in &rows {
        ids.push_bind(&row.id);
    }
    ids.push_unseparated(")");
    update.build().persistent(false).execute(conn).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_autocomplete_preserves_numeric_model_details() {
        assert!(numeric_prefix_matches("iphon 15", "iphone 15 pro max"));
        assert!(numeric_prefix_matches("iphone 1", "iphone 15"));
        assert!(numeric_prefix_matches("iphone 15 25", "iphone 15 256gb"));
        assert!(!numeric_prefix_matches("iphone 15", "iphone 16"));
        assert!(!numeric_prefix_matches("iphone 15 pro", "iphone 150 pro"));
        assert!(!numeric_prefix_matches("iphone 15 256", "iphone 16 256"));
    }

    #[test]
    fn typo_correction_preserves_product_details() {
        assert!(plausible_typo("ipon pro max", "iphone pro max"));
        assert!(plausible_typo("ipghone rpo max", "iphone pro max"));
        assert!(!plausible_typo("ipon 15 pro max", "iphone 16 pro max"));
        assert!(!plausible_typo("case ipon 15", "iphone 15"));
        assert_eq!(normalize("  IPHONE–15  Pro MAX "), "iphone 15 pro max");
        let catalog = [
            "iphone 15 pro max",
            "iphone 16 pro max",
            "iphone 15 pro max 512gb bekas",
        ]
        .map(str::to_owned);
        let corrected = dictionary_correction("ipon 15 pro max", &catalog).unwrap();
        assert_eq!(corrected, "iphone 15 pro max");
        assert_eq!(
            restore_query_details(
                "ipon 15 pro max 256 gb bekas",
                "ipon 15 pro max",
                &corrected
            )
            .as_deref(),
            Some("iphone 15 pro max 256 gb bekas")
        );
        assert_eq!(
            dictionary_correction("ipon", &catalog).as_deref(),
            Some("iphone")
        );
        assert_eq!(dictionary_correction("iphone 15 pro max", &catalog), None);
        assert_eq!(
            dictionary_correction("iphnoe", &catalog).as_deref(),
            Some("iphone")
        );
        assert!(!plausible_typo("s23 samsung", "s23fe samsung"));
    }
    #[test]
    fn autocomplete_rejects_long_titles_and_incidental_matches() {
        assert!(compact_phrase("iphone 15 pro max 256gb"));
        assert!(!compact_phrase(
            "men s 2 in 1 running shorts 5 quick dry gym athletic workout shorts for men with phone pockets"
        ));
        assert!(!compact_phrase("a b c d e f g h i"));
    }
}
