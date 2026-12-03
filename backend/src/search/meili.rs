use std::time::Duration;

use anyhow::Context;
use reqwest::{Client, Method, Response, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{Value, json, setting};

#[derive(Clone)]
pub(super) struct Meili {
    client: Client,
    base: Url,
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmittedTask {
    task_uid: u64,
}

#[derive(Deserialize)]
struct Task {
    status: TaskStatus,
    error: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum TaskStatus {
    Enqueued,
    Processing,
    Succeeded,
    Failed,
    Canceled,
}

#[derive(Deserialize)]
struct Hits<T> {
    hits: Vec<T>,
}

#[derive(Deserialize)]
struct Documents {
    results: Vec<VectorDocument>,
}

#[derive(Deserialize)]
struct VectorDocument {
    id: String,
    #[serde(default)]
    _vectors: Value,
}

impl Meili {
    pub(super) fn new() -> anyhow::Result<Self> {
        let base = setting("MEILI_URL", "http://127.0.0.1:7700");
        let base =
            Url::parse(&format!("{}/", base.trim_end_matches('/'))).context("invalid MEILI_URL")?;
        anyhow::ensure!(
            matches!(base.scheme(), "http" | "https")
                && base.query().is_none()
                && base.fragment().is_none(),
            "MEILI_URL must be an HTTP base URL"
        );
        Ok(Self {
            client: Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(10))
                .build()?,
            base,
            key: std::env::var("MEILI_KEY")
                .ok()
                .filter(|key| !key.is_empty()),
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<Response> {
        let mut request = self.client.request(method, self.base.join(path)?);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        request
            .send()
            .await
            .with_context(|| format!("Meilisearch {path}"))
    }

    pub(super) async fn needs_settings(
        &self,
        index: &str,
        desired: &Value,
    ) -> anyhow::Result<bool> {
        Ok(self
            .index_settings(index)
            .await?
            .is_none_or(|settings| !contains_settings(&settings, desired)))
    }

    pub(super) async fn index_settings(&self, index: &str) -> anyhow::Result<Option<Value>> {
        let response = self
            .request(Method::GET, &format!("indexes/{index}/settings"), None)
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(checked(response).await?.json().await?))
    }

    pub(super) async fn prepare_user_vectors(
        &self,
        index: &str,
        embedder: &str,
    ) -> anyhow::Result<()> {
        const PAGE_SIZE: usize = 4096;
        let mut offset = 0;
        loop {
            let path = format!(
                "indexes/{index}/documents?fields=id&retrieveVectors=true&offset={offset}&limit={PAGE_SIZE}"
            );
            let response = self.request(Method::GET, &path, None).await?;
            let page: Documents = checked(response).await?.json().await?;
            let count = page.results.len();
            // An existing document must supply a vector or explicitly opt out before settings can enable a user-provided embedder.
            let updates: Vec<_> = page
                .results
                .into_iter()
                .filter(|doc| doc._vectors.get(embedder).is_none())
                .map(|mut doc| {
                    doc._vectors[embedder] = Value::Null;
                    json!({"id":doc.id,"_vectors":doc._vectors})
                })
                .collect();
            if !updates.is_empty() {
                self.write(
                    Method::PUT,
                    &format!("indexes/{index}/documents"),
                    &Value::Array(updates),
                )
                .await?;
            }
            if count < PAGE_SIZE {
                return Ok(());
            }
            offset += count;
        }
    }

    pub(super) async fn configure(&self, index: &str, settings: &Value) -> anyhow::Result<()> {
        self.write(
            Method::PATCH,
            &format!("indexes/{index}/settings"),
            settings,
        )
        .await
    }

    pub(super) async fn publish(
        &self,
        index: &str,
        documents: Vec<Value>,
        removed: Vec<Value>,
    ) -> anyhow::Result<()> {
        if !documents.is_empty() {
            self.write(
                Method::POST,
                &format!("indexes/{index}/documents?primaryKey=id"),
                &Value::Array(documents),
            )
            .await?;
        }
        if !removed.is_empty() {
            self.write(
                Method::POST,
                &format!("indexes/{index}/documents/delete-batch"),
                &Value::Array(removed),
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn search<T: DeserializeOwned>(
        &self,
        index: &str,
        query: Value,
    ) -> anyhow::Result<Vec<T>> {
        let response = self
            .request(
                Method::POST,
                &format!("indexes/{index}/search"),
                Some(&query),
            )
            .await?;
        Ok(checked(response).await?.json::<Hits<T>>().await?.hits)
    }

    async fn write(&self, method: Method, path: &str, body: &Value) -> anyhow::Result<()> {
        let response = self.request(method, path, Some(body)).await?;
        let SubmittedTask { task_uid } = checked(response).await?.json().await?;
        let task_path = format!("tasks/{task_uid}");
        // A queued task can fail after HTTP accepts it. Acknowledge outbox rows only after success.
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let response = self.request(Method::GET, &task_path, None).await?;
                let task: Task = checked(response).await?.json().await?;
                match task.status {
                    TaskStatus::Succeeded => return Ok(()),
                    TaskStatus::Failed | TaskStatus::Canceled => anyhow::bail!(
                        "Meilisearch task {task_uid} for {path} failed: {}",
                        task.error.unwrap_or(Value::Null),
                    ),
                    TaskStatus::Enqueued | TaskStatus::Processing => {
                        tokio::time::sleep(Duration::from_millis(100)).await
                    }
                }
            }
        })
        .await
        .with_context(|| format!("waiting for Meilisearch task {task_uid} for {path}"))?
    }
}

async fn checked(response: Response) -> anyhow::Result<Response> {
    let status = response.status();
    if !status.is_success() {
        anyhow::bail!("Meilisearch {status}: {}", response.text().await?);
    }
    Ok(response)
}

pub(super) fn contains_settings(actual: &Value, desired: &Value) -> bool {
    match desired {
        Value::Object(fields) => fields.iter().all(|(key, expected)| {
            actual
                .get(key)
                .is_some_and(|value| contains_settings(value, expected))
        }),
        _ => actual == desired,
    }
}

pub(super) fn text_query(query: &str, limit: usize, all_terms: bool) -> Value {
    json!({"q":query,"limit":limit,"matchingStrategy": if all_terms { "all" } else { "last" }})
}
