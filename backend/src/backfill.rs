use std::{collections::HashSet, time::Duration};

use qdrant_client::{
    Qdrant,
    qdrant::{GetPointsBuilder, PointId},
};
use sqlx::{Connection, MySqlConnection, MySqlPool};
use zstd::bulk::Decompressor;

use crate::{embeddings, search::qdrant_index};

const BATCH_SIZE: u32 = 512;
const CANONICAL_BATCH_SIZE: i64 = 512;

pub async fn run(
    db: &MySqlPool,
    qdrant: &Qdrant,
    listings: &str,
    canonical: &str,
) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    let locked: Option<i32> =
        sqlx::query_scalar("SELECT GET_LOCK(CONCAT('tosca-qdrant-backfill-',MD5(DATABASE())),0)")
            .fetch_one(&mut conn)
            .await?;
    anyhow::ensure!(
        locked == Some(1),
        "another Qdrant backfill is already running"
    );
    backfill_listings(&mut conn, qdrant, listings).await?;
    backfill_canonical(&mut conn, qdrant, canonical).await?;
    conn.close().await?;
    Ok(())
}

async fn backfill_listings(
    conn: &mut MySqlConnection,
    qdrant: &Qdrant,
    collection: &str,
) -> anyhow::Result<()> {
    let mut decoder = Decompressor::new()?;
    let mut last_id = 0_i64;
    let mut restored = 0_u64;
    let mut updated = 0_u64;
    let mut missing = 0_u64;
    let mut invalid = 0_u64;
    let mut next_progress = 50_000_u64;
    loop {
        let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT product_id,embedding_zstd FROM product_embeddings
             WHERE model=? AND product_id>? AND embedding_zstd IS NOT NULL
             ORDER BY product_id LIMIT ?",
        )
        .bind(embeddings::MODEL)
        .bind(last_id)
        .bind(BATCH_SIZE)
        .fetch_all(&mut *conn)
        .await?;
        let Some((last, _)) = rows.last() else { break };
        last_id = *last;
        let mut points = Vec::with_capacity(rows.len());
        for (product_id, compressed) in rows {
            let vector = match embeddings::storage::restore(&mut decoder, Some(&compressed), None) {
                Ok(Some(vector)) => vector,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(product_id, %error, "skipping invalid listing embedding");
                    invalid += 1;
                    continue;
                }
            };
            restored += 1;
            points.push(qdrant_index::vector(
                u64::try_from(product_id)?.into(),
                vector,
            )?);
        }
        for (skipped, updated_count) in update_chunk(qdrant, collection, points).await? {
            updated += updated_count;
            missing += skipped;
        }
        if updated >= next_progress {
            tracing::info!(
                collection,
                restored,
                updated,
                missing,
                invalid,
                "Qdrant listing vector backfill progress"
            );
            next_progress += 50_000;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tracing::info!(
        collection,
        restored,
        updated,
        missing,
        invalid,
        "Qdrant listing vector backfill complete"
    );
    Ok(())
}

