use std::{str::FromStr, sync::Arc, time::Duration};

use anyhow::Context;
use sqlx::{Connection, MySql, MySqlConnection, MySqlPool, QueryBuilder};
use tokio::sync::{Mutex, OnceCell};

mod gemma;
pub(crate) mod storage;

pub const MODEL: &str = "embeddinggemma2_512_v1";
pub const DIMENSIONS: usize = 512;
pub(crate) const LEGACY_MODEL: &str = "e5_small_v1";
const QUERY_EMBEDDING_BUDGET: Duration = Duration::from_secs(1);
const BATCH_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Vulkan,
}

impl FromStr for Device {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> anyhow::Result<Self> {
        match value {
            "cpu" => Ok(Self::Cpu),
            "vulkan" => Ok(Self::Vulkan),
            _ => anyhow::bail!("EMBEDDINGS_DEVICE must be cpu or vulkan"),
        }
    }
}

struct LoadedModel {
    session: Arc<Mutex<gemma::Engine>>,
}

#[derive(Clone)]
pub struct Embedder(Option<Arc<OnceCell<LoadedModel>>>);

impl Embedder {
    pub fn new(enabled: bool) -> Self {
        Self(enabled.then(|| Arc::new(OnceCell::new())))
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    async fn initialize(&self, device: Device) -> anyhow::Result<()> {
        let Some(cell) = &self.0 else { return Ok(()) };
        cell.get_or_try_init(|| async {
            tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                let mut model = gemma::Engine::load(device)?;
                // The first Vulkan encode can compile shaders. Warm it outside the query timeout.
                model.embed(&["task: search result | query: product".to_owned()])?;
                tracing::info!(model = MODEL, ?device, "local text embedder ready");
                Ok(LoadedModel {
                    session: Arc::new(Mutex::new(model)),
                })
            })
            .await?
        })
        .await?;
        Ok(())
    }

    pub async fn query(&self, query: &str) -> Option<Vec<f32>> {
        let model = &self.0.as_ref()?.get()?.session;
        let query = format!("task: search result | query: {query}");
        // Give concurrent searches a chance to use the model before falling back.
        let vectors = tokio::time::timeout(QUERY_EMBEDDING_BUDGET, async {
            let mut model = Arc::clone(model).lock_owned().await;
            tokio::task::spawn_blocking(move || model.embed(&[query])).await
        })
        .await
        .inspect_err(|_| tracing::debug!("query embedding timed out; using keyword search"))
        .ok()?
        .ok()?
        .ok()?;
        vectors
            .into_iter()
            .next()
            .filter(|vector| valid_vector(vector))
    }

    pub async fn background_batch(
        &self,
        passages: Vec<String>,
    ) -> anyhow::Result<Option<Vec<Vec<f32>>>> {
        let Some(model) = self.0.as_ref().and_then(|value| value.get()) else {
            return Ok(None);
        };
        let Ok(mut session) = Arc::clone(&model.session).try_lock_owned() else {
            return Ok(None);
        };
        let count = passages.len();
        let vectors =
            tokio::task::spawn_blocking(move || embed_passages(&mut session, passages)).await??;
        anyhow::ensure!(
            vectors.len() == count && vectors.iter().all(|vector| valid_vector(vector)),
            "invalid canonical product embedding batch"
        );
        Ok(Some(vectors))
    }
}

fn embed_passages(
    model: &mut gemma::Engine,
    passages: Vec<String>,
) -> anyhow::Result<Vec<Vec<f32>>> {
    let inputs: Vec<_> = passages
        .into_iter()
        .map(|passage| {
            let body = passage.strip_prefix("passage: ").unwrap_or(&passage);
            let (title, content) = body.split_once(" | ").unwrap_or(("none", body));
            format!("title: {title} | text: {content}")
        })
        .collect();
    let mut vectors = Vec::with_capacity(inputs.len());
    for batch in inputs.chunks(BATCH_SIZE) {
        vectors.extend(model.embed(batch)?);
    }
    Ok(vectors)
}

pub(super) fn valid_vector(vector: &[f32]) -> bool {
    vector.len() == DIMENSIONS && vector.iter().all(|v| v.is_finite())
}

