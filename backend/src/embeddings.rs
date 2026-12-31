use std::{collections::HashSet, str::FromStr, sync::Arc, time::Duration};

use anyhow::Context;
use qdrant_client::{
    Qdrant,
    qdrant::{GetPointsBuilder, PointId},
};
use serde_json::json;
use sqlx::{Connection, MySql, MySqlConnection, MySqlPool, QueryBuilder};
use tokio::sync::{Mutex, OnceCell};

use crate::search::qdrant_index;

mod harrier;
pub(crate) mod storage;

pub const MODEL: &str = "harrier_oss_v1_270m_640_v1";
pub const DIMENSIONS: usize = 640;
const QUERY_EMBEDDING_BUDGET: Duration = Duration::from_secs(1);
// Harrier packs every passage into one shared 4,096-token context.
// Sixteen passages at the 256-token cap fit without overflowing it.
const BATCH_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Vulkan,
}

impl FromStr for Device {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> anyhow::Result<Self> {
        match value {
            "vulkan" => Ok(Self::Vulkan),
            _ => anyhow::bail!("EMBEDDINGS_DEVICE must be vulkan for Harrier"),
        }
    }
}

struct LoadedModel {
    session: Arc<Mutex<harrier::Engine>>,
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
                let mut model = harrier::Engine::load(device)?;
                model.embed(&["product search warmup".to_owned()])?;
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
        // Give concurrent searches a chance to use the model before falling back.
        let query = query.to_owned();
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
        let Ok(mut session) = tokio::time::timeout(
            Duration::from_secs(2),
            Arc::clone(&model.session).lock_owned(),
        )
        .await
        else {
            return Ok(None);
        };
        let count = passages.len();
        let vectors =
            tokio::task::spawn_blocking(move || embed_passages(&mut session, passages)).await??;
        tokio::time::sleep(Duration::from_millis(5)).await;
        anyhow::ensure!(
            vectors.len() == count && vectors.iter().all(|vector| valid_vector(vector)),
            "invalid canonical product embedding batch"
        );
        Ok(Some(vectors))
    }
}

fn embed_passages(
    model: &mut harrier::Engine,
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
         next_attempt_at=IF(model<>VALUES(model) OR fingerprint<>VALUES(fingerprint),
                            UTC_TIMESTAMP(6),next_attempt_at),
         model=VALUES(model),fingerprint=VALUES(fingerprint)",
    );
    query.build().execute(conn).await?;
    Ok(())
}

const FETCH_SIZE: usize = 256;

#[derive(sqlx::FromRow)]
struct Pending {
    product_id: i64,
    fingerprint: String,
    passage: Option<String>,
    current: Option<String>,
}

async fn publish(
    pool: &MySqlPool,
    qdrant: &Qdrant,
    collection: &str,
    embedder: &Embedder,
) -> anyhow::Result<bool> {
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
             WHERE t.id=e.product_id AND SHA2(t.passage,256)=e.fingerprint) AS passage,
            (SELECT SHA2(t.passage,256) FROM recommendation_product_text t
             WHERE t.id=e.product_id) AS current
         FROM product_embeddings e FORCE INDEX (embedding_model_due)
         WHERE e.model=? AND e.next_attempt_at<=UTC_TIMESTAMP(6)
         ORDER BY e.next_attempt_at,e.product_id LIMIT ?",
    )
    .bind(MODEL)
    .bind(FETCH_SIZE as u32)
    .fetch_all(&mut connection)
    .await?;
    if jobs.is_empty() {
        return Ok(false);
    }

    let mut points = Vec::new();
    let mut completed = Vec::new();
    let mut cleared = Vec::new();
    let mut retry = Vec::new();

    for chunk in jobs.chunks(BATCH_SIZE) {
        let mut passages = Vec::new();
        for job in chunk {
            if let Some(passage) = &job.passage {
                passages.push(passage.clone());
            }
        }
        let mut vectors = if passages.is_empty() {
            Vec::new().into_iter()
        } else {
            let count = passages.len();
            let mut session = Arc::clone(&model.session).lock_owned().await;
            let vectors =
                tokio::task::spawn_blocking(move || embed_passages(&mut session, passages))
                    .await??;
            tokio::time::sleep(Duration::from_millis(5)).await;
            anyhow::ensure!(vectors.len() == count, "Embedding batch size mismatch");
            vectors.into_iter()
        };
        for job in chunk {
            let vector = if job.passage.is_some() {
                vectors.next()
            } else {
                None
            };
            if job.current.as_deref() != Some(job.fingerprint.as_str()) {
                cleared.push(job.product_id);
                continue;
            }
            let Some(vector) = vector else {
                continue;
            };
            if !valid_vector(&vector) {
                retry.push(job.product_id);
                continue;
            }
            points.push(qdrant_index::vector(
                u64::try_from(job.product_id)?.into(),
                vector,
            )?);
            completed.push((job.product_id, job.fingerprint.clone()));
        }
    }

    if !points.is_empty() {
        publish_vectors(&mut connection, qdrant, collection, points).await?;
    }
    if !completed.is_empty() {
        let pairs = serde_json::to_string(
            &completed
                .iter()
                .map(|(id, fingerprint)| json!({"id": id, "fingerprint": fingerprint}))
                .collect::<Vec<_>>(),
        )?;
        sqlx::query(
            "UPDATE product_embeddings e
             JOIN JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$.id', fingerprint CHAR(64) PATH '$.fingerprint')) j
               ON e.product_id=j.id AND e.model=? AND BINARY e.fingerprint=BINARY j.fingerprint
             SET e.next_attempt_at=NULL,e.embedding=NULL,e.embedding_zstd=NULL
             WHERE e.next_attempt_at IS NOT NULL",
        )
        .bind(pairs)
        .bind(MODEL)
        .execute(&mut connection)
        .await?;
    }
    if !cleared.is_empty() {
        let mut update = QueryBuilder::<MySql>::new(
            "UPDATE product_embeddings SET next_attempt_at=NULL WHERE model=",
        );
        update
            .push_bind(MODEL)
            .push(" AND next_attempt_at IS NOT NULL AND product_id IN (");
        let mut ids = update.separated(",");
        for id in &cleared {
            ids.push_bind(*id);
        }
        ids.push_unseparated(")");
        update.build().execute(&mut connection).await?;
    }
    if !retry.is_empty() {
        let mut update = QueryBuilder::<MySql>::new(
            "UPDATE product_embeddings SET next_attempt_at=UTC_TIMESTAMP(6)+INTERVAL 60 SECOND WHERE model=",
        );
        update.push_bind(MODEL).push(" AND product_id IN (");
        let mut ids = update.separated(",");
        for id in &retry {
            ids.push_bind(*id);
        }
        ids.push_unseparated(")");
        update.build().execute(&mut connection).await?;
    }
    connection.close().await?;
    Ok(true)
}

