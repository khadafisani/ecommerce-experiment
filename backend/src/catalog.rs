use super::*;
use crate::{auth::User, uploads};
use axum::{
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, State},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, time::Duration};
use tokio::sync::Semaphore;

static UPLOADS: Semaphore = Semaphore::const_new(4);
const CARD_SELECT: &str = "SELECT JSON_OBJECT('id',p.id,'name',p.name,'image',p.image,'shop_id',s.id,'shop',s.name,'category',c.name,'lowest_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled))";
const VISIBLE_CATALOG: &str =
    " LEFT JOIN taxonomy c ON c.id=p.category_id WHERE p.status='active' AND NOT s.suspended";
pub fn routes() -> Router<App> {
    Router::new()
        .route("/health", get(health))
        .route("/products", get(products))
        .route("/products/{id}", get(product))
        .route("/search", get(crate::search::query))
        .route("/categories", get(categories))
        .route("/couriers", get(couriers))
        .route(
            "/upload",
            post(upload).layer(DefaultBodyLimit::max(uploads::MAX_FILE_BYTES + 64 * 1024)),
        )
}
async fn health(State(app): State<App>) -> Result {
    let version: String = sqlx::query_scalar("SELECT VERSION()")
        .fetch_one(&app.db)
        .await?;
    Ok(Json(json!({"mariadb":version})))
}
#[derive(Deserialize, Default)]
pub struct Filter {
    pub q: Option<String>,
    pub cursor: Option<i64>,
    pub category: Option<String>,
    pub shop: Option<i64>,
    pub status: Option<String>,
    pub sort: Option<String>,
}
pub async fn rows(db: &MySqlPool, query: &'static str) -> Result<Vec<Value>> {
    let values: Vec<String> = sqlx::query_scalar(query).fetch_all(db).await?;
    decode_rows(values)
}
pub fn decode_rows(values: Vec<String>) -> Result<Vec<Value>> {
    values
        .into_iter()
        .map(|row| serde_json::from_str(&row).map_err(Error::internal))
        .collect()
}
pub fn page(mut items: Vec<Value>) -> Json<Value> {
    let cursor = if items.len() > 20 {
        items.pop();
        items.last().and_then(|item| item["id"].as_i64())
    } else {
        None
    };
    Json(json!({"items":items,"cursor":cursor}))
}
async fn products(State(app): State<App>, Query(f): Query<Filter>) -> Result {
    let oldest = f.sort.as_deref() == Some("oldest");
    let cursor = f.cursor.unwrap_or(if oldest { 0 } else { i64::MAX });
    let category = f.category.as_deref().filter(|name| !name.is_empty());
    let shop = f.shop.filter(|id| *id != 0);
    let index = match (shop, category) {
        (_, Some(_)) => "product_category_status_id",
        (Some(_), _) => "product_shop_status_id",
        _ => "status",
    };
    let mut query = ordered_cards(index, CARD_SELECT);
    if let Some(category) = category {
        query
            .push(" AND p.category_id=(SELECT id FROM taxonomy WHERE kind='category' AND name=")
            .push_bind(category)
            .push(")");
    }
    if let Some(shop) = shop {
        query.push(" AND p.shop_id=").push_bind(shop);
    }
    let (cursor_sql, sort_sql) = if oldest {
        (" AND p.id>", " ORDER BY p.id ASC LIMIT 21")
    } else {
        (" AND p.id<", " ORDER BY p.id DESC LIMIT 21")
    };
    query.push(cursor_sql).push_bind(cursor).push(sort_sql);
    let values = query.build_query_scalar().fetch_all(&app.db).await?;
    Ok(page(decode_rows(values)?))
}

pub(super) fn ordered_cards(
    index: &'static str,
    select: impl Into<String>,
) -> sqlx::QueryBuilder<MySql> {
    let mut query = sqlx::QueryBuilder::new(select);
    query
        .push(" FROM products p FORCE INDEX (")
        .push(index)
        .push(") STRAIGHT_JOIN shops s FORCE INDEX (PRIMARY) ON s.id=p.shop_id")
        .push(VISIBLE_CATALOG);
    query
}

