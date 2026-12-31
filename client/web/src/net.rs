//! Async tRPC client over the wire format defined in `crossword_core::rpc`.
//!
//! Queries/mutations go over HTTP (`gloo-net`, same-origin so the next-auth
//! cookie rides along). Subscriptions speak tRPC's WebSocket JSON-RPC protocol.
//! The base path is relative (`/api/trpc`), so in dev `dx serve` proxies it to
//! Nuxt (see `Dioxus.toml`) and everything stays same-origin.
//!
//! Subscription sockets are supervised. `subscribe` used to hand back a bare
//! cancel handle with three silent exits — a failed open, a failed start frame
//! and a dropped stream all returned without telling anyone — so a dead socket
//! looked exactly like a live one and a co-op board quietly stopped being
//! co-op (see DEF-175). There is now one state machine ([`ConnectionState`])
//! that re-opens with jittered backoff, gives up after [`MAX_RETRY_ATTEMPTS`],
//! short-circuits on `navigator.onLine`, and reports every transition through a
//! single signal that all callers share.

use crossword_core::rpc;
use dioxus::prelude::{Readable, ScopeId, Signal, Writable};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures::channel::oneshot;
use futures::{FutureExt, SinkExt, StreamExt};
use gloo_net::http::Request;
use gloo_net::websocket::{futures::WebSocket, Message};
use gloo_timers::future::TimeoutFuture;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

/// Absolute backend origin baked at build time for non-browser (Tauri) bundles,
/// e.g. `CROSSWORD_API_BASE=https://crosswords.example.com`. When unset (the web
/// build) we stay same-origin: a relative HTTP path + page-derived WS origin.
const API_ORIGIN: Option<&str> = option_env!("CROSSWORD_API_BASE");

fn http_base() -> String {
    match API_ORIGIN {
        Some(o) => format!("{}/api/trpc", o.trim_end_matches('/')),
        None => "/api/trpc".to_string(),
    }
}

/// Map a non-2xx HTTP status to a friendly message. tRPC app errors come back as
/// HTTP 200 with an error envelope (handled by `parse_batch_single`); a non-2xx
/// here means a transport/gateway failure (an auth redirect, or a 5xx with an
/// HTML body) that must NOT be shown to the user as a raw status/body.
fn status_error(status: u16) -> Option<String> {
    match status {
        200..=299 => None,
        401 => Some("You need to sign in to do that.".into()),
        403 => Some("You don't have access to that.".into()),
        404 => Some("That wasn't found.".into()),
        429 => Some("Too many requests — give it a moment.".into()),
        500..=599 => Some("The server is having trouble right now. Please try again.".into()),
        s => Some(format!("Request failed ({s}).")),
    }
}

/// Extract a human-readable message from a tRPC error string.
///
/// `parse_batch_single` returns the full error JSON object as a string when the
/// server responds with `[{"error":{...}}]`. Try to pull `error.message`; fall
/// back to the raw string for plain network/parse errors.
pub fn trpc_err_msg(e: String) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(&e) {
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            return match msg {
                "UNAUTHORIZED" => "You need to sign in to do that.".into(),
                _ => msg.to_string(),
            };
        }
    }
    e
}

/// A tRPC query. `input` is the raw procedure input (None for no-arg procs).
pub async fn query(proc: &str, input: Option<Value>) -> Result<Value, String> {
    let url = rpc::query_url(&http_base(), proc, input.as_ref());
    let resp = Request::get(&url).send().await.map_err(|e| e.to_string())?;
    if let Some(msg) = status_error(resp.status()) {
        return Err(msg);
    }
    let text = resp.text().await.map_err(|e| e.to_string())?;
    rpc::parse_batch_single(&text)
}

/// A tRPC mutation (POST).
pub async fn mutation(proc: &str, input: Option<Value>) -> Result<Value, String> {
    let (url, body) = rpc::mutation_request(&http_base(), proc, input.as_ref());
    let resp = Request::post(&url)
        .header("content-type", "application/json")
        .body(body)
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(msg) = status_error(resp.status()) {
        return Err(msg);
    }
    let text = resp.text().await.map_err(|e| e.to_string())?;
    rpc::parse_batch_single(&text)
}

