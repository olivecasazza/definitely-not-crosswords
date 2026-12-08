//! Admin draft review: unpublished games (drafts) and live games, with a grid
//! and clue preview, Approve (publish) and Unpublish.
//!
//! Server: `admin.listGames`, `admin.setGamePublished`, and `/api/grids/:id`
//! (admins may read unpublished games).

use dioxus::prelude::*;
use panel_kit::widgets::button::Button;
use panel_kit_core::widgets::data_table::{Align, ColumnKind};
use serde::Deserialize;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;

use crate::components::ui::{fit_width, text_table, Col, ConfirmModal, Drawer};
use crate::net;
use crossword_core::fmt::format_date;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewGame {
    id: String,
    title: String,
    created_at: Option<String>,
    creator_name: Option<String>,
    creator_email: Option<String>,
    words: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewPage {
    games: Vec<ReviewGame>,
    has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct GridDims {
    w: usize,
    h: usize,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GridQuestion {
    number: i32,
    direction: String,
    answer: String,
    clue: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct GridPreview {
    grid: GridDims,
    cells: Vec<Vec<Option<String>>>,
    questions: Vec<GridQuestion>,
}

/// The draft or live game list on panel-kit's table. Creator and date fold
/// away on a narrow panel so the title keeps its room.
fn games_table(id: &str, games: Vec<ReviewGame>, open: EventHandler<String>) -> Element {
    use panel_kit::widgets::data_table::{
        Control, DataColumnSpec, DataTable, TableData, TableDefaults, Value,
    };
    let columns = vec![
        DataColumnSpec::new("title", "Title"),
        DataColumnSpec::new("creator", "Creator")
            .narrow()
            .width(fit_width("Creator", 24)),
        DataColumnSpec::new("created", "Created")
            .narrow()
            .width(fit_width("Created", 16)),
        DataColumnSpec::new("words", "Words")
            .number()
            .align(Align::Right)
            .width(fit_width("Words", 7)),
    ];
    let creators: Vec<String> = games.iter().map(creator).collect();
    let dates: Vec<String> = games
        .iter()
        .map(|g| g.created_at.as_deref().map(format_date).unwrap_or_default())
        .collect();
    let mut builder = TableData::builder(&columns);
    for (i, g) in games.iter().enumerate() {
        builder.row(
            &g.id,
            [
                Value::Text(&g.title),
                Value::Text(&creators[i]),
                Value::Text(&dates[i]),
                Value::Number(g.words as f64),
            ],
        );
    }
    let data = builder.build();
    let cell = move |(row, col): (usize, usize)| -> Element {
        let Some(g) = games.get(row) else {
            return rsx! {};
        };
        match col {
            0 => rsx! { "{g.title}" },
            1 => rsx! { span { class: "muted", "{creators[row]}" } },
            2 => rsx! { span { class: "muted", "{dates[row]}" } },
            _ => rsx! { "{g.words}" },
        }
    };
    rsx! {
        DataTable {
            id: "{id}",
            label: "Games",
            columns,
            data,
            cell: cell,
            defaults: TableDefaults::default(),
            toolbar: vec![Control::Quick, Control::Columns, Control::Tally],
            placeholder: "filter games",
            on_row: open,
            empty: rsx! { span { class: "muted", "No games here." } },
        }
    }
}

const CLUE_COLS: &[Col] = &[
    ("n", "#", ColumnKind::Number, Align::Right, 6),
    ("answer", "Answer", ColumnKind::Text, Align::Left, 13),
    ("clue", "Clue", ColumnKind::Text, Align::Left, 0),
];

fn creator(g: &ReviewGame) -> String {
    g.creator_name
        .clone()
        .filter(|n| !n.is_empty())
        .or_else(|| g.creator_email.clone())
        .unwrap_or_else(|| "—".to_string())
}

fn load(
    published: bool,
    offset: usize,
    mut games: Signal<Vec<ReviewGame>>,
    mut has_more: Signal<bool>,
    mut loading: Signal<bool>,
    mut error: Signal<String>,
) {
    loading.set(true);
    spawn_local(async move {
        let res: Result<ReviewPage, String> = net::query_as(
            "admin.listGames",
            Some(json!({ "published": published, "offset": offset })),
        )
        .await;
        match res {
            Ok(page) => {
                if offset == 0 {
                    games.set(page.games);
                } else {
                    games.write().extend(page.games);
                }
                has_more.set(page.has_more);
                error.set(String::new());
            }
            Err(e) => error.set(net::trpc_err_msg(e)),
        }
        loading.set(false);
    });
}

/// The Drafts admin panel.
#[component]
pub fn AdminDrafts() -> Element {
    // false: drafts (unpublished); true: live games.
    let mut show_live = use_signal(|| false);
    let games = use_signal(Vec::<ReviewGame>::new);
    let has_more = use_signal(|| false);
    let loading = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut selected = use_signal(|| None::<usize>);
    let mut preview = use_signal(|| None::<Result<GridPreview, String>>);
    let mut busy = use_signal(|| false);
    let mut confirm_unpublish = use_signal(|| false);

    use_effect(move || {
        let live = show_live();
        load(live, 0, games, has_more, loading, error);
    });

    let open = move |id: String| {
        let Some(i) = games.peek().iter().position(|g| g.id == id) else {
            return;
        };
        selected.set(Some(i));
        preview.set(None);
        let Some(id) = games.peek().get(i).map(|g| g.id.clone()) else {
            return;
        };
        spawn_local(async move {
            let res = net::get_grid(&id)
                .await
                .and_then(|v| serde_json::from_value::<GridPreview>(v).map_err(|e| e.to_string()));
            preview.set(Some(res));
        });
    };

    let mut set_published = move |publish: bool| {
        let Some(i) = selected() else { return };
        let Some(id) = games.peek().get(i).map(|g| g.id.clone()) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let res = net::mutation(
                "admin.setGamePublished",
                Some(json!({ "gameId": id, "published": publish })),
            )
            .await;
            busy.set(false);
            confirm_unpublish.set(false);
            match res {
                Ok(_) => {
                    selected.set(None);
                    load(show_live(), 0, games, has_more, loading, error);
                }
                Err(e) => error.set(net::trpc_err_msg(e)),
            }
        });
    };

    let list = games.read().clone();
    let live = show_live();
    let sel_game = selected().and_then(|i| games.read().get(i).cloned());

    rsx! {
        div { class: "col admin-fill admin-drafts",
            div { class: "row admin-bar",
                div { role: "group", aria_label: "Which games", class: "row admin-drafts-filter",
                    Button {
                        pressed: Some(!live),
                        on_press: move |_| { selected.set(None); show_live.set(false) },
                        "Drafts"
                    }
                    Button {
                        pressed: Some(live),
                        on_press: move |_| { selected.set(None); show_live.set(true) },
                        "Live"
                    }
                }
                Button {
                    disabled: loading(),
                    on_press: move |_| load(show_live(), 0, games, has_more, loading, error),
                    if loading() { "Refreshing" } else { "Refresh" }
                }
            }
            if !error.read().is_empty() {
                div { class: "error admin-cell-b", role: "alert", {error.read().clone()} }
            }
            {games_table(
                if live { "admin-live-games" } else { "admin-draft-games" },
                list,
                EventHandler::new(open),
            )}
            if has_more() {
                Button {
                    disabled: loading(),
                    on_press: move |_| {
                        let n = games.peek().len();
                        load(show_live(), n, games, has_more, loading, error)
                    },
                    if loading() { "Loading" } else { "Load more" }
                }
            }
        }

        if let Some(g) = sel_game {
            Drawer {
                title: g.title.clone(),
                on_close: move |_| selected.set(None),
                div { class: "col admin-drafts-preview",
                    p { class: "muted",
                        "By {creator(&g)} · {g.words} words · "
                        if live { "live" } else { "draft" }
                    }
                    div { class: "row admin-drafts-actions",
                        if live {
                            Button {
                                disabled: busy(),
                                on_press: move |_| confirm_unpublish.set(true),
                                "Unpublish"
                            }
                        } else {
                            Button {
                                disabled: busy(),
                                on_press: move |_| set_published(true),
                                if busy() { "Approving" } else { "Approve and publish" }
                            }
                        }
                    }
                    match preview() {
                        None => rsx! { p { class: "muted", "Loading the grid…" } },
                        Some(Err(e)) => rsx! { p { class: "error", role: "alert", "{e}" } },
                        Some(Ok(p)) => rsx! { GridAndClues { preview: p } },
                    }
                }
            }
        }

        if confirm_unpublish() {
            ConfirmModal {
                title: "Unpublish this game?".to_string(),
                body: "It disappears from the public game list. Players' history stays.".to_string(),
                confirm_label: "Unpublish".to_string(),
                busy: busy(),
                on_confirm: move |_| set_published(false),
                on_cancel: move |_| confirm_unpublish.set(false),
            }
        }
    }
}

/// Read-only answer grid and clue list.
#[component]
fn GridAndClues(preview: GridPreview) -> Element {
    let cols = preview.grid.w.max(1);
    let style = format!("grid-template-columns: repeat({cols}, 1.6rem);");
    let mut across: Vec<&GridQuestion> = preview
        .questions
        .iter()
        .filter(|q| q.direction == "ACROSS")
        .collect();
    let mut down: Vec<&GridQuestion> = preview
        .questions
        .iter()
        .filter(|q| q.direction == "DOWN")
        .collect();
    across.sort_by_key(|q| q.number);
    down.sort_by_key(|q| q.number);
    let clue_rows = |qs: &[&GridQuestion]| -> Vec<(String, Vec<String>)> {
        qs.iter()
            .map(|q| {
                (
                    format!("{}-{}", q.direction, q.number),
                    vec![q.number.to_string(), q.answer.clone(), q.clue.clone()],
                )
            })
            .collect()
    };
    rsx! {
        div {
            class: "admin-drafts-grid",
            style: "{style}",
            role: "img",
            aria_label: "Answer grid, {preview.grid.w} by {preview.grid.h}",
            for (y, row) in preview.cells.iter().enumerate() {
                for (x, cell) in row.iter().enumerate() {
                    div {
                        key: "{x}-{y}",
                        class: if cell.is_some() { "admin-drafts-cell" } else { "admin-drafts-cell admin-drafts-block" },
                        {cell.clone().unwrap_or_default()}
                    }
                }
            }
        }
        h3 { class: "admin-section-title", "Across" }
        {text_table("admin-draft-across", CLUE_COLS, clue_rows(&across), None)}
        h3 { class: "admin-section-title", "Down" }
        {text_table("admin-draft-down", CLUE_COLS, clue_rows(&down), None)}
    }
}
