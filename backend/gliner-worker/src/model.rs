use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use anyhow::{Context, Result, ensure};
use gliner25_rs::{SchemaTask, SchemaTransformer};
use ort::{
    environment::Environment,
    memory::DeviceType,
    session::Session,
    value::{DynValue, Tensor},
};
use serde::Deserialize;

const ENCODER_TOKENS: usize = 256;
const HIDDEN_SIZE: usize = 768;
const OPENVINO: &str = "OpenVINOExecutionProvider";

// Keep the plugin's ORT environment alive until process exit on Windows.
static PLUGIN_ENVIRONMENT: OnceLock<Arc<Environment>> = OnceLock::new();

pub(crate) type Fields = BTreeMap<&'static str, String>;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Task {
    Product,
    Variant,
    Query,
}

impl Task {
    fn descriptions(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Product => &[
                ("brand", "Brand or manufacturer of the item being sold"),
                (
                    "product",
                    "Specific name or model of the item being sold, including the model number and generation",
                ),
                (
                    "product_type",
                    "Type of item being sold, such as running shorts, smartphone, or phone case",
                ),
                (
                    "compatibility",
                    "Name or model of a different item that the sold item fits or is compatible with",
                ),
            ],
            Self::Variant => &[(
                "option",
                "Variant value, such as color, size, storage capacity, or condition",
            )],
            Self::Query => &[
                ("brand", "Brand the shopper is looking for"),
                (
                    "product",
                    "Name or model the shopper is looking for, even when misspelled",
                ),
                ("product_type", "Type of product the shopper is looking for"),
            ],
        }
    }
}

pub(crate) struct Engine {
    tokenizer: SchemaTransformer,
    encoder_path: PathBuf,
    encoder: Session,
    long_encoder: Option<(usize, Session)>,
    boundary: Session,
}

impl Engine {
    pub(crate) fn load(assets: &Path) -> Result<Self> {
        let assets = assets.canonicalize().with_context(|| {
            format!(
                "GLiNER assets not found at {}, run gliner-worker/setup.ps1",
                assets.display()
            )
        })?;
        let runtime = assets.join("runtime");
        let model = assets.join("model");
        ort::init_from(runtime.join("onnxruntime.dll"))?
            .with_name("tosca-gliner")
            .commit();
        let environment = Environment::current()?;
        environment
            .register_ep_library(
                "openvino_ep",
                runtime.join("onnxruntime_providers_openvino_plugin.dll"),
            )
            .context("registering the OpenVINO plugin")?;
        PLUGIN_ENVIRONMENT
            .set(environment)
            .map_err(|_| anyhow::anyhow!("OpenVINO environment already initialized"))?;

        let tokenizer = SchemaTransformer::from_tokenizer_file(&model.join("tokenizer.json"))?;
        let encoder_path = model.join("onnx/encoder.onnx");
        let encoder = open_gpu(&encoder_path, Some(ENCODER_TOKENS))?;
        let boundary = open_gpu(&model.join("onnx/boundary.onnx"), None)?;
        Ok(Self {
            tokenizer,
            encoder_path,
            encoder,
            long_encoder: None,
            boundary,
        })
    }

    pub(crate) fn extract(&mut self, task: Task, texts: &[String]) -> Result<Vec<Fields>> {
        let descriptions: Vec<_> = task
            .descriptions()
            .iter()
            .map(|&(label, description)| (label.to_owned(), description.to_owned()))
            .collect();
        let schema = [SchemaTask::Entities(
            descriptions
                .iter()
                .map(|(label, _)| label.clone())
                .collect(),
        )];
        let descriptions = [descriptions];
        texts
            .iter()
            .map(|text| self.extract_one(task, text, &schema, &descriptions))
            .collect()
    }

