//! crossword-server — the Rust backend replacing the Nuxt server.
//!
//! Speaks the EXACT tRPC HTTP-batch wire format the Dioxus client uses:
//!   query    GET  /api/trpc/<proc>?batch=1&input={"0":<input>}
//!   mutation POST /api/trpc/<proc>?batch=1   body {"0":<input>}
//!   response [{"result":{"data":<D>}}]  (or [{"error":{...}}])
//! Auth: the next-auth session cookie is decrypted by `crossword-auth` into an
//! `AuthContext` per request and handed to handlers as `Ctx`. Procedures live in
//! `routers/<name>.rs`, one module per tRPC router. WS subscriptions land with
//! the events crate (Phase C).

use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::HeaderMap,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use crossword_auth::{AuthContext, AuthService};
use crossword_db::AppEvent;
use crossword_server::{
    auth_routes, checkout,
    ctx::Ctx,
    mailer::Mailer,
    metrics, pg_events, rate_limit,
    routers::{self},
    seo, spa,
    state::{req_auth, AppState},
    webhook,
    wire::envelope,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Kept alive for the process lifetime: dropping it would stop span export.
    let _tracer_provider = crossword_server::telemetry::init()?;

    let db_url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    // Eight connections is not enough for one pod under multiplayer load: the
    // outbox listener holds one for its LISTEN, the outbox writer acquires one
    // per event, and the four-writer load test needs 14 concurrent sessions.
    // Exhaustion made `addActions` queue for connections behind the per-game
    // advisory lock and breached the k6 `trpc_error_rate` threshold. Raise the
    // default and let the chart override it per deployment.
    let pool_size = std::env::var("DATABASE_POOL_SIZE")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(32);
    let pool = PgPoolOptions::new()
        .max_connections(pool_size)
        .connect(&db_url)
        .await?;
    // "local" | "staging" | "production". Default production: the safe (most
    // locked-down) choice if the var is ever missing.
    let env = std::env::var("APP_ENV").unwrap_or_else(|_| "production".into());
    let is_local = env == "local";
    tracing::info!("APP_ENV={env} (dev admin bypass: {is_local})");

    // Whether this deploy may be crawled at all. Off unless PRO_PRICE_ANNOUNCED
    // says the Pro price is public, so production stays unindexable while the
    // price is still unannounced. Logged next to APP_ENV because "is this
    // deploy indexable" is otherwise only visible in the served headers.
    let price_announced = seo::price_announced_from_env();
    tracing::info!(
        "{}={price_announced} (indexable: {})",
        seo::PRO_PRICE_ANNOUNCED,
        seo::is_indexed(&env, price_announced)
    );

    // Batch-seed mode: when SEED_GAMES_COUNT is set (>0), the binary generates
    // that many published platform games under the Platform system user, then
    // exits instead of serving HTTP. Used by the weekly seeding CronJob.
    if let Ok(cs) = std::env::var("SEED_GAMES_COUNT") {
        let count: usize = cs.trim().parse().unwrap_or(0);
        if count > 0 {
            seed_games(pool.clone(), count).await?;
            return Ok(());
        }
    }

    // The dev-admin bypass (local-dev credential provider + "dev-admin" bearer) is
    // enabled ONLY in local. Outside local it's off AND the route is unregistered,
    // so it can't mint an admin session on staging/prod.
    let auth = AuthService::new(is_local);

    // Fail closed on any DEPLOYED environment with an empty or known-weak
    // session-signing secret, since it makes admin session cookies forgeable
    // offline — claims carry `role`, so a forged cookie is an admin cookie.
    //
    // This used to be `env == "production"` only, on the theory that staging
    // could tolerate the default for frictionless setup. It could not: staging
    // ran for months signing real sessions with the `supersecretsecret` that
    // ships in the public chart, and the guard stayed silent because the env
    // name didn't match. Anything that isn't local gets checked now.
    if !is_local && (auth.nextauth_secret.is_empty() || auth.nextauth_secret == "supersecretsecret")
    {
        anyhow::bail!(
            "refusing to start: NEXTAUTH_SECRET is empty or the known-weak default \
             \"supersecretsecret\"; set a strong NEXTAUTH_SECRET"
        );
    }

    let events = pg_events::event_bus(pool.clone());

    // Reap orphaned generation jobs: one pass now (catches whatever the previous
    // pod generation left behind), then every REAP_INTERVAL.
    {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(REAP_INTERVAL);
            loop {
                tick.tick().await;
                reap_stale_jobs(&pool).await;
            }
        });
    }

    let mut app = Router::new()
        .route("/api/healthz", get(|| async { "ok" }))
        .route("/api/config", get(config))
        .route("/api/auth/session", get(session))
        .route("/api/auth/csrf", get(auth_routes::csrf))
        .route(
            "/api/auth/callback/credentials",
            post(auth_routes::credentials),
        )
        .route(
            "/api/auth/signout",
            get(auth_routes::signout).post(auth_routes::signout),
        )
        .route("/api/checkout", post(checkout::checkout))
        .route("/api/webhooks/lemonsqueezy", post(webhook::lemonsqueezy))
        .route("/api/trpc-ws", get(trpc_ws))
        .route("/api/trpc/:proc", get(trpc_get).post(trpc_post))
        .route("/api/jobs", post(jobs_create))
        .route("/api/admin/jobs/:id/visibility", post(set_job_visibility))
        .route("/api/grids/:id", get(grid_get));
    // The `local-dev` callback issues a valid session for any account with NO
    // password check — a dev/E2E convenience. Only mount it in local so it can
    // never be reached on staging/prod.
    if is_local {
        app = app.route("/api/auth/callback/local-dev", post(auth_routes::local_dev));
    }
    // Count and time every matched API route (route_layer: MatchedPath is set),
    // and open a span per request for trace export.
    let app = app
        .route_layer(axum::middleware::from_fn(metrics::track))
        // INFO, not tower-http's default DEBUG: the default `info` filter
        // would drop every request span before it reached the exporter.
        .route_layer(
            tower_http::trace::TraceLayer::new_for_http().make_span_with(
                tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO),
            ),
        );

    // Metrics on their own listener, never behind the public tunnel port.
    metrics::init();
    let metrics_port = std::env::var("METRICS_PORT").unwrap_or_else(|_| "9464".into());
    let metrics_listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{metrics_port}")).await?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(metrics_listener, metrics::metrics_router()).await {
            tracing::error!("metrics listener stopped: {e}");
        }
    });
    // Generator dictionary + word embeddings, built in the background.
    tokio::spawn(routers::generator::warm_caches(pool.clone()));
    // Admin-count gauge: an unexpected new admin is an alert.
    {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                match sqlx::query_scalar::<_, i64>(
                    r#"SELECT COUNT(*) FROM "User" WHERE role = 'ADMIN'"#,
                )
                .fetch_one(&pool)
                .await
                {
                    Ok(n) => metrics::ADMIN_USERS.set(n),
                    Err(e) => tracing::warn!("admin count for metrics failed: {e}"),
                }
            }
        });
    }
    let turnstile =
        crossword_server::turnstile::Turnstile::from_env().map_err(anyhow::Error::msg)?;
    if !turnstile.enabled() && !is_local {
        tracing::warn!("Turnstile is not configured: sign-up, login and reset have no bot check");
    }
    let app = app.with_state(AppState {
        pool,
        auth,
        events,
        mailer: Mailer::from_env(&env),
        env: env.clone(),
        turnstile,
    });

    // Optionally serve the built wasm frontend on the same origin, so the
    // relative `/api` paths + page-derived WS origin "just work" with no proxy.
    // `spa::mount` owns the whole thing — the `/_assets` static service and the
    // routing fallback behind it — because the routing decisions in it (which
    // paths boot the shell, which get a real 404) are the part that has to be
    // testable, and `tests/spa_fallback.rs` tests them through this function
    // rather than through a stand-in.
    //
    // The origin is passed in rather than read from the env in there, so the
    // shell's `rel=canonical` names the host this process actually answers on
    // — the same one the mailer builds its links from, via `origin::for_env`.
    let app = match std::env::var("WEB_DIST") {
        Ok(dir) if !dir.is_empty() => {
            let origin = crossword_server::origin::for_env(&env);
            tracing::info!("serving absolute URLs in the shell as {origin}");
            spa::mount(app, &dir, &origin)
        }
        _ => app,
    };

    // LAST, so the header also lands on the SPA fallback: /robots.txt becomes a
    // real robots file, and every response from an unindexable deploy carries
    // `X-Robots-Tag: noindex, nofollow`. An indexable one gets neither. See
    // `seo::protect_index` for why the guard is keyed on the Pro price being
    // announced rather than on the environment name, and why it is not access
    // control (staging and production must stay reachable for testers and the
    // e2e canary).
    let app = seo::protect_index(app, &env, price_announced);

    let port = std::env::var("PORT").unwrap_or_else(|_| "3001".into());
    let addr = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("crossword-server listening on {addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

/// How long a job may sit QUEUED/RUNNING before the reaper treats its owner as
/// gone. Observed generations finish in 60–120s, so 30 minutes is ~15x the
/// worst case — and comfortably longer than a rolling update's two-pod overlap
/// (replicas 1 + maxSurge 25% rounds up to 1 surge pod), so a booting pod can
/// never reap the outgoing pod's in-flight job.
const JOB_STALE_AFTER_MINS: i32 = 30;

/// How often the reaper runs. `tokio::time::interval` fires its first tick
/// immediately, so this doubles as the boot-time reconciliation pass.
const REAP_INTERVAL: Duration = Duration::from_secs(300);

/// Fail generation jobs whose owner is gone.
///
/// Generation runs in-process: `create_job` writes the row as RUNNING and the
/// same `run_generation` task is the only thing that ever writes a terminal
/// status. So a row is orphaned whenever that task doesn't survive to the end —
/// the client drops the subscription (`subscription.stop`, or just closing the
/// tab, both of which used to `abort()` the task), the pod is replaced
/// mid-generation, or the process is killed. Nothing revisited those rows, so
/// they stayed RUNNING forever: prod displayed eight of them, stuck since
/// 2026-05-29, for 74 days.
///
/// This is deliberately a sweep rather than a lease/heartbeat. There is exactly
/// one writer per row and no work to hand off to anyone, so "stale means dead"
/// is sound and needs no coordination, no extra columns, and no migration —
/// including for the legacy rows predating `startedAt` (hence the COALESCE).
///
/// A reaped job that turns out to be alive is not a problem: the late task's
/// `finalize_success` UPDATE is unconditional and simply overwrites FAILED with
/// the real outcome, which is the answer we want.
async fn reap_stale_jobs(pool: &PgPool) {
    let res = sqlx::query(
        r#"
        UPDATE "CrosswordGenerationJob"
           SET status = 'FAILED'::"GenerationStatus",
               error = COALESCE(error, 'Interrupted: the generator stopped before this job finished.'),
               "completedAt" = now(),
               "updatedAt" = now()
         WHERE status IN ('QUEUED', 'RUNNING')
           AND COALESCE("startedAt", "createdAt") < now() - make_interval(mins => $1)
        "#,
    )
    .bind(JOB_STALE_AFTER_MINS)
    .execute(pool)
    .await;

    match res {
        // Silent on the common no-op so this doesn't spam a log line every 5 min.
        Ok(r) if r.rows_affected() > 0 => tracing::warn!(
            "reaped {} generation job(s) still marked RUNNING after {JOB_STALE_AFTER_MINS}m",
            r.rows_affected()
        ),
        Ok(_) => {}
        Err(e) => tracing::error!("generation job reaper failed: {e}"),
    }
    // Outbox rows only exist to carry an id across pods; once every reader has
    // had OUTBOX_RETENTION to collect one, the row is dead weight.
    pg_events::prune_outbox(pool).await;
}

/// Batch-generate `count` published platform games under the Platform system
/// user, cycling through the configured topics. Best-effort: a failing
/// generation is logged and skipped, never aborting the whole run. Called from
/// `main()` when `SEED_GAMES_COUNT` is set; the process exits afterwards.
async fn seed_games(pool: PgPool, count: usize) -> anyhow::Result<()> {
    // Database time, so "created in this run" does not depend on clock skew
    // between this pod and Postgres; `timestamp` like the "createdAt" column,
    // carried as text (sqlx is built without chrono support).
    let run_started: String = sqlx::query_scalar("SELECT now()::timestamp::text")
        .fetch_one(&pool)
        .await?;
    // Ensure the Platform system user exists (id is a text PK). It must be role
    // ADMIN so the generator's quota check is bypassed, and must exist before any
    // generation so the Game.createdById FK is satisfiable.
    sqlx::query(
        r#"INSERT INTO "User" (id, email, name, username, "emailVerified", role, "vipPass")
           VALUES ('platform-system', 'platform@crosswords.system', 'Platform', 'platform',
                   now(), 'ADMIN'::"UserRole", true)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .execute(&pool)
    .await?;

    let platform_user = crossword_db::AuthUser {
        id: "platform-system".to_string(),
        email: "platform@crosswords.system".to_string(),
        role: crossword_db::Role::Admin,
    };

    let topics: Vec<String> = match std::env::var("SEED_GAMES_TOPICS") {
        Ok(s) if !s.trim().is_empty() => s
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        _ => [
            "Lighthouses and the Sea",
            "Jazz and Swing Music",
            "Volcanoes",
            "Greek Mythology",
            "Night Sky",
            "Board Games",
            "Tea Around the World",
            "Ancient Egypt",
            "The Circus",
            "Rainforest Animals",
            "Famous Inventors",
            "World Capitals",
            "Ocean Life",
            "Classic Novels",
            "Space Exploration",
            "National Parks",
            "Musical Instruments",
            "Weather Wonders",
            "Dinosaurs",
            "The Solar System",
            "Baking Basics",
            "Garden Flowers",
            "Winter Sports",
            "Art Movements",
            "Famous Bridges",
            "Wild West",
            "Renaissance Italy",
            "Birds of Prey",
            "The Human Body",
            "Folklore and Fairies",
            "Railways",
            "Desert Life",
            "Tropical Islands",
            "Ancient Greece",
            "The Middle Ages",
            "Coffee Culture",
            "Famous Scientists",
            "World Rivers",
            "Marine Mammals",
            "The Olympics",
            "Shakespeare",
            "Color and Design",
            "Robots",
            "Castle Life",
            "Rainy Day Activities",
            "Harvest Festivals",
            "World Cuisines",
            "Famous Explorers",
            "Trees and Forests",
            "The Moon",
            "Comedy Classics",
            "Maps and Cartography",
            "Mythical Creatures",
            "The Arctic",
            "City Skylines",
            "Famous Painters",
            "Healthy Habits",
            "Garden Birds",
            "Ancient Rome",
            "Puzzles and Riddles",
            "Summer Holidays",
            "Fairy Tales",
            "The Deep Sea",
            "Science Fiction",
            "Famous Leaders",
            "Canyon Country",
            "The Alphabet",
            "Freshwater Lakes",
            "Space Missions",
            "Dance Styles",
            "The Seaside",
            "Medieval Legends",
            "Famous Buildings",
            "Cheese Around the World",
            "Tennis",
            "Theater Terms",
            "Clouds",
            "Chocolate",
            "World Wonders",
            "Pond Life",
            "Autumn Colors",
            "Famous Composers",
            "The Farm",
            "Volleyball",
            "Ancient China",
            "Rocks and Minerals",
            "The Jungle",
            "Famous Poets",
            "Kitchen Tools",
            "National Flags",
            "The Renaissance",
            "Bicycles",
            "Spring Gardens",
            "Wildflowers",
            "The Silk Road",
            "Space Telescopes",
            "Famous Detectives",
            "Household Pets",
            "The Great Lakes",
            "Winter Weather",
            "World Museums",
            "Sailing",
            "The Piano",
            "Fossils",
            "Famous Journeys",
            "Picnic Foods",
            "The Night Garden",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    if topics.is_empty() {
        anyhow::bail!("no seed topics available");
    }
    let used_titles: std::collections::HashSet<String> =
        sqlx::query_scalar(r#"SELECT title FROM "Game" WHERE "createdById" = 'platform-system'"#)
            .fetch_all(&pool)
            .await?
            .into_iter()
            .map(|title: String| title.to_lowercase())
            .collect();
    let mut available: Vec<String> = topics
        .iter()
        .filter(|t| !used_titles.contains(&t.to_lowercase()))
        .cloned()
        .collect();
    if available.is_empty() {
        available = topics.clone();
    }
    let offset = (chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .unsigned_abs() as usize)
        % available.len();
    available.rotate_left(offset);

    tracing::info!(
        "seeding {count} platform games across {} topics",
        topics.len()
    );

    // No live client; generation progress events are discarded.
    let noop_emit: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(|_| {});

    let inputs: Vec<Value> = (0..count)
        .map(|i| {
            let topic = &available[i % available.len()];
            tracing::info!("seed {}/{count}: topic '{topic}'", i + 1);
            // Curated themes are already title-cased; capitalise custom ones
            // ("animals" -> "Animals") instead of "Generated: animals".
            let mut c = topic.chars();
            let title = match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => topic.to_string(),
            };
            json!({ "params": { "topic": topic }, "title": title })
        })
        .collect();
    // Generations share the cached dictionary and word embeddings; two at a
    // time keeps the solver pool busy without starving the API. Each
    // generation handles its own errors as `failed` events (swallowed by
    // noop_emit), so seeding is best-effort: a topic that yields no grid
    // simply produces no Game row.
    routers::generator::batch::run_generation_batch(
        pool.clone(),
        platform_user,
        inputs,
        noop_emit,
        2,
    )
    .await;

    // Publish only the games this run generated. Older unpublished platform
    // games were taken down on purpose (duplicates, an admin's Unpublish) and
    // must stay down; publishing every unpublished platform game re-published
    // them each week. rows_affected is the end-to-end signal that seeding
    // actually produced games.
    let published = sqlx::query(
        r#"UPDATE "Game" SET published = true, "updatedAt" = now()
           WHERE "createdById" = 'platform-system' AND published = false
             AND "createdAt" >= $1::timestamp"#,
    )
    .bind(run_started)
    .execute(&pool)
    .await?
    .rows_affected();
    tracing::info!("seeding complete: published {published} platform games");
    Ok(())
}

/// GET /api/config — runtime config for the shared wasm bundle: the deploy
/// environment + derived feature flags. The frontend fetches this at startup
/// because one bundle serves all environments (build-time constants can't tell
/// staging from prod).
async fn config(State(st): State<AppState>) -> Json<Value> {
    let env = st.env.as_str();
    Json(json!({
        "environment": env,
        // Public Turnstile key for the sign-up/login/reset widget; null = off.
        "turnstileSiteKey": st.turnstile.site_key(),
        // Workspace version (bumped by release-plz). The e2e canary polls this
        // after a release to know when Flux has actually rolled the new image.
        "version": env!("CARGO_PKG_VERSION"),
        "buildSha": env!("BUILD_SHA"),
        "features": {
            // The dev-admin login button only works where the backend registers
            // the local-dev route — local docker-compose.
            "devLoginBypass": env == "local",
            // Beta banner (+ $1 Pro messaging) on staging only.
            "stagingBanner": env == "staging",
            // Whether the Pro purchase button may render at all. Requires both
            // Lemon Squeezy credentials and the explicit announcement gate, so
            // staging credentials cannot expose the purchase surface before the
            // CEO flips PRO_PRICE_ANNOUNCED for launch (DEF-388 / DEF-421).
            "proCheckout": checkout::ls_configured(),
            // Whether outbound mail actually leaves the process, as opposed to
            // being logged and dropped. Read off the live transport, which the
            // chart gates on the same condition that injects SMTP_USER /
            // SMTP_PASSWORD (`mail.existingSecret`,
            // charts/definitely-not-crosswords/templates/deployment.yaml) — NOT
            // from `env` — so "the alpha invites went out" is verifiable from
            // outside the cluster instead of from a pod log nobody reads.
            // "log" is the honest value when a credential is missing OR the
            // relay failed to build; both mean delivery is a no-op that still
            // returns HTTP 200 to the caller. Mode only: never the host, port,
            // username, MAIL_FROM, or origin (this route is unauthenticated).
            "mailDelivery": st.mailer.delivery_mode(),
        }
    }))
}

/// next-auth-compatible `GET /api/auth/session`: `{}` signed out, `{user}` in.
async fn session(State(st): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let auth = st.auth.authenticate(&req_auth(&headers));
    let Some(u) = auth.user else {
        return Json(json!({}));
    };
    // Enrich with the display name + real verification status from the DB (the
    // cookie only carries id/email/role).
    let row = sqlx::query(
        r#"SELECT name, ("emailVerified" IS NOT NULL) AS email_verified
           FROM "User" WHERE id = $1"#,
    )
    .bind(&u.id)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten();
    let name: Option<String> = row
        .as_ref()
        .and_then(|r| r.get::<Option<String>, _>("name"));
    let email_verified: bool = row
        .as_ref()
        .map(|r| r.get::<bool, _>("email_verified"))
        .unwrap_or(false);
    Json(json!({
        "user": {
            "id": u.id, "email": u.email, "name": name, "image": Value::Null,
            "role": u.role, "emailVerified": email_verified
        }
    }))
}

async fn trpc_get(
    Path(proc): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    State(st): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let input = q
        .get("input")
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.get("0").cloned())
        .unwrap_or(Value::Null);
    let ctx = Ctx {
        pool: st.pool.clone(),
        auth: st.auth.authenticate(&req_auth(&headers)),
        events: st.events.clone(),
        mailer: st.mailer.clone(),
    };
    envelope(routers::dispatch(&proc, &input, &ctx).await)
}

async fn trpc_post(
    Path(proc): Path<String>,
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let input = body.get("0").cloned().unwrap_or(Value::Null);
    let ip = auth_routes::client_ip(&headers);
    let email = input
        .get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase());
    // Bot check on the anonymous forms, before the mail limit so tokenless
    // bots cannot use up a victim's mail budget either.
    if matches!(proc.as_str(), "user.signup" | "user.requestPasswordReset") {
        let token = input.get("turnstileToken").and_then(|v| v.as_str());
        if st.turnstile.verify(token, &ip).await.is_err() {
            if proc == "user.signup" {
                metrics::SIGNUPS
                    .with_label_values(&["captcha_failed"])
                    .inc();
            }
            metrics::security_event("captcha_failed", &ip, email.as_deref());
            return envelope(Err("CAPTCHA_FAILED".to_string()));
        }
    }
    // Mail-sending procedures take the recipient-keyed limit from `rate_limit`.
    if rate_limit::is_mail_proc(&proc) {
        let recipient = email.clone().unwrap_or_default();
        if !rate_limit::mail().allow(&recipient) {
            if proc == "user.signup" {
                metrics::SIGNUPS.with_label_values(&["rejected"]).inc();
            }
            return envelope(Err("RATE_LIMITED".to_string()));
        }
    }
    let ctx = Ctx {
        pool: st.pool.clone(),
        auth: st.auth.authenticate(&req_auth(&headers)),
        events: st.events.clone(),
        mailer: st.mailer.clone(),
    };
    let result = routers::dispatch(&proc, &input, &ctx).await;
    match proc.as_str() {
        "user.signup" => {
            let outcome = if result.is_ok() {
                "created"
            } else {
                "rejected"
            };
            metrics::SIGNUPS.with_label_values(&[outcome]).inc();
            if result.is_ok() {
                metrics::security_event("signup", &ip, email.as_deref());
            }
        }
        "user.requestPasswordReset" => {
            metrics::PASSWORD_RESET_REQUESTS.inc();
            metrics::security_event("password_reset_requested", &ip, email.as_deref());
        }
        "user.setRole" if result.is_ok() && input["role"].as_str() == Some("ADMIN") => {
            metrics::security_event("admin_role_granted", &ip, None);
        }
        _ => {}
    }
    envelope(result)
}

// ── tRPC WebSocket subscriptions ─────────────────────────────────────────────
// The client opens /api/trpc-ws and sends
//   {id, method:"subscription", params:{path, input}}
// we reply {id, result:{type:"started"}} then {id, result:{type:"data", data}}
// per matching AppEvent, and {id, result:{type:"stopped"}} on stop.

async fn trpc_ws(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    // The next-auth cookie rides the upgrade request; authenticate once here so
    // admin-only subscriptions (generator.runGeneration) can be gated.
    let auth = st.auth.authenticate(&req_auth(&headers));
    ws.on_upgrade(move |socket| handle_ws(socket, st, auth))
}

async fn handle_ws(socket: WebSocket, st: AppState, auth: AuthContext) {
    let (mut sender, mut receiver) = socket.split();
    // Single writer task drains an mpsc so multiple subscription forwarders can
    // share the one socket.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sender.send(WsMessage::Text(msg)).await.is_err() {
                break;
            }
        }
    });

    let mut subs: HashMap<i64, tokio::task::JoinHandle<()>> = HashMap::new();
    while let Some(Ok(msg)) = receiver.next().await {
        let WsMessage::Text(t) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&t) else {
            continue;
        };
        let id = v["id"].as_i64().unwrap_or(1);
        match v["method"].as_str() {
            Some("subscription") => {
                let path = v["params"]["path"].as_str().unwrap_or("").to_string();
                let _ = tx.send(json!({ "id": id, "result": { "type": "started" } }).to_string());

                if path == "generator.runGeneration" {
                    // Per-client streaming job (not an EventBus broadcast): authorize,
                    // then run the generation pushing data frames to this socket.
                    match routers::generator::authorize(&auth) {
                        Ok(user) => {
                            let input = v["params"]["input"].clone();
                            let txc = tx.clone();
                            let emit_ws: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(
                                move |ev: Value| {
                                    let _ = txc.send(
                                        json!({ "id": id, "result": { "type": "data", "data": ev } })
                                            .to_string(),
                                    );
                                },
                            );
                            let pool = st.pool.clone();
                            // Detached on purpose — NOT tracked in `subs`. Every
                            // other subscription is a pure event forwarder that's
                            // safe to abort, but this one owns a database row it
                            // must transition out of RUNNING. Aborting it on
                            // `subscription.stop` or socket close (a closed tab, a
                            // dropped network) stranded that row forever. Let it
                            // run to completion instead; once the client is gone
                            // `emit_ws` sends into a dropped receiver, which is
                            // already ignored.
                            tokio::spawn(async move {
                                routers::generator::run_generation(pool, user, input, emit_ws)
                                    .await;
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(
                                json!({ "id": id, "result": { "type": "data",
                                    "data": { "type": "failed", "jobId": null, "error": e } } })
                                .to_string(),
                            );
                        }
                    }
                    continue;
                }

                let bus_rx = st.events.subscribe();
                let txc = tx.clone();
                // `forward_event_bus` — not an inline `while let Ok(..)`, which
                // silently ended the subscription on `RecvError::Lagged` even
                // though the receiver stays usable. See its doc comment.
                let handle = tokio::spawn(crossword_server::forward_event_bus(
                    bus_rx,
                    txc,
                    id,
                    move |ev| event_data_for(&path, ev),
                ));
                subs.insert(id, handle);
            }
            Some("subscription.stop") => {
                if let Some(h) = subs.remove(&id) {
                    h.abort();
                    let _ =
                        tx.send(json!({ "id": id, "result": { "type": "stopped" } }).to_string());
                }
            }
            _ => {}
        }
    }
    for (_, h) in subs {
        h.abort();
    }
    writer.abort();
}

