//! Password login throttling through the real `/api/auth/callback/credentials`
//! handler: failures are counted per account and per client IP, unknown emails
//! are throttled exactly like real ones (no account enumeration), a correct
//! password is refused once the account is over budget, and a success clears
//! the account's count.
//!
//!   DATABASE_URL="..." cargo test -p crossword-server --test login_throttle -- --ignored
//!
//! The limiters are process-wide, so every test uses its own emails and IPs.

mod common;

use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::response::Response;
use crossword_auth::AuthService;
use crossword_events::EventBus;
use crossword_server::auth_routes;
use crossword_server::mailer::Mailer;
use crossword_server::state::AppState;
use sqlx::PgPool;
use std::collections::HashMap;

const PASSWORD: &str = "correct horse battery staple";

fn state(pool: &PgPool) -> AppState {
    AppState {
        pool: pool.clone(),
        auth: AuthService::with_config(
            false,
            "a-test-only-signing-secret-of-adequate-length".into(),
            "https://auth.example.test/realms/master".into(),
            "crosswords".into(),
        ),
        events: EventBus::default(),
        mailer: Mailer::from_env("test"),
        env: "production".into(),
        turnstile: crossword_server::turnstile::Turnstile::disabled(),
    }
}

/// A user whose password is `PASSWORD`, hashed the way signup does.
async fn user(pool: &PgPool, email: &str) {
    let salt = [7u8; 16];
    let params = scrypt::Params::new(14, 8, 1, 64).unwrap();
    let mut hash = vec![0u8; 64];
    scrypt::scrypt(PASSWORD.as_bytes(), &salt, &params, &mut hash).unwrap();
    let stored = format!("scrypt:{}:{}", hex::encode(salt), hex::encode(hash));
    sqlx::query(
        r#"INSERT INTO "User" (id, name, email, password, role, "emailVerified")
           VALUES ($1, $1, $1, $2, 'USER', now())
           ON CONFLICT (id) DO UPDATE SET password = EXCLUDED.password"#,
    )
    .bind(email)
    .bind(stored)
    .execute(pool)
    .await
    .unwrap();
}

async fn remove(pool: &PgPool, email: &str) {
    sqlx::query(r#"DELETE FROM "User" WHERE id = $1"#)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
}

/// POST a login; returns the response's `url` and its Set-Cookie header.
async fn login(st: &AppState, email: &str, password: &str, ip: &str) -> (String, Option<String>) {
    let mut headers = HeaderMap::new();
    headers.insert("cf-connecting-ip", ip.parse().unwrap());
    let form = HashMap::from([
        ("email".to_string(), email.to_string()),
        ("password".to_string(), password.to_string()),
    ]);
    let response: Response = auth_routes::credentials(State(st.clone()), headers, Form(form)).await;
    let cookie = response
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().to_owned());
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let url = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["url"]
        .as_str()
        .unwrap()
        .to_owned();
    (url, cookie)
}

const BAD: &str = "/api/auth/error?error=CredentialsSignin";
const THROTTLED: &str = "/api/auth/error?error=TooManyAttempts";

#[tokio::test]
#[ignore = "requires disposable live DB; run with --ignored and DATABASE_URL"]
async fn a_known_and_an_unknown_account_are_throttled_identically() {
    let pool = common::pool().await;
    let st = state(&pool);
    let known = "throttle-known@example.test";
    let unknown = "throttle-unknown@example.test";
    user(&pool, known).await;

    for (case, email, ip) in [
        ("known", known, "198.51.100.1"),
        ("unknown", unknown, "198.51.100.2"),
    ] {
        for attempt in 1..=10 {
            let (url, _) = login(&st, email, "wrong", ip).await;
            assert_eq!(url, BAD, "{case}: attempt {attempt} is an ordinary failure");
        }
        let (url, _) = login(&st, email, "wrong", ip).await;
        assert_eq!(url, THROTTLED, "{case}: the 11th attempt is throttled");
    }
    // Over budget, even the right password from a fresh IP is refused.
    let (url, cookie) = login(&st, known, PASSWORD, "198.51.100.3").await;
    assert_eq!(url, THROTTLED);
    assert!(cookie.is_none(), "no session while throttled");
    remove(&pool, known).await;
}

#[tokio::test]
#[ignore = "requires disposable live DB; run with --ignored and DATABASE_URL"]
async fn one_ip_spraying_many_accounts_is_throttled() {
    let pool = common::pool().await;
    let st = state(&pool);
    let ip = "198.51.100.20";
    for n in 1..=50 {
        let (url, _) = login(&st, &format!("spray-{n}@example.test"), "wrong", ip).await;
        assert_eq!(url, BAD, "account {n} is an ordinary failure");
    }
    let (url, _) = login(&st, "spray-51@example.test", "wrong", ip).await;
    assert_eq!(url, THROTTLED, "the 51st failure from one IP is throttled");
    let (url, _) = login(&st, "spray-51@example.test", "wrong", "198.51.100.21").await;
    assert_eq!(url, BAD, "another IP is unaffected");
}

#[tokio::test]
#[ignore = "requires disposable live DB; run with --ignored and DATABASE_URL"]
async fn success_clears_the_count_and_sets_a_secure_cookie() {
    let pool = common::pool().await;
    let st = state(&pool);
    let email = "throttle-success@example.test";
    user(&pool, email).await;
    let ip = "198.51.100.30";
    for _ in 1..=9 {
        login(&st, email, "wrong", ip).await;
    }
    let (url, cookie) = login(&st, email, PASSWORD, ip).await;
    assert_eq!(url, "/");
    let cookie = cookie.expect("a session cookie");
    assert!(
        cookie.contains("; Secure"),
        "production cookie is Secure: {cookie}"
    );
    assert!(cookie.contains("HttpOnly"));
    // The count restarted: nine more failures are still ordinary.
    for attempt in 1..=9 {
        let (url, _) = login(&st, email, "wrong", ip).await;
        assert_eq!(url, BAD, "attempt {attempt} after a success");
    }
    remove(&pool, email).await;
}
