//! Turnstile token verification against a stand-in siteverify endpoint: a
//! valid token passes, Cloudflare's refusal and a missing token are rejected,
//! an unreachable Cloudflare fails closed, and the request carries the secret,
//! the token and the client IP.

use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use crossword_auth::AuthService;
use crossword_events::EventBus;
use crossword_server::mailer::Mailer;
use crossword_server::state::AppState;
use crossword_server::turnstile::{Rejection, Turnstile};
use crossword_server::{auth_routes, rate_limit};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<HashMap<String, String>>>>;

/// Siteverify stand-in: token "good" passes, anything else fails.
async fn siteverify() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .route(
            "/siteverify",
            post(
                |State(seen): State<Seen>, Form(form): Form<HashMap<String, String>>| async move {
                    let ok = form.get("response").map(String::as_str) == Some("good");
                    seen.lock().unwrap().push(form);
                    Json(if ok {
                        json!({ "success": true, "error-codes": [] })
                    } else {
                        json!({ "success": false, "error-codes": ["invalid-input-response"] })
                    })
                },
            ),
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/siteverify", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

fn enabled(url: &str) -> Turnstile {
    Turnstile::new(Some("site-key".into()), Some("secret-key".into()))
        .unwrap()
        .with_verify_url(url)
}

#[tokio::test]
async fn tokens_are_checked_with_cloudflare() {
    let (url, seen) = siteverify().await;
    let turnstile = enabled(&url);

    assert_eq!(turnstile.verify(Some("good"), "198.51.100.7").await, Ok(()));
    assert_eq!(
        turnstile.verify(Some("forged"), "198.51.100.7").await,
        Err(Rejection::Invalid(vec!["invalid-input-response".into()]))
    );
    for missing in [None, Some(""), Some("   ")] {
        assert_eq!(
            turnstile.verify(missing, "198.51.100.7").await,
            Err(Rejection::Missing),
            "{missing:?}"
        );
    }

    let requests = seen.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "a missing token never reaches Cloudflare"
    );
    let first = &requests[0];
    assert_eq!(first.get("secret").map(String::as_str), Some("secret-key"));
    assert_eq!(first.get("response").map(String::as_str), Some("good"));
    assert_eq!(
        first.get("remoteip").map(String::as_str),
        Some("198.51.100.7")
    );
}

#[tokio::test]
async fn an_unknown_client_ip_is_not_sent() {
    let (url, seen) = siteverify().await;
    enabled(&url).verify(Some("good"), "unknown").await.unwrap();
    assert!(!seen.lock().unwrap()[0].contains_key("remoteip"));
}

#[tokio::test]
async fn an_unreachable_cloudflare_fails_closed() {
    // Bind then drop: nothing listens on the port.
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let turnstile = enabled(&format!("http://{addr}/siteverify"));
    assert!(matches!(
        turnstile.verify(Some("good"), "198.51.100.7").await,
        Err(Rejection::Unavailable(_))
    ));
}

#[tokio::test]
async fn a_non_json_reply_fails_closed() {
    let app = Router::new().route("/siteverify", post(|| async { "<html>blocked</html>" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/siteverify", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let reply: Result<(), Rejection> = enabled(&url).verify(Some("good"), "198.51.100.7").await;
    assert!(matches!(reply, Err(Rejection::Unavailable(_))), "{reply:?}");
}

/// Through the real login handler: no token, no login, and no lockout. The
/// refusal happens before any query, so the pool is never dialled.
#[tokio::test]
async fn login_without_a_token_is_refused_and_never_locks_the_account() {
    let (url, _) = siteverify().await;
    let st = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy("postgres://localhost:1/never-dialled")
            .unwrap(),
        auth: AuthService::with_config(
            false,
            "a-test-only-signing-secret-of-adequate-length".into(),
            "https://auth.example.test/realms/master".into(),
            "crosswords".into(),
        ),
        events: EventBus::default(),
        mailer: Mailer::from_env("test"),
        env: "production".into(),
        turnstile: enabled(&url),
    };
    let email = "captcha-victim@example.test";
    for attempt in 1..=25 {
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", "198.51.100.40".parse().unwrap());
        let form = HashMap::from([
            ("email".to_string(), email.to_string()),
            ("password".to_string(), "guess".to_string()),
        ]);
        let response = auth_routes::credentials(State(st.clone()), headers, Form(form)).await;
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let url: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            url["url"], "/api/auth/error?error=CaptchaFailed",
            "attempt {attempt}"
        );
    }
    assert!(
        !rate_limit::login_by_account().blocked(email),
        "bot traffic without tokens must not lock out the real owner"
    );
    assert!(!rate_limit::login_by_ip().blocked("198.51.100.40"));
}