/// Map a subscription path + event to the `data` payload the client expects.
/// These emitters are global (the client filters by activeGameId itself).
fn event_data_for(path: &str, ev: &AppEvent) -> Option<Value> {
    match (path, ev) {
        ("activeGame.onAddActions", AppEvent::GameActionsAdded { actions, .. }) => {
            Some(json!(actions))
        }
        (
            "activeGame.onGameCompleted",
            AppEvent::GameCompleted {
                active_game_id,
                completed_game_id,
            },
        ) => Some(json!({ "activeGameId": active_game_id, "completedGameId": completed_game_id })),
        (
            "activeGame.onPresence",
            AppEvent::GamePresence {
                active_game_id,
                user_id,
                name,
                number,
                direction,
                sequence,
            },
        ) => Some(json!({
            "activeGameId": active_game_id,
            "userId": user_id,
            "name": name,
            "number": number,
            "direction": direction,
            "sequence": sequence,
        })),
        _ => None,
    }
}

/// `GET /api/grids/:id` — retrieve a generated grid as JSON.
///
/// Authenticated: the response carries every question's answer, so it must not
/// be readable by an anonymous caller who guesses a game id. The session cookie
/// is the same one `activeGame.*` uses (`req_auth`), and `rest_get_grid` then
/// requires either a published game or ownership by the caller.
async fn grid_get(
    State(st): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let ctx = Ctx {
        pool: st.pool.clone(),
        auth: st.auth.authenticate(&req_auth(&headers)),
        events: st.events.clone(),
        mailer: st.mailer.clone(),
    };
    match routers::generator::rest_get_grid(&ctx, &id).await {
        Ok(v) => (axum::http::StatusCode::OK, Json(v)),
        Err((msg, status)) => (
            axum::http::StatusCode::from_u16(status as u16)
                .unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            Json(json!({ "error": msg })),
        ),
    }
}