pub async fn enqueue(conn: &mut MySqlConnection, products: &[i64]) -> anyhow::Result<()> {
    let mut query = QueryBuilder::<MySql>::new(
        "INSERT INTO product_embeddings(product_id,model,fingerprint,next_attempt_at)
         SELECT id,",
    );
    query.push_bind(MODEL).push(
        ",SHA2(passage,256),UTC_TIMESTAMP(6)
         FROM recommendation_product_text WHERE id IN (",
    );
    let mut params = query.separated(",");
    for id in products {
        params.push_bind(*id);
    }
    params.push_unseparated(")");
    query.push(
        " ON DUPLICATE KEY UPDATE
         embedding=IF(model<>VALUES(model) OR fingerprint<>VALUES(fingerprint),NULL,embedding),
         embedding_zstd=IF(model<>VALUES(model) OR fingerprint<>VALUES(fingerprint),NULL,embedding_zstd),
         next_attempt_at=IF(model<>VALUES(model) OR fingerprint<>VALUES(fingerprint)
                            OR (embedding IS NULL AND embedding_zstd IS NULL AND next_attempt_at IS NULL),
                            UTC_TIMESTAMP(6),next_attempt_at),
         model=VALUES(model),fingerprint=VALUES(fingerprint)",
    );
    query.build().execute(conn).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Pending {
    product_id: i64,
    fingerprint: String,
    passage: Option<String>,
}

async fn publish(pool: &MySqlPool, embedder: &Embedder) -> anyhow::Result<bool> {
    let Some(model) = embedder.0.as_ref().and_then(|value| value.get()) else {
        return Ok(false);
    };
    let mut connection = MySqlConnection::connect_with(&pool.connect_options()).await?;
    let owns_job: Option<i32> =
        sqlx::query_scalar("SELECT GET_LOCK(CONCAT('tosca-embeddings-',MD5(DATABASE())),0)")
            .fetch_one(&mut connection)
            .await?;
    if owns_job != Some(1) {
        return Ok(false);
    }
    let jobs: Vec<Pending> = sqlx::query_as(
        "SELECT e.product_id,e.fingerprint,
            (SELECT t.passage FROM recommendation_product_text t
             WHERE t.id=e.product_id AND SHA2(t.passage,256)=e.fingerprint) AS passage
         FROM product_embeddings e FORCE INDEX (embedding_model_due)
         WHERE e.model=? AND e.next_attempt_at<=UTC_TIMESTAMP(6)
         ORDER BY e.next_attempt_at,e.product_id LIMIT ?",
    )
    .bind(MODEL)
    .bind(BATCH_SIZE as u32)
    .fetch_all(&mut connection)
    .await?;
    if jobs.is_empty() {
        // Promote only a small batch of active E5 rows when the live queue is drained.
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT e.product_id FROM product_embeddings e FORCE INDEX (product_embedding_model)
             WHERE e.model=? AND (
                 SELECT 1 FROM products p JOIN shops s ON s.id=p.shop_id
                 WHERE p.id=e.product_id AND p.status='active' AND NOT s.suspended LIMIT 1
             )=1 ORDER BY e.product_id LIMIT 128",
        )
        .bind(LEGACY_MODEL)
        .fetch_all(&mut connection)
        .await?;
        if ids.is_empty() {
            return Ok(false);
        }
        enqueue(&mut connection, &ids).await?;
        return Ok(true);
    }
    let mut passages = Vec::with_capacity(jobs.len());
    let jobs: Vec<_> = jobs
        .into_iter()
        .map(|job| {
            let has_passage = job.passage.is_some();
            passages.extend(job.passage);
            (job.product_id, job.fingerprint, has_passage)
        })
        .collect();
    let mut vectors = if passages.is_empty() {
        Vec::new().into_iter()
    } else {
        let count = passages.len();
        let mut session = Arc::clone(&model.session).lock_owned().await;
        let vectors =
            tokio::task::spawn_blocking(move || embed_passages(&mut session, passages)).await??;
        anyhow::ensure!(vectors.len() == count, "Embedding batch size mismatch");
        vectors.into_iter()
    };
    let mut compressor = storage::compressor()?;
    for (product_id, fingerprint, has_passage) in jobs {
        let vector = if has_passage { vectors.next() } else { None };
        let mut tx = connection.begin().await?;
        // Read and lock the current versioned rows before updating the queue row.
        // MariaDB can hide those rows when the view is read inside UPDATE.
        let current: Option<String> = sqlx::query_scalar(
            "SELECT SHA2(passage,256) FROM recommendation_product_text WHERE id=? FOR UPDATE",
        )
        .bind(product_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_deref() != Some(fingerprint.as_str()) {
            // enqueue() will requeue this row if the product becomes eligible again.
            sqlx::query(
                "UPDATE product_embeddings SET next_attempt_at=NULL
                 WHERE product_id=? AND model=? AND fingerprint=? AND next_attempt_at IS NOT NULL",
            )
            .bind(product_id)
            .bind(MODEL)
            .bind(&fingerprint)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            continue;
        }
        let Some(vector) = vector else {
            tx.commit().await?;
            continue;
        };
        if !valid_vector(&vector) {
            sqlx::query(
                "UPDATE product_embeddings SET next_attempt_at=UTC_TIMESTAMP(6)+INTERVAL 60 SECOND
                 WHERE product_id=? AND model=? AND fingerprint=?",
            )
            .bind(product_id)
            .bind(MODEL)
            .bind(&fingerprint)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            continue;
        }
        let updated = sqlx::query(
            "UPDATE product_embeddings SET embedding_zstd=?,embedding=NULL,next_attempt_at=NULL
             WHERE product_id=? AND model=? AND fingerprint=? AND next_attempt_at IS NOT NULL",
        )
        .bind(storage::encode(&mut compressor, &vector)?)
        .bind(product_id)
        .bind(MODEL)
        .bind(&fingerprint)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() > 0 {
            sqlx::query(
                "INSERT INTO search_sync_jobs(entity_type,entity_id) VALUES ('product',?)
                 ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
            )
            .bind(product_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    connection.close().await?;
    Ok(true)
}

pub async fn worker(pool: MySqlPool, embedder: Embedder, recommendations: bool, device: Device) {
    if recommendations {
        tokio::spawn(prune_signals(pool.clone()));
    }
    loop {
        match embedder
            .initialize(device)
            .await
            .context("loading EmbeddingGemma 2")
        {
            Ok(()) => break,
            Err(error) => {
                tracing::warn!(error = %format_args!("{error:#}"), "semantic embeddings unavailable; continuing with lexical search");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    }
    loop {
        let delay = match publish(&pool, &embedder).await {
            Ok(true) => Duration::from_millis(100),
            Ok(false) => Duration::from_secs(3),
            Err(error) => {
                tracing::warn!(%error, "catalog embeddings paused; pending work will be retried");
                Duration::from_secs(10)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn prune_signals(pool: MySqlPool) {
    loop {
        let result = tokio::try_join!(
            sqlx::query(
                "DELETE FROM recommendation_signals WHERE signal_day<UTC_DATE()-INTERVAL 90 DAY LIMIT 1000",
            ).execute(&pool),
            sqlx::query(
                "DELETE FROM recommendation_guest_views WHERE view_hour<UTC_TIMESTAMP()-INTERVAL 7 DAY LIMIT 1000",
            ).execute(&pool),
        );
        let delay = match result {
            Ok((account, guest))
                if account.rows_affected() == 1000 || guest.rows_affected() == 1000 =>
            {
                Duration::from_secs(2)
            }
            Ok(_) => Duration::from_secs(3600),
            Err(error) => {
                tracing::warn!(%error, "recommendation signal retention cleanup failed");
                Duration::from_secs(60)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires setup-embeddings.ps1 and a Vulkan device"]
    async fn gemma_returns_normalized_mrl_vectors() -> anyhow::Result<()> {
        dotenvy::from_path(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env")).ok();
        let embedder = Embedder::new(true);
        embedder.initialize(Device::Vulkan).await?;
        let docs = embedder
            .background_batch(vec![
                "passage: Waterproof hiking boots | Trail shoes".into(),
                format!("passage: Coffee grinder | {}", "caf\u{e9} ".repeat(600)),
            ])
            .await?
            .context("document embeddings unavailable")?;
        let query = embedder
            .query("waterproof hiking boots")
            .await
            .context("query embedding unavailable")?;
        assert_ne!(docs[0], docs[1]);
        for vector in std::iter::once(&query).chain(&docs) {
            assert_eq!(vector.len(), 512);
            let norm = vector.iter().map(|value| value * value).sum::<f32>();
            assert!((norm - 1.0).abs() < 1e-5);
        }
        Ok(())
    }
}
