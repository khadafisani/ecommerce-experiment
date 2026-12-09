use std::{
    borrow::Cow,
    fmt::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use super::extractor::{Entities, Task};
use anyhow::{Context, Result, ensure};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
};
use openvino::{
    Core, DeviceType, ElementType, InferRequest, PartialShape, PropertyKey, RwPropertyKey, Shape,
};
use ort::{
    session::Session,
    value::{DynValue, Tensor},
};

mod tokenizer;
use tokenizer::SchemaTokenizer;

const ENCODER_TOKENS: usize = 256;
const HIDDEN_SIZE: usize = 768;

pub(super) struct LocalExtractor {
    assets: PathBuf,
    engine: Arc<Mutex<Option<Engine>>>,
}

impl LocalExtractor {
    pub(super) fn new() -> Self {
        let assets = std::env::var_os("GLINER_ASSET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("gliner-assets"));
        Self {
            assets,
            engine: Arc::new(Mutex::new(None)),
        }
    }

    pub(super) async fn extract(&self, task: Task, texts: Vec<String>) -> Result<Vec<Entities>> {
        let engine = Arc::clone(&self.engine);
        let assets = self.assets.clone();
        tokio::task::spawn_blocking(move || {
            let mut engine = engine.lock().expect("GLiNER inference lock");
            let model = match engine.as_mut() {
                Some(model) => model,
                None => engine.insert(Engine::load(&assets)?),
            };
            model.extract(task, &texts)
        })
        .await?
    }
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

struct Engine {
    core: Core,
    tokenizer: SchemaTokenizer,
    encoder_path: PathBuf,
    encoder: InferRequest,
    long_encoder: Option<(usize, InferRequest)>,
    boundary: Session,
}

impl Engine {
    fn load(assets: &Path) -> Result<Self> {
        let assets = std::path::absolute(assets)?;
        let model = assets.join("model");
        let dll = assets.join("openvino").join("openvino_c.dll");
        // Load the matching OpenVINO DLL set from its own directory before openvino-sys binds to it.
        let _runtime = unsafe {
            Library::load_with_flags(
                &dll,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        }
        .with_context(|| format!("loading {}; run setup-gliner.ps1", dll.display()))?;
        openvino_sys::library::load_from(&dll).map_err(anyhow::Error::msg)?;
        let mut core = Core::new()?;
        let cache = assets.join("cache");
        std::fs::create_dir_all(&cache)?;
        core.set_property(
            &DeviceType::GPU,
            &RwPropertyKey::CacheDir,
            &cache.to_string_lossy(),
        )?;
        let tokenizer = SchemaTokenizer::load(&model.join("tokenizer.json"))?;
        let encoder_path = model.join("int8/openvino_model.xml");
        let encoder = open_encoder(&mut core, &encoder_path, ENCODER_TOKENS)?;
        let boundary = Session::builder(&crate::model_runtime::environment()?)?
            .with_intra_threads(4)
            .map_err(ort::Error::<()>::from)?
            .commit_from_file(model.join("onnx/boundary.onnx"))?;
        tracing::info!(
            device = "openvino:GPU",
            "INT8 GLiNER encoder and CPU boundary ready"
        );
        Ok(Self {
            core,
            tokenizer,
            encoder_path,
            encoder,
            long_encoder: None,
            boundary,
        })
    }

    fn extract(&mut self, task: Task, texts: &[String]) -> Result<Vec<Entities>> {
        let mut prompt = String::from("entities");
        for (label, description) in task.descriptions() {
            write!(prompt, " [DESCRIPTION] {label}: {description}")?;
        }
        texts
            .iter()
            .map(|text| self.extract_one(task, text, &prompt))
            .collect()
    }

    fn extract_one(&mut self, task: Task, text: &str, prompt: &str) -> Result<Entities> {
        let normalized = if text.ends_with(['.', '!', '?']) {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(format!("{text}."))
        };
        let mut record = self
            .tokenizer
            .encode(&normalized, prompt, task.descriptions())?;
        let words = &record.word_positions;
        let queries = &record.query_positions;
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
                self.long_encoder = Some((
                    width,
                    open_encoder(&mut self.core, &self.encoder_path, width)?,
                ));
            }
            let (width, encoder) = self
                .long_encoder
                .as_mut()
                .context("missing extended encoder")?;
            (*width, encoder)
        };
        record.input_ids.resize(width, 0);
        let mut attention_mask = vec![0_i64; width];
        attention_mask[..length].fill(1);
        let shape = Shape::new(&[1, width as i64])?;
        let mut ids = openvino::Tensor::new(ElementType::I64, &shape)?;
        ids.get_data_mut::<i64>()?
            .copy_from_slice(&record.input_ids);
        let mut mask = openvino::Tensor::new(ElementType::I64, &shape)?;
        mask.get_data_mut::<i64>()?.copy_from_slice(&attention_mask);
        encoder.set_tensor("input_ids", &ids)?;
        encoder.set_tensor("attention_mask", &mask)?;
        encoder.infer().context("INT8 GLiNER encoder inference")?;
        let encoded = encoder.get_output_tensor()?;
        ensure!(
            encoded.get_element_type()? == ElementType::F32
                && encoded.get_shape()?.get_dimensions() == [1, width as i64, HIDDEN_SIZE as i64],
            "unexpected INT8 GLiNER encoder output"
        );
        let hidden = encoded.get_data::<f32>()?;
        let gather = |positions: &[usize]| -> Result<Vec<f32>> {
            let mut output = Vec::with_capacity(positions.len() * HIDDEN_SIZE);
            for &index in positions {
                ensure!(index < length, "GLiNER token position is out of range");
                let start = index * HIDDEN_SIZE;
                output.extend_from_slice(&hidden[start..start + HIDDEN_SIZE]);
            }
            Ok(output)
        };
        let scores = self.boundary.run(ort::inputs![
            "token_states" => Tensor::from_array(([1, words.len(), HIDDEN_SIZE], gather(words)?))?,
            "text_mask" => Tensor::from_array(([1, words.len()], vec![true; words.len()]))?,
            "query_states" => Tensor::from_array(([1, queries.len(), HIDDEN_SIZE], gather(queries)?))?,
            "query_mask" => Tensor::from_array(([1, queries.len()], vec![true; queries.len()]))?,
        ]).context("Fastino boundary inference")?;
        decode(task, text, &record.word_offsets, &scores)
    }
}

fn open_encoder(core: &mut Core, path: &Path, tokens: usize) -> Result<InferRequest> {
    let weights = path.with_extension("bin");
    let mut model = core
        .read_model_from_file(
            path.to_str().context("GLiNER IR path must be UTF-8")?,
            weights
                .to_str()
                .context("GLiNER weights path must be UTF-8")?,
        )
        .context("loading the INT8 GLiNER IR; run setup-gliner.ps1")?;
    let shape = PartialShape::new_static(2, &[1, tokens as i64])?;
    model.reshape(&[("input_ids", &shape), ("attention_mask", &shape)])?;
    let compiled = core.compile_model(&model, DeviceType::GPU)?;
    let device = compiled.get_property(&PropertyKey::Other("EXECUTION_DEVICES".into()))?;
    ensure!(
        device.starts_with("GPU") && !device.contains("CPU"),
        "unexpected GLiNER device {device}"
    );
    Ok(compiled.create_infer_request()?)
}

fn decode(
    task: Task,
    text: &str,
    words: &[(usize, usize)],
    scores: &ort::session::SessionOutputs<'_>,
) -> Result<Entities> {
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
    let mut fields = Entities::default();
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
        let field = match label {
            "brand" => &mut fields.brand,
            "product" => &mut fields.product,
            "product_type" => &mut fields.product_type,
            "compatibility" => &mut fields.compatibility,
            "option" => &mut fields.option,
            _ => anyhow::bail!("unexpected GLiNER label {label}"),
        };
        *field = best.map(str::to_owned);
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::extractor::Extractor;

    #[tokio::test]
    #[ignore = "requires setup-gliner.ps1 and an Intel GPU"]
    async fn extracts_on_openvino_without_a_worker() -> Result<()> {
        let mut extractor = Extractor::Local(LocalExtractor::new());
        let product = "Apple iPhone 15 Pro Max".to_owned();
        let extended = format!("{}{product}", "x ".repeat(244));
        let results = extractor
            .extract(Task::Product, &[product, extended])
            .await?;
        for result in results {
            assert_eq!(result.brand.as_deref(), Some("Apple"));
            assert_eq!(result.product.as_deref(), Some("iPhone 15 Pro Max"));
        }
        let results = extractor
            .extract(Task::Query, &["samsung galaxy s24".into()])
            .await?;
        assert_eq!(results[0].brand.as_deref(), Some("samsung"));
        assert_eq!(results[0].product.as_deref(), Some("galaxy s24"));
        Ok(())
    }
}
