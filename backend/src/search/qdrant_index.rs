use std::{collections::HashMap, time::Duration};

use anyhow::Context;
use qdrant_client::{
    Payload, Qdrant,
    qdrant::{
        CollectionInfo, Condition, CreateCollectionBuilder, CreateFieldIndexCollectionBuilder,
        CreateVectorNameRequestBuilder, Datatype, DeletePointsBuilder,
        DenseVectorCreationConfigBuilder, Distance, FieldType, Filter, Fusion,
        HnswConfigDiffBuilder, Memory, PointId, PointStruct, PrefetchQueryBuilder, Query,
        QueryPointsBuilder, ScoredPoint, TextIndexParams, TextQuery, TextScoringParams,
        TextScoringType, TokenizerType, UpdateCollectionBuilder, UpsertPointsBuilder,
        VectorParamsBuilder, VectorParamsDiffBuilder, VectorParamsDiffMap, VectorsConfigBuilder,
        point_id::PointIdOptions, vectors_config, vectors_config_diff,
    },
};

use crate::{Value, embeddings, setting};

pub(super) const TEXT: &str = "search_text";
const VECTOR_MEMORY: Memory = Memory::Cold;
const HNSW_MEMORY: Memory = Memory::Cold;
const FIELD_INDEX_TIMEOUT: Duration = Duration::from_secs(180);

pub(super) fn connect() -> anyhow::Result<Qdrant> {
    Ok(
        Qdrant::from_url(&setting("QDRANT_GRPC_URL", "http://127.0.0.1:6334"))
            .api_key(
                std::env::var("QDRANT_API_KEY")
                    .ok()
                    .filter(|key| !key.is_empty()),
            )
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(15))
            .build()?,
    )
}

pub(super) async fn has_listing_text(client: &Qdrant, collection: &str) -> anyhow::Result<bool> {
    let info = client
        .collection_info(collection)
        .await?
        .result
        .with_context(|| format!("Qdrant collection information missing for {collection}"))?;
    Ok(info.payload_schema.contains_key(TEXT))
}

pub(super) async fn ensure(
    client: &Qdrant,
    collection: &str,
    exists: bool,
    vectors: bool,
    text_fields: &[&str],
    integer_fields: &[&str],
) -> anyhow::Result<()> {
    if !exists {
        let mut request = CreateCollectionBuilder::new(collection);
        if vectors {
            let mut config = VectorsConfigBuilder::default();
            config.add_named_vector_params(
                embeddings::MODEL,
                VectorParamsBuilder::new(embeddings::DIMENSIONS as u64, Distance::Cosine)
                    .datatype(Datatype::Turbo8)
                    .memory(VECTOR_MEMORY),
            );
            request = request.vectors_config(config).hnsw_config(
                HnswConfigDiffBuilder::default()
                    .memory(HNSW_MEMORY)
                    .inline_storage(false),
            );
        }
        client.create_collection(request).await?;
    }
    let info = client
        .collection_info(collection)
        .await?
        .result
        .ok_or_else(|| anyhow::anyhow!("Qdrant collection information missing for {collection}"))?;
    if vectors {
        if !has_current_vector(&info) {
            let request = CreateVectorNameRequestBuilder::new(
                collection,
                embeddings::MODEL,
                DenseVectorCreationConfigBuilder::new(
                    embeddings::DIMENSIONS as u64,
                    Distance::Cosine,
                )
                .datatype(Datatype::Turbo8),
            )
            .wait(true);
            client.create_vector_name(request).await?;
            let updated = client
                .collection_info(collection)
                .await?
                .result
                .context("Qdrant collection disappeared during embedding setup")?;
            ensure_embedding_storage(client, collection, &updated).await?;
        } else {
            ensure_embedding_storage(client, collection, &info).await?;
        }
    }
    for &field in text_fields {
        if info.payload_schema.get(field).is_some_and(|field| field.params.as_ref()
            .and_then(|params| params.index_params.as_ref())
            .is_some_and(|params| matches!(params, qdrant_client::qdrant::payload_index_params::IndexParams::TextIndexParams(text) if text.scoring.is_some())))
        {
            continue;
        }
        let request = CreateFieldIndexCollectionBuilder::new(collection, field, FieldType::Text)
            .field_index_params(TextIndexParams {
                tokenizer: TokenizerType::Word as i32,
                lowercase: Some(true),
                scoring: Some(TextScoringParams {
                    r#type: TextScoringType::Bm25 as i32,
                }),
                ..Default::default()
            });
        create_field_index(client, request, collection, field).await?;
    }
    for &field in integer_fields {
        if !info.payload_schema.contains_key(field) {
            let request =
                CreateFieldIndexCollectionBuilder::new(collection, field, FieldType::Integer);
            create_field_index(client, request, collection, field).await?;
        }
    }
    Ok(())
}

async fn create_field_index(
    client: &Qdrant,
    request: CreateFieldIndexCollectionBuilder,
    collection: &str,
    field: &str,
) -> anyhow::Result<()> {
    let mut config = client.config.clone();
    config.timeout = FIELD_INDEX_TIMEOUT;
    Qdrant::new(config)?
        .create_field_index(request.wait(true).timeout(FIELD_INDEX_TIMEOUT.as_secs()))
        .await
        .with_context(|| format!("building Qdrant field index {collection}.{field}"))?;
    Ok(())
}

