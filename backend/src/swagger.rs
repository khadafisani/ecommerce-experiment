use anyhow::Context;
use axum::Router;
use utoipa_swagger_ui::{Config, SwaggerUi};

const SPEC_PATH: &str = "/api/openapi.json";
const UI_PATH: &str = "/api/docs";

pub(super) fn routes<S: Clone + Send + Sync + 'static>(enabled: bool) -> anyhow::Result<Router<S>> {
    if !enabled {
        return Ok(Router::new());
    }
    let spec = serde_json::from_str(include_str!("../openapi.json"))
        .context("parsing the bundled OpenAPI document")?;
    let ui = SwaggerUi::new(UI_PATH)
        .external_url_unchecked(SPEC_PATH, spec)
        .config(Config::default().validator_url("none"));
    Ok(ui.into())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
        middleware,
    };
    use tower::ServiceExt;

    use super::{SPEC_PATH, UI_PATH, routes};

    #[tokio::test]
    async fn swagger_routes_follow_the_runtime_flag() -> anyhow::Result<()> {
        let missing = || async { StatusCode::NOT_FOUND };
        let api = axum::Router::new().nest("/api", axum::Router::new().fallback(missing));
        let ui_page = format!("{UI_PATH}/");
        let request = |path: &str| Request::builder().uri(path).body(Body::empty());

        let disabled = api.clone().merge(routes(false)?);
        for path in [&ui_page, SPEC_PATH] {
            let response = disabled.clone().oneshot(request(path)?).await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }

        let enabled = api
            .merge(routes(true)?)
            .layer(middleware::from_fn(crate::browser_security_headers));
        let response = enabled.clone().oneshot(request(SPEC_PATH)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let spec: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 200_000).await?)?;
        assert!(spec["paths"]["/search"]["get"].is_object());
        let response = enabled.clone().oneshot(request(&ui_page)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let html = to_bytes(response.into_body(), 64_000).await?;
        assert!(std::str::from_utf8(&html)?.contains("swagger-ui-bundle.js"));

        let script = format!("{UI_PATH}/swagger-initializer.js");
        let response = enabled.oneshot(request(&script)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let script = to_bytes(response.into_body(), 64_000).await?;
        assert!(std::str::from_utf8(&script)?.contains(SPEC_PATH));
        Ok(())
    }
}
