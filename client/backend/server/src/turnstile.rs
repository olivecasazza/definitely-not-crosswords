//! Cloudflare Turnstile: bot checks on sign-up, password login and
//! password-reset requests.
//!
//! The browser widget returns a single-use token; the server verifies it with
//! Cloudflare's siteverify endpoint before doing anything else. Configuration
//! comes from `TURNSTILE_SITE_KEY` (public, served by `/api/config`) and
//! `TURNSTILE_SECRET_KEY`. Both unset: verification is off (local dev, or a
//! deploy before the widget exists) and start-up logs a warning. Exactly one
//! set is a misconfiguration and start-up fails, so a half-rolled-out secret
//! can never silently disable the check or lock everyone out.

use serde::Deserialize;
use std::time::Duration;

/// Cloudflare's verification endpoint.
pub const SITEVERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/// Form field the widget fills in (and the login form posts).
pub const RESPONSE_FIELD: &str = "cf-turnstile-response";

#[derive(Clone, Debug)]
pub struct Turnstile {
    keys: Option<(String, String)>,
    verify_url: String,
    http: reqwest::Client,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    /// No token was sent.
    Missing,
    /// Cloudflare said no; the error codes say why (expired, duplicate, ...).
    Invalid(Vec<String>),
    /// Cloudflare could not be asked. Fails closed: a check that cannot run
    /// does not pass.
    Unavailable(String),
}

#[derive(Deserialize)]
struct SiteverifyReply {
    success: bool,
    #[serde(rename = "error-codes", default)]
    error_codes: Vec<String>,
}

impl Turnstile {
    /// From the two keys; `Err` when exactly one is set.
    pub fn new(site_key: Option<String>, secret: Option<String>) -> Result<Self, String> {
        let clean = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let keys = match (clean(site_key), clean(secret)) {
            (Some(site), Some(secret)) => Some((site, secret)),
            (None, None) => None,
            (Some(_), None) => {
                return Err("TURNSTILE_SITE_KEY is set but TURNSTILE_SECRET_KEY is not".into())
            }
            (None, Some(_)) => {
                return Err("TURNSTILE_SECRET_KEY is set but TURNSTILE_SITE_KEY is not".into())
            }
        };
        Ok(Self {
            keys,
            verify_url: SITEVERIFY_URL.to_owned(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("reqwest client"),
        })
    }

    pub fn from_env() -> Result<Self, String> {
        Self::new(
            std::env::var("TURNSTILE_SITE_KEY").ok(),
            std::env::var("TURNSTILE_SECRET_KEY").ok(),
        )
    }

    /// Verification off: every check passes.
    pub fn disabled() -> Self {
        Self::new(None, None).expect("both unset is valid")
    }

    /// Point verification somewhere else (tests).
    pub fn with_verify_url(mut self, url: impl Into<String>) -> Self {
        self.verify_url = url.into();
        self
    }

    pub fn enabled(&self) -> bool {
        self.keys.is_some()
    }

    /// The public key for the browser widget, when enabled.
    pub fn site_key(&self) -> Option<&str> {
        self.keys.as_ref().map(|(site, _)| site.as_str())
    }

    /// Check a widget token. Passes when verification is off.
    pub async fn verify(&self, token: Option<&str>, ip: &str) -> Result<(), Rejection> {
        let Some((_, secret)) = &self.keys else {
            return Ok(());
        };
        let token = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or(Rejection::Missing)?;
        let mut form = vec![("secret", secret.as_str()), ("response", token)];
        if ip != "unknown" {
            form.push(("remoteip", ip));
        }
        let reply = self
            .http
            .post(&self.verify_url)
            .form(&form)
            .send()
            .await
            .map_err(|e| Rejection::Unavailable(e.to_string()))?
            .json::<SiteverifyReply>()
            .await
            .map_err(|e| Rejection::Unavailable(e.to_string()))?;
        if reply.success {
            Ok(())
        } else {
            Err(Rejection::Invalid(reply.error_codes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_configured_is_refused_and_unset_is_off() {
        assert!(Turnstile::new(Some("site".into()), None).is_err());
        assert!(Turnstile::new(None, Some("secret".into())).is_err());
        assert!(Turnstile::new(Some("site".into()), Some("  ".into())).is_err());
        let off = Turnstile::new(None, Some(String::new())).unwrap();
        assert!(!off.enabled());
        assert_eq!(off.site_key(), None);
        let on = Turnstile::new(Some(" site ".into()), Some("secret".into())).unwrap();
        assert_eq!(on.site_key(), Some("site"));
    }

    #[tokio::test]
    async fn disabled_verification_passes_without_a_token() {
        assert_eq!(
            Turnstile::disabled().verify(None, "198.51.100.1").await,
            Ok(())
        );
    }
}
