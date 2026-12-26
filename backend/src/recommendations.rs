use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    net::SocketAddr,
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::header::CACHE_CONTROL,
    response::{IntoResponse, Response},
    routing::post,
};
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation};
use qdrant_client::qdrant::{
    Condition, Direction, Filter, GetPointsBuilder, OrderByBuilder, PointId, Query,
    QueryBatchPointsBuilder, QueryPointsBuilder, Range, RecommendInput, RecommendStrategy,
    ScrollPointsBuilder, VectorInput, vector_output,
};
use serde::{Deserialize, Serialize};
use sqlx::QueryBuilder;
use time::OffsetDateTime;

use crate::{
    App, Error, HeaderMap, Json, MySql, Result, Router, Transaction, Value, auth::User, embeddings,
    json, ok, setting,
};

const DAY: i64 = 86_400;
const CANDIDATES: usize = 96;
const EXPLORE_PAGE: usize = 20;
const RECENT_PURCHASE_DAYS: i32 = 30;
const EXPLORE_TIER: usize = CANDIDATES / 2;
const EXPLORE_CATEGORIES: usize = 4;
const EXPLORE_ANCHORS: usize = 12;

#[derive(Clone)]
pub struct Recommendations {
    enabled: bool,
}

impl Recommendations {
    pub fn new() -> Self {
        Self {
            enabled: setting("RECOMMENDATIONS_ENABLED", "false") == "true",
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/recommendations", post(recommendations))
        .route("/recommendations/explore", post(explore))
        .route("/recommendation-events/view", post(view))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum SignalKind {
    View,
    Cart,
    #[serde(skip_deserializing)]
    Checkout,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Signal {
    product_id: i64,
    kind: SignalKind,
    at: i64,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Relevance,
    Newest,
    PriceAsc,
    PriceDesc,
    #[serde(skip_deserializing)]
    Explore,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Filters {
    product_id: Option<i64>,
    category_id: Option<i64>,
    shop_id: Option<i64>,
    min_price: Option<i64>,
    max_price: Option<i64>,
    #[serde(default)]
    sort: Sort,
}

impl Filters {
    fn allows_catalog_fallback(&self) -> bool {
        self.product_id.is_none() || self.category_id.is_some()
    }
}

#[derive(Deserialize)]
struct Request {
    #[serde(flatten)]
    filters: Filters,
    #[serde(default)]
    signals: Vec<Signal>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct View {
    product_id: i64,
}

async fn view(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<View>,
) -> Result {
    if !app.recommendations.enabled() {
        return Ok(ok());
    }
    if input.product_id <= 0 {
        return Err(Error::bad("Invalid product"));
    }
    if let Some(user) = User::optional(&headers, &app)
        .await?
        .filter(|user| !user.is_guest())
    {
        sqlx::query(
            "INSERT INTO recommendation_signals(user_id,product_id,kind,signal_day,seen_at)
             SELECT ?,p.id,'view',UTC_DATE(),UTC_TIMESTAMP()
             FROM products p JOIN shops s ON s.id=p.shop_id
             WHERE p.id=? AND p.status='active' AND NOT s.suspended
             ON DUPLICATE KEY UPDATE seen_at=GREATEST(seen_at,VALUES(seen_at))",
        )
        .bind(user.id)
        .bind(input.product_id)
        .execute(&app.db)
        .await?;
    } else {
        crate::auth::rate_limit(&app.db, "guest-view", peer.ip(), 60).await?;
        sqlx::query(
            "INSERT INTO recommendation_guest_views(view_hour,product_id)
             SELECT DATE_FORMAT(UTC_TIMESTAMP(),'%Y-%m-%d %H:00:00'),p.id
             FROM products p JOIN shops s ON s.id=p.shop_id
             WHERE p.id=? AND p.status='active' AND NOT s.suspended
             ON DUPLICATE KEY UPDATE views=views+1",
        )
        .bind(input.product_id)
        .execute(&app.db)
        .await?;
    }
    Ok(ok())
}

pub async fn record_cart(
    tx: &mut Transaction<'_, MySql>,
    user_id: i64,
    product_id: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO recommendation_signals(user_id,product_id,kind,signal_day,seen_at)
         VALUES (?,?,'cart',UTC_DATE(),UTC_TIMESTAMP()) ON DUPLICATE KEY UPDATE seen_at=seen_at",
    )
    .bind(user_id)
    .bind(product_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn recommendations(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Request>,
) -> Result<Response> {
    if !app.recommendations.enabled() {
        return Ok(reply(false, Vec::new()));
    }
    let limit = input.limit.unwrap_or(8);
    if !(1..=24).contains(&limit)
        || input.signals.len() > 100
        || [
            input.filters.product_id,
            input.filters.category_id,
            input.filters.shop_id,
        ]
        .into_iter()
        .flatten()
        .any(|id| id <= 0)
        || [input.filters.min_price, input.filters.max_price]
            .into_iter()
            .flatten()
            .any(|price| price < 0)
        || matches!((input.filters.min_price, input.filters.max_price), (Some(a), Some(b)) if a > b)
    {
        return Err(Error::bad("Invalid recommendation filters"));
    }
    let user = User::optional(&headers, &app).await?;
    let mut filters = input.filters;
    if let Some(id) = filters.product_id {
        let category_id: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT p.category_id FROM products p JOIN shops s ON s.id=p.shop_id
             WHERE p.id=? AND p.status='active' AND NOT s.suspended",
        )
        .bind(id)
        .fetch_optional(&app.db)
        .await?;
        let Some(category_id) = category_id else {
            return Ok(reply(true, Vec::new()));
        };
        if let Some(category_id) = category_id {
            if filters.category_id.is_some_and(|id| id != category_id) {
                return Ok(reply(true, Vec::new()));
            }
            filters.category_id = Some(category_id);
        }
    }
    let excluded = recent_purchases(&app, user.as_ref()).await?;
    let ranking = candidate_ids(&app, user.as_ref(), &filters, input.signals, &excluded).await;
    let mut items = ranked_cards(&app.db, &filters, &ranking, limit).await?;
    if items.len() < limit && filters.allows_catalog_fallback() {
        let mut seen: Vec<_> = items
            .iter()
            .filter_map(|card| card["id"].as_i64())
            .collect();
        seen.extend_from_slice(&excluded);
        items.extend(live_cards(&app.db, &filters, None, &seen, limit - items.len()).await?);
    }
    if matches!(filters.sort, Sort::PriceAsc | Sort::PriceDesc) {
        items.sort_by(|a, b| {
            let price = a["lowest_price"].as_i64().cmp(&b["lowest_price"].as_i64());
            let price = if matches!(filters.sort, Sort::PriceDesc) {
                price.reverse()
            } else {
                price
            };
            price.then_with(|| b["id"].as_i64().cmp(&a["id"].as_i64()))
        });
    } else if matches!(filters.sort, Sort::Newest) {
        items.sort_by_key(|item| Reverse(item["id"].as_i64()));
    }
    items.truncate(limit);
    Ok(reply(true, items))
}

async fn candidate_ids(
    app: &App,
    user: Option<&User>,
    filters: &Filters,
    mut signals: Vec<Signal>,
    excluded: &[i64],
) -> Vec<i64> {
    let limit = if matches!(filters.sort, Sort::Explore) {
        EXPLORE_TIER
    } else {
        CANDIDATES
    };
    let ordered = filters.allows_catalog_fallback()
        && matches!(
            filters.sort,
            Sort::Newest | Sort::PriceAsc | Sort::PriceDesc
        );
    let mut profile = if ordered || filters.product_id.is_some() {
        Vec::new()
    } else {
        if user.is_some_and(|user| !user.is_guest()) {
            signals.clear();
        } else {
            normalize_guest_signals(&mut signals, OffsetDateTime::now_utc().unix_timestamp());
        }
        match tokio::time::timeout(Duration::from_secs(2), fetch_profile(app, user, signals)).await
        {
            Ok(Ok(profile)) => profile,
            _ => Vec::new(),
        }
    };
    profile.sort_unstable_by_key(|signal| Reverse((signal.at, signal.kind, signal.product_id)));
    let ranked = async {
        if ordered {
            return ordered_candidates(app, filters, excluded, limit).await;
        }
        let (positive, negative) = match filters.product_id {
            Some(id) => (vec![VectorInput::new_id(point_id(id))], Vec::new()),
            None => examples(app, &profile, excluded).await?,
        };
        if positive.is_empty() {
            return Ok(Vec::new());
        }
        let request = QueryPointsBuilder::new(&app.search.products)
            .query(Query::new_recommend(RecommendInput {
                strategy: Some(RecommendStrategy::BestScore as i32),
                positive,
                negative,
            }))
            .using(embeddings::MODEL)
            .params(crate::search::qdrant_index::rescore_params())
            .filter(product_filter(filters, excluded))
            .limit(limit as u64);
        qdrant_ids(app, request).await
    };
    let personalized = if matches!(filters.sort, Sort::Explore) {
        explore_candidates(app, filters, &profile, excluded).await
    } else {
        None
    };
    let mut ids = if let Some(ids) = personalized {
        ids
    } else {
        match tokio::time::timeout(Duration::from_secs(2), ranked).await {
            Ok(Ok(ids)) => ids,
            Ok(Err(error)) => {
                tracing::debug!(%error, "Qdrant recommendations unavailable");
                Vec::new()
            }
            Err(_) => {
                tracing::debug!("Qdrant recommendations timed out");
                Vec::new()
            }
        }
    };
    if filters.product_id.is_none()
        && ids.len() < CANDIDATES
        && matches!(filters.sort, Sort::Relevance | Sort::Explore)
    {
        let explore = matches!(filters.sort, Sort::Explore);
        let leaderboard = fallback_leaderboard(app, explore).await.unwrap_or_default();
        for id in leaderboard {
            if !excluded.contains(&id) && !ids.contains(&id) {
                ids.push(id);
            }
            if ids.len() >= CANDIDATES {
                break;
            }
        }
    }
    ids
}

struct CategoryInterest {
    category_id: i64,
    weight: u32,
    anchors: Vec<i64>,
    candidates: VecDeque<i64>,
}

fn category_interests(
    profile: &[Signal],
    categories: &HashMap<i64, i64>,
    now: i64,
) -> Vec<CategoryInterest> {
    let mut products = HashMap::new();
    for signal in profile {
        let intent = match signal.kind {
            SignalKind::View => 1,
            SignalKind::Cart => 3,
            SignalKind::Checkout => 5,
        };
        let recency = match (now - signal.at).max(0) / DAY {
            0..=6 => 4,
            7..=29 => 2,
            _ => 1,
        };
        let score = (intent * recency, signal.at);
        // A product contributes its strongest signal even if it was viewed repeatedly.
        let best = products.entry(signal.product_id).or_insert(score);
        *best = (*best).max(score);
    }
    let mut products: Vec<_> = products.into_iter().collect();
    products.sort_unstable_by_key(|&(id, score)| (Reverse(score), id));

    let mut interests = HashMap::new();
    for (id, (weight, _)) in products {
        let Some(&category_id) = categories.get(&id) else {
            continue;
        };
        let interest = interests.entry(category_id).or_insert(CategoryInterest {
            category_id,
            weight: 0,
            anchors: Vec::new(),
            candidates: VecDeque::new(),
        });
        interest.weight += weight;
        // Keep extra IDs available in case the most relevant products lack embeddings.
        if interest.anchors.len() < 2 * EXPLORE_ANCHORS {
            interest.anchors.push(id);
        }
    }
    let mut interests: Vec<_> = interests.into_values().collect();
    interests.sort_unstable_by_key(|interest| (Reverse(interest.weight), interest.category_id));
    interests.truncate(EXPLORE_CATEGORIES);
    interests
}

fn blend_explore(interests: &mut [CategoryInterest], limit: usize) -> Vec<i64> {
    let mut served = vec![0; interests.len()];
    let mut ids = Vec::with_capacity(limit);
    while ids.len() < limit {
        let Some((index, interest)) = interests
            .iter_mut()
            .enumerate()
            .filter(|(_, interest)| !interest.candidates.is_empty())
            .max_by(|(a, left), (b, right)| {
                (left.weight * (served[*b] + 1))
                    .cmp(&(right.weight * (served[*a] + 1)))
                    .then_with(|| b.cmp(a))
            })
        else {
            break;
        };
        if let Some(id) = interest.candidates.pop_front()
            && !ids.contains(&id)
        {
            served[index] += 1;
            ids.push(id);
        }
    }
    ids
}

async fn explore_candidates(
    app: &App,
    filters: &Filters,
    profile: &[Signal],
    excluded: &[i64],
) -> Option<Vec<i64>> {
    if profile.is_empty() {
        return None;
    }
    let product_ids: HashSet<_> = profile.iter().map(|signal| signal.product_id).collect();
    let lookup = sqlx::query_as::<_, (i64, i64)>(
        "SELECT p.id,p.category_id FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) recent
         JOIN products p ON p.id=recent.id JOIN shops s ON s.id=p.shop_id
         WHERE p.status='active' AND NOT s.suspended AND p.category_id IS NOT NULL",
    )
    .bind(json!(product_ids).to_string())
    .fetch_all(&app.db);
    let categories = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .ok()?
        .ok()?
        .into_iter()
        .collect();
    let mut interests = category_interests(
        profile,
        &categories,
        OffsetDateTime::now_utc().unix_timestamp(),
    );
    if interests.is_empty() {
        return None;
    }

    match tokio::time::timeout(
        Duration::from_secs(2),
        rank_explore_categories(app, filters, excluded, &mut interests),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "Qdrant Explore recommendations unavailable"),
        Err(_) => tracing::debug!("Qdrant Explore recommendations timed out"),
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    for interest in &mut interests {
        let remaining = EXPLORE_TIER - interest.candidates.len();
        if remaining == 0 {
            continue;
        }
        let category_filter = Filters {
            category_id: Some(interest.category_id),
            ..filters.clone()
        };
        let seen: Vec<_> = excluded
            .iter()
            .chain(&interest.candidates)
            .copied()
            .collect();
        let fallback = live_cards(&app.db, &category_filter, None, &seen, remaining);
        if let Ok(Ok(cards)) = tokio::time::timeout_at(deadline, fallback).await {
            interest
                .candidates
                .extend(cards.iter().filter_map(|card| card["id"].as_i64()));
        }
    }
    Some(blend_explore(&mut interests, EXPLORE_TIER))
}

async fn rank_explore_categories(
    app: &App,
    filters: &Filters,
    excluded: &[i64],
    interests: &mut [CategoryInterest],
) -> anyhow::Result<()> {
    let collection = &app.search.products;
    let anchors: Vec<_> = interests
        .iter()
        .flat_map(|interest| interest.anchors.iter().copied())
        .map(point_id)
        .collect();
    let available: HashSet<_> = app
        .search
        .qdrant
        .scroll(
            ScrollPointsBuilder::new(collection)
                .filter(Filter::must([
                    Condition::has_id(anchors.iter().cloned()),
                    Condition::has_vector(embeddings::MODEL),
                ]))
                .limit(anchors.len() as u32)
                .with_payload(false)
                .with_vectors(false),
        )
        .await?
        .result
        .into_iter()
        .filter_map(|point| crate::search::qdrant_index::numeric_id(point.id))
        .collect();

    let mut requests = Vec::new();
    let mut targets = Vec::new();
    for interest in interests {
        let positive: Vec<_> = interest
            .anchors
            .iter()
            .filter(|id| available.contains(id))
            .take(EXPLORE_ANCHORS)
            .map(|&id| VectorInput::new_id(point_id(id)))
            .collect();
        if positive.is_empty() {
            continue;
        }
        let category_filter = Filters {
            category_id: Some(interest.category_id),
            ..filters.clone()
        };
        requests.push(
            QueryPointsBuilder::new(collection)
                .query(Query::new_recommend(RecommendInput {
                    strategy: Some(RecommendStrategy::AverageVector as i32),
                    positive,
                    negative: Vec::new(),
                }))
                .using(embeddings::MODEL)
                .params(crate::search::qdrant_index::rescore_params())
                .filter(product_filter(&category_filter, excluded))
                .limit(EXPLORE_TIER as u64)
                .build(),
        );
        targets.push(&mut interest.candidates);
    }
    if !requests.is_empty() {
        let hits = app
            .search
            .qdrant
            .query_batch(QueryBatchPointsBuilder::new(collection, requests))
            .await?;
        for (target, result) in targets.into_iter().zip(hits.result) {
            target.extend(
                result
                    .result
                    .into_iter()
                    .filter_map(|hit| crate::search::qdrant_index::numeric_id(hit.id)),
            );
        }
    }
    Ok(())
}

pub(super) async fn recent_purchases(app: &App, user: Option<&User>) -> Result<Vec<i64>> {
    let Some(user) = user else {
        return Ok(Vec::new());
    };
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT l.product_id FROM checkouts c JOIN orders o ON o.checkout_id=c.id
         JOIN order_lines l ON l.order_id=o.id
         WHERE c.user_id=? AND c.created_at>=UTC_TIMESTAMP()-INTERVAL ? DAY
           AND c.payment<>'cancelled' AND o.status NOT IN ('rejected','cancelled')
         ORDER BY l.product_id",
    )
    .bind(user.id)
    .bind(RECENT_PURCHASE_DAYS)
    .fetch_all(&app.db)
    .await?)
}

fn product_filter(filters: &Filters, excluded: &[i64]) -> Filter {
    let mut must = vec![Condition::range(
        "stock_price",
        Range {
            gte: Some(filters.min_price.unwrap_or(0) as f64),
            lte: filters.max_price.map(|price| price as f64),
            ..Default::default()
        },
    )];
    for (field, id) in [
        ("category_id", filters.category_id),
        ("shop_id", filters.shop_id),
    ] {
        if let Some(id) = id {
            must.push(Condition::matches(field, id));
        }
    }
    let denied: Vec<_> = excluded
        .iter()
        .copied()
        .chain(filters.product_id)
        .map(point_id)
        .collect();
    let must_not = if denied.is_empty() {
        Vec::new()
    } else {
        vec![Condition::has_id(denied)]
    };
    Filter {
        must,
        must_not,
        ..Default::default()
    }
}

fn point_id(id: i64) -> PointId {
    (id as u64).into()
}

async fn qdrant_ids(app: &App, request: QueryPointsBuilder) -> anyhow::Result<Vec<i64>> {
    let hits = app.search.qdrant.query(request).await?.result;
    Ok(hits
        .into_iter()
        .filter_map(|hit| crate::search::qdrant_index::numeric_id(hit.id))
        .collect())
}

async fn ordered_candidates(
    app: &App,
    filters: &Filters,
    excluded: &[i64],
    limit: usize,
) -> anyhow::Result<Vec<i64>> {
    let order = match filters.sort {
        Sort::PriceAsc => OrderByBuilder::new("stock_price").direction(Direction::Asc as i32),
        Sort::PriceDesc => OrderByBuilder::new("stock_price").direction(Direction::Desc as i32),
        _ => OrderByBuilder::new("id").direction(Direction::Desc as i32),
    };
    qdrant_ids(
        app,
        QueryPointsBuilder::new(&app.search.products)
            .query(Query::new_order_by(order))
            .filter(product_filter(filters, excluded))
            .limit(limit as u64),
    )
    .await
}

async fn examples(
    app: &App,
    profile: &[Signal],
    excluded: &[i64],
) -> anyhow::Result<(Vec<VectorInput>, Vec<VectorInput>)> {
    let mut recent = Vec::new();
    for signal in profile {
        if signal.kind == SignalKind::Checkout
            && excluded.contains(&signal.product_id)
            && !recent.contains(&signal.product_id)
        {
            recent.push(signal.product_id);
            if recent.len() == 8 {
                break;
            }
        }
    }
    let mut anchors = Vec::new();
    for id in recent.iter().take(5) {
        match co_purchases(app, *id).await {
            Ok(ids) => {
                for id in ids {
                    if !excluded.contains(&id) && !anchors.contains(&id) {
                        anchors.push(id);
                    }
                }
            }
            Err(error) => tracing::debug!(%error, "co-purchase history unavailable"),
        }
    }
    for signal in profile {
        if !excluded.contains(&signal.product_id) && !anchors.contains(&signal.product_id) {
            anchors.push(signal.product_id);
        }
        if anchors.len() >= 24 {
            break;
        }
    }
    anchors.truncate(24);
    if anchors.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let ids = anchors
        .iter()
        .chain(&recent)
        .copied()
        .map(point_id)
        .collect::<Vec<_>>();
    let points = app
        .search
        .qdrant
        .get_points(GetPointsBuilder::new(&app.search.products, ids).with_vectors(true))
        .await?
        .result;
    let mut vectors: HashMap<_, _> = points
        .into_iter()
        .filter_map(|point| {
            let id = crate::search::qdrant_index::numeric_id(point.id)?;
            match point.vectors?.get_vector_by_name(embeddings::MODEL)? {
                vector_output::Vector::Dense(vector) if embeddings::valid_vector(&vector.data) => {
                    Some((id, VectorInput::new_dense(vector.data)))
                }
                _ => None,
            }
        })
        .collect();
    let positive = anchors
        .into_iter()
        .filter_map(|id| vectors.remove(&id))
        .take(12)
        .collect();
    let negative = recent
        .into_iter()
        .filter_map(|id| vectors.remove(&id))
        .collect();
    Ok((positive, negative))
}

async fn co_purchases(app: &App, product: i64) -> anyhow::Result<Vec<i64>> {
    let key = format!("co-purchases:{product}");
    if let Some(cached) = app.search.cached(&key).await {
        return Ok(cached);
    }
    let ids = sqlx::query_scalar(
        "WITH recent AS (
            SELECT c.id FROM order_lines a JOIN orders ao ON ao.id=a.order_id
            JOIN checkouts c ON c.id=ao.checkout_id
            WHERE a.product_id=? AND c.payment='paid'
              AND c.created_at>=UTC_TIMESTAMP()-INTERVAL 90 DAY
              AND ao.status NOT IN ('rejected','cancelled')
            GROUP BY c.id,c.created_at ORDER BY c.created_at DESC,c.id DESC LIMIT 200
         )
         SELECT l.product_id FROM recent r JOIN orders o ON o.checkout_id=r.id
         JOIN order_lines l ON l.order_id=o.id JOIN products p ON p.id=l.product_id
         JOIN shops s ON s.id=p.shop_id
         WHERE l.product_id<>? AND p.status='active' AND NOT s.suspended
           AND o.status NOT IN ('rejected','cancelled')
         GROUP BY l.product_id HAVING COUNT(DISTINCT r.id)>=2
         ORDER BY COUNT(DISTINCT r.id) DESC,l.product_id DESC LIMIT 8",
    )
    .bind(product)
    .bind(product)
    .fetch_all(&app.db)
    .await?;
    app.search.cache(&key, &ids).await;
    Ok(ids)
}

async fn fallback_leaderboard(app: &App, explore: bool) -> anyhow::Result<Vec<i64>> {
    let key = if explore { "trending" } else { "popular" };
    if let Some(cached) = app.search.cached(key).await {
        return Ok(cached);
    }
    let sql = if explore {
        "SELECT product_id FROM (
            SELECT product_id,COUNT(*) AS views FROM recommendation_signals
            WHERE kind='view' AND seen_at>=UTC_TIMESTAMP()-INTERVAL 7 DAY GROUP BY product_id
            UNION ALL
            SELECT product_id,SUM(views) FROM recommendation_guest_views
            WHERE view_hour>=UTC_TIMESTAMP()-INTERVAL 7 DAY GROUP BY product_id
         ) activity GROUP BY product_id ORDER BY SUM(views) DESC,product_id DESC LIMIT ?"
    } else {
        "SELECT l.product_id FROM checkouts c JOIN orders o ON o.checkout_id=c.id
            JOIN order_lines l ON l.order_id=o.id
         WHERE c.payment='paid' AND c.created_at>=UTC_TIMESTAMP()-INTERVAL 30 DAY
           AND o.status NOT IN ('rejected','cancelled')
         GROUP BY l.product_id ORDER BY COUNT(DISTINCT c.id) DESC,l.product_id DESC LIMIT ?"
    };
    let ids = sqlx::query_scalar(sql)
        .bind(if explore { EXPLORE_TIER } else { CANDIDATES } as u32)
        .fetch_all(&app.db)
        .await?;
    app.search.cache(key, &ids).await;
    Ok(ids)
}

#[derive(Deserialize)]
struct ExploreRequest {
    #[serde(default)]
    signals: Vec<Signal>,
    cursor: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct ExploreCursor {
    kind: String,
    viewer: Option<i64>,
    exp: i64,
    pending: Vec<i64>,
    shown: Vec<i64>,
    before: Option<i64>,
}

async fn explore(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<ExploreRequest>,
) -> Result<Response> {
    if !app.recommendations.enabled() {
        return Ok(private_json(
            json!({"enabled": false, "items": [], "cursor": null}),
        ));
    }
    if input.signals.len() > 100
        || input
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.len() > 4_000)
    {
        return Err(Error::bad("Invalid Explore products request"));
    }
    let user = User::optional(&headers, &app).await?;
    let viewer = user.as_ref().map(|user| user.id);
    let excluded = recent_purchases(&app, user.as_ref()).await?;
    let filters = Filters {
        sort: Sort::Explore,
        ..Filters::default()
    };
    let mut cursor = if let Some(token) = input.cursor {
        let data = jsonwebtoken::decode::<ExploreCursor>(
            &token,
            &DecodingKey::from_secret(app.secret.as_bytes()).map_err(Error::internal)?,
            &Validation::default(),
        )
        .map_err(|_| Error::bad("Explore products expired. Reload the list."))?
        .claims;
        if data.kind != "explore" || data.viewer != viewer {
            return Err(Error::bad("Invalid Explore products cursor"));
        }
        data
    } else {
        ExploreCursor {
            kind: "explore".into(),
            viewer,
            exp: OffsetDateTime::now_utc().unix_timestamp() + DAY,
            pending: candidate_ids(&app, user.as_ref(), &filters, input.signals, &excluded).await,
            shown: Vec::new(),
            before: None,
        }
    };
    cursor.pending.retain(|id| !excluded.contains(id));
    let mut items = Vec::new();
    while items.len() < EXPLORE_PAGE && !cursor.pending.is_empty() {
        let take = (EXPLORE_PAGE - items.len()).min(cursor.pending.len());
        let batch: Vec<_> = cursor.pending.drain(..take).collect();
        let cards = ranked_cards(&app.db, &filters, &batch, take).await?;
        cursor
            .shown
            .extend(cards.iter().filter_map(|item| item["id"].as_i64()));
        items.extend(cards);
    }
    let mut more = true;
    if cursor.pending.is_empty() {
        let remaining = EXPLORE_PAGE - items.len();
        let excluded: Vec<_> = cursor.shown.iter().chain(&excluded).copied().collect();
        let mut tail =
            crate::catalog::explore_tail(&app.db, cursor.before, &excluded, (remaining + 1) as u32)
                .await?;
        more = tail.len() > remaining;
        tail.truncate(remaining);
        if let Some(last) = tail.last() {
            cursor.before = last["id"].as_i64();
        }
        items.extend(tail);
    }
    let next = if more {
        Some(
            jsonwebtoken::encode(
                &Header::default(),
                &cursor,
                &EncodingKey::from_secret(app.secret.as_bytes()).map_err(Error::internal)?,
            )
            .map_err(Error::internal)?,
        )
    } else {
        None
    };
    Ok(private_json(
        json!({"enabled": true, "items":items, "cursor":next}),
    ))
}

async fn ranked_cards(
    db: &sqlx::MySqlPool,
    filters: &Filters,
    ids: &[i64],
    limit: usize,
) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    for batch in ids.chunks(24) {
        let mut current = live_cards(db, filters, Some(batch), &[], batch.len()).await?;
        current.sort_by_key(|card| batch.iter().position(|id| card["id"].as_i64() == Some(*id)));
        items.extend(current);
        if items.len() >= limit {
            break;
        }
    }
    Ok(items)
}

fn reply(enabled: bool, items: Vec<Value>) -> Response {
    private_json(json!({"enabled":enabled,"items":items}))
}

fn private_json(value: Value) -> Response {
    ([(CACHE_CONTROL, "private, no-store")], Json(value)).into_response()
}

fn normalize_guest_signals(signals: &mut Vec<Signal>, now: i64) {
    signals
        .retain(|signal| signal.product_id > 0 && (now - 30 * DAY..=now + 60).contains(&signal.at));
    signals.sort_unstable_by_key(|signal| {
        (
            signal.product_id,
            signal.kind,
            signal.at.div_euclid(DAY),
            std::cmp::Reverse(signal.at),
        )
    });
    signals.dedup_by_key(|signal| (signal.product_id, signal.kind, signal.at.div_euclid(DAY)));
}

async fn fetch_profile(
    app: &App,
    user: Option<&User>,
    mut guest: Vec<Signal>,
) -> anyhow::Result<Vec<Signal>> {
    let Some(user) = user else {
        return Ok(guest);
    };
    let days = if user.is_guest() { 30_i32 } else { 90_i32 };
    let orders: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT l.product_id,TIMESTAMPDIFF(SECOND,'1970-01-01 00:00:00',c.created_at)
         FROM checkouts c JOIN orders o ON o.checkout_id=c.id JOIN order_lines l ON l.order_id=o.id
         WHERE c.user_id=? AND c.created_at>=UTC_TIMESTAMP()-INTERVAL ? DAY
           AND c.payment<>'cancelled' AND o.status NOT IN ('rejected','cancelled')
         GROUP BY c.id,c.created_at,l.product_id ORDER BY c.created_at DESC,c.id DESC,l.product_id LIMIT 600",
    )
    .bind(user.id).bind(days).fetch_all(&app.db).await?;
    if !user.is_guest() {
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT product_id,kind,TIMESTAMPDIFF(SECOND,'1970-01-01 00:00:00',seen_at) FROM recommendation_signals
             WHERE user_id=? AND signal_day>=UTC_DATE()-INTERVAL 90 DAY
             ORDER BY signal_day DESC,product_id,kind LIMIT 600",
        )
        .bind(user.id).fetch_all(&app.db).await?;
        guest.extend(rows.into_iter().map(|(product_id, kind, at)| Signal {
            product_id,
            at,
            kind: if kind == "view" {
                SignalKind::View
            } else {
                SignalKind::Cart
            },
        }));
    }
    guest.extend(orders.into_iter().map(|(product_id, at)| Signal {
        product_id,
        at,
        kind: SignalKind::Checkout,
    }));
    Ok(guest)
}

