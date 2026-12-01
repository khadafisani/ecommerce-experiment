use std::sync::Mutex;

use anyhow::{Context, Result};
use ort::environment::Environment;

// The OpenVINO plugin needs the environment to outlive all model sessions.
static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

pub(crate) fn environment() -> Result<Environment> {
    let mut shared = ENVIRONMENT
        .lock()
        .expect("ONNX Runtime initialization lock");
    if let Some(environment) = shared.as_ref() {
        return Ok(environment.clone());
    }
    let environment = ort::init()
        .with_name("tosca-market")
        .build()
        .context("initializing the shared ONNX Runtime environment")?;
    *shared = Some(environment.clone());
    Ok(environment)
}