/// `POST /api/jobs` — create a generation job (REST endpoint for CI/testing).
/// Returns 201 with `{"jobId"}` on success, 403 if the caller lacks
/// `job:create`, or 400/500 on validation/server errors.
async fn jobs_create(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let ctx = Ctx {
        pool: st.pool.clone(),
        auth: st.auth.authenticate(&req_auth(&headers)),
        events: st.events.clone(),
        mailer: st.mailer.clone(),
    };
    match routers::generator::rest_create_job(&ctx, body).await {
        Ok(v) => (axum::http::StatusCode::CREATED, Json(v)),
        Err((msg, status)) => (
            axum::http::StatusCode::from_u16(status as u16)
                .unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            Json(json!({ "error": msg })),
        ),
    }
}

async fn set_job_visibility(
    State(st): State<AppState>,
    axum::extract::Path(job_id): axum::extract::Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let ctx = Ctx {
        pool: st.pool.clone(),
        auth: st.auth.authenticate(&req_auth(&headers)),
        events: st.events.clone(),
        mailer: st.mailer.clone(),
    };
    let user = match ctx.require_user() {
        Ok(u) => u,
        Err(e) => {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(json!({ "error": e })),
            )
        }
    };
    if !user.role.has(crossword_db::Capability::AdminAccess) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            Json(json!({ "error": "FORBIDDEN" })),
        );
    }
    let visibility = match body.get("visibility").and_then(|v| v.as_str()) {
        Some("PUBLIC") => "PUBLIC",
        Some("TEAM") => "TEAM",
        _ => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                Json(json!({ "error": "visibility must be TEAM or PUBLIC" })),
            )
        }
    };
    let result = sqlx::query(
        r#"UPDATE "CrosswordGenerationJob" SET visibility = $2::"JobVisibility", "updatedAt" = now() WHERE id = $1 RETURNING id"#,
    )
    .bind(&job_id)
    .bind(visibility)
    .fetch_optional(&ctx.pool)
    .await;
    match result {
        Ok(Some(_)) => {
            let actor_id = &user.id;
            let _ = sqlx::query(
                r#"INSERT INTO "JobAuditLog" (id, "jobId", "actorId", "eventType", payload, "createdAt") VALUES ($1, $2, $3, 'acl_changed', $4::jsonb, now())"#,
            )
            .bind(&Uuid::new_v4().to_string())
            .bind(&job_id)
            .bind(actor_id)
            .bind(json!({ "visibility": visibility }))
            .execute(&ctx.pool)
            .await;
            (
                axum::http::StatusCode::OK,
                Json(json!({ "visibility": visibility })),
            )
        }
        Ok(None) => (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({ "error": "job not found" })),
        ),
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}