pub async fn explore_tail(
    db: &MySqlPool,
    before: Option<i64>,
    excluded: &[i64],
    limit: u32,
) -> Result<Vec<Value>> {
    // Starting with an ordered product index lets MariaDB stop after filling the page.
    // A shop-first or buffered join materializes and sorts the catalog before LIMIT.
    const IN_STOCK_CARD: &str = "SELECT JSON_OBJECT('id',p.id,'name',p.name,'image',p.image,
        'shop_id',s.id,'shop',s.name,'category',c.name,
        'lowest_price',(SELECT MIN(v.price) FROM variants v WHERE v.product_id=p.id AND v.enabled AND v.stock>0))";
    let mut query = ordered_cards("status", IN_STOCK_CARD);
    query.push(" AND EXISTS (SELECT 1 FROM variants v WHERE v.product_id=p.id AND v.enabled AND v.stock>0)");
    if let Some(before) = before {
        query.push(" AND p.id<").push_bind(before);
    }
    if !excluded.is_empty() {
        query.push(" AND p.id NOT IN (");
        let mut ids = query.separated(",");
        for id in excluded {
            ids.push_bind(*id);
        }
        ids.push_unseparated(")");
    }
    query.push(" ORDER BY p.id DESC LIMIT ").push_bind(limit);
    decode_rows(query.build_query_scalar().fetch_all(db).await?)
}

pub async fn variants(app: &App, id: i64, show_disabled: bool) -> Result<Vec<Value>> {
    decode_rows(sqlx::query_scalar("SELECT JSON_OBJECT('id',id,'name',name,'subvariant',subvariant,'price',price,'stock',stock,'grams',grams,'enabled',enabled) FROM variants WHERE product_id=? AND (? OR enabled) ORDER BY id")
        .bind(id).bind(show_disabled).fetch_all(&app.db).await?)
}
pub async fn reviews(app: &App, id: i64) -> Result<Vec<Value>> {
    decode_rows(sqlx::query_scalar("SELECT JSON_OBJECT('id',r.id,'user',u.name,'rating',r.rating,'body',r.body,'media',JSON_EXTRACT(r.media,'$'),'reply',r.reply,'created_at',r.created_at) FROM reviews r JOIN users u ON u.id=r.user_id WHERE r.product_id=? AND NOT r.deleted ORDER BY r.id DESC LIMIT 100").bind(id).fetch_all(&app.db).await?)
}
async fn product(State(app): State<App>, Path(id): Path<i64>, headers: HeaderMap) -> Result {
    let (raw, shop_id, category_id): (String, i64, Option<i64>) = sqlx::query_as(
        "SELECT JSON_OBJECT('id',p.id,'name',p.name,'description',p.description,'image',p.image,
            'shop',s.name,'shop_id',s.id,'brand',b.name,'category',c.name),s.id,c.id
         FROM products p JOIN shops s ON s.id=p.shop_id
         LEFT JOIN taxonomy b ON b.id=p.brand_id LEFT JOIN taxonomy c ON c.id=p.category_id
         WHERE p.id=? AND p.status='active' AND NOT s.suspended",
    )
    .bind(id)
    .fetch_one(&app.db)
    .await?;
    let mut item: Value = serde_json::from_str(&raw).map_err(Error::internal)?;
    let similar = async {
        let excluded = if app.recommendations.enabled() {
            let viewer = match User::optional(&headers, &app).await {
                Ok(viewer) => viewer,
                Err(_) => return Ok(Vec::new()),
            };
            match crate::recommendations::recent_purchases(&app, viewer.as_ref()).await {
                Ok(ids) => ids,
                Err(error) => {
                    tracing::debug!(status = %error.0, "could not check purchases for related products");
                    return Ok(Vec::new());
                }
            }
        } else {
            Vec::new()
        };
        similar_products(&app.db, id, shop_id, category_id, &excluded).await
    };
    let (variants, reviews, similar) =
        tokio::try_join!(variants(&app, id, false), reviews(&app, id), similar)?;
    item["variants"] = json!(variants);
    item["reviews"] = json!(reviews);
    item["similar"] = json!(similar);
    Ok(Json(item))
}

