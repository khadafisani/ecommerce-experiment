use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::Context;
use axum::extract::{Query, State};
use moka::future::Cache;
use qdrant_client::{Qdrant, qdrant::ScrollPointsBuilder};
use serde::Deserialize;
use sqlx::{Connection, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{App, Error, Json, MySql, Result, StatusCode, Value, embeddings, json, setting, text};

mod canonical;
mod extractor;
#[cfg(all(windows, target_arch = "x86_64"))]
mod gliner;
mod keywords;
mod meili;
pub(crate) mod qdrant_index;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const INDEX_CHECK_INTERVAL: Duration = Duration::from_secs(15);
const STARTUP_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const BATCH_SIZE: u32 = 2048;
const CACHE_BYTES: u64 = 8 * 1024 * 1024;

const LISTINGS: IndexDefinition = IndexDefinition {
    kind: "product",
    enqueue: "INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'product',id FROM products WHERE TRUE
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
    select_jobs: "SELECT j.entity_id,j.revision,
        CASE WHEN p.status='active' AND NOT s.suspended THEN JSON_OBJECT(
            'id',p.id,'name',p.name,'shop_id',s.id,'category_id',p.category_id,
            'category',c.name,'brand',b.name,
            'lowest_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled),
            'stock_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled AND v.stock>0)
        ) END AS document,
        e.embedding,e.embedding_zstd
        FROM search_sync_jobs j
        LEFT JOIN products p ON p.id=j.entity_id
        LEFT JOIN shops s ON s.id=p.shop_id
        LEFT JOIN taxonomy c ON c.id=p.category_id
        LEFT JOIN taxonomy b ON b.id=p.brand_id
        LEFT JOIN product_embeddings e ON e.product_id=p.id AND e.model=?
            AND e.fingerprint=SHA2(CONCAT('passage: ',p.name,' | ',COALESCE(b.name,''),' | ',
                COALESCE(c.name,''),' | ',p.description),256)
        WHERE j.entity_type='product' ORDER BY j.updated_at,j.entity_id LIMIT ?",
};

const SHOPS: IndexDefinition = IndexDefinition {
    kind: "shop",
    enqueue: "INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'shop',id FROM shops WHERE TRUE
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
    select_jobs: "SELECT j.entity_id,j.revision,
        CASE WHEN NOT s.suspended THEN JSON_OBJECT('id',s.id,'name',s.name) END AS document,
        NULL AS embedding,NULL AS embedding_zstd
        FROM search_sync_jobs j LEFT JOIN shops s ON s.id=j.entity_id
        WHERE j.entity_type='shop' ORDER BY j.updated_at,j.entity_id LIMIT ?",
};

#[derive(Clone)]
pub struct Search {
    pub(crate) qdrant: Arc<Qdrant>,
    pub(crate) products: String,
    shops: String,
    shop_suggestions: String,
    canonical: String,
    keywords: String,
    meili: meili::Meili,
    cache: Cache<String, Arc<[u8]>>,
    hybrid: bool,
    embedder: embeddings::Embedder,
    query_logging: Arc<tokio::sync::Semaphore>,
}

impl Search {
    pub fn new(hybrid: bool, embedder: embeddings::Embedder) -> anyhow::Result<Self> {
        let namespace = setting("SEARCH_NAMESPACE", "tosca_market");
        anyhow::ensure!(
            (1..=48).contains(&namespace.len())
                && namespace
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'),
            "SEARCH_NAMESPACE must contain 1-48 letters, numbers, underscores or hyphens",
        );
        Ok(Self {
            qdrant: Arc::new(qdrant_index::connect()?),
            products: format!("{namespace}_listings_v2"),
            shops: format!("{namespace}_shops_v1"),
            shop_suggestions: format!("{namespace}_search_shops_v1"),
            canonical: format!("{namespace}_canonical_v2"),
            keywords: format!("{namespace}_search_keywords_v1"),
            meili: meili::Meili::new()?,
            cache: Cache::builder()
                .max_capacity(CACHE_BYTES)
                .time_to_live(Duration::from_secs(60))
                .weigher(|key: &String, value: &Arc<[u8]>| {
                    u32::try_from(key.len().saturating_add(value.len())).unwrap_or(u32::MAX)
                })
                .build(),
            hybrid,
            embedder,
            query_logging: Arc::new(tokio::sync::Semaphore::new(32)),
        })
    }

    fn indexes(&self) -> [(&str, &IndexDefinition); 2] {
        [(&self.products, &LISTINGS), (&self.shops, &SHOPS)]
    }

    pub(crate) async fn cached<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_slice(&self.cache.get(key).await?).ok()
    }

    pub(crate) async fn cache(&self, key: &str, value: &impl serde::Serialize) {
        match serde_json::to_vec(value) {
            Ok(bytes) if bytes.len().saturating_add(key.len()) <= CACHE_BYTES as usize => {
                self.cache.insert(key.to_owned(), bytes.into()).await;
            }
            Ok(_) => {}
            Err(error) => tracing::debug!(%error, %key, "cache serialization failed"),
        }
    }

    pub(crate) async fn invalidate_cache(&self, key: &str) {
        self.cache.invalidate(key).await;
    }
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
    #[serde(default)]
    suggest: bool,
}

