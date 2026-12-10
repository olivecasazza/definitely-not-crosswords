//! Shared UI atoms. Classes live in `styles.rs` (injected once at the root);
//! these components only compose markup.

use crate::store::use_app_state;
use dioxus::prelude::*;
use panel_kit::widgets::button::Button;
use panel_kit_core::widgets::data_table::{Align, ColumnKind};

/// Global toast stack, rendered once in the shell. Desktop: top-right.
/// Mobile: bottom-center. Queue via `AppState::toast(severity, msg)`;
/// toasts auto-dismiss after 5s or on click.
#[component]
pub fn ToastHost() -> Element {
    let state = use_app_state();
    let toasts = state.toasts.read().clone();
    rsx! {
        div { class: "toast-host",
            for t in toasts {
                div {
                    key: "{t.id}",
                    class: "toast {t.severity.class()}",
                    role: "status",
                    onclick: move |_| {
                        let mut toasts = state.toasts;
                        toasts.write().retain(|x| x.id != t.id);
                    },
                    "{t.msg}"
                }
            }
        }
    }
}

/// The app's only modal — destructive confirms exclusively (editing uses
/// drawers). Red border; the action + object are echoed in `title` (e.g.
/// "Delete LAUNCH50?") so the second click is informed. `busy` disables the
/// confirm button while the mutation is in flight.
#[component]
pub fn ConfirmModal(
    title: String,
    body: String,
    confirm_label: String,
    busy: bool,
    on_confirm: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    use_effect(|| focus_dialog(".confirm-modal", "#modal-cancel"));
    rsx! {
        div { class: "modal-scrim", onclick: move |_| on_cancel.call(()),
            div {
                class: "app-card confirm-modal",
                role: "alertdialog",
                aria_modal: "true",
                onclick: move |e| e.stop_propagation(),
                h2 { class: "confirm-modal-title", "{title}" }
                p { class: "muted confirm-modal-body", "{body}" }
                div { class: "confirm-modal-actions",
                    Button { id: "modal-cancel",  on_press: move |_| on_cancel.call(()), "Cancel" }
                    Button {
                        class: "pk-btn confirm-modal-danger",
                        disabled: busy,
                        on_press: move |_| on_confirm.call(()),
                        "{confirm_label}"
                    }
                }
            }
        }
    }
}

/// Right-side panel sliding over the workspace (admin pattern: detail /
/// create forms). Scrim click or the ✕ closes; the caller owns open-state.
#[component]
pub fn Drawer(title: String, on_close: EventHandler<()>, children: Element) -> Element {
    use_effect(|| focus_dialog(".drawer", "#drawer-close"));
    rsx! {
        div { class: "drawer-scrim", onclick: move |_| on_close.call(()),
            aside {
                class: "drawer",
                role: "dialog",
                aria_modal: "true",
                onclick: move |e| e.stop_propagation(),
                div { class: "drawer-head",
                    span { class: "drawer-title", "{title}" }
                    Button {
                        id: "drawer-close",
                        class: "pk-btn drawer-close",
                        aria_label: "Close",
                        on_press: move |_| on_close.call(()),
                        "✕"
                    }
                }
                div { class: "drawer-body", {children} }
            }
        }
    }
}

/// Dialog hardening shared by `ConfirmModal` and `Drawer`. `aria_modal="true"`
/// alone tells assistive tech the rest of the page is inert, but a keyboard
/// user can still Tab straight out of the dialog and has no Escape. This
/// installs the missing halves: first control takes focus on open, Tab cycles
/// inside the dialog, Escape clicks the dialog's own close control, and the
/// listener detaches when the node leaves the DOM. Runs once per mount (the
/// effect has no dependencies), through `eval` — the same deferred-to-after-
/// flush mechanism main.rs's PageErrorPanel uses for its focus move.
fn focus_dialog(dialog_sel: &'static str, close_sel: &'static str) {
    let js = format!(
        r#"
      (() => {{
        const dlg = document.querySelector('{dialog_sel}');
        if (!dlg) return;
        const focusables = () => dlg.querySelectorAll(
          'button:not([disabled]), [href], input, select, textarea, [tabindex]:not([tabindex="-1"])');
        const f0 = focusables()[0];
        if (f0) f0.focus();
        const onKey = (e) => {{
          if (e.key === 'Escape') {{
            e.preventDefault();
            const c = document.querySelector('{close_sel}');
            if (c) c.click();
          }} else if (e.key === 'Tab') {{
            const f = [...focusables()];
            if (f.length === 0) return;
            const first = f[0], last = f[f.length - 1];
            if (e.shiftKey && document.activeElement === first) {{ e.preventDefault(); last.focus(); }}
            else if (!e.shiftKey && document.activeElement === last) {{ e.preventDefault(); first.focus(); }}
          }}
        }};
        document.addEventListener('keydown', onKey);
        const obs = new MutationObserver(() => {{
          if (!document.body.contains(dlg)) {{
            document.removeEventListener('keydown', onKey);
            obs.disconnect();
          }}
        }});
        obs.observe(document.body, {{ childList: true, subtree: true }});
      }})();
    "#
    );
    dioxus::document::eval(&js);
}

