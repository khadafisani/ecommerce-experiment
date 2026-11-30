use std::{env, net::Ipv4Addr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State, rejection::BytesRejection},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

mod model;
use model::{Engine, Fields, Task};

const MAX_BODY_BYTES: usize = 128_000;
const MAX_TEXTS: usize = 64;
const MAX_CHARACTERS: usize = 512;

#[derive(Deserialize)]
struct Request {
    task: Task,
    texts: Vec<String>,
}

impl Request {
    fn valid(&self) -> bool {
        (1..=MAX_TEXTS).contains(&self.texts.len())
            && self.texts.iter().all(|text| {
                !text.is_empty() && text.chars().take(MAX_CHARACTERS + 1).count() <= MAX_CHARACTERS
            })
    }
}

#[derive(Serialize)]
struct Extraction {
    results: Vec<Fields>,
}

#[derive(Serialize)]
struct Failure {
    error: &'static str,
}

async fn extract(
    State(engine): State<Arc<Mutex<Engine>>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Extraction>, (StatusCode, Json<Failure>)> {
    let request = body
        .ok()
        .and_then(|body| serde_json::from_slice::<Request>(&body).ok())
        .filter(Request::valid)
        .ok_or_else(invalid_request)?;

    let mut engine = engine.lock_owned().await;
    let inference =
        tokio::task::spawn_blocking(move || engine.extract(request.task, &request.texts));
    let result = match inference.await {
        Ok(result) => result,
        Err(error) => Err(error.into()),
    };
    result
        .map(|results| Json(Extraction { results }))
        .map_err(|error| {
            eprintln!("GLiNER extraction failed: {error:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(Failure {
                    error: "GLiNER extraction failed",
                }),
            )
        })
}

fn invalid_request() -> (StatusCode, Json<Failure>) {
    (
        StatusCode::BAD_REQUEST,
        Json(Failure {
            error: "invalid extraction request",
        }),
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    let assets = env::var_os("GLINER_ASSET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));
    let port = env::var("GLINER_PORT")
        .map_or(Ok(11439), |port| port.parse::<u16>())
        .context("GLINER_PORT must be a valid TCP port")?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let engine = Engine::load(&assets).context("loading Fastino on OpenVINO GPU")?;
    let app = Router::new()
        .route("/health", get(|| async {
            Json(serde_json::json!({
                "status": "ready", "model": "fastino/gliner2.5-multi-v1", "device": "openvino:GPU"
            }))
        }))
        .route("/extract", post(extract))
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(Failure { error: "unknown path" })) })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(Arc::new(Mutex::new(engine)));
    println!(
        "GLiNER ready at http://{} (OpenVINO GPU)",
        listener.local_addr()?
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_limits_count_unicode_characters_and_inputs() {
        let mut request = Request {
            task: Task::Product,
            texts: vec!["茶".repeat(MAX_CHARACTERS)],
        };
        assert!(request.valid());
        request.texts[0].push('茶');
        assert!(!request.valid());
        request.texts = vec!["茶".into(); MAX_TEXTS];
        assert!(request.valid());
        request.texts.push("茶".into());
        assert!(!request.valid());
        request.texts = vec![String::new()];
        assert!(!request.valid());
    }
}
