use std::{collections::HashMap, time::Duration};

use anyhow::Context;
use qdrant_client::qdrant::ScoredPoint;
use sqlx::{Connection, MySql, MySqlConnection, MySqlPool, QueryBuilder};

use super::{
    Search,
    extractor::{Entities, Extractor, Task},
    keywords, qdrant_index,
};
use crate::{Value, embeddings, json};

const BATCH_SIZE: usize = 32;
const CATALOG_EXTRACTION_VERSION: &str = "gliner25-v1";

async fn try_lock(conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    let locked: Option<i32> =
        sqlx::query_scalar("SELECT GET_LOCK(CONCAT('tosca-keywords-', MD5(DATABASE())),0)")
            .fetch_one(conn)
            .await?;
    Ok(locked == Some(1))
}

async fn ensure(conn: &mut MySqlConnection, search: &Search) -> anyhow::Result<()> {
    let exists = search.qdrant.collection_exists(&search.canonical).await?;
    if !exists {
        sqlx::query("UPDATE search_canonical_products SET dirty=TRUE")
            .execute(&mut *conn)
            .await?;
    }
    qdrant_index::ensure(
        &search.qdrant,
        &search.canonical,
        exists,
        true,
        &[qdrant_index::TEXT],
        &[],
    )
    .await?;
    keywords::ensure_index(conn, search).await
}

pub(super) async fn prepare(db: &MySqlPool, search: &Search) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    if try_lock(&mut conn).await? {
        ensure(&mut conn, search).await?;
        let legacy_embedder = keywords::has_legacy_embedder(search).await?;
        loop {
            let keywords = keywords::publish(&mut conn, search, legacy_embedder).await?;
            let products = publish(&mut conn, search).await?;
            if !keywords && !products {
                break;
            }
        }
    }
    conn.close().await?;
    Ok(())
}