/// A generated game's grid and clues (`GET /api/grids/:id`): published games,
/// the caller's own drafts, and (for admins) any draft.
pub async fn get_grid(id: &str) -> Result<Value, String> {
    let url = match API_ORIGIN {
        Some(o) => format!("{}/api/grids/{id}", o.trim_end_matches('/')),
        None => format!("/api/grids/{id}"),
    };
    let resp = Request::get(&url).send().await.map_err(|e| e.to_string())?;
    if let Some(msg) = status_error(resp.status()) {
        return Err(msg);
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

/// Typed query: deserialize the unwrapped `result.data` into `T`.
pub async fn query_as<T: DeserializeOwned>(proc: &str, input: Option<Value>) -> Result<T, String> {
    let data = query(proc, input).await?;
    serde_json::from_value(data).map_err(|e| e.to_string())
}

/// Typed mutation.
pub async fn mutation_as<T: DeserializeOwned>(
    proc: &str,
    input: Option<Value>,
) -> Result<T, String> {
    let data = mutation(proc, input).await?;
    serde_json::from_value(data).map_err(|e| e.to_string())
}

/// WebSocket URL for subscriptions. For a baked absolute origin (Tauri) derive
/// ws(s) from it; otherwise use the page origin (web, same-origin).
fn ws_url() -> String {
    if let Some(o) = API_ORIGIN {
        let o = o.trim_end_matches('/');
        let ws = o
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        return format!("{ws}/api/trpc-ws");
    }
    let loc = web_sys::window().unwrap().location();
    let proto = if loc.protocol().unwrap_or_default() == "https:" {
        "wss"
    } else {
        "ws"
    };
    let host = loc.host().unwrap_or_default();
    format!("{proto}://{host}/api/trpc-ws")
}

// ---------------------------------------------------------------------------
// Supervised subscriptions
// ---------------------------------------------------------------------------

/// Retry attempts before a socket is given up on and the connection is
/// reported [`ConnectionState::Offline`].
pub const MAX_RETRY_ATTEMPTS: u8 = 5;

/// How long one connection attempt may take before it counts as a failure.
///
/// Bounds the only unbounded waits in the state machine: opening the socket and
/// waiting for frames. A socket that closes between construction and gloo
/// attaching its handlers never ends the frame stream, so without a deadline
/// this attempt would hold the supervisor forever.
const ATTEMPT_DEADLINE_MS: u32 = 5_000;

/// State of the subscription sockets.
///
/// One state for the whole app rather than one per `subscribe` call. Each
/// subscription owns its own socket, but a network blip takes all of them at
/// once, so per-socket states could only ever disagree with each other.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConnectionState {
    /// The very first open is in flight. Resolves to `Live` or `Reconnecting`.
    Connecting,
    /// A socket is open and frames are flowing.
    Live,
    /// The socket is gone and a retry is in flight or scheduled. `attempt` is
    /// 1-based and counts against [`MAX_RETRY_ATTEMPTS`].
    Reconnecting { attempt: u8 },
    /// Retries exhausted, or the browser reported `navigator.onLine === false`.
    /// Terminal until [`Conn::retry_now`] or an `online` event.
    Offline,
}

/// Control message pushed to every live retry loop.
#[derive(Clone, Copy)]
enum Cmd {
    /// "Retry now", or the browser came back online: drop the attempt counter
    /// and start the ladder over immediately.
    Retry,
    /// `navigator.onLine` went false. The browser already knows the network is
    /// gone, so spending the rest of the retry ladder proving it is wasted time.
    Offline,
}

/// Handle to the shared connection state.
///
/// Cheap to clone: one `Signal` handle plus a shared registry of live retry
/// loops. See [`ConnectionState`] for why it is a singleton rather than
/// per-subscription.
#[derive(Clone)]
pub struct Conn {
    state: Signal<ConnectionState>,
    /// Every live retry loop. A loop that has finished drops out of the
    /// registry; [`subscribe`] prunes closed entries, so this stays bounded.
    loops: Rc<RefCell<Vec<UnboundedSender<Cmd>>>>,
}

impl Conn {
    /// The current state, read without subscribing (no render dependency).
    pub fn state(&self) -> ConnectionState {
        *self.state.peek()
    }

    /// The state signal to read inside a component — registers the render
    /// dependency that makes the connection pill follow the socket.
    pub fn signal(&self) -> Signal<ConnectionState> {
        self.state
    }

    /// "Retry now": reset the attempt counter and reconnect immediately,
    /// without waiting out whatever backoff is left.
    pub fn retry_now(&self) {
        self.broadcast(Cmd::Retry);
    }

    fn broadcast(&self, cmd: Cmd) {
        for tx in self.loops.borrow().iter() {
            let _ = tx.unbounded_send(cmd);
        }
    }
}

thread_local! {
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
}

/// The shared subscription-connection state.
///
/// The first call creates a root-scoped signal, which needs a live Dioxus
/// runtime — so call it from a component (every consumer does) and never from a
/// bare task. After that it is a plain read and is safe from event handlers too.
pub fn connection() -> Conn {
    CONN.with(|slot| {
        if let Some(existing) = slot.borrow().clone() {
            return existing;
        }
        let conn = Conn {
            state: Signal::new_in_scope(ConnectionState::Connecting, ScopeId::ROOT),
            loops: Rc::new(RefCell::new(Vec::new())),
        };
        watch_online(&conn);
        slot.borrow_mut().replace(conn.clone());
        conn
    })
}

/// A window event listener closure. Named so the leaked-static below reads as
/// what it is rather than as a pile of angle brackets.
type Listener = Closure<dyn Fn()>;

/// Bridge `navigator.onLine` into the retry loops.
///
/// `offline` parks every loop at once (from whatever state it is in); `online`
/// unparks them and resets the ladder. The two window listeners are
/// app-lifetime and live on `window`, so the closures are intentionally leaked
/// rather than dropped with whatever task first created them.
fn watch_online(conn: &Conn) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let loops = conn.loops.clone();

    let mut handlers: Vec<Listener> = Vec::new();
    for (event, cmd) in [("offline", Cmd::Offline), ("online", Cmd::Retry)] {
        let registry = loops.clone();
        let handler = Closure::<dyn Fn()>::new(move || {
            for tx in registry.borrow().iter() {
                let _ = tx.unbounded_send(cmd);
            }
        });
        let _ = window.add_event_listener_with_callback(event, handler.as_ref().unchecked_ref());
        handlers.push(handler);
    }
    // Leak the registry: it owns the closures, and the listeners they back are
    // registered on `window`, which outlives every task in this module.
    std::mem::forget(Rc::new(handlers));
}

