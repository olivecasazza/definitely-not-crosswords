//! `/admin`: a panel-kit workspace with one panel each for puzzles, users and discounts.

use crate::components::admin::mobile_banner;
use crate::components::admin_discounts::AdminDiscounts;
use crate::components::admin_games::AdminGames;
use crate::components::admin_users::AdminUsers;
use dioxus::prelude::*;
use panel_kit::{LayoutBuilder, PanelKind, PanelWin, SurfaceClass};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum AdminPanel {
    Puzzles,
    Users,
    Discounts,
}

impl PanelKind for AdminPanel {
    fn title(self) -> &'static str {
        match self {
            AdminPanel::Puzzles => "Puzzles",
            AdminPanel::Users => "Users",
            AdminPanel::Discounts => "Discounts",
        }
    }
}

const ADMIN_RESTORE_SHORTCUTS: &[(&str, AdminPanel)] = &[
    ("1", AdminPanel::Puzzles),
    ("2", AdminPanel::Users),
    ("3", AdminPanel::Discounts),
];

fn default_layout() -> Vec<PanelWin<AdminPanel>> {
    let mut b = LayoutBuilder::new();
    vec![
        b.at(AdminPanel::Puzzles, 16.0, 16.0, 1888.0, 560.0)
            .with_tile(4, 1),
        b.at(AdminPanel::Users, 16.0, 592.0, 936.0, 320.0)
            .with_tile(2, 1),
        b.at(AdminPanel::Discounts, 968.0, 592.0, 936.0, 320.0)
            .with_tile(2, 1),
    ]
}

#[component]
pub fn AdminIndex() -> Element {
    let ws = crate::workspace::use_panel_workspace("admin_layout_v2", default_layout);
    crate::store::sync_panel_mode(ws.snapshot);

    if let Some(gate) = crate::store::use_auth_guard(crossword_core::auth::Role::Admin) {
        return gate;
    }

    // Phones review and publish; forms that create or edit stay on wider screens.
    let mobile_ro = crate::workspace::surface_class(&ws) == SurfaceClass::Compact;

    let body = move |kind: AdminPanel, _maximized: bool| -> Element {
        rsx! {
            div { class: "admin-scroll admin-gap",
                match kind {
                    AdminPanel::Puzzles => rsx! { AdminGames { mobile_ro } },
                    AdminPanel::Users => rsx! { AdminUsers { mobile_ro } },
                    AdminPanel::Discounts => rsx! { AdminDiscounts { mobile_ro } },
                }
            }
        }
    };

    rsx! {
        style { {ADMIN_CSS} }
        div { class: "col admin-full",
            if mobile_ro {
                {mobile_banner()}
            }
            {crate::workspace::render_workspace(&ws, body, ADMIN_RESTORE_SHORTCUTS)}
        }
    }
}

