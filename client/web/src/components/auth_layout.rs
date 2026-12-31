//! Static centered layout shared by the auth pages (login, signup, verify
//! email, reset password). First impressions want stillness — no panel-kit
//! workspaces, no draggable windows, just a centered card.
//!
//! Owns the shared auth form styles (`.auth-*` classes below), seeded from the
//! style consts that used to live in `reset_password.rs`. Square corners,
//! tokens only.

use crate::components::brand::{brand_panel, BrandLogo};
use dioxus::prelude::*;

/// Injected once per auth page (only one `AuthLayout` is ever mounted at a
/// time). Layout + the shared field/label/error/button rules.
const AUTH_CSS: &str = r#"
.auth-shell { flex: 1 1 auto; min-height: 100%; overflow-y: auto;
  display: flex; align-items: center; justify-content: center; padding: var(--space-md) var(--space-md); }
.auth-frame { display: flex; flex-direction: row; align-items: center; justify-content: center;
  gap: var(--space-md); width: 100%; max-width: 60rem; margin: 0 auto; }
.auth-brand-pc { flex: 1 1 0; min-width: 0; }
.auth-brand-mobile { display: none; }
.auth-wordmark { font-family: var(--mono, monospace); font-size: var(--fs-sm); font-weight: 800;
  color: var(--text-primary); }
.auth-card { width: 24rem; max-width: 100%; flex: 0 0 auto; padding: var(--space-md);
  display: flex; flex-direction: column; gap: var(--space-md); }
.auth-card-solo { width: 26rem; }
.auth-eyebrow { font-family: var(--mono, monospace); font-size: var(--fs-2xs); font-weight: 700;
  text-transform: uppercase; letter-spacing: .12em; color: var(--text-secondary); margin: 0; }

.auth-form { display: flex; flex-direction: column; gap: var(--space-md); }
.auth-group { display: flex; flex-direction: column; gap: var(--space-xs); }
.auth-label { font-size: var(--fs-xs); font-family: var(--mono, monospace); font-weight: 700;
  text-transform: uppercase; letter-spacing: .05em; color: var(--text-secondary); }
.auth-field { width: 100%; }
/* panel-kit supplies the button; the
   auth card only makes it full width. */
.auth-submit { width: 100%; }
.auth-hint { font-size: var(--fs-xs); font-family: var(--mono, monospace); margin: 0; }
.auth-note { font-size: var(--fs-xs); font-family: var(--mono, monospace); margin: 0; }
/* 3%, not 6%: the text is --pastel-red, and at 6% the tint lifts the
   background enough to read 4.45:1 against it in light mode — under AA on the
   surface that reports why a sign-in failed. The border keeps 20%; it is
   non-text and only has to carry the boundary. */
.auth-banner { font-size: var(--fs-xs); font-family: var(--mono, monospace); padding: var(--space-sm);
  border: 1px solid color-mix(in srgb, var(--pastel-red) 20%, transparent);
  background: color-mix(in srgb, var(--pastel-red) 3%, transparent); }
.auth-banner-ok { border-color: color-mix(in srgb, var(--pastel-green) 20%, transparent);
  background: color-mix(in srgb, var(--pastel-green) 3%, transparent); }
.auth-link { font-size: var(--fs-xs); font-family: var(--mono, monospace); text-align: center;
  text-decoration: underline; min-height: 44px; display: flex; align-items: center; justify-content: center; }
.auth-divider { display: flex; align-items: center; gap: var(--space-sm);
  font-size: var(--fs-xs); font-family: var(--mono, monospace); }
.auth-divider::before, .auth-divider::after { content: ""; flex: 1; height: 1px;
  background: var(--border-app); }
.auth-foot { padding-top: var(--space-md); border-top: 1px solid var(--border-app); text-align: center; }

@media (max-width: 760px) {
  .auth-shell { padding: var(--space-md) var(--space-md); align-items: flex-start; }
  .auth-frame { flex-direction: column; gap: var(--space-md); }
  .auth-brand-pc { display: none; }
  .auth-brand-mobile { display: flex; align-items: center; justify-content: center; gap: var(--space-sm); }
  .auth-card, .auth-card-solo { width: 100%; }
}
"#;

/// Centered auth frame. PC: brand column (when `show_brand`) beside a single
/// `.app-card` form column whose first element is the uppercase mono eyebrow.
/// Mobile: brand collapses to a logo + wordmark row above a full-width card.
/// `subtitle` feeds the brand panel; pass `""` when `show_brand` is false.
#[component]
pub fn AuthLayout(
    eyebrow: String,
    show_brand: bool,
    subtitle: String,
    children: Element,
) -> Element {
    rsx! {
        style { {AUTH_CSS} }
        div { class: "auth-shell",
            div { class: "auth-frame",
                if show_brand {
                    div { class: "auth-brand-pc", {brand_panel(&subtitle)} }
                    div { class: "auth-brand-mobile",
                        BrandLogo { size: 40 }
                        span { class: "auth-wordmark", "definitely-not-crosswords" }
                    }
                }
                div {
                    class: if show_brand { "app-card auth-card" } else { "app-card auth-card auth-card-solo" },
                    h1 { class: "auth-eyebrow", "{eyebrow}" }
                    {children}
                }
            }
        }
    }
}
