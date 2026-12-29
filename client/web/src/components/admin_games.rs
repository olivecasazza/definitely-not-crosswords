//! Admin puzzles: one table of drafts, live games and runs. Generate, read the
//! answers and clues, publish or unpublish.
//!
//! Server: `generator.runGeneration`, `generator.listJobs`, `admin.listGames`,
//! `admin.setGamePublished`, and `/api/grids/:id` (admins may read drafts).

use crate::components::admin::InlineConfirm;
use crate::components::generation_progress::{GenerationProgress, Progress};
use crate::components::ui;
use crate::net::{self, query, subscribe, Subscription};
use crate::store::{use_app_state, Severity};
use crate::Route;
use crossword_core::fmt::format_date;
use dioxus::prelude::*;
use panel_kit::badge::BadgeTone;
use panel_kit::widgets::button::Button;
use panel_kit_core::widgets::data_table::Align;
use serde::Deserialize;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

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

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobRow {
    id: String,
    status: String,
    #[serde(default)]
    mine: bool,
    /// The saved event log; sent only for the caller's own RUNNING job.
    #[serde(default)]
    events: Option<Vec<Value>>,
    topic: String,
    width: i64,
    height: i64,
    created_at: String,
    #[serde(default)]
    error: Option<String>,
    result_game: Option<ResultGame>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResultGame {
    id: String,
    title: String,
}

// ── generator form state ─────────────────────────────────────────────────────

#[derive(Clone)]
struct GenForm {
    topic: String,
    title: String,
    width: i64,
    height: i64,
    min_word_length: i64,
    max_word_length: i64,
    target_words: i64,
    runs: i64,
    max_attempts: i64,
}

impl Default for GenForm {
    fn default() -> Self {
        Self {
            topic: "space exploration and planetary science".to_string(),
            title: String::new(),
            width: 21,
            height: 21,
            min_word_length: 3,
            max_word_length: 12,
            target_words: 42,
            runs: 20,
            max_attempts: 180,
        }
    }
}

fn form_to_json(f: &GenForm) -> Value {
    json!({
        "title": f.title,
        "params": {
            "topic": f.topic,
            "width": f.width,
            "height": f.height,
            "minWordLength": f.min_word_length,
            "maxWordLength": f.max_word_length,
            "targetWords": f.target_words,
            "runs": f.runs,
            "maxAttempts": f.max_attempts,
        }
    })
}

/// One line of the puzzle table: a saved game, or a run that has none.
#[derive(Clone)]
struct PuzzleRow {
    /// Game id; empty for a run without a game.
    game_id: String,
    title: String,
    status: &'static str,
    creator: String,
    created_at: Option<String>,
    words: Option<i64>,
    note: String,
}

/// Drafts, live games, and the runs still going or failed, newest first.
fn puzzle_rows(drafts: &[ReviewGame], live: &[ReviewGame], jobs: &[JobRow]) -> Vec<PuzzleRow> {
    let game = |g: &ReviewGame, status| PuzzleRow {
        game_id: g.id.clone(),
        title: g.title.clone(),
        status,
        creator: creator(g),
        created_at: g.created_at.clone(),
        words: Some(g.words),
        note: String::new(),
    };
    let mut rows: Vec<PuzzleRow> = drafts
        .iter()
        .map(|g| game(g, "draft"))
        .chain(live.iter().map(|g| game(g, "live")))
        .chain(
            jobs.iter()
                .filter(|j| j.result_game.is_none())
                .map(|j| PuzzleRow {
                    game_id: String::new(),
                    title: format!("{} ({}x{})", j.topic, j.width, j.height),
                    status: if j.status == "FAILED" {
                        "failed"
                    } else {
                        "generating"
                    },
                    creator: String::new(),
                    created_at: Some(j.created_at.clone()),
                    words: None,
                    note: j.error.clone().unwrap_or_default(),
                }),
        )
        .collect();
    // ISO timestamps sort as text.
    rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    rows
}

fn puzzle_table(
    rows: Vec<PuzzleRow>,
    loading: bool,
    open: EventHandler<(String, String)>,
) -> Element {
    use panel_kit::widgets::data_table::{
        Control, DataColumnSpec, DataTable, TableData, TableDefaults, Value,
    };
    let columns = vec![
        DataColumnSpec::new("status", "Status")
            .enumerated()
            .width("13ch"),
        DataColumnSpec::new("title", "Puzzle"),
        DataColumnSpec::new("note", "Why it failed").narrow(),
        DataColumnSpec::new("creator", "Creator")
            .narrow()
            .width("24ch"),
        DataColumnSpec::new("created", "Created").width("16ch"),
        DataColumnSpec::new("words", "Words")
            .number()
            .align(Align::Right)
            .width("7ch"),
    ];
    let dates: Vec<String> = rows
        .iter()
        .map(|r| r.created_at.as_deref().map(format_date).unwrap_or_default())
        .collect();
    let mut builder = TableData::builder(&columns);
    for (i, r) in rows.iter().enumerate() {
        builder.row(
            &i.to_string(),
            [
                Value::Text(r.status),
                Value::Text(&r.title),
                Value::Text(&r.note),
                Value::Text(&r.creator),
                Value::Text(&dates[i]),
                r.words.map_or(Value::Missing, |w| Value::Number(w as f64)),
            ],
        );
    }
    let data = builder.build();
    let targets: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r.game_id.clone(), r.title.clone()))
        .collect();
    let cell = move |(row, col): (usize, usize)| -> Element {
        let Some(r) = rows.get(row) else {
            return rsx! {};
        };
        match col {
            0 => ui::tag(
                r.status,
                match r.status {
                    "live" => BadgeTone::Ok,
                    "failed" => BadgeTone::Warn,
                    _ => BadgeTone::Neutral,
                },
            ),
            1 => rsx! { "{r.title}" },
            2 => rsx! { span { class: "muted", "{r.note}" } },
            3 => rsx! { span { class: "muted", "{r.creator}" } },
            4 => rsx! { span { class: "muted", "{dates[row]}" } },
            _ => rsx! { {r.words.map(|w| w.to_string()).unwrap_or_default()} },
        }
    };
    let empty = if loading {
        "Loading puzzles…"
    } else {
        "No puzzles here."
    };
    rsx! {
        DataTable {
            id: "admin-puzzles",
            label: "Puzzles",
            columns,
            data,
            cell: cell,
            defaults: TableDefaults::default(),
            toolbar: vec![Control::Quick, Control::Filters, Control::Columns, Control::Tally],
            placeholder: "filter puzzles",
            on_row: move |id: String| {
                if let Some(target) = id.parse::<usize>().ok().and_then(|i| targets.get(i)) {
                    if !target.0.is_empty() {
                        open.call(target.clone());
                    }
                }
            },
            empty: rsx! { span { class: "muted", "{empty}" } },
        }
    }
}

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

