use std::{collections::HashMap, time::Duration};

use anyhow::Context;
use qdrant_client::{
    Payload, Qdrant,
    qdrant::{
        CollectionInfo, Condition, CreateCollectionBuilder, CreateFieldIndexCollectionBuilder,
        CreateVectorNameRequestBuilder, Datatype, DeletePointsBuilder,
        DeleteVectorNameRequestBuilder, DenseVectorCreationConfigBuilder, Distance, FieldType,
        Filter, Fusion, HnswConfigDiffBuilder, IndexingAlgorithm, IndexingEffort,
        Memory::{self, Cold},
        PointId, PointStruct, PointVectors, PointsIdsList, PointsSelector, PointsUpdateOperation,
        PrefetchQueryBuilder, QuantizationSearchParamsBuilder, Query, QueryPointsBuilder,
        RescoringStrategy, ScoredPoint, SearchParams, SearchParamsBuilder, TextIndexParams,
        TextQuery, TextScoringParams, TextScoringType, TokenizerType, TurboQuantBitSize,
        TurboQuantizationBuilder, UpdateBatchPointsBuilder, UpdateCollectionBuilder, UpdateMode,
        UpdatePointVectorsBuilder, VectorParamsBuilder, VectorParamsDiffBuilder,
        VectorParamsDiffMap, VectorsConfigBuilder,
        point_id::PointIdOptions,
        points_selector::PointsSelectorOneOf,
        points_update_operation::{Operation, OverwritePayload, PointStructList},
        quantization_config::Quantization,
        vectors_config, vectors_config_diff,
    },
};

use crate::{Value, embeddings, setting};

pub(super) const TEXT: &str = "search_text";
const VECTOR_MEMORY: Memory = Memory::Cold;
const HNSW_MEMORY: Memory = Memory::Cold;
const FIELD_INDEX_TIMEOUT: Duration = Duration::from_secs(180);
const QUANTIZATION_OVERSAMPLING: f64 = 3.0;

pub(crate) fn connect() -> anyhow::Result<Qdrant> {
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
    Ok(info.payload_schema.contains_key(TEXT)
        && ["is_available", "is_stock_available"]
            .iter()
            .all(|field| info.payload_schema.contains_key(*field)))
}

