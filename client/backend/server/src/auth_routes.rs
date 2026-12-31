//! next-auth-compatible login endpoints — issue/clear the JWE session cookie so
//! the app can authenticate entirely against the Rust backend.
//! Ports: /api/auth/csrf, /api/auth/callback/{credentials,local-dev}, /signout.

use crate::state::AppState;
use crate::{metrics, rate_limit};
use axum::{
    extract::{Form, State},
    http::{header::SET_COOKIE, HeaderMap},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use crossword_auth::encode_session_token;
use rand::Rng;
use serde_json::json;
use sqlx::Row;
use std::collections::HashMap;

const COOKIE: &str = "next-auth.session-token";

fn session_cookie(token: &str, secure: bool) -> String {
    // 30-day expiry like next-auth's default. `Secure` everywhere but local
    // dev, which is plain http.
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000{secure}")
}
fn clear_cookie() -> String {
    format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

fn error_response() -> Response {
    // The client checks whether the returned `url` contains `error=`.
    Json(json!({ "url": "/api/auth/error?error=CredentialsSignin" })).into_response()
}

fn throttled_response() -> Response {
    // Same shape as a failed login; the login page shows a wait message. Sent
    // for unknown emails too, so it says nothing about whether an account exists.
    Json(json!({ "url": "/api/auth/error?error=TooManyAttempts" })).into_response()
}

fn captcha_failed_response() -> Response {
    // The login page asks the user to complete the check again.
    Json(json!({ "url": "/api/auth/error?error=CaptchaFailed" })).into_response()
}

/// The client address. The only ingress is the Cloudflare tunnel, which sets
/// `CF-Connecting-IP`; without it (local dev, tests) all callers share one key.
pub fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// A real scrypt hash of a random password, checked when the email has no
/// account so unknown and known emails take the same time to refuse.
static DUMMY_HASH: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut rng = rand::thread_rng();
    let salt: [u8; 16] = rng.gen();
    let password: [u8; 16] = rng.gen();
    let params = scrypt::Params::new(14, 8, 1, 64).expect("valid scrypt params");
    let mut out = vec![0u8; 64];
    scrypt::scrypt(&password, &salt, &params, &mut out).expect("scrypt of a fixed-size input");
    format!("scrypt:{}:{}", hex::encode(salt), hex::encode(out))
});

fn issue(
    st: &AppState,
    id: &str,
    email: &str,
    role: &str,
    name: Option<&str>,
    callback: &str,
) -> Response {
    let claims = json!({ "name": name, "email": email, "sub": id, "id": id, "role": role });
    match encode_session_token(&claims, &st.auth.nextauth_secret) {
        Ok(token) => (
            [(SET_COOKIE, session_cookie(&token, st.env != "local"))],
            Json(json!({ "url": callback })),
        )
            .into_response(),
        Err(_) => error_response(),
    }
}