fn progress_of(e: &Value) -> Progress {
    Progress {
        stage: e["stage"].as_str().unwrap_or("").to_string(),
        current: e["current"].as_i64().unwrap_or(0),
        total: e["total"].as_i64().unwrap_or(0),
        message: e["message"].as_str().map(str::to_string),
    }
}

fn do_load_jobs(
    mut jobs: Signal<Vec<JobRow>>,
    mut jobs_loading: Signal<bool>,
    mut jobs_error: Signal<String>,
    take: i64,
) {
    jobs_loading.set(true);
    jobs_error.set(String::new());
    spawn_local(async move {
        match query("generator.listJobs", Some(json!({"take": take}))).await {
            Ok(v) => {
                let parsed: Vec<JobRow> = serde_json::from_value(v).unwrap_or_default();
                jobs.set(parsed);
            }
            Err(e) => jobs_error.set(e),
        }
        jobs_loading.set(false);
    });
}

#[component]
pub fn AdminGames(mobile_ro: bool) -> Element {
    let state = use_app_state();
    // drafts and live games, listed together with the runs that made none
    let drafts = use_signal(Vec::<ReviewGame>::new);
    let drafts_more = use_signal(|| false);
    let live = use_signal(Vec::<ReviewGame>::new);
    let live_more = use_signal(|| false);
    let loading = use_signal(|| false);
    let error = use_signal(String::new);

    // review drawer: (game id, title)
    let mut selected = use_signal(|| None::<(String, String)>);
    let mut preview = use_signal(|| None::<Result<GridPreview, String>>);
    let mut busy = use_signal(|| false);
    let mut confirm_unpublish = use_signal(|| false);

    // generator
    let mut creating = use_signal(|| false);
    let mut form = use_signal(GenForm::default);
    let jobs = use_signal(Vec::<JobRow>::new);
    let jobs_loading = use_signal(|| false);
    let jobs_error = use_signal(String::new);
    let mut gen_log = use_signal(Vec::<Value>::new);
    let mut gen_progress = use_signal(|| None::<Progress>);
    // "idle" | "running" | "succeeded" | "failed"
    let mut gen_status = use_signal(|| "idle".to_string());
    let mut gen_error = use_signal(String::new);
    let mut elapsed_secs = use_signal(|| 0u64);
    // Subscription handle kept alive in a signal; drop = unsubscribe
    let mut sub_handle = use_signal(|| None::<Subscription>);

    let reload = use_callback(move |()| {
        load(false, 0, drafts, drafts_more, loading, error);
        load(true, 0, live, live_more, loading, error);
        do_load_jobs(jobs, jobs_loading, jobs_error, 100);
    });
    use_hook(move || reload.call(()));

    let open_game = use_callback(move |(id, title): (String, String)| {
        preview.set(None);
        selected.set(Some((id.clone(), title)));
        spawn_local(async move {
            let res = net::get_grid(&id)
                .await
                .and_then(|v| serde_json::from_value::<GridPreview>(v).map_err(|e| e.to_string()));
            preview.set(Some(res));
        });
    });

    let mut set_published = move |publish: bool| {
        let Some((id, _)) = selected.peek().clone() else {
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
                    state.toast(
                        Severity::Success,
                        if publish {
                            "Published. It is now in the Games library."
                        } else {
                            "Unpublished. It is back in drafts."
                        },
                    );
                    reload.call(());
                }
                Err(e) => state.toast(Severity::Error, net::trpc_err_msg(e)),
            }
        });
    };

    // A run outlives the page that started it: after a reload, find the
    // caller's running job, show its saved log and follow it to the end.
    let follow = use_callback(move |()| {
        spawn_local(async move {
            let mut following: Option<String> = None;
            loop {
                // A run started from this page streams over its own socket.
                if sub_handle.peek().is_some() {
                    return;
                }
                let rows: Vec<JobRow> =
                    match query("generator.listJobs", Some(json!({"take": 25}))).await {
                        Ok(v) => serde_json::from_value(v).unwrap_or_default(),
                        Err(_) if following.is_some() => {
                            gloo_timers::future::TimeoutFuture::new(1_500).await;
                            continue;
                        }
                        Err(_) => return,
                    };
                let job = match &following {
                    Some(id) => rows.into_iter().find(|j| &j.id == id),
                    None => rows.into_iter().find(|j| j.mine && j.status == "RUNNING"),
                };
                let Some(job) = job else { return };
                if following.is_none() {
                    following = Some(job.id.clone());
                    gen_status.set("running".to_string());
                    let started = js_sys::Date::parse(&job.created_at);
                    if !started.is_nan() {
                        elapsed_secs
                            .set(((js_sys::Date::now() - started).max(0.0) / 1000.0) as u64);
                    }
                }
                match job.status.as_str() {
                    "RUNNING" => {
                        let events = job.events.unwrap_or_default();
                        let is_progress = |e: &Value| e["type"] == "progress";
                        gen_progress.set(
                            events
                                .iter()
                                .rev()
                                .find(|e| is_progress(e))
                                .map(progress_of),
                        );
                        gen_log.set(events.into_iter().filter(|e| !is_progress(e)).collect());
                    }
                    "SUCCEEDED" => {
                        gen_status.set("succeeded".to_string());
                        if let Some(game) = job.result_game {
                            open_game.call((game.id, game.title));
                        }
                        reload.call(());
                        return;
                    }
                    _ => {
                        gen_status.set("failed".to_string());
                        gen_error.set(job.error.unwrap_or_else(|| "unknown error".to_string()));
                        return;
                    }
                }
                gloo_timers::future::TimeoutFuture::new(1_500).await;
                elapsed_secs += 2;
            }
        });
    });
    use_hook(move || follow.call(()));

    // Whether the open game is already published; a fresh one is a draft.
    let selected_live = selected
        .read()
        .as_ref()
        .is_some_and(|(id, _)| live.read().iter().any(|g| &g.id == id));

    let is_running = gen_status.read().as_str() == "running";
    let params_form = rsx! {
        // topic + submit row
        div { class: "row admin-toolbar",
            div { class: "col admin-grow-min0",
                label {
                    r#for: "topic",
                    class: "muted admin-label",
                    "Topic"
                }
                input {
                    id: "topic",
                    class: "pk-input admin-input-full",
                    r#type: "text",
                    value: "{form.read().topic}",
                    oninput: move |e| form.write().topic = e.value(),
                }
            }
            div { class: "col admin-grow-min0",
                label {
                    r#for: "title",
                    class: "muted admin-label",
                    "Title"
                }
                input {
                    id: "title",
                    class: "pk-input admin-input-full",
                    r#type: "text",
                    maxlength: "80",
                    placeholder: "blank = chosen for you",
                    value: "{form.read().title}",
                    oninput: move |e| form.write().title = e.value(),
                }
            }
        }

        // preset chips — client-side sugar over the grid dimensions
        div { class: "row admin-gap admin-wrap-all",
            for (name, w, h, min_len, max_len) in [
                ("Mini 5×5", 5i64, 5i64, 3i64, 5i64),
                ("Daily 15×15", 15, 15, 3, 12),
                ("Sunday 21×21", 21, 21, 3, 12),
            ] {
                Button {
                    class: "pk-btn",
                    on_press: move |_| {
                        let mut f = form.write();
                        f.width = w;
                        f.height = h;
                        f.min_word_length = min_len;
                        f.max_word_length = max_len;
                    },
                    {name}
                }
            }
        }

        // numeric params grid
        div { class: "admin-grid-90",
            for (label, value, min_val, max_val, setter) in [
                ("Width", form.read().width, 3i64, 50i64, 0usize),
                ("Height", form.read().height, 3, 50, 1),
                ("Min Len", form.read().min_word_length, 2, 50, 2),
                ("Max Len", form.read().max_word_length, 2, 50, 3),
                ("Answers", form.read().target_words, 1, 250, 4),
                ("Runs", form.read().runs, 1, 100, 5),
                ("Attempts", form.read().max_attempts, 1, 1000, 6),
            ] {
                label { class: "col",
                    span { class: "muted admin-label", {label} }
                    input {
                        class: "pk-input",
                        r#type: "number",
                        min: "{min_val}",
                        max: "{max_val}",
                        value: "{value}",
                        oninput: move |e| {
                            if let Ok(n) = e.value().parse::<i64>() {
                                let mut f = form.write();
                                match setter {
                                    0 => f.width = n,
                                    1 => f.height = n,
                                    2 => f.min_word_length = n,
                                    3 => f.max_word_length = n,
                                    4 => f.target_words = n,
                                    5 => f.runs = n,
                                    6 => f.max_attempts = n,
                                    _ => {}
                                }
                            }
                        },
                    }
                }
            }
        }

        Button {
            class: "pk-btn primary",
            disabled: is_running,
            on_press: move |_| {
                // drop previous subscription
                sub_handle.set(None);
                gen_log.set(vec![]);
                gen_progress.set(None);
                gen_status.set("running".to_string());
                gen_error.set(String::new());
                elapsed_secs.set(0);

                // tick elapsed every second until status != running
                spawn_local(async move {
                    loop {
                        gloo_timers::future::TimeoutFuture::new(1_000).await;
                        if gen_status.read().as_str() != "running" {
                            break;
                        }
                        let cur = *elapsed_secs.read();
                        elapsed_secs.set(cur + 1);
                    }
                });

                let input = form_to_json(&form.read());
                let handle = subscribe(
                    "generator.runGeneration",
                    Some(input),
                    move |data: Value| {
                        let etype = data["type"].as_str().unwrap_or("").to_string();
                        if etype == "progress" {
                            gen_progress.set(Some(progress_of(&data)));
                            return;
                        }

                        gen_log.write().push(data.clone());

                        match etype.as_str() {
                            "completed" => {
                                gen_status.set("succeeded".to_string());
                                gen_progress.set(None);
                                if let Some(gid) = data["gameId"].as_str() {
                                    open_game.call((
                                        gid.to_string(),
                                        data["title"].as_str().unwrap_or("New puzzle").to_string(),
                                    ));
                                }
                                reload.call(());
                            }
                            "failed" if data["disconnected"] == true => {
                                sub_handle.set(None);
                                follow.call(());
                            }
                            "failed" => {
                                gen_status.set("failed".to_string());
                                let err = data["error"].as_str().unwrap_or("unknown error").to_string();
                                gen_error.set(err);
                            }
                            _ => {}
                        }
                    },
                    // Supervised like every other subscription
                    // (so a dropped stream reconnects), but the
                    // admin console has no connection pill to
                    // render. DEF-175.
                    net::ignore_state,
                );
                sub_handle.set(Some(handle));
                creating.set(false);
            },
            if is_running { "Generating…" } else { "Generate" }
        }
    };

    let status = gen_status.read().clone();

    rsx! {
        div { class: "admin-view", hidden: selected.read().is_some(),
            div { class: "row admin-gap",
                if !mobile_ro {
                    Button {
                        class: "pk-btn primary",
                        disabled: status == "running",
                        on_press: move |_| creating.toggle(),
                        if status == "running" { "Generating…" } else if creating() { "Close" } else { "New puzzle" }
                    }
                }
                Button {
                    disabled: loading() || jobs_loading(),
                    on_press: move |_| reload.call(()),
                    "Refresh"
                }
            }

            if creating() {
                div { class: "col admin-gap", {params_form} }
            }

            if status == "running" || status == "failed" {
                div { class: "app-card admin-panel col admin-gap",
                    GenerationProgress {
                        log: gen_log.read().clone(),
                        progress: gen_progress.read().clone(),
                        running: status == "running",
                        status: status.clone(),
                        elapsed_secs: elapsed_secs(),
                    }
                    if status == "failed" {
                        div { class: "error", role: "alert", {gen_error.read().clone()} }
                        div { class: "row admin-gap",
                            Button { on_press: move |_| gen_status.set("idle".to_string()), "Dismiss" }
                        }
                    }
                }
            }

            for message in [error.read().clone(), jobs_error.read().clone()] {
                if !message.is_empty() {
                    div { class: "error", role: "alert", "{message}" }
                }
            }
            div { class: "admin-table-box",
                {puzzle_table(
                    puzzle_rows(&drafts.read(), &live.read(), &jobs.read()),
                    loading(),
                    EventHandler::new(move |g| open_game.call(g)),
                )}
            }
            if drafts_more() || live_more() {
                Button {
                    disabled: loading(),
                    on_press: move |_| {
                        if drafts_more() {
                            load(false, drafts.peek().len(), drafts, drafts_more, loading, error);
                        }
                        if live_more() {
                            load(true, live.peek().len(), live, live_more, loading, error);
                        }
                    },
                    "Load more"
                }
            }
        }

        if let Some((id, title)) = selected() {
            div { class: "col admin-drafts-preview",
                div { class: "row admin-drafts-actions",
                    Button {
                        on_press: move |_| {
                            confirm_unpublish.set(false);
                            selected.set(None);
                        },
                        "Back"
                    }
                    if selected_live {
                        Button {
                            class: "pk-btn danger",
                            disabled: busy(),
                            on_press: move |_| confirm_unpublish.set(true),
                            "Unpublish"
                        }
                        Link { to: Route::GameNew { id: id.clone() }, class: "pk-btn", "Play" }
                    } else {
                        Button {
                            class: "pk-btn primary",
                            disabled: busy(),
                            on_press: move |_| set_published(true),
                            if busy() { "Publishing…" } else { "Approve and publish" }
                        }
                    }
                }
                h2 { class: "admin-section-title", "{title}" }
                p { class: "muted", if selected_live { "Live" } else { "Draft" } }
                if confirm_unpublish() {
                    InlineConfirm {
                        title: "Unpublish this game?".to_string(),
                        body: "It disappears from the public game list. Players' history stays.".to_string(),
                        confirm_label: "Unpublish".to_string(),
                        busy: busy(),
                        on_confirm: move |_| set_published(false),
                        on_cancel: move |_| confirm_unpublish.set(false),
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
        div { class: "admin-clues",
            for (heading, list) in [("Across", across), ("Down", down)] {
                div { key: "{heading}",
                    h3 { class: "admin-section-title", "{heading}" }
                    ol { class: "admin-clue-list",
                        for q in list {
                            li { key: "{q.number}",
                                span { class: "muted", "{q.number}" }
                                span { class: "admin-mono admin-bold", "{q.answer}" }
                                span { "{q.clue}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