pub(super) async fn worker(db: MySqlPool, search: Search) {
    let mut extractor = match Extractor::new() {
        Ok(extractor) => extractor,
        Err(error) => {
            tracing::error!(%error, "could not configure search cleanup");
            return;
        }
    };
    loop {
        if let Err(error) = session(&db, &search, &mut extractor).await {
            tracing::warn!(%error, "canonical search worker paused; queued changes will retry");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn session(db: &MySqlPool, search: &Search, extractor: &mut Extractor) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    if !try_lock(&mut conn).await? {
        return Ok(());
    }
    let mut catalog_cache = HashMap::new();
    let mut last_check = None;
    let mut last_cleanup = None;
    let mut catalog_retry_at = tokio::time::Instant::now();
    let mut keyword_embedder_ready = false;
    let mut legacy_embedder = keywords::has_legacy_embedder(search).await?;
    let mut keyword_offset = 0;
    let mut keyword_retry_at = catalog_retry_at;
    loop {
        let now = tokio::time::Instant::now();
        if last_check.is_none_or(|last| now - last >= Duration::from_secs(30)) {
            ensure(&mut conn, search).await?;
            last_check = Some(tokio::time::Instant::now());
        }
        if last_cleanup.is_none_or(|last| now - last >= Duration::from_secs(30)) {
            if let Err(error) = keywords::clean_queries(&mut conn, extractor, search).await {
                tracing::warn!(error = %format_args!("{error:#}"), "search query cleanup will retry");
            }
            last_cleanup = Some(now);
        }

        let catalog_changed = if now >= catalog_retry_at {
            match process_catalog(&mut conn, extractor, &mut catalog_cache).await {
                Ok(changed) => changed,
                Err(error) => {
                    tracing::warn!(error = %format_args!("{error:#}"), "catalog cleanup will retry");
                    catalog_retry_at = tokio::time::Instant::now() + Duration::from_secs(30);
                    false
                }
            }
        } else {
            false
        };
        let embedded = search.hybrid && embed_pending(&mut conn, search).await?;
        let keywords_embedded =
            keyword_embedder_ready && keywords::embed_pending(&mut conn, search).await?;
        let keywords_changed = keywords::publish(&mut conn, search, legacy_embedder).await?;
        let products_changed = publish(&mut conn, search).await?;
        // Limit Meilisearch preparation to one page per worker pass, so catalog
        // extraction and canonical inference continue while it scans the index.
        let preparing_keywords =
            search.hybrid && !keyword_embedder_ready && now >= keyword_retry_at;
        if preparing_keywords {
            match keywords::prepare_embedder(search, &mut keyword_offset).await {
                Ok(ready) => {
                    keyword_embedder_ready = ready;
                    if ready {
                        legacy_embedder = false;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, keyword_offset, "keyword embedder preparation will retry");
                    keyword_retry_at = tokio::time::Instant::now() + Duration::from_secs(5);
                }
            }
        }
        if !(catalog_changed
            || preparing_keywords
            || embedded
            || keywords_embedded
            || keywords_changed
            || products_changed)
        {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

async fn queue_backfill(conn: &mut MySqlConnection) -> anyhow::Result<bool> {
    let mut tx = conn.begin().await?;
    let (cursor, complete): (i64, bool) = sqlx::query_as(
        "SELECT last_product_id,backfill_complete FROM search_catalog_cursor WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if complete {
        tx.commit().await?;
        return Ok(false);
    }
    let next: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(id) FROM (SELECT id FROM products WHERE id>? ORDER BY id LIMIT 128) batch",
    )
    .bind(cursor)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(next) = next {
        sqlx::query(
            "INSERT IGNORE INTO search_catalog_jobs(product_id)
             SELECT id FROM products WHERE id>? AND id<=?",
        )
        .bind(cursor)
        .bind(next)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE search_catalog_cursor SET last_product_id=?,backfill_complete=? WHERE id=1",
    )
    .bind(next.unwrap_or(cursor))
    .bind(next.is_none())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(next.is_some())
}

struct Listing {
    name: String,
    brand: String,
    category: String,
}

struct Variant {
    id: i64,
    name: String,
    subvariant: String,
}

#[derive(sqlx::FromRow)]
struct QueuedListing {
    product_id: i64,
    revision: u64,
    name: Option<String>,
    brand: String,
    category: String,
    catalog_fingerprint: Option<String>,
}

struct CatalogJob {
    id: i64,
    revision: u64,
    listing: Option<Listing>,
    variants: Vec<Variant>,
    fingerprint: String,
}

struct CatalogText {
    name: String,
    suggestion: Option<String>,
    brand: Option<String>,
}

async fn process_catalog(
    conn: &mut MySqlConnection,
    extractor: &mut Extractor,
    cache: &mut HashMap<String, CatalogText>,
) -> anyhow::Result<bool> {
    let queued: Vec<QueuedListing> = sqlx::query_as(
        "SELECT j.product_id,j.revision,p.name,COALESCE(b.name,'') brand,
                COALESCE(c.name,'') category,src.catalog_fingerprint
         FROM (SELECT product_id,revision,updated_at FROM search_catalog_jobs
               ORDER BY updated_at,product_id LIMIT ?) j
         LEFT JOIN (products p JOIN shops s ON s.id=p.shop_id AND NOT s.suspended)
             ON p.id=j.product_id AND p.status='active'
         LEFT JOIN taxonomy b ON b.id=p.brand_id
         LEFT JOIN taxonomy c ON c.id=p.category_id
         LEFT JOIN search_catalog_sources src ON src.product_id=j.product_id AND src.variant_id=0
         ORDER BY j.updated_at,j.product_id",
    )
    .bind(BATCH_SIZE as u32)
    .fetch_all(&mut *conn)
    .await?;
    if queued.is_empty() {
        return queue_backfill(conn).await;
    }
    let active_ids: Vec<_> = queued
        .iter()
        .filter(|row| row.name.is_some())
        .map(|row| row.product_id)
        .collect();
    let mut variants_by_listing: HashMap<i64, Vec<Variant>> = HashMap::new();
    if !active_ids.is_empty() {
        let rows: Vec<(i64, i64, String, String)> = sqlx::query_as(
            "SELECT v.product_id,v.id,v.name,v.subvariant
             FROM JSON_TABLE(?, '$[*]' COLUMNS(id BIGINT PATH '$')) wanted
             STRAIGHT_JOIN variants v FORCE INDEX (product_id)
                 ON v.product_id=wanted.id AND v.enabled=TRUE
             ORDER BY v.product_id,v.id",
        )
        .bind(json!(active_ids).to_string())
        .fetch_all(&mut *conn)
        .await?;
        for (product_id, id, name, subvariant) in rows {
            variants_by_listing
                .entry(product_id)
                .or_default()
                .push(Variant {
                    id,
                    name,
                    subvariant,
                });
        }
    }
    let mut jobs = Vec::new();
    let mut titles = Vec::new();
    let mut options = Vec::new();
    for row in queued {
        let id = row.product_id;
        let revision = row.revision;
        let listing = row.name.map(|name| Listing {
            name,
            brand: row.brand,
            category: row.category,
        });
        let variants = variants_by_listing.remove(&id).unwrap_or_default();
        let fingerprint = listing.as_ref().map_or_else(String::new, |listing| {
            let variants: Vec<_> = variants
                .iter()
                .map(|v| (v.id, &v.name, &v.subvariant))
                .collect();
            keywords::id(
                &json!([
                    CATALOG_EXTRACTION_VERSION,
                    listing.name,
                    listing.brand,
                    listing.category,
                    variants
                ])
                .to_string(),
            )
        });
        if row.catalog_fingerprint.as_deref().unwrap_or("") == fingerprint {
            acknowledge(conn, id, revision).await?;
            continue;
        }
        if let Some(listing) = &listing {
            titles.push(listing.name.clone());
            options.extend(variants.iter().filter_map(variant_input));
        }
        jobs.push(CatalogJob {
            id,
            revision,
            listing,
            variants,
            fingerprint,
        });
    }
    if cache.len() >= 4096 {
        cache.clear();
    }
    clean_catalog_text(extractor, cache, titles, false).await?;
    clean_catalog_text(extractor, cache, options, true).await?;
    for job in jobs {
        apply_catalog(conn, job, cache).await?;
    }
    Ok(true)
}

fn variant_input(variant: &Variant) -> Option<String> {
    let input = format!("{} {}", variant.name, variant.subvariant);
    let text = keywords::normalize(&input);
    (!matches!(text.as_str(), "" | "standard" | "default" | "standar")).then_some(input)
}

async fn clean_catalog_text(
    extractor: &mut Extractor,
    cache: &mut HashMap<String, CatalogText>,
    inputs: Vec<String>,
    variant: bool,
) -> anyhow::Result<()> {
    let prefix = if variant { "variant:" } else { "product:" };
    let mut inputs: Vec<_> = inputs
        .into_iter()
        .map(|text| (keywords::normalize(&text), text))
        .collect();
    inputs.sort_unstable();
    inputs.dedup_by(|a, b| a.0 == b.0);
    inputs.retain(|(text, _)| !text.is_empty() && !cache.contains_key(&format!("{prefix}{text}")));
    inputs.retain(|(text, _)| {
        if needs_extraction(text, variant) {
            true
        } else {
            cache.insert(
                format!("{prefix}{text}"),
                catalog_text(text, Entities::default(), variant),
            );
            false
        }
    });
    let task = if variant {
        Task::Variant
    } else {
        Task::Product
    };
    for inputs in inputs.chunks(BATCH_SIZE) {
        let raw: Vec<_> = inputs.iter().map(|(_, text)| text.clone()).collect();
        let entities = extractor.extract(task, &raw).await?;
        for ((original, _), entities) in inputs.iter().zip(entities) {
            cache.insert(
                format!("{prefix}{original}"),
                catalog_text(original, entities, variant),
            );
        }
    }
    Ok(())
}

fn needs_extraction(text: &str, variant: bool) -> bool {
    !keywords::compact_phrase(text)
        || if variant {
            text.split_whitespace().next().is_some_and(option_label)
        } else {
            text.split_whitespace().any(|word| {
                is_storage(word)
                    || condition(word).is_some()
                    || matches!(
                        word,
                        "with"
                            | "for"
                            | "compatible"
                            | "dengan"
                            | "untuk"
                            | "case"
                            | "casing"
                            | "promo"
                            | "sale"
                    )
            })
        }
}

fn option_label(word: &str) -> bool {
    matches!(
        word,
        "warna"
            | "color"
            | "kapasitas"
            | "storage"
            | "ukuran"
            | "size"
            | "varian"
            | "variant"
            | "kondisi"
            | "condition"
    )
}

fn contains_phrase(text: &str, phrase: &str) -> bool {
    !phrase.is_empty() && format!(" {text} ").contains(&format!(" {phrase} "))
}

fn catalog_text(original: &str, entities: Entities, variant: bool) -> CatalogText {
    let candidate = if variant {
        entities.option
    } else {
        entities.product
    };
    let candidate = candidate.map(|text| keywords::normalize(&text));
    let name = candidate
        .as_ref()
        .filter(|name| safe_title(original, name, variant))
        .map_or_else(|| original.to_owned(), Clone::clone);
    if variant {
        return CatalogText {
            name,
            suggestion: None,
            brand: None,
        };
    }

    // Text after these markers describes features or compatible items.
    let head_end = [
        " with ",
        " for ",
        " compatible ",
        " fits ",
        " dengan ",
        " untuk ",
    ]
    .iter()
    .filter_map(|marker| original.find(marker))
    .min()
    .unwrap_or(original.len());
    let head = &original[..head_end];
    let accessory = head.split_whitespace().next().filter(|word| {
        matches!(
            *word,
            "case" | "casing" | "cover" | "charger" | "pelindung" | "sarung"
        )
    });
    let compatibility = entities
        .compatibility
        .map(|text| keywords::normalize(&text));
    let valid_span = |phrase: &String| {
        keywords::compact_phrase(phrase)
            && contains_phrase(head, phrase)
            && !compatibility
                .as_ref()
                .is_some_and(|target| contains_phrase(target, phrase))
    };
    let suggestion = candidate
        .filter(|phrase| {
            valid_span(phrase) && accessory.is_none_or(|kind| contains_phrase(phrase, kind))
        })
        .or_else(|| {
            entities
                .product_type
                .map(|text| keywords::normalize(&text))
                .filter(valid_span)
        })
        .or_else(|| accessory.map(str::to_owned));
    let brand = entities
        .brand
        .map(|text| keywords::normalize(&text))
        .filter(|phrase| accessory.is_none() && valid_span(phrase));
    CatalogText {
        name,
        suggestion,
        brand,
    }
}

fn is_storage(word: &str) -> bool {
    word.strip_suffix("gb")
        .or_else(|| word.strip_suffix("tb"))
        .is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())
        })
}

fn condition(word: &str) -> Option<&'static str> {
    match word {
        "bekas" | "second" | "used" | "preowned" => Some("used"),
        "baru" | "new" => Some("new"),
        _ => None,
    }
}

