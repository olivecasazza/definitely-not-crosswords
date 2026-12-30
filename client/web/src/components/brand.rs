//! Shared brand mark — the 6×6 dot-grid logo with the dimmed cross, used by the
//! header, home, and the auth pages (previously duplicated in each).

use dioxus::prelude::*;

use crate::store::use_app_state;

/// The dimmed dots form a plus/cross: column x=14 (rows 2–18) and row y=10
/// (x=6–22), matching the original `AppHeader.vue` logo's `opacity-30` circles.
fn dimmed(x: i32, y: i32) -> bool {
    (x == 14 && (2..=18).contains(&y)) || (y == 10 && (6..=22).contains(&x))
}

/// The dot-grid logo SVG, sized to `size` px, colored `--pastel-yellow`.
#[component]
pub fn BrandLogo(size: u32) -> Element {
    rsx! {
        svg {
            width: "{size}",
            height: "{size}",
            view_box: "0 0 24 24",
            fill: "none",
            xmlns: "http://www.w3.org/2000/svg",
            style: "color: var(--pastel-yellow);",
            for y in [2, 6, 10, 14, 18, 22] {
                for x in [2, 6, 10, 14, 18, 22] {
                    circle {
                        cx: "{x}",
                        cy: "{y}",
                        r: "1.2",
                        fill: "currentColor",
                        opacity: if dimmed(x, y) { "0.3" } else { "1" },
                    }
                }
            }
        }
    }
}

/// A centered brand panel: logo + title + subtitle + plan pricing. Used by the
/// auth pages — pricing lives here so it's visible before signing in. ponytail:
/// literals, not fetched. Lemon Squeezy variant 1718877 is the source of
/// truth for the price ($10/yr, verified against the LS API 2026-08-08) — this is a
/// copy, so change both together. Wire to /api/config if the price starts moving.
pub fn brand_panel(subtitle: &str) -> Element {
    let state = use_app_state();
    // The Pro line is the one pricing surface a visitor can act on from here,
    // so it must not read as purchasable where billing is off (DEF-166).
    let pro_checkout = state.feature(|f| f.pro_checkout);
    rsx! {
        div { style: "display:flex; flex-direction:column; align-items:center; justify-content:center; height:100%; text-align:center; gap:var(--space-md); padding:var(--space-md);",
            BrandLogo { size: 72 }
            h1 { style: "font-family: var(--mono, monospace); font-size: 1.3rem; font-weight: 800; margin: 0;",
                "definitely-not-crosswords" }
            p { class: "muted", style: "font-size: var(--fs-sm); line-height: 1.6; max-width: 16rem;", "{subtitle}" }
            div { style: "display:flex; flex-direction:column; gap:var(--space-xs); max-width:18rem; font-family: var(--mono, monospace); font-size: var(--fs-2xs); line-height:1.6;",
                p { class: "muted", style: "margin:0;",
                    "Free — solve unlimited puzzles, generate 5 a month, teams of 4." }
                p { class: "muted", style: "margin:0;",
                    if pro_checkout {
                        "Pro — $10/year: unlimited generation, teams of 10. Cancel anytime."
                    } else {
                        "Pro — $10/year: unlimited generation, teams of 10. Opening soon."
                    } }
            }
        }
    }
}