fn embedding_vector(info: &CollectionInfo) -> Option<&qdrant_client::qdrant::VectorParams> {
    match info
        .config
        .as_ref()?
        .params
        .as_ref()?
        .vectors_config
        .as_ref()?
        .config
        .as_ref()?
    {
        vectors_config::Config::ParamsMap(vectors) => vectors.map.get(embeddings::MODEL),
        vectors_config::Config::Params(_) => None,
    }
}

fn has_current_vector(info: &CollectionInfo) -> bool {
    embedding_vector(info).is_some()
}

async fn ensure_embedding_storage(
    client: &Qdrant,
    collection: &str,
    info: &CollectionInfo,
) -> anyhow::Result<()> {
    let config = info
        .config
        .as_ref()
        .with_context(|| format!("Qdrant configuration missing for {collection}"))?;
    let vector = embedding_vector(info).with_context(|| {
        format!(
            "Qdrant collection {collection} is missing {}",
            embeddings::MODEL
        )
    })?;
    anyhow::ensure!(
        vector.datatype() == Datatype::Turbo8
            && vector.size == embeddings::DIMENSIONS as u64
            && vector.distance() == Distance::Cosine,
        "Qdrant collection {collection} has an incompatible {} vector",
        embeddings::MODEL
    );

    if vector.memory() == VECTOR_MEMORY
        && config
            .hnsw_config
            .is_some_and(|hnsw| hnsw.memory() == HNSW_MEMORY && !hnsw.inline_storage())
    {
        return Ok(());
    }

    let vectors = VectorParamsDiffMap::from(HashMap::from([(
        embeddings::MODEL.to_owned(),
        VectorParamsDiffBuilder::default()
            .memory(VECTOR_MEMORY)
            .build(),
    )]));
    client
        .update_collection(
            UpdateCollectionBuilder::new(collection)
                .vectors_config(vectors_config_diff::Config::ParamsMap(vectors))
                .hnsw_config(
                    HnswConfigDiffBuilder::default()
                        .memory(HNSW_MEMORY)
                        .inline_storage(false),
                ),
        )
        .await
        .with_context(|| {
            format!("Updating embedding storage for Qdrant collection {collection}")
        })?;
    Ok(())
}

pub(super) fn point(
    id: PointId,
    payload: Value,
    embedding: Option<Vec<f32>>,
) -> anyhow::Result<PointStruct> {
    let payload = Payload::try_from(payload)?;
    let vectors = embedding
        .filter(|vector| embeddings::valid_vector(vector))
        .map(|vector| HashMap::from([(embeddings::MODEL.to_owned(), vector)]))
        .unwrap_or_default();
    Ok(PointStruct::new(id, vectors, payload))
}

pub(super) async fn publish(
    client: &Qdrant,
    collection: &str,
    points: Vec<PointStruct>,
    removed: Vec<PointId>,
) -> anyhow::Result<()> {
    // Separate batches keep vector uploads within the gRPC message limit.
    const MAX_POINTS_PER_REQUEST: usize = 512;
    let mut writes = tokio::task::JoinSet::new();
    let mut points = points.into_iter();
    while points.len() > 0 {
        let batch: Vec<_> = points.by_ref().take(MAX_POINTS_PER_REQUEST).collect();
        let request = UpsertPointsBuilder::new(collection, batch).wait(true);
        let client = client.clone();
        writes.spawn(async move { client.upsert_points(request).await });
    }
    while let Some(result) = writes.join_next().await {
        result??;
    }
    if !removed.is_empty() {
        client
            .delete_points(
                DeletePointsBuilder::new(collection)
                    .points(removed)
                    .wait(true),
            )
            .await?;
    }
    Ok(())
}

pub(crate) fn numeric_id(id: Option<PointId>) -> Option<i64> {
    match id?.point_id_options? {
        PointIdOptions::Num(id) => i64::try_from(id).ok(),
        PointIdOptions::Uuid(_) => None,
    }
}

fn text_query(query: &str) -> Query {
    Query::new_text(TextQuery {
        query: query.into(),
        scoring: None,
    })
}

pub(super) async fn lexical(
    client: &Qdrant,
    collection: &str,
    field: &str,
    query: &str,
    limit: usize,
    all_terms: bool,
    payload: bool,
) -> anyhow::Result<Vec<ScoredPoint>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut request = QueryPointsBuilder::new(collection)
        .query(text_query(query))
        .using(field)
        .limit(limit as u64)
        .with_payload(payload);
    if all_terms {
        request = request.filter(Filter::must([Condition::matches_text(field, query)]));
    }
    Ok(client.query(request).await?.result)
}

pub(super) async fn hybrid(
    client: &Qdrant,
    collection: &str,
    query: &str,
    vector: Vec<f32>,
) -> anyhow::Result<Vec<ScoredPoint>> {
    let request = QueryPointsBuilder::new(collection)
        .prefetch(vec![
            PrefetchQueryBuilder::default()
                .query(text_query(query))
                .using(TEXT)
                .limit(32u64)
                .build(),
            PrefetchQueryBuilder::default()
                .query(Query::new_nearest(vector))
                .using(embeddings::MODEL)
                .score_threshold(0.75_f32)
                .limit(32u64)
                .build(),
        ])
        .query(Query::new_fusion(Fusion::Rrf))
        .with_payload(true)
        .limit(12u64);
    Ok(client.query(request).await?.result)
}
