//! Prometheus metrics and security events.
//!
//! Metrics are served by [`metrics_router`] on their own listener (port
//! `METRICS_PORT`, default 9464), never on the public port behind the tunnel.
//! Request metrics label by the matched route template, and tRPC calls by
//! procedure name, so label values are bounded and never carry user input.
//!
//! Security events are `tracing` records on target `security` with a
//! `security_event` field (Loki: `{app=...} |= "security_event" | logfmt`).
//! Emails are reduced to a short hash; passwords and tokens are never logged.

use axum::{
    extract::{MatchedPath, Request},
    middleware::Next,
    response::Response,
    routing::get,
    Router,
};
use prometheus::{
    Encoder, HistogramOpts, HistogramVec, IntCounter, IntCounterVec, IntGauge, Opts, Registry,
    TextEncoder,
};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::Instant;

static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::new);

fn register<T: prometheus::core::Collector + Clone + 'static>(collector: T) -> T {
    REGISTRY
        .register(Box::new(collector.clone()))
        .expect("metric names are unique");
    collector
}

pub static HTTP_REQUESTS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register(
        IntCounterVec::new(
            Opts::new(
                "crosswords_http_requests_total",
                "API requests by route, method and status.",
            ),
            &["route", "method", "status"],
        )
        .unwrap(),
    )
});

pub static HTTP_DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
    register(
        HistogramVec::new(
            HistogramOpts::new(
                "crosswords_http_request_duration_seconds",
                "API request latency.",
            ),
            &["route", "method"],
        )
        .unwrap(),
    )
});

pub static LOGIN_ATTEMPTS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register(
        IntCounterVec::new(
            Opts::new(
                "crosswords_login_attempts_total",
                "Password logins by outcome.",
            ),
            &["outcome"],
        )
        .unwrap(),
    )
});

pub static SIGNUPS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register(
        IntCounterVec::new(
            Opts::new("crosswords_signups_total", "Sign-ups by outcome."),
            &["outcome"],
        )
        .unwrap(),
    )
});

pub static PASSWORD_RESET_REQUESTS: LazyLock<IntCounter> = LazyLock::new(|| {
    register(
        IntCounter::new(
            "crosswords_password_reset_requests_total",
            "Password-reset emails requested.",
        )
        .unwrap(),
    )
});

pub static ADMIN_USERS: LazyLock<IntGauge> = LazyLock::new(|| {
    register(IntGauge::new("crosswords_admin_users", "Accounts with the ADMIN role.").unwrap())
});

/// Touch every metric so all series are exported from start-up (an alert on
/// an absent series would otherwise never fire).
pub fn init() {
    for outcome in ["success", "failure", "throttled", "captcha_failed"] {
        LOGIN_ATTEMPTS.with_label_values(&[outcome]);
    }
    for outcome in ["created", "rejected", "captcha_failed"] {
        SIGNUPS.with_label_values(&[outcome]);
    }
    LazyLock::force(&PASSWORD_RESET_REQUESTS);
    LazyLock::force(&ADMIN_USERS);
    LazyLock::force(&HTTP_REQUESTS);
    LazyLock::force(&HTTP_DURATION);
}

/// Prometheus text exposition of every registered metric.
pub fn render() -> String {
    let mut out = Vec::new();
    TextEncoder::new()
        .encode(&REGISTRY.gather(), &mut out)
        .expect("text encoding into a Vec cannot fail");
    String::from_utf8(out).expect("prometheus text is UTF-8")
}

/// The metrics-only router for the separate listener.
pub fn metrics_router() -> Router {
    Router::new().route(
        "/metrics",
        get(|| async { ([("content-type", "text/plain; version=0.0.4")], render()) }),
    )
}

/// The `route` label: the matched template, with the tRPC procedure name
/// spliced in when it is a plain `router.procedure` identifier. Anything else
/// (an unknown or malformed procedure) collapses to one value, so a caller
/// cannot mint new series.
pub fn route_label(template: &str, path: &str) -> String {
    if template == "/api/trpc/:proc" {
        let proc = path.trim_start_matches("/api/trpc/");
        let plain = proc.len() <= 64
            && proc.split('.').count() == 2
            && proc
                .split('.')
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()));
        return if plain {
            format!("/api/trpc/{proc}")
        } else {
            "/api/trpc/:invalid".to_owned()
        };
    }
    template.to_owned()
}

/// `route_layer` middleware: count and time every matched API request.
pub async fn track(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| route_label(matched.as_str(), request.uri().path()))
        .unwrap_or_else(|| "unmatched".to_owned());
    let method = request.method().as_str().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    HTTP_DURATION
        .with_label_values(&[&route, &method])
        .observe(started.elapsed().as_secs_f64());
    HTTP_REQUESTS
        .with_label_values(&[&route, &method, response.status().as_str()])
        .inc();
    response
}

/// A short, stable, non-reversible tag for an email in logs.
pub fn email_tag(email: &str) -> String {
    let digest = Sha256::digest(email.trim().to_lowercase().as_bytes());
    hex::encode(&digest[..6])
}

/// Emit one security event.
pub fn security_event(kind: &'static str, ip: &str, email: Option<&str>) {
    let email = email.map(email_tag).unwrap_or_default();
    tracing::warn!(target: "security", security_event = kind, ip, email, "security event");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trpc_procedures_become_bounded_labels() {
        for (path, label) in [
            ("/api/trpc/user.signup", "/api/trpc/user.signup"),
            (
                "/api/trpc/activeGame.addActions",
                "/api/trpc/activeGame.addActions",
            ),
            ("/api/trpc/user.signup,user.me", "/api/trpc/:invalid"),
            ("/api/trpc/../../etc", "/api/trpc/:invalid"),
            ("/api/trpc/a.b.c", "/api/trpc/:invalid"),
            ("/api/trpc/user.", "/api/trpc/:invalid"),
            (
                &format!("/api/trpc/a.{}", "x".repeat(80)),
                "/api/trpc/:invalid",
            ),
        ] {
            assert_eq!(route_label("/api/trpc/:proc", path), label, "{path}");
        }
        assert_eq!(
            route_label("/api/grids/:id", "/api/grids/123"),
            "/api/grids/:id"
        );
    }

    #[test]
    fn every_contract_series_is_exported_from_start_up() {
        init();
        let text = render();
        for series in [
            r#"crosswords_login_attempts_total{outcome="throttled"} 0"#,
            r#"crosswords_signups_total{outcome="captcha_failed"} 0"#,
            "crosswords_password_reset_requests_total 0",
            "crosswords_admin_users 0",
        ] {
            assert!(text.contains(series), "missing {series} in\n{text}");
        }
    }

    #[test]
    fn email_tags_are_stable_and_do_not_contain_the_address() {
        let tag = email_tag(" Olive@Example.com ");
        assert_eq!(tag, email_tag("olive@example.com"));
        assert_eq!(tag.len(), 12);
        assert!(!tag.contains("olive"));
    }
}
