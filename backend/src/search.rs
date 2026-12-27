use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::Context;
use axum::extract::{Query, State};
use moka::future::Cache;
use qdrant_client::{
    Qdrant,
    qdrant::{GetPointsBuilder, PointId, ScoredPoint, ScrollPointsBuilder},
};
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
const PRODUCT_PAGE_SIZE: usize = 12;
const PRODUCT_RESULT_LIMIT: usize = 300;
const SHOP_SUGGESTION_LIMIT: usize = 4;
const SEARCH_RANK_WINDOW: usize = PRODUCT_RESULT_LIMIT + 100;
const SEARCH_RANK_WINDOW_MAX: usize = 4096;

const LISTINGS: IndexDefinition = IndexDefinition {
    kind: "product",
    enqueue: "INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'product',id FROM products WHERE TRUE
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
    select_jobs: "SELECT j.entity_id,j.revision,
        CASE WHEN p.status='active' AND NOT s.suspended THEN JSON_OBJECT(
            'id',p.id,'name',p.name,'image',p.image,'shop',s.name,
            'shop_id',s.id,'category_id',p.category_id,
            'category',c.name,'brand',b.name,
            'lowest_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled),
            'stock_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled AND v.stock>0)
        ) END AS document
        FROM search_sync_jobs j
        LEFT JOIN products p ON p.id=j.entity_id
        LEFT JOIN shops s ON s.id=p.shop_id
        LEFT JOIN taxonomy c ON c.id=p.category_id
        LEFT JOIN taxonomy b ON b.id=p.brand_id
        WHERE j.entity_type='product' ORDER BY j.updated_at,j.entity_id LIMIT ?",
};

const SHOPS: IndexDefinition = IndexDefinition {
    kind: "shop",
    enqueue: "INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'shop',id FROM shops WHERE TRUE
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6)",
    select_jobs: "SELECT j.entity_id,j.revision,
        CASE WHEN NOT s.suspended THEN JSON_OBJECT('id',s.id,'name',s.name) END AS document
        FROM search_sync_jobs j LEFT JOIN shops s ON s.id=j.entity_id
        WHERE j.entity_type='shop' ORDER BY j.updated_at,j.entity_id LIMIT ?",
};

#[derive(Clone)]
pub struct Search {
    pub(crate) qdrant: Arc<Qdrant>,
    pub(crate) products: String,
    shops: String,
    shop_suggestions: String,
    pub(crate) canonical: String,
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
    cursor: Option<String>,
}

fn parse_search_cursor(raw: Option<&str>) -> Result<usize> {
    let Some(raw) = raw else {
        return Ok(0);
    };
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::bad("Invalid search cursor"));
    }
    let offset: usize = raw
        .parse()
        .map_err(|_| Error::bad("Invalid search cursor"))?;
    if offset > PRODUCT_RESULT_LIMIT {
        return Err(Error::bad("Invalid search cursor"));
    }
    Ok(offset)
}

fn page_cursor(offset: usize, total: usize) -> Option<usize> {
    let next = offset + PRODUCT_PAGE_SIZE;
    (next < total.min(PRODUCT_RESULT_LIMIT)).then_some(next)
}

/// Qdrant does not define an order between equal scores, so offset pagination
/// would drift between requests unless ties are broken deterministically.
fn sort_ranked(points: &mut [ScoredPoint]) {
    points.sort_by(|a, b| {
        b.score.total_cmp(&a.score).then_with(|| {
            let a_id = qdrant_index::numeric_id(a.id.clone()).unwrap_or(i64::MAX);
            let b_id = qdrant_index::numeric_id(b.id.clone()).unwrap_or(i64::MAX);
            a_id.cmp(&b_id)
        })
    });
}

fn ties_resolved(points: &[ScoredPoint]) -> bool {
    let (Some(boundary), Some(last)) = (points.get(PRODUCT_RESULT_LIMIT - 1), points.last()) else {
        return false;
    };
    last.score < boundary.score
}

pub(crate) fn payload_object(
    point_id: Option<PointId>,
    payload: HashMap<String, qdrant_client::qdrant::Value>,
) -> Option<Value> {
    let numeric_id = qdrant_index::numeric_id(point_id);
    let mut payload: serde_json::Map<String, Value> = payload
        .into_iter()
        .map(|(key, value)| (key, Value::from(value)))
        .collect();
    if !payload.contains_key("id") {
        payload.insert("id".to_owned(), json!(numeric_id?));
    }
    Some(Value::Object(payload))
}

fn missing_shop_ids(payloads: &HashMap<i64, Value>) -> Vec<PointId> {
    let mut ids: Vec<u64> = payloads
        .values()
        .filter(|payload| {
            payload
                .get("shop")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        })
        .filter_map(|payload| payload.get("shop_id")?.as_i64())
        .filter_map(|id| u64::try_from(id).ok())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(PointId::from).collect()
}