    fn extract_one(
        &mut self,
        task: Task,
        text: &str,
        schema: &[SchemaTask],
        descriptions: &[Vec<(String, String)>],
    ) -> Result<Fields> {
        let normalized = if text.ends_with(['.', '!', '?']) {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(format!("{text}."))
        };
        let mut record =
            self.tokenizer
                .transform_with_descriptions(&normalized, schema, descriptions)?;
        let words = record.word_first_positions();
        let (queries, _) = record.query_markers();
        ensure!(
            queries.len() == task.descriptions().len() && !words.is_empty(),
            "invalid GLiNER token routing"
        );

        let length = record.input_ids.len();
        let (width, encoder) = if length <= ENCODER_TOKENS {
            (ENCODER_TOKENS, &mut self.encoder)
        } else {
            if self
                .long_encoder
                .as_ref()
                .is_none_or(|(width, _)| *width < length)
            {
                let width = length.next_power_of_two();
                self.long_encoder = None;
                self.long_encoder = Some((width, open_gpu(&self.encoder_path, Some(width))?));
            }
            let (width, encoder) = self
                .long_encoder
                .as_mut()
                .context("missing extended encoder")?;
            (*width, encoder)
        };
        record.input_ids.resize(width, 0);
        record.attention_mask.resize(width, 0);
        let encoded = encoder
            .run(ort::inputs![
                "input_ids" => Tensor::from_array(([1, width], record.input_ids))?,
                "attention_mask" => Tensor::from_array(([1, width], record.attention_mask))?,
            ])
            .context("Fastino encoder inference")?;
        let (shape, hidden) = encoded
            .get("hidden_states")
            .context("missing hidden_states")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            shape.as_ref() == [1, width as i64, HIDDEN_SIZE as i64],
            "unexpected Fastino encoder output shape"
        );
        let gather = |positions: &[i64]| -> Result<Vec<f32>> {
            let mut output = Vec::with_capacity(positions.len() * HIDDEN_SIZE);
            for &position in positions {
                let index = usize::try_from(position)?;
                ensure!(index < length, "GLiNER token position is out of range");
                let start = index * HIDDEN_SIZE;
                output.extend_from_slice(&hidden[start..start + HIDDEN_SIZE]);
            }
            Ok(output)
        };
        let scores = self.boundary.run(ort::inputs![
            "token_states" => Tensor::from_array(([1, words.len(), HIDDEN_SIZE], gather(&words)?))?,
            "text_mask" => Tensor::from_array(([1, words.len()], vec![true; words.len()]))?,
            "query_states" => Tensor::from_array(([1, queries.len(), HIDDEN_SIZE], gather(&queries)?))?,
            "query_mask" => Tensor::from_array(([1, queries.len()], vec![true; queries.len()]))?,
        ]).context("Fastino boundary inference")?;
        decode(task, text, &record.word_to_char_maps, &scores)
    }
}

fn open_gpu(path: &Path, tokens: Option<usize>) -> Result<Session> {
    let environment = PLUGIN_ENVIRONMENT
        .get()
        .context("OpenVINO environment has not been initialized")?;
    let gpu = environment
        .devices()
        .find(|device| {
            matches!(device.ep(), Ok(OPENVINO)) && device.hardware_device().ty() == DeviceType::GPU
        })
        .context("no Intel GPU exposed by the OpenVINO plugin")?;
    let options = [(
        format!("{OPENVINO}.load_config"),
        r#"{"GPU":{"INFERENCE_PRECISION_HINT":"f32"}}"#.to_owned(),
    )];
    let mut builder = Session::builder()?
        .with_intra_threads(4)
        .map_err(ort::Error::<()>::from)?
        .with_memory_pattern(false)
        .map_err(ort::Error::<()>::from)?
        .with_devices([gpu], Some(&options))
        .map_err(ort::Error::<()>::from)?
        .with_config_entry("session.disable_cpu_ep_fallback", "1")
        .map_err(ort::Error::<()>::from)?;
    if let Some(tokens) = tokens {
        builder = builder
            .with_dimension_override("batch", 1)
            .map_err(ort::Error::<()>::from)?
            .with_dimension_override("sequence", tokens as i64)
            .map_err(ort::Error::<()>::from)?;
    }
    builder
        .commit_from_file(path)
        .with_context(|| format!("compiling {} for OpenVINO GPU", path.display()))
}

fn decode(
    task: Task,
    text: &str,
    words: &[(usize, usize)],
    scores: &ort::session::SessionOutputs<'_>,
) -> Result<Fields> {
    let output = |name: &str| -> Result<&DynValue> {
        scores
            .get(name)
            .with_context(|| format!("missing GLiNER output {name}"))
    };
    let (shape, logits) = output("pair_logits")?.try_extract_tensor::<f32>()?;
    let (_, spans) = output("candidate_indices")?.try_extract_tensor::<i64>()?;
    let (_, valid) = output("candidate_valid")?.try_extract_tensor::<bool>()?;
    let (_, nulls) = output("null_logits")?.try_extract_tensor::<f32>()?;
    let labels = task.descriptions();
    ensure!(
        shape.len() == 3
            && shape[0] == 1
            && shape[1] == labels.len() as i64
            && valid.len() == logits.len()
            && spans.len() == 2 * logits.len()
            && nulls.len() == labels.len(),
        "unexpected GLiNER boundary output shapes"
    );

    let count = shape[2] as usize;
    let mut fields = Fields::new();
    for (query, &(label, _)) in labels.iter().enumerate() {
        // In logit space the model's confidence and abstention thresholds of 0.5 are zero.
        ensure!(nulls[query].is_finite(), "non-finite GLiNER null score");
        if nulls[query] > 0.0 {
            continue;
        }
        let mut best = None;
        let mut score = f32::NEG_INFINITY;
        for index in query * count..(query + 1) * count {
            if !valid[index] {
                continue;
            }
            let candidate = logits[index];
            ensure!(candidate.is_finite(), "non-finite GLiNER candidate score");
            if candidate < 0.0 || candidate <= score {
                continue;
            }
            let start = spans[2 * index] as usize;
            let end = spans[2 * index + 1] as usize;
            if start >= end || end > words.len() {
                continue;
            }
            let range = words[start].0..words[end - 1].1.min(text.len());
            if let Some(span) = text
                .get(range)
                .map(str::trim)
                .filter(|span| !span.is_empty())
            {
                best = Some(span);
                score = candidate;
            }
        }
        if let Some(span) = best {
            fields.insert(label, span.to_owned());
        }
    }
    Ok(fields)
}