/// Podium colours come from the palette tokens in `styles.rs` so they flip with
/// the theme instead of hardcoding hex per rank.
pub fn rank_badge_style(index: usize) -> &'static str {
    match index {
        0 => "background: var(--pastel-yellow); color: var(--contrast-ink); border-color: var(--pastel-yellow);",
        1 => "background: var(--podium-silver); color: var(--contrast-ink); border-color: var(--podium-silver);",
        2 => "background: var(--podium-bronze); color: var(--contrast-ink); border-color: var(--podium-bronze);",
        _ => "background: var(--bg-cell-empty); color: var(--text-secondary); border-color: var(--border-app);",
    }
}

/// Square rank badge: gold/silver/bronze for the podium, neutral below.
/// `label` is the display text (usually the 1-based rank; ties may repeat).
#[component]
pub fn RankBadge(index: usize, label: String) -> Element {
    rsx! {
        span { class: "rank-badge", style: "{rank_badge_style(index)}", "{label}" }
    }
}

/// Square stat tile: uppercase mono eyebrow, big tabular number, optional sub.
#[component]
pub fn StatTile(label: String, value: String, sub: Option<String>) -> Element {
    rsx! {
        div { class: "app-card stat-tile",
            span { class: "stat-tile-label", "{label}" }
            span { class: "stat-tile-value", "{value}" }
            if let Some(s) = sub {
                span { class: "stat-tile-sub muted", "{s}" }
            }
        }
    }
}

/// Square segmented tab strip. Uppercase mono labels, active tab in yellow.
/// Full-width segments under 760px (CSS).
#[component]
pub fn SectionTabs(tabs: Vec<String>, active: usize, on_select: EventHandler<usize>) -> Element {
    rsx! {
        div { class: "section-tabs", role: "tablist",
            for (i, t) in tabs.into_iter().enumerate() {
                Button {
                    pressed: Some(i == active),
                    role: "tab",
                    aria_selected: i == active,
                    on_press: move |_| on_select.call(i),
                    "{t}"
                }
            }
        }
    }
}

/// Square dot-grid pulse spinner (5×5, identicon idiom). The app's only
/// spinner — circles are off-brand.
#[component]
pub fn SquarePulse() -> Element {
    rsx! {
        div { class: "square-pulse", role: "status", aria_label: "Loading",
            for i in 0..25usize {
                // diagonal wave: delay grows with manhattan distance from the corner
                div {
                    class: "square-pulse-cell",
                    style: "animation-delay: {(i % 5 + i / 5) * 80}ms;",
                }
            }
        }
    }
}

/// A small read-only panel-kit badge for a status or marker ("you", "draft",
/// a grid size). `Static` paints it as a label: no button, no tab stop.
pub fn tag(value: &str, tone: panel_kit::badge::BadgeTone) -> Element {
    use panel_kit::badge::{Badge, BadgeClickKind, BadgeKind, BadgeSpec, BadgeVariant};
    let spec = BadgeSpec {
        small: true,
        click_kind: BadgeClickKind::Static,
        ..BadgeSpec::new("tag", value, BadgeKind::Generic).with_tone(tone, BadgeVariant::Outline)
    };
    rsx! { Badge { spec, on_action: move |_| {} } }
}

/// A column: key, title, kind, alignment, fixed width in `ch` (0: flexible).
pub type Col = (&'static str, &'static str, ColumnKind, Align, u16);

/// A text table from columns and `(row id, cells)` on panel-kit's DataTable:
/// sorting, filtering and keyboard rows, and a header never clipped by a
/// short width.
pub fn text_table(
    name: &str,
    cols: &[Col],
    rows: Vec<(String, Vec<String>)>,
    on_row: Option<EventHandler<String>>,
) -> Element {
    use panel_kit::widgets::data_table::{
        Control, DataColumnSpec, DataTable, TableData, TableDefaults, Value,
    };
    let columns: Vec<DataColumnSpec> = cols
        .iter()
        .map(|&(key, title, kind, align, ch)| {
            let mut col = DataColumnSpec::new(key, title).align(align);
            col.kind = kind;
            if ch > 0 {
                col = col.width(format!("{ch}ch"));
            }
            col
        })
        .collect();
    let mut builder = TableData::builder(&columns);
    for (id, cells) in &rows {
        builder.row(
            id,
            columns.iter().zip(cells).map(|(c, v)| match c.kind {
                ColumnKind::Number => v
                    .parse::<f64>()
                    .map(Value::Number)
                    .unwrap_or(Value::Text(v)),
                _ => Value::Text(v),
            }),
        );
    }
    let data = builder.build();
    let cell = move |(row, col): (usize, usize)| -> Element {
        let text = rows
            .get(row)
            .and_then(|(_, c)| c.get(col))
            .cloned()
            .unwrap_or_default();
        rsx! { "{text}" }
    };
    rsx! {
        DataTable {
            id: "{name}",
            label: "{name}",
            columns,
            data,
            cell: cell,
            defaults: TableDefaults::default(),
            toolbar: vec![Control::Quick, Control::Tally],
            on_row,
            empty: rsx! { span { class: "muted", "Nothing here yet." } },
        }
    }
}
