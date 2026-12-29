//! `/admin`: one page, three jobs — games, users, discounts.

use crate::components::admin::mobile_banner;
use crate::components::admin_discounts::AdminDiscounts;
use crate::components::admin_games::AdminGames;
use crate::components::admin_users::AdminUsers;
use crate::components::footer::FooterMeta;
use crate::components::ui::SectionTabs;
use dioxus::prelude::*;
use panel_kit::surface::{observe_viewport, surface_profile, viewport_size};
use panel_kit::SurfaceClass;
use panel_kit_core::reducer::Viewport;

#[component]
pub fn AdminIndex() -> Element {
    let mut section = use_signal(|| 0usize);
    let mut width = use_signal(|| viewport_size().0);
    let _status = observe_viewport(EventHandler::new(move |size: Viewport| {
        width.set(size.width)
    }));

    if let Some(gate) = crate::store::use_auth_guard(crossword_core::auth::Role::Admin) {
        return gate;
    }

    // Phones review and publish; forms that create or edit stay on wider screens.
    let mobile_ro = surface_profile(width()).class == SurfaceClass::Compact;

    // Sections stay mounted so a running generation survives a tab switch.
    rsx! {
        style { {ADMIN_CSS} }
        div { class: "admin-page",
            if mobile_ro {
                {mobile_banner()}
            }
            div { class: "admin-body",
                h1 { class: "admin-title", "Admin" }
                SectionTabs {
                    tabs: vec!["Games".to_string(), "Users".to_string(), "Discounts".to_string()],
                    active: section(),
                    on_select: move |i| section.set(i),
                }
                section { class: "admin-section", hidden: section() != 0, AdminGames { mobile_ro } }
                section { class: "admin-section", hidden: section() != 1, AdminUsers { mobile_ro } }
                section { class: "admin-section", hidden: section() != 2, AdminDiscounts { mobile_ro } }
            }
            footer { class: "admin-footer", FooterMeta {} }
        }
    }
}

const ADMIN_CSS: &str = r#"
.admin-scroll { display: flex; flex-direction: column; padding: 1rem; height: 100%; overflow-y: auto; }
.admin-title { margin: 0; font-size: 1.125rem; font-weight: 700; letter-spacing: .05em; }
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
.admin-page { flex: 1 1 auto; min-height: 0; display: flex; flex-direction: column; overflow-y: auto; }
.admin-body { flex: 1 0 auto; display: flex; flex-direction: column; gap: .75rem; width: 100%; max-width: 72rem; margin: 0 auto; padding: 1rem; box-sizing: border-box; }
.admin-section { display: flex; flex-direction: column; gap: .75rem; min-width: 0; }
.admin-section[hidden] { display: none; }
.admin-table-box { height: 60vh; min-height: 18rem; display: flex; flex-direction: column; min-width: 0; }
.admin-footer { display: flex; padding: .5rem 1rem; border-top: 1px solid var(--border-app); }
/* Fields align from the top, so a hint under one never shifts its neighbours. */
.admin-form { display: grid; gap: 1rem; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); align-content: start; align-items: start; }
.admin-form-wide { grid-column: 1 / -1; }
.pk-btn.danger { color: var(--color-error); border-color: var(--color-error); }
.pk-btn.danger:hover { color: var(--color-error); border-color: var(--color-error); background: color-mix(in srgb, var(--color-error) 12%, transparent); }
.drawer:has(.admin-drafts-preview) { width: min(60rem, 100vw); }
.admin-drafts-preview > * { flex-shrink: 0; }
.admin-clues { display: grid; gap: 1.5rem; grid-template-columns: repeat(auto-fit, minmax(min(24rem, 100%), 1fr)); align-items: start; }
.admin-clue-list { list-style: none; margin: .5rem 0 0; padding: 0; font-size: var(--fs-sm); }
.admin-clue-list li { display: grid; grid-template-columns: 2.5ch 12ch 1fr; gap: .5rem; padding: .375rem 0; border-bottom: 1px solid var(--border-app); overflow-wrap: anywhere; }
"#;