pub(super) async fn ensure(
    client: &Qdrant,
    collection: &str,
    exists: bool,
    vectors: bool,
    text_fields: &[&str],
    integer_fields: &[&str],
    boolean_fields: &[&str],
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
            request = request
                .vectors_config(config)
                .hnsw_config(hnsw_config())
                .quantization_config(turbo_quantization())
                .rescoring_strategy(RescoringStrategy::RescoringByShard);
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
    for field in ["shop", "category", "lowest_price", "stock_price"] {
        if info.payload_schema.contains_key(field) {
            client
                .delete_field_index(
                    qdrant_client::qdrant::DeleteFieldIndexCollectionBuilder::new(
                        collection, field,
                    )
                    .wait(true),
                )
                .await?;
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
    for &field in boolean_fields {
        if !info.payload_schema.contains_key(field) {
            let request =
                CreateFieldIndexCollectionBuilder::new(collection, field, FieldType::Bool);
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

fn hnsw_config() -> HnswConfigDiffBuilder {
    HnswConfigDiffBuilder::default()
        .memory(HNSW_MEMORY)
        .inline_storage(true)
        .indexing_algorithm(IndexingAlgorithm::Auto)
        .indexing_effort(IndexingEffort::Medium)
}

fn turbo_quantization() -> TurboQuantizationBuilder {
    TurboQuantizationBuilder::new()
        .bits(TurboQuantBitSize::Bits1)
        .memory(Cold)
}

fn has_turbo_quantization(info: &CollectionInfo) -> bool {
    info.config
        .as_ref()
        .and_then(|config| config.quantization_config.as_ref())
        .and_then(|config| config.quantization)
        .is_some_and(|quantization| match quantization {
            Quantization::Turboquant(turbo) => {
                turbo.bits() == TurboQuantBitSize::Bits1 && turbo.memory() == Cold
            }
            _ => false,
        })
}

fn has_hnsw_config(info: &CollectionInfo) -> bool {
    info.config
        .as_ref()
        .and_then(|config| config.hnsw_config.as_ref())
        .is_some_and(|hnsw| {
            hnsw.memory() == HNSW_MEMORY
                && hnsw.inline_storage()
                && hnsw.indexing_algorithm() == IndexingAlgorithm::Auto
                && hnsw.indexing_effort() == IndexingEffort::Medium
        })
}

fn has_rescoring_strategy(info: &CollectionInfo) -> bool {
    info.config
        .as_ref()
        .is_some_and(|config| config.rescoring_strategy() == RescoringStrategy::RescoringByShard)
}

async fn ensure_embedding_storage(
    client: &Qdrant,
    collection: &str,
    info: &CollectionInfo,
) -> anyhow::Result<()> {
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
        && has_turbo_quantization(info)
        && has_hnsw_config(info)
        && has_rescoring_strategy(info)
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
                .hnsw_config(hnsw_config())
                .quantization_config(turbo_quantization())
                .rescoring_strategy(RescoringStrategy::RescoringByShard),
        )
        .await
        .with_context(|| {
            format!("Updating embedding storage for Qdrant collection {collection}")
        })?;
    Ok(())
}

pub(super) fn point(id: PointId, payload: Value) -> anyhow::Result<PointStruct> {
    let payload = Payload::try_from(payload)?;
    Ok(PointStruct::new(
        id,
        HashMap::<String, Vec<f32>>::new(),
        payload,
    ))
}

pub(crate) fn vector(id: PointId, embedding: Vec<f32>) -> anyhow::Result<PointVectors> {
    anyhow::ensure!(
        embeddings::valid_vector(&embedding),
        "invalid {} embedding",
        embeddings::MODEL
    );
    Ok(PointVectors {
        id: Some(id),
        vectors: Some(HashMap::from([(embeddings::MODEL.to_owned(), embedding)]).into()),
    })
}

pub(super) async fn publish_payloads(
    client: &Qdrant,
    collection: &str,
    points: Vec<PointStruct>,
    removed: Vec<PointId>,
) -> anyhow::Result<()> {
    // Insert-only creates missing points without replacing existing vectors. A
    // follow-up payload overwrite updates existing points while preserving vectors.
    const MAX_POINTS_PER_REQUEST: usize = 256;
    for chunk in points.chunks(MAX_POINTS_PER_REQUEST) {
        let mut operations = Vec::with_capacity(chunk.len() + 1);
        operations.push(PointsUpdateOperation {
            operation: Some(Operation::Upsert(PointStructList {
                points: chunk.to_vec(),
                update_mode: Some(UpdateMode::InsertOnly as i32),
                ..Default::default()
            })),
        });
        operations.extend(chunk.iter().map(|point| {
            let payload: HashMap<_, _> = point.payload.clone().into();
            let ids = vec![point.id.clone().unwrap_or_default()];
            PointsUpdateOperation {
                operation: Some(Operation::OverwritePayload(OverwritePayload {
                    payload,
                    points_selector: Some(PointsSelector {
                        points_selector_one_of: Some(PointsSelectorOneOf::Points(PointsIdsList {
                            ids,
                        })),
                    }),
                    ..Default::default()
                })),
            }
        }));
        client
            .update_points_batch(UpdateBatchPointsBuilder::new(collection, operations).wait(true))
            .await?;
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

pub(crate) async fn update_vectors(
    client: &Qdrant,
    collection: &str,
    points: Vec<PointVectors>,
) -> anyhow::Result<()> {
    const MAX_POINTS_PER_REQUEST: usize = 512;
    for chunk in points.chunks(MAX_POINTS_PER_REQUEST) {
        client
            .update_vectors(UpdatePointVectorsBuilder::new(collection, chunk.to_vec()).wait(true))
            .await?;
    }
    Ok(())
}

pub(crate) async fn delete_vector_name(
    client: &Qdrant,
    collection: &str,
    vector_name: &str,
) -> anyhow::Result<()> {
    client
        .delete_vector_name(DeleteVectorNameRequestBuilder::new(collection, vector_name).wait(true))
        .await?;
    Ok(())
}

pub(crate) fn numeric_id(id: Option<PointId>) -> Option<i64> {
    match id?.point_id_options? {
        PointIdOptions::Num(id) => i64::try_from(id).ok(),
        PointIdOptions::Uuid(_) => None,
    }
}

pub(crate) fn rescore_params() -> SearchParams {
    SearchParamsBuilder::default()
        .quantization(
            QuantizationSearchParamsBuilder::default()
                .ignore(false)
                .rescore(true)
                .oversampling(QUANTIZATION_OVERSAMPLING),
        )
        .build()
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
    offset: usize,
    all_terms: bool,
    payload: bool,
    available_only: bool,
) -> anyhow::Result<Vec<ScoredPoint>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let mut request = QueryPointsBuilder::new(collection)
        .query(text_query(query))
        .using(field)
        .limit(limit as u64)
        .offset(offset as u64)
        .with_payload(payload);
    let mut conditions = Vec::new();
    if all_terms {
        conditions.push(Condition::matches_text(field, query));
    }
    if available_only {
        conditions.push(Condition::matches("is_available", true));
    }
    if !conditions.is_empty() {
        request = request.filter(Filter::must(conditions));
    }
    Ok(client.query(request).await?.result)
}

pub(super) async fn hybrid(
    client: &Qdrant,
    collection: &str,
    query: &str,
    vector: Vec<f32>,
    limit: usize,
    offset: usize,
    payload: bool,
    available_only: bool,
) -> anyhow::Result<Vec<ScoredPoint>> {
    let prefetch_limit = (offset + limit).max(32) as u64;
    let available = Filter::must([Condition::matches("is_available", true)]);
    let mut request = QueryPointsBuilder::new(collection)
        .prefetch(vec![
            PrefetchQueryBuilder::default()
                .query(text_query(query))
                .using(TEXT)
                .limit(prefetch_limit)
                .filter(available.clone())
                .build(),
            PrefetchQueryBuilder::default()
                .query(Query::new_nearest(vector))
                .using(embeddings::MODEL)
                .params(rescore_params())
                .score_threshold(0.80_f32)
                .limit(prefetch_limit)
                .filter(available.clone())
                .build(),
        ])
        .query(Query::new_fusion(Fusion::Rrf))
        .with_payload(payload)
        .limit(limit as u64)
        .offset(offset as u64);
    if available_only {
        request = request.filter(available);
    }
    Ok(client.query(request).await?.result)
}