/// `navigator.onLine`, defaulting to "online" when the browser cannot say.
///
/// Deliberately coarse: it reports that a network interface is up, not that the
/// server is reachable, so it is only ever used to *stop* the retry ladder —
/// never to claim the socket is healthy. DEF-175 c5 asks for exactly this: when
/// the browser already knows the network is gone, the state must flip without
/// waiting out a socket timeout or the retry backoff.
fn browser_online() -> bool {
    web_sys::window()
        .map(|window| web_sys::Navigator::on_line(&window.navigator()))
        .unwrap_or(true)
}

/// Console breadcrumb for the connection state machine.
///
/// Transitions and exits only — never per frame, so the volume is a handful per
/// outage. Without them a loop that stops for a reason nobody predicted leaves
/// the pill frozen on its last value with no evidence of which exit it took.
/// That is exactly how DEF-175 c3 presented: `Reconnecting… (2/5)` for 90s, no
/// panic, no third attempt, and nothing in the trace to read.
fn trace_conn(msg: impl std::fmt::Display) {
    // `log`, not `debug`: the first instrumented run produced an empty
    // `connection-state.log` attachment. The strings are in the served wasm, so
    // they fired and were dropped — a debug-level console line does not reach
    // Playwright's listener, while this module's `console::error_1` lines do.
    web_sys::console::log_1(&format!("conn: {msg}").into());
}
/// Delay before the retry after `attempt` failed: 1s, 2s, 4s, 8s, 16s, ±20%
/// jitter.
///
/// Jitter is deliberate, not polish. Two players on one network drop together,
/// and un-jittered backoff would have both retry in lockstep, so the reconnection
/// storm is the exact thing the backoff is supposed to spread out.
fn backoff_ms(attempt: u8) -> u32 {
    let secs = 1u32 << attempt.saturating_sub(1).min(4);
    let base = secs * 1_000;
    let jitter = base / 5;
    let spread = (js_sys::Math::random() * (jitter as f64 * 2.0)) as u32;
    (base + spread).saturating_sub(jitter)
}

/// How a backoff wait ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// The full delay elapsed.
    Elapsed,
    /// A manual retry / an `online` event — go now, counter reset.
    Restart,
    /// An `offline` event — the browser knows better than our ladder.
    WentOffline,
    /// The caller was cancelled (unmount).
    Cancelled,
}