pub async fn query(State(app): State<App>, Query(options): Query<SearchQuery>) -> Result {
    let search = &app.search;
    let q = options.q.as_deref().unwrap_or("").trim();
    if q.is_empty() {
        return Ok(Json(json!({"items":[], "shops":[], "keywords":[]})));
    }
    let q = text(q, 150)?;
    if options.suggest {
        return tokio::time::timeout(Duration::from_secs(3), autocomplete(&app, q))
            .await
            .map_err(unavailable)?;
    }

    if let Ok(permit) = Arc::clone(&search.query_logging).try_acquire_owned() {
        let db = app.db.clone();
        let submitted = q.to_owned();
        tokio::spawn(async move {
            let _permit = permit;
            match tokio::time::timeout(
                Duration::from_millis(500),
                keywords::record(&db, &submitted),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::debug!(%error, "could not record submitted search"),
                Err(_) => tracing::debug!("recording submitted search timed out"),
            }
        });
    }
    let shops = async {
        search
            .lexical_ids(&search.shops, "name", q, 12, false)
            .await
            .map_err(unavailable)
    };
    let products = async {
        let mut canonical = Vec::new();
        match canonical::hits(search, &app.db, q).await {
            Ok(hits) => {
                canonical = canonical::offers(&app.db, hits, q)
                    .await
                    .map_err(unavailable)?;
            }
            Err(error) => {
                tracing::debug!(%error, "canonical search unavailable; using listing keywords");
            }
        }
        let mut fallback = Vec::new();
        if canonical.is_empty() {
            let filters = canonical::offer_filters(q);
            let ids = search
                .lexical_ids(
                    &search.products,
                    qdrant_index::TEXT,
                    &filters.terms,
                    24,
                    filters.constrained(),
                )
                .await
                .map_err(unavailable)?;
            if filters.constrained() {
                canonical = canonical::listing_offers(&app.db, &ids, q)
                    .await
                    .map_err(unavailable)?;
            } else {
                fallback = ids;
            }
        }
        Ok((canonical, fallback))
    };
    let ((canonical, fallback), shops) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::try_join!(products, shops)
    })
    .await
    .map_err(unavailable)??;
    let Json(mut response) = visible_hits(&app.db, &fallback, &shops).await?;
    if !canonical.is_empty() {
        response["items"] = json!(canonical);
    }
    response["keywords"] = json!([]);
    Ok(Json(response))
}

async fn autocomplete(app: &App, query: &str) -> Result {
    let search = &app.search;
    let normalized = keywords::normalize(query);
    let (mut suggestions, shops) = tokio::try_join!(
        keywords::suggest(search, &normalized),
        shop_suggestion_ids(search, &normalized),
    )
    .map_err(unavailable)?;
    if suggestions.is_empty() {
        suggestions.push(keywords::Hit {
            phrase: query.to_owned(),
        });
    }
    let Json(mut response) = visible_hits(&app.db, &[], &shops).await?;
    response["keywords"] = json!(suggestions);
    Ok(Json(response))
}