/// Verify a `scrypt:<saltHex>:<hashHex>` hash (matches lib/auth/password.ts).
fn verify_password(plain: &str, stored: Option<&str>) -> bool {
    let Some(s) = stored else { return false };
    let parts: Vec<&str> = s.splitn(3, ':').collect();
    if parts.len() != 3 || parts[0] != "scrypt" {
        return false;
    }
    let (Ok(salt), Ok(expected)) = (hex::decode(parts[1]), hex::decode(parts[2])) else {
        return false;
    };
    let params = match scrypt::Params::new(14, 8, 1, expected.len()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let mut out = vec![0u8; expected.len()];
    if scrypt::scrypt(plain.as_bytes(), &salt, &params, &mut out).is_err() {
        return false;
    }
    out == expected
}

async fn lookup(
    st: &AppState,
    email: &str,
) -> Option<(String, String, Option<String>, Option<String>)> {
    let row = sqlx::query(
        r#"SELECT id, role::text AS role, password, name FROM "User" WHERE email = $1"#,
    )
    .bind(email)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten()?;
    Some((
        row.get("id"),
        row.get("role"),
        row.get("password"),
        row.get("name"),
    ))
}

/// GET /api/auth/csrf — issue a csrf token (not strictly enforced in dev).
pub async fn csrf() -> impl IntoResponse {
    let mut b = [0u8; 32];
    rand::thread_rng().fill(&mut b);
    let token = hex::encode(b);
    (
        [(
            SET_COOKIE,
            format!("next-auth.csrf-token={token}; Path=/; HttpOnly; SameSite=Lax"),
        )],
        Json(json!({ "csrfToken": token })),
    )
}

/// POST /api/auth/callback/credentials — email + password.
pub async fn credentials(
    State(st): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let email = form
        .get("email")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let password = form.get("password").cloned().unwrap_or_default();
    let callback = form
        .get("callbackUrl")
        .cloned()
        .unwrap_or_else(|| "/".into());
    let ip = client_ip(&headers);

    // Bot check first, so attempts without a valid token never count against
    // an account's failure budget: only a verified client can lock one out.
    let token = form
        .get(crate::turnstile::RESPONSE_FIELD)
        .map(String::as_str);
    if let Err(rejection) = st.turnstile.verify(token, &ip).await {
        metrics::LOGIN_ATTEMPTS
            .with_label_values(&["captcha_failed"])
            .inc();
        metrics::security_event("captcha_failed", &ip, Some(&email));
        tracing::debug!(?rejection, "login turnstile rejection");
        return captcha_failed_response();
    }

    // Failures are counted per account (guessing one password) and per IP
    // (spraying many accounts). Unknown emails count too, so neither the
    // refusal nor its timing reveals whether an account exists.
    if rate_limit::login_by_account().blocked(&email) || rate_limit::login_by_ip().blocked(&ip) {
        metrics::LOGIN_ATTEMPTS
            .with_label_values(&["throttled"])
            .inc();
        metrics::security_event("login_throttled", &ip, Some(&email));
        return throttled_response();
    }
    let account = lookup(&st, &email).await;
    // No account, or an account without a password (single sign-on only):
    // check the dummy hash so every refusal costs one scrypt.
    let stored = account
        .as_ref()
        .and_then(|(_, _, stored, _)| stored.as_deref())
        .unwrap_or(DUMMY_HASH.as_str());
    // Exactly one scrypt per attempt. The dummy hash is of a random password,
    // so it never matches; `has_password` keeps that from being load-bearing.
    let has_password = account
        .as_ref()
        .is_some_and(|(_, _, stored, _)| stored.is_some());
    // scrypt is tens of milliseconds of CPU: keep it off the async workers.
    let stored = stored.to_string();
    let verified =
        tokio::task::spawn_blocking(move || verify_password(&password, Some(&stored))).await;
    let valid = verified.unwrap_or(false) && has_password;
    let Some((id, role, _, name)) = account.filter(|_| valid) else {
        rate_limit::login_by_account().record_failure(&email);
        rate_limit::login_by_ip().record_failure(&ip);
        metrics::LOGIN_ATTEMPTS
            .with_label_values(&["failure"])
            .inc();
        metrics::security_event("login_failed", &ip, Some(&email));
        return error_response();
    };
    rate_limit::login_by_account().clear(&email);
    metrics::LOGIN_ATTEMPTS
        .with_label_values(&["success"])
        .inc();
    issue(&st, &id, &email, &role, name.as_deref(), &callback)
}

/// POST /api/auth/callback/local-dev — email-only admin login (dev/E2E).
pub async fn local_dev(
    State(st): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let email = form
        .get("email")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("LOCAL_ADMIN_EMAIL")
                .ok()
                .map(|s| s.to_lowercase())
        })
        .unwrap_or_default();
    let callback = form
        .get("callbackUrl")
        .cloned()
        .unwrap_or_else(|| "/".into());

    let Some((id, role, _pw, name)) = lookup(&st, &email).await else {
        return error_response();
    };
    issue(&st, &id, &email, &role, name.as_deref(), &callback)
}

/// GET /api/auth/signout — clear the session cookie and return home.
pub async fn signout() -> Response {
    ([(SET_COOKIE, clear_cookie())], Redirect::to("/")).into_response()
}
