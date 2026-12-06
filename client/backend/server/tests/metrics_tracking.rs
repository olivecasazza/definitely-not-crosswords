//! Request metrics through the real `metrics::track` middleware: matched
//! routes are labelled by template (tRPC by procedure), malformed procedure
//! names collapse to one label, and the metrics router serves nothing but
//! `/metrics`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use crossword_server::metrics;
use tower::ServiceExt;

fn app() -> Router {
    Router::new()
        .route("/api/trpc/:proc", post(|| async { "ok" }))
        .route("/api/grids/:id", get(|| async { StatusCode::NOT_FOUND }))
        .route_layer(axum::middleware::from_fn(metrics::track))
}

async fn call(router: Router, method: &str, uri: &str) -> StatusCode {
    router
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn routes_are_labelled_by_template_and_procedure() {
    call(app(), "POST", "/api/trpc/user.metricsProbe").await;
    call(app(), "POST", "/api/trpc/user.metricsProbe,evil.injected").await;
    call(app(), "GET", "/api/grids/12345-secret-id").await;

    let text = metrics::render();
    for series in [
        r#"crosswords_http_requests_total{method="POST",route="/api/trpc/user.metricsProbe",status="200"} 1"#,
        r#"route="/api/trpc/:invalid""#,
        r#"crosswords_http_requests_total{method="GET",route="/api/grids/:id",status="404"} 1"#,
    ] {
        assert!(text.contains(series), "missing {series} in\n{text}");
    }
    assert!(
        !text.contains("12345-secret-id"),
        "raw path leaked into labels"
    );
    assert!(
        !text.contains("evil.injected"),
        "caller-chosen label leaked"
    );
}

#[tokio::test]
async fn the_metrics_router_serves_only_metrics() {
    assert_eq!(
        call(metrics::metrics_router(), "GET", "/metrics").await,
        StatusCode::OK
    );
    for path in ["/", "/api/trpc/user.me", "/metrics/../api"] {
        assert_eq!(
            call(metrics::metrics_router(), "GET", path).await,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}