/// Wait out the backoff for `attempt`, or act the moment something asks to.
async fn wait_backoff(
    attempt: u8,
    mut cancel: &mut oneshot::Receiver<()>,
    cmds: &mut UnboundedReceiver<Cmd>,
) -> Wait {
    futures::select! {
        _ = cancel => Wait::Cancelled,
        msg = cmds.next() => match msg {
            Some(Cmd::Retry) => Wait::Restart,
            Some(Cmd::Offline) => Wait::WentOffline,
            // Every sender is gone (app teardown): stop retrying.
            None => Wait::Cancelled,
        },
        _ = TimeoutFuture::new(backoff_ms(attempt)).fuse() => Wait::Elapsed,
    }
}

/// Outcome of one connection attempt.
enum Attempt {
    /// The caller dropped the [`Subscription`] (unmount). End — do not retry.
    Cancelled,
    /// The socket was dropped on purpose: a manual retry or an `online` event
    /// asked for a fresh one. Restart the ladder.
    Restart,
    /// The browser reported the network gone while this socket was still
    /// streaming. Park in `Offline` and say so; do not spend the ladder
    /// rediscovering what `navigator.onLine` already told us.
    WentOffline,
    /// The socket is gone — it either never opened or it died mid-stream.
    /// This is the third exit path of the old `subscribe`, and it is no longer
    /// silent.
    Lost,
}

/// Open a socket, send the subscription start frame, and pump frames until the
/// socket dies. `on_live` fires once the server *acknowledges* the subscription
/// (its `result.type == "started"` frame), not when the request is merely
/// written.
///
/// Ordering is load-bearing (DEF-175 §3): a caller that reconciles after
/// reconnecting must see `Live` only once the re-subscription is actually on the
/// wire, so "live" cannot mean "about to be live".
#[allow(clippy::too_many_arguments)]
async fn attempt_once(
    proc: &str,
    input: Option<&Value>,
    on_data: &mut impl FnMut(Value),
    on_live: &mut impl FnMut(),
    mut cancel: &mut oneshot::Receiver<()>,
    cmds: &mut UnboundedReceiver<Cmd>,
) -> Attempt {
    let ws = match WebSocket::open(&ws_url()) {
        Ok(ws) => ws,
        Err(e) => {
            web_sys::console::error_1(&format!("ws open failed: {e}").into());
            return Attempt::Lost;
        }
    };
    let (mut write, mut read) = ws.split();

    let start = serde_json::json!({
        "id": 1,
        "method": "subscription",
        "params": { "path": proc, "input": input.cloned().unwrap_or(Value::Null) },
    });
    // Bound the connect phase. `send` waits for the socket to open, and a
    // socket the browser is still handshaking blocks here for ~11s measured (a
    // blocked route leaves it CONNECTING until the browser gives up). Bounding
    // only the acknowledgement left the per-attempt cost unbounded, so five
    // attempts overran the test budget before the ladder could reach `Offline`
    // — the other half of DEF-175 c3 alongside the unbounded ack wait.
    let open_deadline = TimeoutFuture::new(ATTEMPT_DEADLINE_MS).fuse();
    futures::pin_mut!(open_deadline);
    let start_frame = write.send(Message::Text(start.to_string())).fuse();
    futures::pin_mut!(start_frame);
    match futures::future::select(start_frame, open_deadline).await {
        futures::future::Either::Right(_) => {
            web_sys::console::error_1(
                &format!("ws did not open within {ATTEMPT_DEADLINE_MS}ms").into(),
            );
            return Attempt::Lost;
        }
        futures::future::Either::Left((Err(e), _)) => {
            web_sys::console::error_1(&format!("ws start frame failed: {e}").into());
            return Attempt::Lost;
        }
        futures::future::Either::Left((Ok(()), _)) => {}
    }

    // Wait for the server's `started` acknowledgement before claiming Live.
    //
    // This phase — not the whole attempt — is what needs a deadline. A socket
    // that closes between construction and gloo attaching its handlers never
    // ends the frame stream, so without a bound the attempt would sit here
    // unseen by the supervisor and the ladder would never reach `Offline`
    // (DEF-175 c3: the pill froze on "Reconnecting… (2/5)" for ~50s).
    //
    // The pump below must stay unbounded: a healthy, idle subscription sends
    // nothing for minutes, so a lifetime cap there would kill live sockets
    // every few seconds.
    let handshake = TimeoutFuture::new(ATTEMPT_DEADLINE_MS).fuse();
    futures::pin_mut!(handshake);
    let mut acknowledged = false;
    while !acknowledged {
        futures::select! {
            _ = cancel => {
                let stop = serde_json::json!({ "id": 1, "method": "subscription.stop" });
                let _ = write.send(Message::Text(stop.to_string())).await;
                return Attempt::Cancelled;
            }
            _ = handshake => {
                web_sys::console::error_1(
                    &format!("ws never acknowledged the subscription within {ATTEMPT_DEADLINE_MS}ms")
                        .into(),
                );
                return Attempt::Lost;
            }
            msg = cmds.next() => match msg {
                Some(Cmd::Retry) => return Attempt::Restart,
                Some(Cmd::Offline) => return Attempt::WentOffline,
                None => return Attempt::Cancelled,
            },
            msg = read.next().fuse() => {
                match msg {
                    Some(Ok(Message::Text(t))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&t) {
                            match v["result"]["type"].as_str() {
                                Some("started") => {
                                    acknowledged = true;
                                    on_live();
                                }
                                Some("data") => on_data(v["result"]["data"].clone()),
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Bytes(_))) => {}
                    _ => return Attempt::Lost, // closed or error
                }
            }
        }
    }

    loop {
        futures::select! {
            _ = cancel => {
                // best-effort stop frame, then drop the socket
                let stop = serde_json::json!({ "id": 1, "method": "subscription.stop" });
                let _ = write.send(Message::Text(stop.to_string())).await;
                return Attempt::Cancelled;
            }
            msg = cmds.next() => match msg {
                Some(Cmd::Retry) => return Attempt::Restart,
                // The browser reported the network gone. Hand it to the
                // supervisor so it can park in `Offline` and report it. This
                // used to be a no-op (`=> {}`) on the strength of a comment
                // claiming the listener had already parked us — it had not:
                // the listener only broadcasts to the retry loops, and a loop
                // that is live is pumping frames here, not waiting in
                // `wait_backoff`. So `navigator.onLine === false` changed
                // nothing until the socket died on its own (DEF-175 c5).
                Some(Cmd::Offline) => return Attempt::WentOffline,
                None => return Attempt::Cancelled,
            },
            msg = read.next().fuse() => {
                match msg {
                    Some(Ok(Message::Text(t))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&t) {
                            if v["result"]["type"] == "data" {
                                on_data(v["result"]["data"].clone());
                            }
                        }
                    }
                    Some(Ok(Message::Bytes(_))) => {}
                    _ => return Attempt::Lost, // closed or error
                }
            }
        }
    }
}

