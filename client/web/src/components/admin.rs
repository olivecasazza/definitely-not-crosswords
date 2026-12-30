//! Shared admin building blocks: status and tag chips, and the mobile banner.

use dioxus::prelude::*;
use panel_kit::badge::{Badge, BadgeClickKind, BadgeKind, BadgeSpec};
use panel_kit::widgets::button::Button;

/// Status chip (job status, verified/pending)
/// rendered through panel-kit's shared badge model and web painter.
pub fn status_badge(value: String, accent: &'static str) -> Element {
    let mut spec = BadgeSpec::new("status", value, BadgeKind::Status);
    spec.small = true;
    // Read-only: a label, not a control (no button, no tab stop).
    spec.click_kind = BadgeClickKind::Static;
    rsx! {
        // CSS variables are intentionally the web painter's documented
        // `accent_color` escape hatch; BadgeSpec's portable accent is RGB.
        Badge {
            spec,
            accent_color: accent.to_string(),
            on_action: move |_| {},
        }
    }
}

/// Small tag chip (role, test-mode, new-user, env) rendered through
/// panel-kit's shared badge model. `BadgeKind::Tag` retains the stable
/// `tag_hue` utility for callers that need a generated categorical accent;
/// these app chips deliberately use the existing explicit theme accents.
pub fn tag_badge(field: &'static str, value: String, accent: Option<&'static str>) -> Element {
    let mut spec = BadgeSpec::new(field, value, BadgeKind::Tag);
    spec.small = true;
    spec.click_kind = BadgeClickKind::Static;
    rsx! {
        Badge {
            spec,
            accent_color: accent.map(str::to_string),
            on_action: move |_| {},
        }
    }
}

/// Verified/pending pill shared by the users table and the detail drawer.
pub fn verified_badge(verified: bool) -> Element {
    status_badge(
        if verified { "Verified" } else { "Pending" }.to_string(),
        if verified {
            "var(--color-success)"
        } else {
            "var(--text-secondary)"
        },
    )
}

/// Accent token for a role tag chip.
pub fn role_accent(role: &str) -> &'static str {
    match role {
        "ADMIN" => "var(--color-warning)",
        "VIP" => "var(--color-success)",
        _ => "var(--text-secondary)",
    }
}

/// Mobile read-only banner shared by the admin write surfaces.
pub fn mobile_banner() -> Element {
    rsx! {
        div { class: "muted", style: "font-size: var(--fs-xs);padding:var(--space-sm) var(--space-md);border-bottom:1px solid var(--border-app)",
            "Editing requires a desktop viewport."
        }
    }
}

/// Confirmation for a destructive action, shown in place inside its panel.
#[component]
pub fn InlineConfirm(
    title: String,
    body: String,
    confirm_label: String,
    busy: bool,
    on_confirm: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "app-card col admin-panel admin-gap", role: "alert",
            strong { "{title}" }
            span { class: "muted", "{body}" }
            div { class: "row admin-gap",
                Button { on_press: move |_| on_cancel.call(()), "Cancel" }
                Button {
                    class: "pk-btn danger",
                    disabled: busy,
                    on_press: move |_| on_confirm.call(()),
                    "{confirm_label}"
                }
            }
        }
    }
}