const ADMIN_CSS: &str = r#"
.admin-scroll { display: flex; flex-direction: column; padding: 1rem; height: 100%; overflow-y: auto; }
.admin-full { height: 100%; }
.admin-scroll > * { flex-shrink: 0; }
.admin-table-box { flex: 1 0 18rem; display: flex; flex-direction: column; min-width: 0; }
.admin-sub { margin: 0; font-size: var(--fs-xs); color: var(--text-secondary); line-height: 1.6; max-width: 68ch; }
.admin-section-title { margin: 0; font-size: var(--fs-md); font-weight: 700; font-family: var(--mono); text-transform: uppercase; letter-spacing: .05em; color: var(--text-secondary); }
.admin-label { font-size: var(--fs-xs); font-weight: 700; text-transform: uppercase; letter-spacing: .05em; color: var(--text-secondary); }
.admin-toolbar { display: flex; flex-wrap: wrap; align-items: flex-end; gap: .75rem; }
.admin-tight { gap: .25rem; }
.admin-tight-min0 { gap: .25rem; min-width: 0; }
.admin-gap { gap: .5rem; }
.admin-gap-lg { gap: 1rem; }
.admin-gap-125 { gap: 1.25rem; }
.admin-micro-gap { gap: .125rem; }
.admin-wrap-all { flex-wrap: wrap; }
.admin-row-between { display: flex; justify-content: space-between; align-items: center; gap: .75rem; flex-wrap: wrap; }
.admin-inline { display: flex; align-items: center; gap: .5rem; }
.admin-inline-tight { display: flex; align-items: center; gap: .25rem; }
.admin-inline-btn { display: flex; align-items: center; gap: .5rem; cursor: pointer; }
.admin-flex-end { display: flex; align-items: flex-end; }
.admin-col-fill { display: flex; flex-direction: column; gap: .75rem; height: 100%; }
.admin-col-fill-hidden { display: flex; flex-direction: column; gap: .75rem; height: 100%; overflow: hidden; }
.admin-cell-sm { padding: .5rem .75rem; font-size: var(--fs-xs); }
.admin-nowrap { white-space: nowrap; }
.admin-mono { font-family: var(--mono); }
.admin-anywhere { overflow-wrap: anywhere; }
.admin-grow-min0 { flex: 1; min-width: 0; }
.admin-input-full { width: 100%; }
.admin-panel { padding: 1rem; font-size: var(--fs-sm); }
.admin-panel-tight { padding: .75rem; font-size: var(--fs-sm); }
.admin-tag { font-family: var(--mono); font-size: var(--fs-2xs); font-weight: 700; text-transform: uppercase; letter-spacing: .05em; }
.admin-tag-plain { font-size: var(--fs-2xs); }
.admin-bold { font-weight: 700; }
.admin-med { font-weight: 500; }
.admin-note { font-size: var(--fs-xs); color: var(--text-secondary); }
.admin-note-b { font-size: var(--fs-xs); color: var(--text-secondary); border-top: 1px solid var(--border-app); padding-top: 1rem; }
.admin-foot-row { display: flex; gap: .75rem; border-top: 1px solid var(--border-app); padding-top: 1rem; }
.admin-grid-160 { display: grid; gap: .75rem; grid-template-columns: repeat(auto-fill, minmax(160px, 1fr)); align-items: end; }
.admin-grid-160-scroll { display: grid; gap: .75rem; grid-template-columns: repeat(auto-fill, minmax(160px, 1fr)); align-items: end; overflow-y: auto; padding: .5rem; }
.admin-grid-90 { display: grid; gap: .75rem; grid-template-columns: repeat(auto-fill, minmax(90px, 1fr)); }
.admin-drafts-filter, .admin-drafts-actions { gap: .5rem; }
.admin-drafts-preview { gap: .75rem; }
.admin-drafts-grid { display: grid; gap: 1px; background: var(--border-app); border: 1px solid var(--border-app); width: max-content; max-width: 100%; overflow-x: auto; }
.admin-drafts-cell { width: 1.6rem; height: 1.6rem; display: flex; align-items: center; justify-content: center; font-family: var(--mono); font-size: var(--fs-xs); font-weight: 700; background: var(--bg-cell-letter); }
.admin-drafts-block { background: var(--bg-cell-empty); }
/* Fields align from the top, so a hint under one never shifts its neighbours. */
.admin-form { display: grid; gap: 1rem; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); align-content: start; align-items: start; }
.admin-form-wide { grid-column: 1 / -1; }
.pk-btn.danger { color: var(--color-error); border-color: var(--color-error); }
.pk-btn.danger:hover { color: var(--color-error); border-color: var(--color-error); background: color-mix(in srgb, var(--color-error) 12%, transparent); }
.admin-view { display: flex; flex-direction: column; gap: .75rem; flex: 1 0 auto; }
.admin-view[hidden] { display: none; }
.admin-drafts-preview > * { flex-shrink: 0; }
.admin-clues { display: grid; gap: 1.5rem; grid-template-columns: repeat(auto-fit, minmax(min(24rem, 100%), 1fr)); align-items: start; }
.admin-clue-list { list-style: none; margin: .5rem 0 0; padding: 0; font-size: var(--fs-sm); }
.admin-clue-list li { display: grid; grid-template-columns: 2.5ch 12ch 1fr; gap: .5rem; padding: .375rem 0; border-bottom: 1px solid var(--border-app); overflow-wrap: anywhere; }
"#;