async fn similar_products(
    db: &MySqlPool,
    id: i64,
    shop_id: i64,
    category_id: Option<i64>,
    excluded: &[i64],
) -> Result<Vec<Value>> {
    // The newest eight rows from either index are sufficient to find the newest
    // eight in their union. Fetch card details only after choosing those IDs.
    let query = format!(
        "WITH excluded AS (SELECT id FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) ids)
         {CARD_SELECT}
         FROM (
            SELECT id FROM (
                (SELECT p.id FROM products p FORCE INDEX (shop_id)
                 WHERE p.shop_id=? AND p.status='active' AND p.id<>?
                   AND (SELECT s.suspended FROM shops s WHERE s.id=p.shop_id)=0
                   AND p.id NOT IN (SELECT id FROM excluded)
                 ORDER BY p.id DESC LIMIT 8)
                UNION DISTINCT
                (SELECT p.id FROM products p FORCE INDEX (product_category_status_id)
                 WHERE p.category_id=? AND p.status='active' AND p.id<>?
                   AND (SELECT s.suspended FROM shops s WHERE s.id=p.shop_id)=0
                   AND p.id NOT IN (SELECT id FROM excluded)
                 ORDER BY p.id DESC LIMIT 8)
            ) candidates ORDER BY id DESC LIMIT 8
         ) related STRAIGHT_JOIN products p FORCE INDEX (PRIMARY) ON p.id=related.id
         JOIN shops s ON s.id=p.shop_id
         {VISIBLE_CATALOG} ORDER BY p.id DESC"
    );
    decode_rows(
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(json!(excluded).to_string())
            .bind(shop_id)
            .bind(id)
            .bind(category_id)
            .bind(id)
            .fetch_all(db)
            .await?,
    )
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TaxonomyKind {
    #[default]
    Category,
    Brand,
}

#[derive(Deserialize)]
struct TaxonomyFilter {
    #[serde(default)]
    kind: TaxonomyKind,
    letter: Option<char>,
    q: Option<String>,
    cursor: Option<String>,
    names: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct TaxonomyItem {
    id: i64,
    name: String,
    kind: String,
}

async fn categories(State(app): State<App>, Query(filter): Query<TaxonomyFilter>) -> Result {
    const PAGE_SIZE: u32 = 30;
    let kind = match filter.kind {
        TaxonomyKind::Category => "category",
        TaxonomyKind::Brand => "brand",
    };
    let mut query = sqlx::QueryBuilder::<MySql>::new(
        "SELECT id,name,kind FROM taxonomy WHERE status='approved' AND kind=",
    );
    query.push_bind(kind);
    if let Some(names) = filter.names.as_deref() {
        let names: Vec<_> = names.lines().take(17).collect();
        if !(1..=16).contains(&names.len()) {
            return Err(Error::bad("Provide between 1 and 16 taxonomy names"));
        }
        query.push(" AND name IN (");
        let mut binds = query.separated(",");
        for name in names {
            binds.push_bind(text(name, 120)?);
        }
        binds.push_unseparated(")");
    }
    if let Some(letter) = filter.letter {
        if !letter.is_ascii_alphabetic() {
            return Err(Error::bad("Choose a letter from A to Z"));
        }
        query
            .push(" AND name LIKE ")
            .push_bind(format!("{}%", letter.to_ascii_uppercase()));
    }
    if let Some(term) = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let term = text(term, 120)?;
        let escaped = term
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        query
            .push(" AND name LIKE ")
            .push_bind(format!("%{escaped}%"))
            .push(" ESCAPE '!'");
    }
    if let Some(cursor) = filter.cursor.as_deref() {
        if cursor.chars().count() > 120 {
            return Err(Error::bad("Invalid taxonomy cursor"));
        }
        // Taxonomy names are unique within each kind under this column's collation.
        query.push(" AND name > ").push_bind(cursor);
    }
    let mut items = query
        .push(" ORDER BY name LIMIT ")
        .push_bind(PAGE_SIZE + 1)
        .build_query_as::<TaxonomyItem>()
        .fetch_all(&app.db)
        .await?;
    let cursor = if items.len() > PAGE_SIZE as usize {
        items.pop();
        items.last().map(|item| item.name.as_str())
    } else {
        None
    };
    Ok(Json(json!({"items":items,"cursor":cursor})))
}
async fn couriers(State(app): State<App>) -> Result {
    Ok(Json(json!(rows(&app.db,"SELECT JSON_OBJECT('id',id,'name',name,'url',url,'logo',logo) FROM couriers ORDER BY id").await?)))
}
#[derive(Deserialize)]
struct UploadOptions {
    #[serde(default)]
    private: bool,
}
async fn read_upload(mut form: Multipart) -> Result<(&'static str, Bytes)> {
    let mut file = form
        .next_field()
        .await
        .map_err(|_| Error::bad("Invalid upload"))?
        .ok_or_else(|| Error::bad("Choose a file"))?;
    let invalid = || Error::bad("Choose an image or an MP4/WebM video up to 10 MB");
    let extension = match file.content_type() {
        Some("video/mp4") => "mp4",
        Some("video/webm") => "webm",
        Some(mime) if mime.starts_with("image/") => "avif",
        _ => return Err(invalid()),
    };
    let mut bytes = Vec::new();
    while let Some(chunk) = file
        .chunk()
        .await
        .map_err(|_| Error::bad("Invalid upload"))?
    {
        if chunk.len() > uploads::MAX_FILE_BYTES - bytes.len() {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty()
        || (extension == "mp4" && bytes.get(4..8) != Some(b"ftyp"))
        || (extension == "webm" && !bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]))
    {
        return Err(invalid());
    }
    Ok((extension, Bytes::from(bytes)))
}

async fn upload(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    user: User,
    Query(options): Query<UploadOptions>,
    form: Multipart,
) -> Result {
    let _permit = UPLOADS.try_acquire().map_err(|_| Error::busy())?;
    crate::auth::rate_limit(&app.db, "upload-ip", peer.ip(), 30).await?;
    crate::auth::rate_limit(&app.db, "upload-user", user.id, 10).await?;
    let (extension, bytes) = tokio::time::timeout(Duration::from_secs(30), read_upload(form))
        .await
        .map_err(|_| Error(StatusCode::REQUEST_TIMEOUT, "Upload timed out".into()))??;
    let id = uuid::Uuid::new_v4();
    let (directory, url, stem) = if options.private {
        (
            uploads::PRIVATE_DIR,
            RETURN_MEDIA_PREFIX,
            format!("{}-{id}", user.id),
        )
    } else {
        (uploads::PUBLIC_DIR, "/uploads/", id.to_string())
    };
    let name = format!("{stem}.{extension}");
    if extension == "avif" {
        uploads::save_image(directory, stem, bytes).await?;
    } else {
        tokio::fs::write(std::path::Path::new(directory).join(&name), bytes)
            .await
            .map_err(Error::internal)?;
    }
    Ok(Json(json!({"url":format!("{url}{name}")})))
}
pub const RETURN_MEDIA_PREFIX: &str = "/api/return-media/";
pub fn return_media_name(name: &str) -> Option<(i64, &'static str)> {
    let (owner, file) = name.split_once('-')?;
    let (id, extension) = file.split_once('.')?;
    uuid::Uuid::parse_str(id).ok()?;
    let mime = match extension {
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    };
    let owner: i64 = owner.parse().ok()?;
    if !name.starts_with(&format!("{owner}-")) {
        return None;
    }
    Some((owner, mime))
}

pub fn media(value: &str, image: bool) -> Result<&str> {
    let path = value
        .strip_prefix("/uploads/")
        .ok_or_else(|| Error::bad("Upload the file first"))?;
    let (id, extension) = path
        .split_once('.')
        .ok_or_else(|| Error::bad("Invalid upload"))?;
    if uuid::Uuid::parse_str(id).is_err()
        || !(extension == "avif" || (!image && matches!(extension, "mp4" | "webm")))
    {
        return Err(Error::bad("Invalid upload"));
    }
    Ok(value)
}
pub async fn seed(app: &App) -> anyhow::Result<()> {
    let mut tx = app.db.begin().await?;
    let result = sqlx::query("INSERT IGNORE INTO users(email,name,password) VALUES ('catalog@tosca.invalid','Tosca Catalog','!')").execute(&mut *tx).await?;
    if result.rows_affected() == 0 {
        return Ok(());
    }
    let owner = result.last_insert_id();
    let mut shops = std::collections::HashMap::new();
    for entry in include_str!("../fixtures/catalog.tsv").lines() {
        let fields: Vec<_> = entry.split('\t').collect();
        if fields.len() != 6 {
            anyhow::bail!("Invalid demo catalog row");
        }
        let [name, shop, category, price, slug, description] = fields[..] else {
            unreachable!()
        };
        let shop_id = if let Some(id) = shops.get(shop) {
            *id
        } else {
            let id = sqlx::query("INSERT INTO shops(name,owner_id) VALUES (?,?)")
                .bind(shop)
                .bind(owner)
                .execute(&mut *tx)
                .await?
                .last_insert_id();
            shops.insert(shop, id);
            id
        };
        sqlx::query(
            "INSERT IGNORE INTO taxonomy(kind,name,status) VALUES ('category',?,'approved')",
        )
        .bind(category)
        .execute(&mut *tx)
        .await?;
        let id = sqlx::query("INSERT INTO products(shop_id,name,description,image,category_id,status,actor_id) VALUES (?,?,?,?,(SELECT id FROM taxonomy WHERE kind='category' AND name=?),'active',?)")
            .bind(shop_id).bind(name).bind(description).bind(format!("/catalog/{slug}.jpg")).bind(category).bind(owner).execute(&mut *tx).await?.last_insert_id();
        sqlx::query("INSERT INTO variants(product_id,name,price,stock,grams,actor_id) VALUES (?,'Standard',?,30,500,?)").bind(id).bind(price.parse::<i64>()?).bind(owner).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