fn safe_title(original: &str, candidate: &str, variant: bool) -> bool {
    if candidate.is_empty() {
        return false;
    }
    let mut retained = candidate.split_whitespace().peekable();
    let mut words = original.split_whitespace().peekable();
    let first_word = words.peek().copied();
    while let Some(word) = words.next() {
        if retained.peek() == Some(&word) {
            retained.next();
        } else if !variant
            && word.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(words.peek(), Some(&"gb" | &"tb"))
        {
            words.next();
        } else if variant {
            if first_word != Some(word) || !option_label(word) {
                return false;
            }
        } else if !(is_storage(word)
            || (retained.peek().is_none() && condition(word).is_some())
            || matches!(
                word,
                "promo" | "ready" | "stok" | "stock" | "sale" | "termurah"
            ))
        {
            return false;
        }
    }
    retained.peek().is_none()
}

fn iphone_family(name: &str) -> Option<String> {
    let words: Vec<_> = name.split_whitespace().collect();
    let words = words.strip_prefix(&["apple"]).unwrap_or(&words);
    let ["iphone", generation, suffix @ ..] = words else {
        return None;
    };
    if generation.len() != 2 || !generation.bytes().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    matches!(suffix, ["pro", "max"] | ["pro"] | ["plus"] | ["mini"])
        .then(|| format!("iphone {}", suffix.join(" ")))
}