async fn shop_suggestion_ids(search: &Search, query: &str) -> anyhow::Result<Vec<i64>> {
    #[derive(Deserialize)]
    struct Shop {
        id: i64,
        name: String,
    }

    if query.is_empty() {
        return Ok(Vec::new());
    }
    let hits: Vec<Shop> = search
        .meili
        .search(&search.shop_suggestions, meili::text_query(query, 24, true))
        .await?;
    let mut matches: Vec<_> = hits
        .into_iter()
        .filter_map(|hit| {
            let name = keywords::normalize(&hit.name);
            keywords::numeric_prefix_matches(query, &name)
                .then_some((hit.id, name.starts_with(query)))
        })
        .collect();
    matches.sort_by_key(|(_, prefix)| !prefix);
    Ok(matches.into_iter().map(|(id, _)| id).take(8).collect())
}

pub(super) async fn visible_hits(db: &MySqlPool, products: &[i64], shops: &[i64]) -> Result {
    let mut product_rows = HashMap::new();
    let mut shop_rows = HashMap::new();
    if !products.is_empty() || !shops.is_empty() {
        type VisibleHit = (bool, i64, String, Option<i64>, Option<String>);
        // Search indexing is asynchronous. Use the source of truth for visibility and prices.
        let rows: Vec<VisibleHit> = sqlx::query_as(
            "SELECT TRUE,p.id,p.name,(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled),s.name
             FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) hits
             JOIN products p ON p.id=hits.id JOIN shops s ON s.id=p.shop_id
             WHERE p.status='active' AND NOT s.suspended
             UNION ALL
             SELECT FALSE,s.id,s.name,NULL,NULL
             FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) hits
             JOIN shops s ON s.id=hits.id WHERE NOT s.suspended",
        )
        .bind(json!(products).to_string())
        .bind(json!(shops).to_string())
        .fetch_all(db)
        .await?;
        for (product, id, name, price, shop) in rows {
            if product {
                product_rows.insert(
                    id,
                    json!({"id":id,"name":name,"lowest_price":price,"shop":shop}),
                );
            } else {
                shop_rows.insert(id, json!({"id":id,"name":name}));
            }
        }
    }
    let items: Vec<_> = products
        .iter()
        .filter_map(|id| product_rows.remove(id))
        .take(6)
        .collect();
    let shops: Vec<_> = shops
        .iter()
        .filter_map(|id| shop_rows.remove(id))
        .take(4)
        .collect();
    Ok(Json(json!({"items":items,"shops":shops})))
}

impl Search {
    async fn lexical_ids(
        &self,
        collection: &str,
        field: &str,
        query: &str,
        limit: usize,
        all_terms: bool,
    ) -> anyhow::Result<Vec<i64>> {
        let normalized = keywords::normalize(query);
        if normalized.is_empty() && collection == self.products {
            let points = self
                .qdrant
                .scroll(
                    ScrollPointsBuilder::new(collection)
                        .limit(limit as u32)
                        .with_payload(false),
                )
                .await?
                .result;
            return Ok(points
                .into_iter()
                .filter_map(|point| qdrant_index::numeric_id(point.id))
                .collect());
        }
        let hits = qdrant_index::lexical(
            &self.qdrant,
            collection,
            field,
            &normalized,
            limit,
            all_terms,
            false,
        )
        .await?;
        Ok(hits
            .into_iter()
            .filter_map(|hit| qdrant_index::numeric_id(hit.id))
            .collect())
    }

    /// Returns storefront name matches with one extra hit to detect a full page.
    pub(crate) async fn admin_product_ids(&self, query: &str, limit: usize) -> Option<Vec<i64>> {
        let request = async {
            let correction = keywords::correction(self, query).await;
            let term = correction.as_deref().unwrap_or(query);
            let ids = self
                .lexical_ids(&self.products, "name", term, limit + 1, true)
                .await?;
            if ids.is_empty()
                && correction.is_none()
                && let Some(corrected) = keywords::spelling_hint(self, query, query).await
            {
                return self
                    .lexical_ids(&self.products, "name", &corrected, limit + 1, true)
                    .await;
            }
            Ok(ids)
        };
        tokio::time::timeout(Duration::from_millis(500), request)
            .await
            .ok()?
            .ok()
    }
}

fn unavailable(error: impl std::fmt::Display) -> Error {
    tracing::debug!(%error, "marketplace search unavailable");
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Search is temporarily unavailable".into(),
    )
}

struct IndexDefinition {
    kind: &'static str,
    enqueue: &'static str,
    select_jobs: &'static str,
}

#[derive(sqlx::FromRow)]
struct Job {
    entity_id: i64,
    revision: u64,
    document: Option<String>,
    embedding: Option<sqlx::types::Json<Vec<f32>>>,
    embedding_zstd: Option<Vec<u8>>,
}