async fn publish_vectors(
    connection: &mut MySqlConnection,
    qdrant: &Qdrant,
    collection: &str,
    points: Vec<qdrant_client::qdrant::PointVectors>,
) -> anyhow::Result<()> {
    match qdrant_index::update_vectors(qdrant, collection, points.clone()).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let ids: Vec<PointId> = points.iter().filter_map(|point| point.id.clone()).collect();
            let existing: HashSet<PointId> = qdrant
                .get_points(GetPointsBuilder::new(collection, ids).with_vectors(false))
                .await?
                .result
                .into_iter()
                .filter_map(|point| point.id)
                .collect();
            let missing: Vec<i64> = points
                .iter()
                .filter(|point| point.id.as_ref().is_some_and(|id| !existing.contains(id)))
                .filter_map(|point| qdrant_index::numeric_id(point.id.clone()))
                .collect();
            if missing.is_empty() {
                return Err(error);
            }

            tracing::warn!(
                collection,
                ?missing,
                "embedding point missing; requeuing catalog sync"
            );
            let mut requeue = QueryBuilder::<MySql>::new(
                "INSERT INTO search_sync_jobs(entity_type,entity_id) VALUES ",
            );
            for (index, id) in missing.iter().enumerate() {
                if index > 0 {
                    requeue.push(",");
                }
                requeue.push("('product',").push_bind(*id).push(")");
            }
            requeue.push(
                " ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
            );
            requeue.build().execute(&mut *connection).await?;

            let mut clear = QueryBuilder::<MySql>::new(
                "UPDATE product_embeddings SET next_attempt_at=NULL WHERE model=",
            );
            clear.push_bind(MODEL).push(" AND product_id IN (");
            let mut ids = clear.separated(",");
            for id in &missing {
                ids.push_bind(*id);
            }
            ids.push_unseparated(")");
            clear.build().execute(&mut *connection).await?;

            let existing_points: Vec<_> = points
                .into_iter()
                .filter(|point| point.id.as_ref().is_some_and(|id| existing.contains(id)))
                .collect();
            if !existing_points.is_empty() {
                qdrant_index::update_vectors(qdrant, collection, existing_points).await?;
            }
            Ok(())
        }
    }
}
pub async fn worker(
    pool: MySqlPool,
    qdrant: Qdrant,
    collection: String,
    embedder: Embedder,
    recommendations: bool,
    device: Device,
) {
    if recommendations {
        tokio::spawn(prune_signals(pool.clone()));
    }
    loop {
        match embedder
            .initialize(device)
            .await
            .context("loading Harrier OSS v1 270M")
        {
            Ok(()) => break,
            Err(error) => {
                tracing::warn!(error = %format_args!("{error:#}"), "semantic embeddings unavailable; continuing with lexical search");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    }
    loop {
        let delay = match publish(&pool, &qdrant, &collection, &embedder).await {
            Ok(true) => Duration::from_millis(5),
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

    #[test]
    fn accepts_only_finite_harrier_vectors() {
        assert!(valid_vector(&vec![0.0; DIMENSIONS]));
        assert!(!valid_vector(&vec![0.0; 384]));
        let mut invalid = vec![0.0; DIMENSIONS];
        invalid[DIMENSIONS - 1] = f32::NAN;
        assert!(!valid_vector(&invalid));
    }

    #[tokio::test]
    #[ignore = "requires setup-embeddings.ps1 and a Vulkan device"]
    async fn harrier_returns_normalized_vectors() -> anyhow::Result<()> {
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
            assert_eq!(vector.len(), DIMENSIONS);
            let norm = vector.iter().map(|value| value * value).sum::<f32>();
            assert!((norm - 1.0).abs() < 1e-5);
        }
        Ok(())
    }
}