/// Supervise one subscription socket for as long as the caller holds the
/// returned [`Subscription`].
async fn supervise(
    mut conn: Conn,
    proc: String,
    input: Option<Value>,
    mut on_data: impl FnMut(Value) + 'static,
    mut on_state: impl FnMut(ConnectionState) + 'static,
    mut cancel: oneshot::Receiver<()>,
) {
    let (tx, mut cmds) = futures::channel::mpsc::unbounded::<Cmd>();
    // Drop finished loops first so the registry stays bounded across repeated
    // mount/unmount of a screen.
    conn.loops.borrow_mut().retain(|t| !t.is_closed());
    conn.loops.borrow_mut().push(tx);

    // Report a transition, exactly once. Several subscriptions can drop at the
    // same moment; without this the play screen would re-render — and
    // re-reconcile — once per socket.
    fn report(conn: &mut Conn, on_state: &mut impl FnMut(ConnectionState), state: ConnectionState) {
        let (changed, previous) = {
            let mut cur = conn.state.write();
            if *cur == state {
                (false, state)
            } else {
                let previous = *cur;
                *cur = state;
                (true, previous)
            }
        };
        if changed {
            trace_conn(format!("{previous:?} -> {state:?}"));
            on_state(state);
        }
    }

    let mut attempt: u8 = 0;
    let mut reported: Option<ConnectionState> = None;
    // A park we entered on purpose must not be preceded by a backoff wait:
    // there is nothing left for the ladder to discover.
    let mut parked_deliberately = false;

    loop {
        // The browser knows the network is gone before any socket can prove it.
        // Parking here is what makes `Offline` immediate on
        // `navigator.onLine === false`, and what makes "Retry now" pressed
        // while still offline land straight back in `Offline` instead of
        // walking 1s..16s of backoff to the same answer (DEF-175 c5).
        if !browser_online() {
            report(&mut conn, &mut on_state, ConnectionState::Offline);
            attempt = MAX_RETRY_ATTEMPTS;
            parked_deliberately = true;
        }

        if attempt > 0 && !parked_deliberately {
            match wait_backoff(attempt, &mut cancel, &mut cmds).await {
                Wait::Cancelled => {
                    trace_conn("exit: cancelled during backoff");
                    return;
                }
                Wait::Restart => {
                    attempt = 0;
                    continue;
                }
                Wait::WentOffline => {
                    report(&mut conn, &mut on_state, ConnectionState::Offline);
                    attempt = MAX_RETRY_ATTEMPTS;
                }
                Wait::Elapsed => {}
            }
        }
        parked_deliberately = false;

        if attempt >= MAX_RETRY_ATTEMPTS {
            // Out of retries. Park: the only ways out are "Retry now", the
            // browser coming back, or the screen going away.
            report(&mut conn, &mut on_state, ConnectionState::Offline);
            futures::select! {
                _ = cancel => {
                    trace_conn("exit: cancelled while parked");
                    return;
                }
                msg = cmds.next() => match msg {
                    Some(Cmd::Retry) => attempt = 0,
                    Some(Cmd::Offline) => {}
                    None => {
                        trace_conn("exit: command channel closed while parked");
                        return;
                    }
                },
            }
            continue;
        }

        attempt += 1;
        let state = if reported.is_none() {
            ConnectionState::Connecting
        } else {
            ConnectionState::Reconnecting { attempt }
        };
        report(&mut conn, &mut on_state, state);
        reported = Some(state);

        let mut sent = false;
        let outcome = {
            let mut on_live = || {
                sent = true;
                report(&mut conn, &mut on_state, ConnectionState::Live)
            };
            // No deadline here on purpose: `attempt_once` returns only when the
            // socket dies, and a live subscription is legitimately quiet for
            // minutes. The bounded phase is its handshake, inside.
            attempt_once(
                &proc,
                input.as_ref(),
                &mut on_data,
                &mut on_live,
                &mut cancel,
                &mut cmds,
            )
            .await
        };

        // Subscribing to a generation *starts* one: sending it again after a
        // drop would run (and bill) a second job. The first keeps running.
        if sent && proc == "generator.runGeneration" && !matches!(outcome, Attempt::Cancelled) {
            on_data(serde_json::json!({
                "type": "failed",
                "disconnected": true,
                "error": "Connection lost. The puzzle may still be generating; check back in a moment.",
            }));
            return;
        }

        match outcome {
            Attempt::Cancelled => {
                trace_conn("exit: cancelled mid-attempt");
                return;
            }
            Attempt::Restart => attempt = 0,
            Attempt::WentOffline => {
                // Park now and report it: the browser is offline, so the rest
                // of the ladder has nothing to prove.
                report(&mut conn, &mut on_state, ConnectionState::Offline);
                attempt = MAX_RETRY_ATTEMPTS;
                parked_deliberately = true;
            }
            Attempt::Lost => {
                // Say it the moment the socket drops, not after a backoff:
                // the player's own letters stopped landing right then, and a
                // pill that appears a second late is a pill that lies.
                report(
                    &mut conn,
                    &mut on_state,
                    ConnectionState::Reconnecting { attempt },
                );
            }
        }
    }
}