async fn apply_catalog(
    conn: &mut MySqlConnection,
    job: CatalogJob,
    cache: &HashMap<String, CatalogText>,
) -> anyhow::Result<()> {
    let mut tx = conn.begin().await?;
    if !acknowledge(&mut tx, job.id, job.revision).await? {
        return Ok(());
    }
    sqlx::query(
        "UPDATE search_canonical_products c
         JOIN search_catalog_sources s ON s.canonical_id=c.id AND s.variant_id=0
         SET c.dirty=TRUE WHERE s.product_id=?",
    )
    .bind(job.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE search_keyword_terms k JOIN search_catalog_sources s ON s.keyword_id=k.id
         SET k.dirty=TRUE WHERE s.product_id=?",
    )
    .bind(job.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM search_catalog_sources WHERE product_id=?")
        .bind(job.id)
        .execute(&mut *tx)
        .await?;
    if let Some(listing) = job.listing {
        let title = keywords::normalize(&listing.name);
        let extracted = cache.get(&format!("product:{title}"));
        let cleaned = extracted.map_or(title.as_str(), |entry| entry.name.as_str());
        if !cleaned.is_empty() {
            let brand = if listing.brand.is_empty() {
                extracted
                    .and_then(|entry| entry.brand.clone())
                    .unwrap_or_default()
            } else {
                keywords::normalize(&listing.brand)
            };
            let without_brand = cleaned
                .strip_prefix(&brand)
                .and_then(|rest| rest.strip_prefix(' '))
                .filter(|rest| !brand.is_empty() && !rest.is_empty())
                .unwrap_or(cleaned);
            let name: String = without_brand.chars().take(180).collect();
            let group = keywords::id(
                &json!([name, brand, keywords::normalize(&listing.category)]).to_string(),
            );
            let keyword = ensure_keyword(&mut tx, &name).await?;
            sqlx::query(
                "INSERT INTO search_canonical_products (id,keyword_id,brand,category) VALUES (?,?,?,?)
                 ON DUPLICATE KEY UPDATE dirty=TRUE",
            ).bind(&group).bind(&keyword).bind(&brand).bind(&listing.category)
                .execute(&mut *tx).await?;
            sqlx::query("INSERT INTO search_catalog_sources VALUES (?,0,?,?,?)")
                .bind(job.id)
                .bind(&group)
                .bind(&keyword)
                .bind(job.fingerprint)
                .execute(&mut *tx)
                .await?;
            if let Some(family) = iphone_family(&name) {
                let family = ensure_keyword(&mut tx, &family).await?;
                sqlx::query("INSERT INTO search_catalog_sources (product_id,variant_id,canonical_id,keyword_id)
                             VALUES (?,-1,?,?)")
                    .bind(job.id).bind(&group).bind(family).execute(&mut *tx).await?;
            }
            for (source_id, phrase) in [
                (
                    -2,
                    extracted
                        .and_then(|entry| entry.suggestion.as_deref())
                        .unwrap_or_default(),
                ),
                (-3, brand.as_str()),
            ] {
                if phrase != name && keywords::compact_phrase(phrase) {
                    let keyword = ensure_keyword(&mut tx, phrase).await?;
                    sqlx::query("INSERT INTO search_catalog_sources (product_id,variant_id,canonical_id,keyword_id) VALUES (?,?,?,?)")
                        .bind(job.id).bind(source_id).bind(&group).bind(keyword).execute(&mut *tx).await?;
                }
            }
            for variant in job.variants {
                let Some(option) = variant_input(&variant) else {
                    continue;
                };
                let option = keywords::normalize(&option);
                let option = cache
                    .get(&format!("variant:{option}"))
                    .map_or(option.as_str(), |entry| entry.name.as_str());
                let phrase: String = format!("{name} {option}").chars().take(180).collect();
                let keyword = ensure_keyword(&mut tx, phrase.trim_end()).await?;
                sqlx::query("INSERT INTO search_catalog_sources (product_id,variant_id,canonical_id,keyword_id) VALUES (?,?,?,?)")
                    .bind(job.id).bind(variant.id).bind(&group).bind(keyword).execute(&mut *tx).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn ensure_keyword(conn: &mut MySqlConnection, phrase: &str) -> anyhow::Result<String> {
    let key = keywords::id(phrase);
    sqlx::query("INSERT INTO search_keyword_terms (id,phrase) VALUES (?,?) ON DUPLICATE KEY UPDATE dirty=TRUE")
        .bind(&key).bind(phrase).execute(conn).await?;
    Ok(key)
}

async fn acknowledge(conn: &mut MySqlConnection, id: i64, revision: u64) -> anyhow::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM search_catalog_jobs WHERE product_id=? AND revision=?")
            .bind(id)
            .bind(revision)
            .execute(conn)
            .await?
            .rows_affected()
            == 1,
    )
}

async fn embed_pending(conn: &mut MySqlConnection, search: &Search) -> anyhow::Result<bool> {
    let records: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.id,t.passage
         FROM search_canonical_products c JOIN search_canonical_embedding_text t ON t.id=c.id
         WHERE c.needs_embedding=TRUE ORDER BY c.id LIMIT 16",
    )
    .fetch_all(&mut *conn)
    .await?;
    if records.is_empty() {
        return Ok(false);
    }
    let texts = records.iter().map(|(_, text)| text.clone()).collect();
    let Some(vectors) = search.embedder.background_batch(texts).await? else {
        return Ok(false);
    };
    let mut compressor = embeddings::storage::compressor()?;
    for ((key, text), vector) in records.into_iter().zip(vectors) {
        let compressed = embeddings::storage::encode(&mut compressor, &vector)
            .with_context(|| format!("encoding the embedding for canonical product {key}"))?;
        sqlx::query(
            "UPDATE search_canonical_products c JOIN search_canonical_embedding_text t ON t.id=c.id
             SET c.embedding_zstd=?,c.embedding=NULL,c.embedded=TRUE,c.embedding_model=?,c.embedding_fingerprint=SHA2(?,256),c.dirty=TRUE
             WHERE c.id=? AND SHA2(t.passage,256)=SHA2(?,256)",
        )
        .bind(compressed)
        .bind(embeddings::MODEL)
        .bind(&text)
        .bind(key)
        .bind(&text)
        .execute(&mut *conn)
        .await?;
    }
    Ok(true)
}

#[derive(sqlx::FromRow)]
struct Document {
    id: String,
    phrase: String,
    brand: String,
    category: String,
    active: bool,
    embedding: Option<sqlx::types::Json<Vec<f32>>>,
    embedding_zstd: Option<Vec<u8>>,
    options: Option<sqlx::types::Json<Vec<String>>>,
}

async fn publish(conn: &mut MySqlConnection, search: &Search) -> anyhow::Result<bool> {
    let rows: Vec<Document> = sqlx::query_as(
        "SELECT c.id,k.phrase,c.brand,c.category,
           CASE WHEN t.id IS NOT NULL THEN c.embedding END AS embedding,
           CASE WHEN t.id IS NOT NULL THEN c.embedding_zstd END AS embedding_zstd,
           EXISTS(SELECT 1 FROM search_catalog_sources s WHERE s.canonical_id=c.id AND s.variant_id=0) active,
           (SELECT JSON_ARRAYAGG(DISTINCT opt.phrase ORDER BY opt.phrase LIMIT 48)
            FROM search_catalog_sources s JOIN search_keyword_terms opt ON opt.id=s.keyword_id
            WHERE s.canonical_id=c.id AND s.variant_id>0) options
         FROM search_canonical_products c JOIN search_keyword_terms k ON k.id=c.keyword_id
         LEFT JOIN search_canonical_embedding_text t ON t.id=c.id AND c.embedding_fingerprint=SHA2(t.passage,256)
           AND c.embedding_model=?
         WHERE c.dirty=TRUE ORDER BY c.id LIMIT 128",
    ).bind(embeddings::MODEL).fetch_all(&mut *conn).await?;
    if rows.is_empty() {
        return Ok(false);
    }

    let mut documents = Vec::new();
    let mut deleted = Vec::new();
    let mut published = Vec::new();
    let mut decoder = zstd::bulk::Decompressor::new()?;
    for row in &rows {
        let id = canonical_point_id(&row.id);
        if row.active {
            published.push(&row.id);
            let options = row
                .options
                .as_ref()
                .map(|v| v.0.as_slice())
                .unwrap_or_default();
            let searchable = keywords::normalize(&format!(
                "{} {} {} {}",
                row.phrase,
                row.brand,
                row.category,
                options.join(" "),
            ));
            let payload = json!({
                "id":row.id,"name":row.phrase,"brand":row.brand,"category":row.category,
                "options":options,(qdrant_index::TEXT):searchable,
            });
            let embedding = embeddings::storage::restore(
                &mut decoder,
                row.embedding_zstd.as_deref(),
                row.embedding.as_ref(),
            )
            .with_context(|| format!("restoring the embedding for canonical product {}", row.id))?;
            documents.push(qdrant_index::point(id, payload, embedding)?);
        } else {
            deleted.push(&row.id);
        }
    }
    qdrant_index::publish(
        &search.qdrant,
        &search.canonical,
        documents,
        deleted.iter().map(|key| canonical_point_id(key)).collect(),
    )
    .await?;

    // Bind each ID so MariaDB can use the primary key for both batches.
    for (sql, batch) in [
        (
            "UPDATE search_canonical_products c LEFT JOIN search_canonical_embedding_text t ON t.id=c.id
             SET c.dirty=FALSE,
                 c.embedded=IF(c.embedding_fingerprint <=> SHA2(t.passage,256),c.embedded,FALSE)
             WHERE c.id IN (",
            &published,
        ),
        (
            "DELETE FROM search_canonical_products WHERE id IN (",
            &deleted,
        ),
    ] {
        if batch.is_empty() {
            continue;
        }
        let mut statement = QueryBuilder::<MySql>::new(sql);
        let mut ids = statement.separated(",");
        for id in batch {
            ids.push_bind(id.as_str());
        }
        ids.push_unseparated(")");
        statement
            .build()
            .persistent(false)
            .execute(&mut *conn)
            .await?;
    }
    Ok(true)
}

fn canonical_point_id(key: &str) -> qdrant_client::qdrant::PointId {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, key.as_bytes())
        .to_string()
        .into()
}

pub(super) struct CanonicalHit {
    id: String,
    options: Option<Vec<String>>,
}

fn canonical_hits(points: Vec<ScoredPoint>) -> Vec<CanonicalHit> {
    points
        .into_iter()
        .filter_map(|point| {
            Some(CanonicalHit {
                id: point.payload.get("id")?.as_str()?.to_owned(),
                options: point
                    .payload
                    .get("options")
                    .and_then(|v| v.as_list())
                    .map(|options| options.iter().filter_map(|v| v.as_str().cloned()).collect()),
            })
        })
        .collect()
}

pub(super) async fn hits(
    search: &Search,
    db: &MySqlPool,
    query: &str,
) -> anyhow::Result<Vec<CanonicalHit>> {
    let normalized = keywords::normalize(&offer_filters(query).terms);
    let original = query;
    let query = &normalized;
    let lexical = lexical_search(search, query, true).await?;
    let strong = !lexical.is_empty();
    if !strong {
        let option = keywords::normalize(original);
        let matches: Result<Vec<String>, _> = sqlx::query_scalar(
            "SELECT DISTINCT canonical_id FROM search_catalog_sources
             WHERE keyword_id=? AND variant_id>0 ORDER BY canonical_id LIMIT 12",
        )
        .bind(keywords::id(&option))
        .fetch_all(db)
        .await;
        match matches {
            Ok(groups) if !groups.is_empty() => {
                return Ok(groups
                    .into_iter()
                    .map(|id| CanonicalHit {
                        id,
                        options: Some(vec![option.clone()]),
                    })
                    .collect());
            }
            Err(error) => tracing::debug!(%error, "could not check exact variant keyword"),
            _ => {}
        }
    }
    if search.hybrid
        && !strong
        && !query.is_empty()
        && let Some(vector) = search.embedder.query(query).await
    {
        match tokio::time::timeout(
            Duration::from_millis(750),
            qdrant_index::hybrid(&search.qdrant, &search.canonical, query, vector),
        )
        .await
        {
            Ok(Ok(points)) if !points.is_empty() => return Ok(canonical_hits(points)),
            Ok(Err(error)) => tracing::debug!(%error, "canonical hybrid fell back to keyword"),
            _ => {}
        }
    }
    if strong {
        Ok(lexical)
    } else {
        lexical_search(search, query, false).await
    }
}

async fn lexical_search(
    search: &Search,
    query: &str,
    all_terms: bool,
) -> anyhow::Result<Vec<CanonicalHit>> {
    let points = qdrant_index::lexical(
        &search.qdrant,
        &search.canonical,
        qdrant_index::TEXT,
        query,
        12,
        all_terms,
        true,
    )
    .await?;
    Ok(canonical_hits(points))
}

pub(super) async fn offers(
    db: &MySqlPool,
    hits: Vec<CanonicalHit>,
    query: &str,
) -> anyhow::Result<Vec<Value>> {
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    let term = keywords::normalize(query);
    let keys: Vec<_> = hits
        .into_iter()
        .map(|hit| {
            let option = hit
                .options
                .as_ref()
                .filter(|options| options.contains(&term))
                .map(|_| keywords::id(&term));
            json!({"id":hit.id,"option":option})
        })
        .collect();
    eligible_offers(db, &keys, query, true).await
}

pub(super) async fn listing_offers(
    db: &MySqlPool,
    ids: &[i64],
    query: &str,
) -> anyhow::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<_> = ids.iter().map(|id| json!({"id":id.to_string()})).collect();
    eligible_offers(db, &keys, query, false).await
}

async fn eligible_offers(
    db: &MySqlPool,
    keys: &[Value],
    query: &str,
    canonical: bool,
) -> anyhow::Result<Vec<Value>> {
    let OfferFilters {
        storage, condition, ..
    } = offer_filters(query);
    let group_join = if canonical {
        "JOIN search_catalog_sources src ON src.canonical_id=(CONVERT(h.id USING ascii) COLLATE ascii_bin) AND src.variant_id=0
         JOIN products p ON p.id=src.product_id AND p.status='active'"
    } else {
        "JOIN products p ON p.id=CAST(h.id AS SIGNED) AND p.status='active'"
    };
    let mut statement = QueryBuilder::<MySql>::new(
        "WITH eligible AS (
            SELECT h.position,p.id,p.name,v.price,s.name AS shop,
              ROW_NUMBER() OVER (PARTITION BY h.position ORDER BY v.stock > 0 DESC,v.price,p.id,v.id) choice
            FROM JSON_TABLE(",
    );
    statement.push_bind(json!(keys).to_string()).push(
        ", '$[*]' COLUMNS(position FOR ORDINALITY, id CHAR(64) PATH '$.id', option_key CHAR(64) PATH '$.option')) h ",
    ).push(group_join).push(
        " JOIN shops s ON s.id=p.shop_id AND NOT s.suspended
            JOIN variants v ON v.product_id=p.id AND v.enabled
            WHERE (h.option_key IS NULL OR EXISTS (
              SELECT 1 FROM search_catalog_sources opt WHERE opt.product_id=p.id AND opt.variant_id=v.id
              AND opt.keyword_id=(CONVERT(h.option_key USING ascii) COLLATE ascii_bin)
            ))",
    );
    for (pattern, attribute) in [
        (
            storage.as_deref(),
            "(^|[^[:alnum:]])[0-9]+[[:space:]]*(gb|tb)([^[:alnum:]]|$)",
        ),
        (
            condition,
            "(^|[^[:alnum:]])(bekas|second|used|preowned|baru|new)([^[:alnum:]]|$)",
        ),
    ] {
        if let Some(pattern) = pattern {
            // Variant attributes take precedence over general wording in the merchant title.
            statement
                .push(" AND CASE WHEN LOWER(CONCAT_WS(' ',v.name,v.subvariant)) REGEXP ")
                .push_bind(attribute)
                .push(" THEN LOWER(CONCAT_WS(' ',v.name,v.subvariant)) ELSE LOWER(p.name) END REGEXP ")
                .push_bind(pattern);
        }
    }
    statement
        .push(") SELECT id,name,price,shop FROM eligible WHERE choice=1 ORDER BY position LIMIT 6");
    let rows: Vec<(i64, String, i64, String)> = statement.build_query_as().fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, price, shop)| json!({"id":id,"name":name,"lowest_price":price,"shop":shop}),
        )
        .collect())
}