async fn live_cards(
    db: &sqlx::MySqlPool,
    filters: &Filters,
    ids: Option<&[i64]>,
    excluded: &[i64],
    limit: usize,
) -> Result<Vec<Value>> {
    const STOCK_PRICE: &str =
        "(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled AND v.stock>0)";
    let by_price = matches!(filters.sort, Sort::PriceAsc | Sort::PriceDesc);
    let mut query = if by_price {
        QueryBuilder::<MySql>::new(
            "SELECT JSON_OBJECT('id',p.id,'name',p.name,'image',p.image,'shop_id',s.id,'shop',s.name,
             'category',c.name,'lowest_price',MIN(v.price)) FROM products p
             JOIN shops s ON s.id=p.shop_id LEFT JOIN taxonomy c ON c.id=p.category_id
             JOIN variants v ON v.product_id=p.id AND v.enabled AND v.stock>0
             WHERE p.status='active' AND NOT s.suspended",
        )
    } else {
        let index = match (ids, filters.shop_id, filters.category_id) {
            (Some(_), _, _) => "PRIMARY",
            (_, _, Some(_)) => "product_category_status_id",
            (_, Some(_), _) => "product_shop_status_id",
            _ => "status",
        };
        crate::catalog::ordered_cards(index, format!(
            "SELECT JSON_OBJECT('id',p.id,'name',p.name,'image',p.image,'shop_id',s.id,'shop',s.name,
             'category',c.name,'lowest_price',{STOCK_PRICE})"
        ))
    };
    for (value, clause) in [
        (filters.product_id, " AND p.id<>"),
        (filters.category_id, " AND p.category_id="),
        (filters.shop_id, " AND p.shop_id="),
    ] {
        if let Some(value) = value {
            query.push(clause).push_bind(value);
        }
    }
    for (set, clause) in [
        (ids.unwrap_or(&[]), " AND p.id IN ("),
        (excluded, " AND p.id NOT IN ("),
    ] {
        if !set.is_empty() {
            query.push(clause);
            let mut params = query.separated(",");
            for id in set {
                params.push_bind(*id);
            }
            params.push_unseparated(")");
        }
    }
    if by_price {
        query.push(" GROUP BY p.id,p.name,p.image,s.id,s.name,c.name HAVING COUNT(*)>0");
        if let Some(price) = filters.min_price {
            query.push(" AND MIN(v.price)>=").push_bind(price);
        }
        if let Some(price) = filters.max_price {
            query.push(" AND MIN(v.price)<=").push_bind(price);
        }
    } else {
        query
            .push(" AND ")
            .push(STOCK_PRICE)
            .push(" BETWEEN ")
            .push_bind(filters.min_price.unwrap_or(i64::MIN))
            .push(" AND ")
            .push_bind(filters.max_price.unwrap_or(i64::MAX));
    }
    query.push(match filters.sort {
        Sort::PriceAsc => " ORDER BY MIN(v.price) ASC,p.id DESC",
        Sort::PriceDesc => " ORDER BY MIN(v.price) DESC,p.id DESC",
        _ => " ORDER BY p.id DESC",
    });
    query.push(" LIMIT ").push_bind(limit as u32);
    crate::catalog::decode_rows(query.build_query_scalar().fetch_all(db).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_new_view_keeps_the_established_explore_interest() {
        let now = 100 * DAY;
        let mut profile: Vec<_> = (1..=6)
            .map(|product_id| Signal {
                product_id,
                kind: SignalKind::View,
                at: now - DAY,
            })
            .collect();
        // Reloading the same page on several days still contributes one product.
        profile.extend((0..10).map(|day| Signal {
            product_id: 7,
            kind: SignalKind::View,
            at: now - day * DAY,
        }));
        let categories: HashMap<_, _> = (1..=7)
            .map(|product_id| (product_id, if product_id == 7 { 20 } else { 10 }))
            .collect();

        let mut interests = category_interests(&profile, &categories, now);
        assert_eq!(interests[0].anchors.len(), 6);
        assert_eq!(interests[1].anchors, [7]);
        interests[0].candidates.extend(100..130);
        interests[1].candidates.extend(200..230);
        let ids = blend_explore(&mut interests, EXPLORE_PAGE);
        assert_eq!(ids.len(), EXPLORE_PAGE);
        assert_eq!(ids[0], 100);
        assert_eq!(ids.iter().filter(|&&id| id < 200).count(), 18);
    }

    #[test]
    fn recent_checkout_and_cart_outweigh_views() {
        let now = 100 * DAY;
        let profile = [
            Signal {
                product_id: 1,
                kind: SignalKind::Checkout,
                at: now - DAY,
            },
            Signal {
                product_id: 2,
                kind: SignalKind::Cart,
                at: now - DAY,
            },
            Signal {
                product_id: 3,
                kind: SignalKind::View,
                at: now,
            },
            Signal {
                product_id: 4,
                kind: SignalKind::View,
                at: now - 30 * DAY,
            },
        ];
        let interests = category_interests(
            &profile,
            &HashMap::from([(1, 10), (2, 10), (3, 20), (4, 20)]),
            now,
        );
        assert_eq!(interests[0].anchors, [1, 2]);
        assert_eq!(interests[0].weight, 32);
        assert_eq!(interests[1].weight, 5);
    }

    #[test]
    fn guest_history_is_bounded_to_recent_distinct_signals() {
        let now = 100 * DAY + 80;
        let mut signals = vec![
            Signal {
                product_id: 1,
                kind: SignalKind::View,
                at: now - 1,
            },
            Signal {
                product_id: 1,
                kind: SignalKind::View,
                at: now,
            },
            Signal {
                product_id: 1,
                kind: SignalKind::Cart,
                at: now,
            },
            Signal {
                product_id: 1,
                kind: SignalKind::View,
                at: now - 31 * DAY,
            },
            Signal {
                product_id: 2,
                kind: SignalKind::View,
                at: now + 61,
            },
        ];
        normalize_guest_signals(&mut signals, now);
        assert_eq!(signals.len(), 2);
        assert!(
            signals
                .iter()
                .all(|signal| signal.product_id == 1 && signal.at == now)
        );
    }
}