/// A connection-state callback for screens that do not render the state yet.
///
/// The socket is supervised either way, so a dropped stream reconnects instead
/// of going quiet — this only declines to *display* it. See DEF-175.
pub fn ignore_state(_: ConnectionState) {}

/// Open a tRPC subscription. `on_data` fires for every `data` frame with the
/// raw payload; `on_state` fires on every connection transition. The returned
/// [`Subscription`] cancels the stream on drop.
///
/// tRPC WS JSON-RPC: client sends
/// `{id, method:"subscription", params:{path, input}}`; server replies with
/// `{id, result:{type:"started"|"data"|"stopped", data?}}`.
///
/// The socket is supervised: it re-opens with jittered backoff, gives up after
/// [`MAX_RETRY_ATTEMPTS`] attempts, and reports every transition through the
/// shared [`Conn`]. A dropped socket is no longer silent.
pub fn subscribe(
    proc: &str,
    input: Option<Value>,
    on_data: impl FnMut(Value) + 'static,
    on_state: impl FnMut(ConnectionState) + 'static,
) -> Subscription {
    let proc = proc.to_string();
    let (cancel_tx, cancel_rx) = futures::channel::oneshot::channel::<()>();
    let conn = connection();

    spawn_local(supervise(conn, proc, input, on_data, on_state, cancel_rx));

    Subscription {
        _cancel: Some(cancel_tx),
    }
}

/// Handle to a live subscription; dropping it cancels the stream and, with it,
/// the retry loop behind it.
pub struct Subscription {
    _cancel: Option<futures::channel::oneshot::Sender<()>>,
}