impl Job {
    fn embedding(
        &self,
        decoder: &mut zstd::bulk::Decompressor<'_>,
    ) -> anyhow::Result<Option<Vec<f32>>> {
        embeddings::storage::restore(
            decoder,
            self.embedding_zstd.as_deref(),
            self.embedding.as_ref(),
        )
        .with_context(|| format!("restoring the embedding for listing {}", self.entity_id))
    }
}

async fn try_lock(conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    let locked: Option<i32> =
        sqlx::query_scalar("SELECT GET_LOCK(CONCAT('tosca-search-', MD5(DATABASE())), 0)")
            .fetch_one(conn)
            .await?;
    Ok(locked == Some(1))
}

async fn ensure_indexes(search: &Search, conn: &mut MySqlConnection) -> anyhow::Result<()> {
    for (collection, definition) in search.indexes() {
        let qdrant_ready = search.qdrant.collection_exists(collection).await?;
        let product = definition.kind == "product";
        let shop_settings = shop_suggestion_settings();
        let needs_shop_settings = !product
            && search
                .meili
                .needs_settings(&search.shop_suggestions, &shop_settings)
                .await?;
        // A previous writer may have removed listing text during the Meilisearch cutover.
        let needs_backfill = !qdrant_ready
            || (product && !qdrant_index::has_listing_text(&search.qdrant, collection).await?);
        if needs_backfill || needs_shop_settings {
            tracing::info!(%collection, "queuing catalog search backfill");
            sqlx::query(definition.enqueue).execute(&mut *conn).await?;
        }
        if needs_shop_settings {
            search
                .meili
                .configure(&search.shop_suggestions, &shop_settings)
                .await?;
        }
        let text_fields: &[&str] = if product {
            &["name", qdrant_index::TEXT]
        } else {
            &["name"]
        };
        let integer_fields: &[&str] = if product {
            &[
                "id",
                "category_id",
                "shop_id",
                "lowest_price",
                "stock_price",
            ]
        } else {
            &["id"]
        };
        qdrant_index::ensure(
            &search.qdrant,
            collection,
            qdrant_ready,
            product,
            text_fields,
            integer_fields,
        )
        .await?;
    }
    Ok(())
}

fn shop_suggestion_settings() -> Value {
    json!({"searchableAttributes":["name"],"typoTolerance":{"disableOnNumbers":true,"minWordSizeForTypos":{"oneTypo":4}}})
}

async fn publish_batch(
    search: &Search,
    conn: &mut MySqlConnection,
    collection: &str,
    definition: &IndexDefinition,
) -> anyhow::Result<usize> {
    let product = definition.kind == "product";
    let query = sqlx::query_as(definition.select_jobs);
    let query = if product {
        query.bind(embeddings::MODEL)
    } else {
        query
    };
    let jobs: Vec<Job> = query.bind(BATCH_SIZE).fetch_all(&mut *conn).await?;
    if jobs.is_empty() {
        return Ok(0);
    }
    let mut points = Vec::new();
    let mut removed = Vec::new();
    let mut active = Vec::new();
    let mut shop_documents = Vec::new();
    let mut removed_shops = Vec::new();
    let mut decoder = zstd::bulk::Decompressor::new()?;
    for job in &jobs {
        let id = u64::try_from(job.entity_id)?;
        if let Some(document) = &job.document {
            let mut document: Value = serde_json::from_str(document)?;
            if product {
                let fields: Vec<_> = ["name", "brand", "category"]
                    .into_iter()
                    .filter_map(|key| document[key].as_str())
                    .map(keywords::normalize)
                    .collect();
                document[qdrant_index::TEXT] = json!(fields.join(" "));
                active.push(job.entity_id);
            } else {
                shop_documents.push(document.clone());
            }
            points.push(qdrant_index::point(
                id.into(),
                document,
                job.embedding(&mut decoder)?,
            )?);
        } else {
            removed.push(id.into());
            if !product {
                removed_shops.push(json!(job.entity_id));
            }
        }
    }
    if product {
        if !active.is_empty() {
            embeddings::enqueue(conn, &active).await?;
        }
        let ids: Vec<_> = jobs.iter().map(|job| job.entity_id).collect();
        sqlx::query(
            "INSERT INTO search_catalog_jobs (product_id)
             SELECT hits.id FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) hits
             JOIN search_catalog_cursor c ON c.id=1 AND (c.backfill_complete OR hits.id<=c.last_product_id)
             ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
        ).bind(json!(ids).to_string()).execute(&mut *conn).await?;
    }
    qdrant_index::publish(&search.qdrant, collection, points, removed).await?;
    if !product {
        search
            .meili
            .publish(&search.shop_suggestions, shop_documents, removed_shops)
            .await?;
    }

    let mut delete = QueryBuilder::<MySql>::new("DELETE FROM search_sync_jobs WHERE entity_type=");
    delete
        .push_bind(definition.kind)
        .push(" AND (entity_id,revision) IN (");
    let mut pairs = delete.separated(",");
    for job in &jobs {
        pairs
            .push("(")
            .push_bind_unseparated(job.entity_id)
            .push_unseparated(",")
            .push_bind_unseparated(job.revision)
            .push_unseparated(")");
    }
    pairs.push_unseparated(")");
    delete.build().persistent(false).execute(&mut *conn).await?;
    Ok(jobs.len())
}