pub(super) struct OfferFilters {
    pub(super) terms: String,
    storage: Option<String>,
    condition: Option<&'static str>,
}

impl OfferFilters {
    pub(super) fn constrained(&self) -> bool {
        self.storage.is_some() || self.condition.is_some()
    }
}

pub(super) fn offer_filters(query: &str) -> OfferFilters {
    let normalized = keywords::normalize(query);
    let mut words = normalized.split_whitespace().peekable();
    let mut storage = None;
    let mut state = None;
    let mut terms = Vec::new();
    while let Some(word) = words.next() {
        if let Some(number) = word
            .strip_suffix("gb")
            .or_else(|| word.strip_suffix("tb"))
            .filter(|_| is_storage(word))
        {
            storage = Some(format!(
                r"(^|[^[:alnum:]]){number}[[:space:]]*{}([^[:alnum:]]|$)",
                &word[number.len()..]
            ));
        } else if word.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(words.peek(), Some(&"gb" | &"tb"))
        {
            let unit = words.next().unwrap_or_default();
            storage = Some(format!(
                r"(^|[^[:alnum:]]){word}[[:space:]]*{unit}([^[:alnum:]]|$)"
            ));
        } else if !terms.is_empty()
            && words.peek().is_none()
            && let Some(condition) = condition(word)
        {
            state = Some(match condition {
                "used" => "(^|[^[:alnum:]])(bekas|second|used|preowned)([^[:alnum:]]|$)",
                _ => "(^|[^[:alnum:]])(baru|new)([^[:alnum:]]|$)",
            });
        } else {
            terms.push(word);
        }
    }
    let terms = if terms.is_empty() {
        query.to_owned()
    } else {
        terms.join(" ")
    };
    OfferFilters {
        terms,
        storage,
        condition: state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_preserves_models_and_accessories() {
        assert!(safe_title(
            "iphone 15 pro max 256 gb bekas",
            "iphone 15 pro max",
            false
        ));
        assert!(!safe_title("iphone 15 pro max", "iphone pro max", false));
        assert!(!safe_title(
            "case iphone 15 pro max",
            "iphone 15 pro max",
            false
        ));
        assert!(!safe_title("black 256gb", "black", true));
        assert!(safe_title("warna ocean blue", "ocean blue", true));
        assert!(!safe_title("new balance shoes", "balance shoes", false));
        assert_eq!(
            iphone_family("iphone 15 pro max").as_deref(),
            Some("iphone pro max")
        );
        let filters = offer_filters("ipon 15 pro max 256 GB second");
        assert_eq!(filters.terms, "ipon 15 pro max");
        assert!(filters.storage.unwrap().contains("256[[:space:]]*gb"));
        assert!(filters.condition.unwrap().contains("bekas"));
        assert!(!offer_filters("new balance shoes").constrained());
    }

    #[test]
    fn extracts_compact_keywords_without_changing_product_identity() {
        let title = "men s running shorts with phone pockets";
        let extracted = catalog_text(
            title,
            Entities {
                product: Some("phone".to_owned()),
                product_type: Some("running shorts".to_owned()),
                ..Entities::default()
            },
            false,
        );
        assert_eq!(extracted.name, title);
        assert_eq!(extracted.suggestion.as_deref(), Some("running shorts"));

        let case = catalog_text(
            "casing untuk iphone 15 pro max",
            Entities {
                product: Some("iphone 15 pro max".to_owned()),
                product_type: Some("casing".to_owned()),
                compatibility: Some("iphone 15 pro max".to_owned()),
                ..Entities::default()
            },
            false,
        );
        assert_eq!(case.suggestion.as_deref(), Some("casing"));
        assert_eq!(case.name, "casing untuk iphone 15 pro max");
        let unlabeled_case = catalog_text(
            "casing iphone 15 pro max",
            Entities {
                product: Some("iphone 15 pro max".to_owned()),
                ..Entities::default()
            },
            false,
        );
        assert_eq!(unlabeled_case.suggestion.as_deref(), Some("casing"));
    }
}