async fn backfill_canonical(
    conn: &mut MySqlConnection,
    qdrant: &Qdrant,
    collection: &str,
) -> anyhow::Result<()> {
    let mut decoder = Decompressor::new()?;
    let mut last_id = String::new();
    let mut restored = 0_u64;
    let mut updated = 0_u64;
    let mut missing = 0_u64;
    let mut invalid = 0_u64;
    let mut next_progress = 50_000_u64;
    loop {
        let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT id,embedding_zstd FROM search_canonical_products
             WHERE embedding_model=? AND id>? AND embedding_zstd IS NOT NULL
             ORDER BY id LIMIT ?",
        )
        .bind(embeddings::MODEL)
        .bind(&last_id)
        .bind(CANONICAL_BATCH_SIZE)
        .fetch_all(&mut *conn)
        .await?;
        let Some((last, _)) = rows.last() else { break };
        last_id = last.clone();
        let mut points = Vec::with_capacity(rows.len());
        for (key, compressed) in rows {
            let vector = match embeddings::storage::restore(&mut decoder, Some(&compressed), None) {
                Ok(Some(vector)) => vector,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(key, %error, "skipping invalid canonical embedding");
                    invalid += 1;
                    continue;
                }
            };
            restored += 1;
            points.push(qdrant_index::vector(canonical_point_id(&key), vector)?);
        }
        for (skipped, updated_count) in update_chunk(qdrant, collection, points).await? {
            updated += updated_count;
            missing += skipped;
        }
        if updated >= next_progress {
            tracing::info!(
                collection,
                restored,
                updated,
                missing,
                invalid,
                "Qdrant canonical vector backfill progress"
            );
            next_progress += 50_000;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tracing::info!(
        collection,
        restored,
        updated,
        missing,
        invalid,
        "Qdrant canonical vector backfill complete"
    );
    Ok(())
}

async fn update_chunk(
    qdrant: &Qdrant,
    collection: &str,
    points: Vec<qdrant_client::qdrant::PointVectors>,
) -> anyhow::Result<Vec<(u64, u64)>> {
    let mut results = Vec::new();
    let mut start = 0;
    while start < points.len() {
        let end = (start + 128).min(points.len());
        let chunk = points[start..end].to_vec();
        let ids: Vec<PointId> = chunk.iter().filter_map(|point| point.id.clone()).collect();
        match qdrant_index::update_vectors(qdrant, collection, chunk.clone()).await {
            Ok(()) => results.push((0, chunk.len() as u64)),
            Err(error) => {
                let existing: HashSet<PointId> = qdrant
                    .get_points(GetPointsBuilder::new(collection, ids).with_vectors(false))
                    .await?
                    .result
                    .into_iter()
                    .filter_map(|point| point.id)
                    .collect();
                if existing.is_empty() {
                    tracing::warn!(collection, %error, count = chunk.len(), "skipping batch with no existing Qdrant points");
                    results.push((chunk.len() as u64, 0));
                } else if existing.len() == chunk.len() {
                    return Err(error);
                } else {
                    let existing_points: Vec<_> = chunk
                        .into_iter()
                        .filter(|point| point.id.as_ref().is_some_and(|id| existing.contains(id)))
                        .collect();
                    let count = existing_points.len() as u64;
                    qdrant_index::update_vectors(qdrant, collection, existing_points).await?;
                    results.push(((end - start) as u64 - count, count));
                }
            }
        }
        start = end;
    }
    Ok(results)
}

fn canonical_point_id(key: &str) -> PointId {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, key.as_bytes())
        .to_string()
        .into()
}

const PREVIOUS_MODELS: &[&str] = &["e5_small_v1", "embeddinggemma2_512_v1"];

pub async fn migrate_embeddings(
    db: &MySqlPool,
    qdrant: &Qdrant,
    listings: &str,
    canonical_collection: &str,
) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    let locked: Option<i32> = sqlx::query_scalar(
        "SELECT GET_LOCK(CONCAT('tosca-embedding-migration-',MD5(DATABASE())),0)",
    )
    .fetch_one(&mut conn)
    .await?;
    anyhow::ensure!(
        locked == Some(1),
        "another embedding migration is already running"
    );

    sqlx::query("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut conn)
        .await?;
    let batches = migrate_listing_queue(&mut conn).await?;
    tracing::info!(batches, "listing embedding queue migration complete");

    let canonical = sqlx::query(
        "UPDATE search_canonical_products
         SET embedded=FALSE,embedding_zstd=NULL,embedding=NULL
         WHERE embedding_model IS NULL OR embedding_model<>?",
    )
    .bind(embeddings::MODEL)
    .execute(&mut conn)
    .await?
    .rows_affected();
    tracing::info!(canonical, "canonical embeddings queued for Granite");

    let keywords = sqlx::query(
        "UPDATE search_keyword_terms
         SET embedding_zstd=NULL
         WHERE embedding_model IS NULL OR embedding_model<>?",
    )
    .bind(embeddings::MODEL)
    .execute(&mut conn)
    .await?
    .rows_affected();
    tracing::info!(keywords, "keyword embeddings queued for Granite");
    conn.close().await?;

    for collection in [listings, canonical_collection] {
        for model in PREVIOUS_MODELS {
            match crate::search::qdrant_index::delete_vector_name(qdrant, collection, model).await {
                Ok(()) => tracing::info!(collection, model, "removed Qdrant vector name"),
                Err(error) => {
                    tracing::warn!(collection, model, %error, "could not remove Qdrant vector name")
                }
            }
        }
    }
    Ok(())
}