async fn pending(conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM search_sync_jobs)")
            .fetch_one(conn)
            .await?,
    )
}

async fn publish_pending(search: &Search, conn: &mut MySqlConnection) -> anyhow::Result<usize> {
    let mut products = 0;
    for (collection, definition) in search.indexes() {
        let count = publish_batch(search, conn, collection, definition)
            .await
            .with_context(|| format!("syncing {collection}"))?;
        if definition.kind == "product" {
            products = count;
        }
    }
    Ok(products)
}

async fn ready(search: &Search, conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    if pending(conn).await? {
        return Ok(false);
    }
    for (collection, _) in search.indexes() {
        if !search.qdrant.collection_exists(collection).await? {
            return Ok(false);
        }
    }
    Ok(!search
        .meili
        .needs_settings(&search.shop_suggestions, &shop_suggestion_settings())
        .await?)
}

async fn wait_for_access(search: &Search, conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    loop {
        if try_lock(conn).await? {
            return Ok(true);
        }
        if ready(search, conn).await? {
            return Ok(false);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

pub async fn prepare(app: &App) -> anyhow::Result<()> {
    tokio::try_join!(canonical::prepare(&app.db, &app.search), async {
        sync_bulk(&app.db, &app.search)
            .await
            .context("Preparing Qdrant listing and shop projections")
    })?;
    tracing::info!("Meilisearch suggestions and Qdrant projections ready");
    Ok(())
}

async fn session(app: &App) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&app.db.connect_options()).await?;
    if !try_lock(&mut conn).await? {
        return Ok(());
    }
    ensure_indexes(&app.search, &mut conn).await?;
    let mut last_check = tokio::time::Instant::now();
    loop {
        if last_check.elapsed() >= INDEX_CHECK_INTERVAL {
            ensure_indexes(&app.search, &mut conn).await?;
            last_check = tokio::time::Instant::now();
        }
        if pending(&mut conn).await? {
            publish_pending(&app.search, &mut conn).await?;
        } else {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

pub async fn index_worker(app: App) {
    loop {
        if let Err(error) = session(&app).await {
            tracing::warn!(%error, "search sync paused; queued changes will be retried");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub async fn cleanup_worker(app: App) {
    canonical::worker(app.db, app.search).await;
}

pub async fn rebuild(app: &App) -> anyhow::Result<()> {
    for (_, definition) in app.search.indexes() {
        sqlx::query(definition.enqueue).execute(&app.db).await?;
    }
    sync_bulk(&app.db, &app.search).await
}

pub(super) async fn sync_bulk(db: &MySqlPool, search: &Search) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    let acquired = tokio::time::timeout(STARTUP_LOCK_TIMEOUT, wait_for_access(search, &mut conn))
        .await
        .context("Timed out waiting for the search sync worker")??;
    if acquired {
        ensure_indexes(search, &mut conn).await?;
        let mut processed = 0;
        while pending(&mut conn).await? {
            let before = processed;
            processed += publish_pending(search, &mut conn).await?;
            if processed / 50_000 > before / 50_000 {
                tracing::info!(processed, "catalog search updates applied");
            }
        }
    }
    conn.close().await?;
    Ok(())
}
