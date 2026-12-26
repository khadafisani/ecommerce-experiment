use std::{
    env,
    ffi::{CString, c_char},
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    slice,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
};
use sha2::{Digest, Sha256};

use super::super::{BATCH_SIZE, DIMENSIONS, Device};

#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    unsafe_op_in_unsafe_fn,
    clippy::all
)]
#[path = "ffi.rs"]
mod ffi;

const CONTEXT: usize = 8192;
const MAX_TOKENS: usize = 384;
const DLL_FLAGS: u32 = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
static API: Mutex<Option<Arc<Api>>> = Mutex::new(None);

struct Api {
    llama: ffi::Llama,
    ggml: Library,
}

impl Api {
    fn load(directory: &Path) -> Result<Arc<Self>> {
        let mut state = API
            .lock()
            .map_err(|_| anyhow::anyhow!("llama.cpp initialization lock poisoned"))?;
        if let Some(api) = state.as_ref() {
            return Ok(Arc::clone(api));
        }
        for (name, hash) in [
            (
                "llama.dll",
                "b11c40a2f15566d0b77ec9812bd911284ee0a1e4ce295d56be11fea28e78a061",
            ),
            (
                "ggml.dll",
                "ed0246c6e74f82fb48ccdd786782bfb37ff03faf3dd47899ca74e7250835ca1e",
            ),
        ] {
            let file = directory.join(name);
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            ensure!(
                hex::encode(Sha256::digest(bytes)) == hash,
                "incompatible {name}; use the pinned Prism Vulkan release"
            );
        }
        let path = CString::new(
            directory
                .to_str()
                .context("llama.cpp directory must be UTF-8")?,
        )?;
        // Keep both DLL handles alive for the process. The GGML registry is process-wide.
        let api = unsafe {
            let ggml = Library::load_with_flags(directory.join("ggml.dll"), DLL_FLAGS)
                .context("loading ggml.dll")?;
            let library = Library::load_with_flags(directory.join("llama.dll"), DLL_FLAGS)
                .context("loading llama.dll")?;
            let llama = ffi::Llama::from_library(library)?;
            let load = ggml
                .get::<unsafe extern "C" fn(*const c_char)>(b"ggml_backend_load_all_from_path")?;
            load(path.as_ptr());
            llama.llama_backend_init();
            Arc::new(Self { llama, ggml })
        };
        *state = Some(Arc::clone(&api));
        Ok(api)
    }
}

pub(in crate::embeddings) struct Engine {
    api: Arc<Api>,
    model: NonNull<ffi::llama_model>,
    context: Option<NonNull<ffi::llama_context>>,
    batch: Option<ffi::llama_batch>,
}

// The handles are owned by one engine and are never accessed concurrently. Calls
// are serialized by Embedder's mutex, and llama.cpp owns its own device workers.
unsafe impl Send for Engine {}

