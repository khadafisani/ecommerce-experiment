use std::fmt::Display;

use anyhow::{Context, ensure};
use sqlx::{
    AssertSqlSafe, Connection, Decode, Encode, MySql, MySqlConnection, MySqlPool, QueryBuilder,
    Type, types::Json,
};
use zstd::bulk::{Compressor, Decompressor};

use super::{DIMENSIONS, valid_vector};

const FLOAT_BYTES: usize = size_of::<f32>();
#[cfg(test)]
const VECTOR_BYTES: usize = DIMENSIONS * FLOAT_BYTES;
const LEGACY_DIMENSIONS: usize = 384;
const COMPRESSION_LEVEL: i32 = 3;
const BATCH_SIZE: u32 = 512;
const PROGRESS_INTERVAL: u64 = 65_536;

pub(crate) fn compressor() -> anyhow::Result<Compressor<'static>> {
    let mut compressor = Compressor::new(COMPRESSION_LEVEL)?;
    compressor.include_checksum(true)?;
    Ok(compressor)
}

pub(crate) fn encode(compressor: &mut Compressor<'_>, vector: &[f32]) -> anyhow::Result<Vec<u8>> {
    ensure!(valid_vector(vector), "invalid embedding");
    encode_floats(compressor, vector)
}

fn encode_floats(compressor: &mut Compressor<'_>, vector: &[f32]) -> anyhow::Result<Vec<u8>> {
    let mut bytes = vec![0; vector.len() * FLOAT_BYTES];
    for (chunk, value) in bytes
        .as_chunks_mut::<FLOAT_BYTES>()
        .0
        .iter_mut()
        .zip(vector)
    {
        *chunk = value.to_le_bytes();
    }
    compressor.compress(&bytes).context("compressing embedding")
}

fn decode(decoder: &mut Decompressor<'_>, compressed: &[u8]) -> anyhow::Result<Vec<f32>> {
    let vector = decode_floats(decoder, compressed, DIMENSIONS)?;
    ensure!(valid_vector(&vector), "invalid embedding values");
    Ok(vector)
}

fn decode_floats(
    decoder: &mut Decompressor<'_>,
    compressed: &[u8],
    dimensions: usize,
) -> anyhow::Result<Vec<f32>> {
    let mut bytes = vec![0; dimensions * FLOAT_BYTES];
    let size = decoder
        .decompress_to_buffer(compressed, &mut bytes[..])
        .context("decompressing embedding")?;
    ensure!(size == bytes.len(), "invalid embedding byte count");
    let vector: Vec<_> = bytes
        .as_chunks::<FLOAT_BYTES>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    ensure!(
        vector.iter().all(|v| v.is_finite()),
        "invalid embedding values"
    );
    Ok(vector)
}

pub(crate) fn restore(
    decoder: &mut Decompressor<'_>,
    compressed: Option<&[u8]>,
    legacy: Option<&Json<Vec<f32>>>,
) -> anyhow::Result<Option<Vec<f32>>> {
    match compressed {
        Some(frame) => decode(decoder, frame).map(Some),
        None => Ok(legacy.map(|json| json.0.clone())),
    }
}

pub(crate) enum Table {
    Listings,
    Canonical,
}