async fn migrate_listing_queue(conn: &mut MySqlConnection) -> anyhow::Result<u64> {
    let mut last_id = 0_i64;
    let mut batches = 0_u64;
    let mut total = 0_u64;
    loop {
        let next: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(id) FROM (SELECT id FROM products WHERE id>? ORDER BY id LIMIT 10000) batch",
        )
        .bind(last_id)
        .fetch_one(&mut *conn)
        .await?;
        let Some(next) = next else { break };
        let changed = sqlx::query(
            "UPDATE product_embeddings e
             JOIN recommendation_product_text t ON t.id=e.product_id
             SET e.model=?,e.fingerprint=SHA2(t.passage,256),e.embedding=NULL,
                 e.embedding_zstd=NULL,e.next_attempt_at=UTC_TIMESTAMP(6)
             WHERE e.product_id>? AND e.product_id<=? AND e.model<>?",
        )
        .bind(embeddings::MODEL)
        .bind(last_id)
        .bind(next)
        .bind(embeddings::MODEL)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        last_id = next;
        total += changed;
        batches += 1;
        if batches.is_multiple_of(50) {
            tracing::info!(last_id, total, "listing embedding queue migration progress");
        }
    }
    Ok(batches)
}

pub async fn backfill_embeddings(
    db: &MySqlPool,
    qdrant: &Qdrant,
    collection: &str,
) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    let mut decoder = Decompressor::new()?;
    let mut last_id = 0_i64;
    let mut restored = 0_u64;
    let mut updated = 0_u64;
    let mut missing = 0_u64;
    let mut invalid = 0_u64;
    let mut next_progress = 50_000_u64;
    loop {
        let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT product_id,embedding_zstd FROM product_embeddings
             WHERE model=? AND product_id>? AND embedding_zstd IS NOT NULL
             ORDER BY product_id LIMIT ?",
        )
        .bind(embeddings::MODEL)
        .bind(last_id)
        .bind(BATCH_SIZE)
        .fetch_all(&mut conn)
        .await?;
        let Some((last, _)) = rows.last() else { break };
        last_id = *last;
        let mut points = Vec::with_capacity(rows.len());
        for (product_id, compressed) in rows {
            let vector = match embeddings::storage::restore(&mut decoder, Some(&compressed), None) {
                Ok(Some(vector)) => vector,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(product_id, %error, "skipping invalid listing embedding");
                    invalid += 1;
                    continue;
                }
            };
            restored += 1;
            points.push(qdrant_index::vector(
                u64::try_from(product_id)?.into(),
                vector,
            )?);
        }
        for (skipped, updated_count) in update_chunk(qdrant, collection, points).await? {
            updated += updated_count;
            missing += skipped;
        }
        if updated >= next_progress {
            tracing::info!(
                collection,
                restored,
                updated,
                missing,
                invalid,
                "Qdrant listing vector backfill progress"
            );
            next_progress += 50_000;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tracing::info!(
        collection,
        restored,
        updated,
        missing,
        invalid,
        "Qdrant listing vector backfill complete"
    );
    Ok(())
}