impl Engine {
    pub(in crate::embeddings) fn load(device: Device) -> Result<Self> {
        let directory = env::var_os("GRANITE_LLAMA_DIR")
            .or_else(|| env::var_os("GEMMA_LLAMA_DIR"))
            .map(PathBuf::from)
            .context("set GRANITE_LLAMA_DIR to the pinned Prism llama.cpp Vulkan release")?;
        let directory = std::path::absolute(directory)?;
        let path = env::var_os("GRANITE_MODEL_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("embedding-assets/granite-q8.gguf")
            });
        let path = CString::new(path.to_str().context("Granite model path must be UTF-8")?)?;
        let api = Api::load(&directory)?;
        // Every by-value C struct here comes from the same release as the runtime DLLs.
        unsafe {
            let mut params = api.llama.llama_model_default_params();
            let mut devices = [ptr::null_mut(); 2];
            if device == Device::Vulkan {
                let lookup =
                    api.ggml
                        .get::<unsafe extern "C" fn(*const c_char) -> ffi::ggml_backend_dev_t>(
                            b"ggml_backend_dev_by_name",
                        )?;
                devices[0] = lookup(c"Vulkan0".as_ptr());
                ensure!(!devices[0].is_null(), "llama.cpp Vulkan0 is unavailable");
                params.n_gpu_layers = 99;
            } else {
                params.n_gpu_layers = 0;
            }
            params.devices = devices.as_mut_ptr();
            let model = NonNull::new(api.llama.llama_model_load_from_file(path.as_ptr(), params))
                .context("loading the Granite Q8_0 GGUF")?;
            let mut engine = Self {
                api,
                model,
                context: None,
                batch: None,
            };
            let llama = &engine.api.llama;
            ensure!(
                llama.llama_model_n_embd_out(model.as_ptr()) == DIMENSIONS as i32,
                "expected the 384d Granite embedding"
            );
            let mut config = llama.llama_context_default_params();
            config.n_ctx = CONTEXT as u32;
            config.n_batch = CONTEXT as u32;
            config.n_ubatch = CONTEXT as u32;
            config.n_seq_max = BATCH_SIZE as u32;
            config.embeddings = true;
            config.kv_unified = true;
            config.pooling_type = ffi::llama_pooling_type_LLAMA_POOLING_TYPE_CLS;
            config.type_k = ffi::ggml_type_GGML_TYPE_F32;
            config.type_v = ffi::ggml_type_GGML_TYPE_F32;
            engine.context = Some(
                NonNull::new(llama.llama_init_from_model(model.as_ptr(), config))
                    .context("creating the Granite inference context")?,
            );
            engine.batch = Some(llama.llama_batch_init(CONTEXT as i32, 0, BATCH_SIZE as i32));
            Ok(engine)
        }
    }
    pub(in crate::embeddings) fn embed(&mut self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        ensure!(
            !inputs.is_empty() && inputs.len() <= BATCH_SIZE,
            "invalid Granite batch size"
        );
        let model = self.model.as_ptr();
        let context = self.context.context("missing Granite context")?.as_ptr();
        let batch = self.batch.as_mut().context("missing Granite batch")?;
        let llama = &self.api.llama;
        // Every batch slot owns storage for one sequence ID. Each position below
        // is at most MAX_TOKENS * BATCH_SIZE, which fits the allocated batch.
        unsafe {
            batch.n_tokens = 0;
            let memory = llama.llama_get_memory(context);
            if !memory.is_null() {
                llama.llama_memory_clear(memory, false);
            }
            let vocab = llama.llama_model_get_vocab(model);
            for (sequence, text) in inputs.iter().enumerate() {
                let text = &text[..text.floor_char_boundary(16_384)];
                let mut tokens = vec![0; text.len().max(MAX_TOKENS) + 4];
                let count = llama.llama_tokenize(
                    vocab,
                    text.as_ptr().cast(),
                    text.len() as i32,
                    tokens.as_mut_ptr(),
                    tokens.len() as i32,
                    true,
                    false,
                );
                ensure!(
                    count > 0 && count as usize <= tokens.len(),
                    "Granite tokenization failed"
                );
                tokens.truncate(count as usize);
                if tokens.len() > MAX_TOKENS {
                    tokens[MAX_TOKENS - 1] = tokens[tokens.len() - 1];
                    tokens.truncate(MAX_TOKENS);
                }
                for (position, token) in tokens.into_iter().enumerate() {
                    let index = batch.n_tokens as usize;
                    *batch.token.add(index) = token;
                    *batch.pos.add(index) = position as i32;
                    *batch.n_seq_id.add(index) = 1;
                    **batch.seq_id.add(index) = sequence as i32;
                    *batch.logits.add(index) = 1;
                    batch.n_tokens += 1;
                }
            }
            let result = llama.llama_encode(context, *batch);
            ensure!(result == 0, "Granite inference failed ({result})");
            (0..inputs.len())
                .map(|sequence| {
                    let embedding = llama.llama_get_embeddings_seq(context, sequence as i32);
                    ensure!(!embedding.is_null(), "missing Granite embedding");
                    let values = slice::from_raw_parts(embedding, DIMENSIONS);
                    let norm = values
                        .iter()
                        .map(|value| f64::from(*value).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    ensure!(
                        norm.is_finite() && norm > 0.0,
                        "invalid Granite embedding norm"
                    );
                    Ok(values
                        .iter()
                        .map(|value| (f64::from(*value) / norm) as f32)
                        .collect())
                })
                .collect()
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let llama = &self.api.llama;
        unsafe {
            if let Some(batch) = self.batch.take() {
                llama.llama_batch_free(batch);
            }
            if let Some(context) = self.context.take() {
                llama.llama_free(context.as_ptr());
            }
            llama.llama_model_free(self.model.as_ptr());
        }
    }
}