pub(crate) async fn compress_existing(db: &MySqlPool, table: Table) -> anyhow::Result<()> {
    let mut conn = MySqlConnection::connect_with(&db.connect_options()).await?;
    let locked: Option<i32> =
        sqlx::query_scalar("SELECT GET_LOCK(CONCAT('tosca-embedding-storage-',MD5(DATABASE())),0)")
            .fetch_one(&mut conn)
            .await?;
    ensure!(locked == Some(1), "another embedding conversion is running");
    sqlx::query("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut conn)
        .await?;

    match table {
        Table::Listings => {
            compress_rows(&mut conn, "product_embeddings", "product_id", i64::MIN).await?
        }
        Table::Canonical => {
            compress_rows(&mut conn, "search_canonical_products", "id", String::new()).await?
        }
    }
    conn.close().await?;
    Ok(())
}

async fn compress_rows<K>(
    conn: &mut MySqlConnection,
    table: &str,
    key: &str,
    mut start: K,
) -> anyhow::Result<()>
where
    K: Clone
        + Display
        + Send
        + Sync
        + Unpin
        + Type<MySql>
        + for<'a> Encode<'a, MySql>
        + for<'a> Decode<'a, MySql>,
{
    // Only the fixed table and primary-key names above are interpolated.
    let select = format!(
        "SELECT {key},embedding FROM {table}
         WHERE {key}>=? AND embedding IS NOT NULL ORDER BY {key} LIMIT ? FOR UPDATE"
    );
    let mut compressor = compressor()?;
    let mut decoder = Decompressor::new()?;
    let mut converted = 0;
    let mut next_progress = PROGRESS_INTERVAL;
    loop {
        let mut tx = conn.begin().await?;
        let rows: Vec<(K, Json<Vec<f32>>)> = sqlx::query_as(AssertSqlSafe(select.as_str()))
            .bind(&start)
            .bind(BATCH_SIZE)
            .fetch_all(&mut *tx)
            .await?;
        let Some((last, _)) = rows.last() else {
            tx.commit().await?;
            break;
        };
        // A committed batch clears its legacy values, so the next scan can start at this key.
        start = last.clone();
        let encoded: Vec<_> = rows
            .into_iter()
            .map(|(id, Json(vector))| {
                ensure!(
                    (vector.len() == LEGACY_DIMENSIONS || vector.len() == DIMENSIONS)
                        && vector.iter().all(|v| v.is_finite()),
                    "invalid legacy embedding for {table}/{id}"
                );
                let compressed = encode_floats(&mut compressor, &vector)
                    .with_context(|| format!("converting the legacy embedding {table}/{id}"))?;
                let restored = decode_floats(&mut decoder, &compressed, vector.len())
                    .with_context(|| format!("verifying the converted embedding {table}/{id}"))?;
                ensure!(
                    vector
                        .iter()
                        .zip(&restored)
                        .all(|(a, b)| a.to_bits() == b.to_bits()),
                    "lossless verification failed for {table}/{id}"
                );
                Ok((id, compressed))
            })
            .collect::<anyhow::Result<_>>()?;

        let mut update =
            QueryBuilder::<MySql>::new(format!("UPDATE {table} SET embedding_zstd=CASE {key}"));
        for (id, compressed) in &encoded {
            update
                .push(" WHEN ")
                .push_bind(id)
                .push(" THEN ")
                .push_bind(compressed);
        }
        update.push(format!(
            " END,embedding=NULL WHERE embedding_zstd IS NULL AND {key} IN ("
        ));
        let mut ids = update.separated(",");
        for (id, _) in &encoded {
            ids.push_bind(id);
        }
        ids.push_unseparated(")");
        let written = update
            .build()
            .persistent(false)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        ensure!(
            written == encoded.len() as u64,
            "unexpected embedding conversion count for {table}"
        );
        tx.commit().await?;
        converted += written;
        if converted >= next_progress {
            tracing::info!(converted, table, "converting embeddings");
            next_progress += PROGRESS_INTERVAL;
        }
    }
    tracing::info!(table, converted, "embedding conversion complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_embedding_preserves_f32_bits() -> anyhow::Result<()> {
        let mut vector = vec![0.125; DIMENSIONS];
        vector[..5].copy_from_slice(&[-0.0, f32::from_bits(1), f32::MIN, f32::MAX, -0.0321]);
        let compressed = encode(&mut compressor()?, &vector)?;
        let mut decoder = Decompressor::new()?;
        let raw = decoder.decompress(&compressed, VECTOR_BYTES)?;
        assert_eq!(&raw[..FLOAT_BYTES], &(-0.0_f32).to_le_bytes());
        assert_eq!(
            decode(&mut decoder, &compressed)?
                .into_iter()
                .map(f32::to_bits)
                .collect::<Vec<_>>(),
            vector.into_iter().map(f32::to_bits).collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn stored_embedding_rejects_invalid_values_and_frames() -> anyhow::Result<()> {
        let mut compressor = compressor()?;
        assert!(encode(&mut compressor, &[0.0; DIMENSIONS - 1]).is_err());
        assert!(encode(&mut compressor, &[f32::INFINITY; DIMENSIONS]).is_err());
        let mut decoder = Decompressor::new()?;
        let wrong_size = compressor.compress(&[0; VECTOR_BYTES - 1])?;
        assert!(decode(&mut decoder, &wrong_size).is_err());
        let mut corrupted = encode(&mut compressor, &[0.0; DIMENSIONS])?;
        *corrupted.last_mut().unwrap() ^= 1;
        assert!(decode(&mut decoder, &corrupted).is_err());
        Ok(())
    }
}