fn apply_shop_names(payloads: &mut HashMap<i64, Value>, shops: &HashMap<i64, String>) {
    for payload in payloads.values_mut() {
        if payload
            .get("shop")
            .and_then(Value::as_str)
            .is_some_and(|shop| !shop.is_empty())
        {
            continue;
        }
        if let Some(name) = payload
            .get("shop_id")
            .and_then(Value::as_i64)
            .and_then(|id| shops.get(&id))
        {
            payload["shop"] = json!(name);
        }
    }
}

struct ProductPage {
    items: Vec<Value>,
    next: Option<usize>,
}

pub async fn query(State(app): State<App>, Query(options): Query<SearchQuery>) -> Result {
    let search = &app.search;
    let q = options.q.as_deref().unwrap_or("").trim();
    if q.is_empty() {
        return Ok(Json(json!({"items":[], "cursor":null})));
    }
    let q = text(q, 150)?;
    if options.suggest {
        return tokio::time::timeout(Duration::from_secs(3), autocomplete(&app, q))
            .await
            .map_err(unavailable)?;
    }
    let cursor = parse_search_cursor(options.cursor.as_deref())?;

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
    let (page, shop_ids) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), search.product_hits(q, cursor)),
        async {
            if cursor == 0 {
                shop_suggestion_ids(search, &keywords::normalize(q)).await
            } else {
                Ok(Vec::new())
            }
        },
    );
    let page = page.map_err(unavailable)?.map_err(unavailable)?;
    let shop_ids = shop_ids.unwrap_or_else(|error| {
        tracing::debug!(%error, "submitted search shop matches unavailable");
        Vec::new()
    });
    let Json(visible) = visible_hits(&app.db, &[], &shop_ids).await?;
    Ok(Json(
        json!({"items":page.items, "shops":visible["shops"], "cursor":page.next}),
    ))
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
    Ok(matches
        .into_iter()
        .map(|(id, _)| id)
        .take(SHOP_SUGGESTION_LIMIT)
        .collect())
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
        .collect();
    let shops: Vec<_> = shops.iter().filter_map(|id| shop_rows.remove(id)).collect();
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
            0,
            all_terms,
            false,
        )
        .await?;
        Ok(hits
            .into_iter()
            .filter_map(|hit| qdrant_index::numeric_id(hit.id))
            .collect())
    }

    async fn ranked_points(
        &self,
        query: &str,
        vector: Option<Vec<f32>>,
        all_terms: bool,
    ) -> anyhow::Result<Vec<ScoredPoint>> {
        let mut window = SEARCH_RANK_WINDOW;
        loop {
            let mut points = match &vector {
                Some(vector) => {
                    qdrant_index::hybrid(
                        &self.qdrant,
                        &self.products,
                        query,
                        vector.clone(),
                        window,
                        0,
                        false,
                    )
                    .await?
                }
                None => {
                    qdrant_index::lexical(
                        &self.qdrant,
                        &self.products,
                        qdrant_index::TEXT,
                        query,
                        window,
                        0,
                        all_terms,
                        false,
                    )
                    .await?
                }
            };
            let complete = points.len() < window;
            sort_ranked(&mut points);
            if complete || window >= SEARCH_RANK_WINDOW_MAX || ties_resolved(&points) {
                points.truncate(PRODUCT_RESULT_LIMIT);
                return Ok(points);
            }
            window = (window * 2).min(SEARCH_RANK_WINDOW_MAX);
        }
    }

    async fn ranked_product_ids(&self, normalized: &str) -> anyhow::Result<Vec<i64>> {
        let cache_key = format!("search-rank:{normalized}");
        if let Some(ids) = self.cached(&cache_key).await {
            return Ok(ids);
        }
        let mut points = self.ranked_points(normalized, None, true).await?;
        if points.is_empty()
            && self.hybrid
            && let Some(vector) = self.embedder.query(normalized).await
        {
            match tokio::time::timeout(
                Duration::from_millis(750),
                self.ranked_points(normalized, Some(vector), true),
            )
            .await
            {
                Ok(Ok(hits)) if !hits.is_empty() => points = hits,
                Ok(Err(error)) => tracing::debug!(%error, "listing hybrid fell back to keyword"),
                _ => {}
            }
        }
        if points.is_empty() {
            points = self.ranked_points(normalized, None, false).await?;
        }
        let ids: Vec<i64> = points
            .into_iter()
            .filter_map(|point| qdrant_index::numeric_id(point.id))
            .collect();
        self.cache(&cache_key, &ids).await;
        Ok(ids)
    }

    async fn product_hits(&self, query: &str, offset: usize) -> anyhow::Result<ProductPage> {
        if offset >= PRODUCT_RESULT_LIMIT {
            return Ok(ProductPage {
                items: Vec::new(),
                next: None,
            });
        }
        let normalized = keywords::normalize(query);
        if normalized.is_empty() {
            return Ok(ProductPage {
                items: Vec::new(),
                next: None,
            });
        }
        let ids = self.ranked_product_ids(&normalized).await?;
        let next = page_cursor(offset, ids.len());
        let page_ids: Vec<i64> = ids
            .into_iter()
            .skip(offset)
            .take(PRODUCT_PAGE_SIZE)
            .collect();
        let point_ids: Vec<PointId> = page_ids
            .iter()
            .filter_map(|id| u64::try_from(*id).ok().map(PointId::from))
            .collect();
        if point_ids.is_empty() {
            return Ok(ProductPage {
                items: Vec::new(),
                next,
            });
        }
        let points = self
            .qdrant
            .get_points(GetPointsBuilder::new(self.products.clone(), point_ids).with_payload(true))
            .await?
            .result;
        let mut payloads: HashMap<i64, Value> = points
            .into_iter()
            .filter_map(|point| {
                let id = qdrant_index::numeric_id(point.id.clone())?;
                Some((id, payload_object(point.id, point.payload)?))
            })
            .collect();
        let shop_ids = missing_shop_ids(&payloads);
        if !shop_ids.is_empty() {
            let shop_points = self
                .qdrant
                .get_points(GetPointsBuilder::new(self.shops.clone(), shop_ids).with_payload(true))
                .await?
                .result;
            let shop_names: HashMap<i64, String> = shop_points
                .into_iter()
                .filter_map(|point| {
                    let id = qdrant_index::numeric_id(point.id.clone())?;
                    let payload = payload_object(point.id, point.payload)?;
                    Some((id, payload.get("name")?.as_str()?.to_owned()))
                })
                .collect();
            apply_shop_names(&mut payloads, &shop_names);
        }
        let items = page_ids
            .iter()
            .filter_map(|id| payloads.remove(id))
            .collect();
        Ok(ProductPage { items, next })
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
    let jobs: Vec<Job> = sqlx::query_as(definition.select_jobs)
        .bind(BATCH_SIZE)
        .fetch_all(&mut *conn)
        .await?;
    if jobs.is_empty() {
        return Ok(0);
    }
    let mut points = Vec::new();
    let mut removed = Vec::new();
    let mut active = Vec::new();
    let mut shop_documents = Vec::new();
    let mut removed_shops = Vec::new();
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
            points.push(qdrant_index::point(id.into(), document)?);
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
    qdrant_index::publish_payloads(&search.qdrant, collection, points, removed).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scored(id: u64, score: f32) -> ScoredPoint {
        ScoredPoint {
            id: Some(PointId::from(id)),
            score,
            ..Default::default()
        }
    }

    #[test]
    fn parses_product_search_cursors() {
        assert_eq!(parse_search_cursor(None).ok().unwrap(), 0);
        assert_eq!(parse_search_cursor(Some("12")).ok().unwrap(), 12);
        assert_eq!(parse_search_cursor(Some("300")).ok().unwrap(), 300);
        for invalid in ["", "-1", "301", "12:4", "x"] {
            assert!(parse_search_cursor(Some(invalid)).is_err(), "{invalid}");
        }
    }

    #[test]
    fn pages_products_twelve_at_a_time_up_to_three_hundred() {
        assert_eq!(PRODUCT_PAGE_SIZE, 12);
        assert_eq!(PRODUCT_RESULT_LIMIT, 300);
        assert_eq!(page_cursor(0, 13), Some(12));
        assert_eq!(page_cursor(0, 12), None);
        assert_eq!(page_cursor(276, 300), Some(288));
        assert_eq!(page_cursor(288, 300), None);
        assert_eq!(page_cursor(288, 500), None);
    }

    #[test]
    fn ranks_tied_scores_by_product_id() {
        let mut points = vec![scored(30, 2.0), scored(10, 2.0), scored(20, 3.0)];
        sort_ranked(&mut points);
        let ids: Vec<_> = points
            .into_iter()
            .filter_map(|point| qdrant_index::numeric_id(point.id))
            .collect();
        assert_eq!(ids, [20, 10, 30]);
    }

    #[test]
    fn expands_window_until_rank_three_hundred_ties_resolve() {
        let mut resolved: Vec<_> = (0..400)
            .map(|id| scored(id, if id < 300 { 2.0 } else { 1.0 }))
            .collect();
        sort_ranked(&mut resolved);
        assert!(ties_resolved(&resolved));

        let mut unresolved: Vec<_> = (0..400).map(|id| scored(id, 2.0)).collect();
        sort_ranked(&mut unresolved);
        assert!(!ties_resolved(&unresolved));
    }

    #[test]
    fn fills_missing_shop_names_from_the_shop_projection() {
        let mut payloads = HashMap::from([
            (1, json!({"id": 1, "shop_id": 1, "shop": "Existing Shop"})),
            (2, json!({"id": 2, "shop_id": 2})),
            (3, json!({"id": 3, "shop_id": 3, "shop": ""})),
        ]);
        assert_eq!(
            missing_shop_ids(&payloads),
            vec![PointId::from(2u64), PointId::from(3u64)]
        );
        let shops = HashMap::from([
            (2, "Open Food Facts Benchmark".to_owned()),
            (3, "Third Shop".to_owned()),
        ]);
        apply_shop_names(&mut payloads, &shops);
        assert_eq!(payloads[&1]["shop"], "Existing Shop");
        assert_eq!(payloads[&2]["shop"], "Open Food Facts Benchmark");
        assert_eq!(payloads[&3]["shop"], "Third Shop");
    }
}
