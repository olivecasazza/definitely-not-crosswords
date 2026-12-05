//! `stats` router — port of server/trpc/router/stats.ts
use crate::ctx::{sanitised_db_error, Ctx};
use crossword_db::Role;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};

/// Decide whether a row's email may be exposed to the current caller.
///
/// These endpoints are otherwise public, so returning every user's email would
/// hand an unauthenticated caller the full email roster (phishing / credential
/// stuffing fodder). We reveal an email only to admins, or to the caller for
/// their *own* row — the latter keeps the "this is you" highlight working on
/// the leaderboard / completed-game views without leaking anyone else's address.
fn visible_email(row_email: Option<String>, ctx: &Ctx) -> Option<String> {
    match ctx.auth.user.as_ref() {
        Some(u) if u.role == Role::Admin => row_email,
        Some(u) => row_email.filter(|e| e == &u.email),
        None => None,
    }
}

/// The email whose stats the caller is allowed to read: their own, always.
///
/// DEF-123: `getUserStats` used to key off `input["email"]` with no auth gate at
/// all, so an anonymous caller could pull any player's career totals, per-game
/// history and global rank just by guessing an address — a per-player stats
/// oracle. `visible_email` hid the address *in* the response, but the request
/// key was still open, which is the same hole wearing a hat.
///
/// The subject is now the session, exactly like `user_history`. A supplied
/// `email` is still tolerated (the web client sends the caller's own address in
/// `client/web/src/pages/{home,stats}.rs`) but only when it *is* the caller's.
/// A mismatch is FORBIDDEN rather than "User not found" so the reply never
/// confirms whether the other account exists.
fn caller_own_email(input: &Value, ctx: &Ctx) -> Result<String, String> {
    let user = ctx.require_user()?;
    if let Some(requested) = input.get("email").and_then(Value::as_str) {
        if !requested.eq_ignore_ascii_case(&user.email) {
            return Err("FORBIDDEN".to_string());
        }
    }
    Ok(user.email.clone())
}

pub async fn try_handle(proc: &str, input: &Value, ctx: &Ctx) -> Option<Result<Value, String>> {
    match proc {
        "stats.getGlobalLeaderboard" => Some(global_leaderboard(ctx).await),
        "stats.getUserStats" => Some(user_stats(input, ctx).await),
        "stats.getUserHistory" => Some(user_history(ctx).await),
        "stats.getAllPlayers" => Some(all_players(input, ctx).await),
        "stats.getHeadToHead" => Some(head_to_head(input, ctx).await),
        "stats.getCompletedGame" => Some(completed_game(input, ctx).await),
        _ => None,
    }
}

/// Aggregate each user's completed-game scores. (TS did nested JS loops.)
///
/// Only real players are ranked: a verified email, not a test account
/// (`isTest`: an address on a reserved test domain), and at least one
/// completed game. Unverified sign-ups, smoke/E2E/probe accounts, and people
/// who never finished a game would otherwise fill the board with 0-point rows.
///
/// **Intentionally public** (DEF-123): a leaderboard is meant to be readable by
/// anyone — that is the whole product loop, and the /stats page renders it
/// without waiting on a session. It is an aggregate only: no per-game detail, no
/// join timestamps, and emails go through `visible_email` so an anonymous
/// visitor still gets names and scores but not the address roster. Keep it
/// public; if you add a column here, run it through `visible_email` if it can
/// identify a person.
async fn global_leaderboard(ctx: &Ctx) -> Result<Value, String> {
    let rows = sqlx::query(
        r#"
        SELECT u.id,
               COALESCE(u.name, 'Anonymous Player') AS name,
               u.email,
               COUNT(DISTINCT gm.id) AS games_played,
               COALESCE(SUM(ms.score), 0)              AS total_score,
               COALESCE(SUM(ms."correctGuesses"), 0)   AS total_correct,
               COALESCE(SUM(ms."incorrectGuesses"), 0) AS total_incorrect
        FROM "User" u
        LEFT JOIN "GameMember" gm
               ON gm."userId" = u.id AND gm."completedGameId" IS NOT NULL
        LEFT JOIN "MemberScore" ms ON ms."memberId" = gm.id
        WHERE u.id <> 'platform-system'
          AND u."emailVerified" IS NOT NULL
          AND NOT u."isTest"
        GROUP BY u.id, u.name, u.email
        HAVING COUNT(DISTINCT gm.id) > 0
        ORDER BY total_score DESC, games_played DESC, name ASC
        "#,
    )
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the leaderboard", &e))?;

    let entries: Vec<Value> = rows
        .iter()
        .map(|r| {
            let total_correct: i64 = r.get("total_correct");
            let total_incorrect: i64 = r.get("total_incorrect");
            let tg = total_correct + total_incorrect;
            let accuracy = if tg > 0 {
                (total_correct as f64 / tg as f64 * 100.0).round() as i64
            } else {
                0
            };
            json!({
                "id": r.get::<String, _>("id"),
                "name": r.get::<String, _>("name"),
                "email": visible_email(r.get::<Option<String>, _>("email"), ctx),
                "gamesPlayed": r.get::<i64, _>("games_played"),
                "totalScore": r.get::<i64, _>("total_score"),
                "totalCorrect": total_correct,
                "totalIncorrect": total_incorrect,
                "accuracy": accuracy,
            })
        })
        .collect();
    Ok(json!(entries))
}

/// Deep career stats for the **caller's own** account. Ports `getUserStats`.
///
/// **No longer public** (DEF-123). It used to take an arbitrary `email` with no
/// session and hand back that player's aggregates, per-game log and global rank;
/// see `caller_own_email` for the oracle that was. It is now gated like
/// `user_history` — the subject is the session, so an anonymous caller gets
/// UNAUTHORIZED and a signed-in caller asking about somebody else gets FORBIDDEN.
/// Both web callers already pass the signed-in user's own address, so this is
/// transparent to the Pulse tiles and the Career panel.
async fn user_stats(input: &Value, ctx: &Ctx) -> Result<Value, String> {
    let email = caller_own_email(input, ctx)?;

    // Career aggregates — also validates that the user exists.
    // Career sums go through memberId (gm.memberScore[]), not gameStatsId.
    let career_row = sqlx::query(
        r#"
        SELECT u.id,
               u.name,
               u.email,
               COUNT(DISTINCT gm.id)::bigint                AS games_played,
               COALESCE(SUM(ms.score), 0)::bigint           AS total_score,
               COALESCE(SUM(ms."correctGuesses"), 0)::bigint  AS total_correct,
               COALESCE(SUM(ms."incorrectGuesses"), 0)::bigint AS total_incorrect
        FROM "User" u
        LEFT JOIN "GameMember" gm
               ON gm."userId" = u.id AND gm."completedGameId" IS NOT NULL
        LEFT JOIN "MemberScore" ms ON ms."memberId" = gm.id
        WHERE u.email = $1
        GROUP BY u.id, u.name, u.email
        "#,
    )
    .bind(email)
    .fetch_optional(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the user stats", &e))?
    .ok_or_else(|| "User not found".to_string())?;

    let user_id: String = career_row.get("id");
    let user_name: Option<String> = career_row.get("name");
    let user_email: Option<String> = career_row.get("email");
    let games_played: i64 = career_row.get("games_played");
    let total_score: i64 = career_row.get("total_score");
    let total_correct: i64 = career_row.get("total_correct");
    let total_incorrect: i64 = career_row.get("total_incorrect");

    let total_guesses = total_correct + total_incorrect;
    let accuracy = if total_guesses > 0 {
        (total_correct as f64 / total_guesses as f64 * 100.0).round() as i64
    } else {
        0
    };

    // Recent games with per-game rank (via gameStatsId, matching TS gameStats.memberScores).
    // ROW_NUMBER matches JS findIndex+1 behaviour (no tie-collapsing).
    let recent_rows = sqlx::query(
        r#"
        WITH ranked_ms AS (
            SELECT ms."memberId",
                   ms."gameStatsId",
                   ms.score::bigint                    AS score,
                   ms."correctGuesses"::bigint         AS correct_guesses,
                   ms."incorrectGuesses"::bigint       AS incorrect_guesses,
                   ROW_NUMBER() OVER (
                       PARTITION BY ms."gameStatsId"
                       ORDER BY ms.score DESC
                   )::bigint                           AS rank,
                   COUNT(*) OVER (
                       PARTITION BY ms."gameStatsId"
                   )::bigint                           AS total_participants
            FROM "MemberScore" ms
        )
        SELECT cg.id,
               g.title,
               to_char(cg."createdAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS created_at,
               COALESCE(r.score, 0)              AS score,
               COALESCE(r.correct_guesses, 0)   AS correct_guesses,
               COALESCE(r.incorrect_guesses, 0) AS incorrect_guesses,
               COALESCE(r.rank, 1)              AS rank,
               COALESCE(r.total_participants, 0) AS total_participants
        FROM "GameMember" gm
        JOIN "CompletedGame" cg ON cg.id = gm."completedGameId"
        JOIN "Game" g           ON g.id  = cg."gameId"
        JOIN "GameStats" gs     ON gs.id = cg."gameStatsId"
        LEFT JOIN ranked_ms r   ON r."memberId" = gm.id
                               AND r."gameStatsId" = gs.id
        WHERE gm."userId" = $1
          AND gm."completedGameId" IS NOT NULL
        ORDER BY cg."createdAt" DESC
        "#,
    )
    .bind(&user_id)
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the completed games", &e))?;

    let recent_games: Vec<Value> = recent_rows
        .iter()
        .map(|r| {
            json!({
                "id":                r.get::<String, _>("id"),
                "title":             r.get::<String, _>("title"),
                "createdAt":         r.get::<String, _>("created_at"),
                "score":             r.get::<i64, _>("score"),
                "correctGuesses":    r.get::<i64, _>("correct_guesses"),
                "incorrectGuesses":  r.get::<i64, _>("incorrect_guesses"),
                "rank":              r.get::<i64, _>("rank"),
                "totalParticipants": r.get::<i64, _>("total_participants"),
            })
        })
        .collect();

    // Global rank among all users by career total score.
    let rank_row = sqlx::query(
        r#"
        WITH scores AS (
            SELECT u.id AS user_id,
                   COALESCE(SUM(ms.score), 0)::bigint AS total_score
            FROM "User" u
            LEFT JOIN "GameMember" gm
                   ON gm."userId" = u.id AND gm."completedGameId" IS NOT NULL
            LEFT JOIN "MemberScore" ms ON ms."memberId" = gm.id
            GROUP BY u.id
        ),
        ranked AS (
            SELECT user_id,
                   ROW_NUMBER() OVER (ORDER BY total_score DESC)::bigint AS global_rank,
                   COUNT(*) OVER ()::bigint                              AS total_players
            FROM scores
        )
        SELECT global_rank, total_players FROM ranked WHERE user_id = $1
        "#,
    )
    .bind(&user_id)
    .fetch_optional(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the global rank", &e))?;

    let (global_rank, total_players) = match rank_row {
        Some(rr) => (
            rr.get::<i64, _>("global_rank"),
            rr.get::<i64, _>("total_players"),
        ),
        None => (1i64, 1i64),
    };

    Ok(json!({
        "profile": { "id": user_id, "name": user_name, "email": visible_email(user_email, ctx) },
        "gamesPlayed":    games_played,
        "totalScore":     total_score,
        "totalCorrect":   total_correct,
        "totalIncorrect": total_incorrect,
        "accuracy":       accuracy,
        "globalRank":     global_rank,
        "totalPlayers":   total_players,
        "recentGames":    recent_games,
    }))
}

/// Canonical per-user match history (protected — always scoped to the caller,
/// never a client-supplied identity). Full history, `completedAt` DESC, no LIMIT.
///
/// Per-game score/correct/incorrect/rank/participants mirror
/// `getUserStats.recentGames` exactly (same ranked_ms CTE: ROW_NUMBER over each
/// GameStats' MemberScores ordered score DESC — the same ordering
/// `getCompletedGame` presents as standings). `gridSize` mirrors game_list.rs's
/// batched Question-geometry fold (one query for every game in the history).
///
/// `durationSecs` = completedAt − startedAt when `CompletedGame."startedAt"` is
/// set (clamped: a negative span yields null). Rows predating the startedAt
/// migration have no recoverable duration: completing a game deletes its
/// ActiveGame, which cascades away the GameActions (and GameAction only ever
/// references activeGameId), so there is no action span to fall back to — null.
async fn user_history(ctx: &Ctx) -> Result<Value, String> {
    let user = ctx.require_user()?;

    let rows = sqlx::query(
        r#"
        WITH ranked_ms AS (
            SELECT ms."memberId",
                   ms."gameStatsId",
                   ms.score::bigint                    AS score,
                   ms."correctGuesses"::bigint         AS correct_guesses,
                   ms."incorrectGuesses"::bigint       AS incorrect_guesses,
                   ROW_NUMBER() OVER (
                       PARTITION BY ms."gameStatsId"
                       ORDER BY ms.score DESC
                   )::bigint                           AS rank,
                   COUNT(*) OVER (
                       PARTITION BY ms."gameStatsId"
                   )::bigint                           AS total_participants
            FROM "MemberScore" ms
        )
        SELECT g.id  AS game_id,
               cg.id AS completed_game_id,
               g.title,
               to_char(cg."createdAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS completed_at,
               to_char(cg."startedAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS started_at,
               CASE
                   WHEN cg."startedAt" IS NOT NULL
                    AND cg."createdAt" >= cg."startedAt"
                   THEN FLOOR(EXTRACT(EPOCH FROM (cg."createdAt" - cg."startedAt")))::bigint
               END AS duration_secs,
               COALESCE(r.score, 0)              AS score,
               COALESCE(r.correct_guesses, 0)    AS correct_guesses,
               COALESCE(r.incorrect_guesses, 0)  AS incorrect_guesses,
               COALESCE(r.rank, 1)               AS rank,
               COALESCE(r.total_participants, 0) AS total_participants
        FROM "GameMember" gm
        JOIN "CompletedGame" cg ON cg.id = gm."completedGameId"
        JOIN "Game" g           ON g.id  = cg."gameId"
        JOIN "GameStats" gs     ON gs.id = cg."gameStatsId"
        LEFT JOIN ranked_ms r   ON r."memberId" = gm.id
                               AND r."gameStatsId" = gs.id
        WHERE gm."userId" = $1
          AND gm."completedGameId" IS NOT NULL
        ORDER BY cg."createdAt" DESC
        "#,
    )
    .bind(&user.id)
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the recent completions", &e))?;

    // Grid dimensions for every game in the history, in one batched query —
    // same cell-walk as game_list.rs: each answer occupies rootX+i (ACROSS) or
    // rootY+i (DOWN); the board is the max occupied coordinate +1 per axis.
    let game_ids: Vec<String> = {
        let mut seen: HashSet<String> = HashSet::new();
        rows.iter()
            .map(|r| r.get::<String, _>("game_id"))
            .filter(|id| seen.insert(id.clone()))
            .collect()
    };

    let question_rows = sqlx::query(
        r#"
        SELECT "gameId" AS game_id, "rootX", "rootY",
               length(answer) AS len, direction::text AS direction
        FROM "Question"
        WHERE "gameId" = ANY($1::text[])
        "#,
    )
    .bind(game_ids.as_slice())
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the questions", &e))?;

    let grid_size: HashMap<String, (i32, i32)> = {
        // gameId -> set of occupied (x, y) cells.
        let mut cells: HashMap<String, HashSet<(i32, i32)>> = HashMap::new();
        for r in &question_rows {
            let game_id: String = r.get("game_id");
            let root_x: i32 = r.get("rootX");
            let root_y: i32 = r.get("rootY");
            let len: i32 = r.get("len");
            let direction: String = r.get("direction");
            let entry = cells.entry(game_id).or_default();
            for i in 0..len {
                if direction == "ACROSS" {
                    entry.insert((root_x + i, root_y));
                } else {
                    entry.insert((root_x, root_y + i));
                }
            }
        }
        cells
            .into_iter()
            .map(|(game_id, set)| {
                let w = set.iter().map(|c| c.0).max().unwrap_or(-1) + 1;
                let h = set.iter().map(|c| c.1).max().unwrap_or(-1) + 1;
                (game_id, (w, h))
            })
            .collect()
    };

    let history: Vec<Value> = rows
        .iter()
        .map(|r| {
            let game_id: String = r.get("game_id");
            // Games with no questions (shouldn't happen, but don't 500 the panel).
            let (w, h) = grid_size.get(&game_id).copied().unwrap_or((0, 0));
            json!({
                "gameId":          game_id,
                "completedGameId": r.get::<String, _>("completed_game_id"),
                "title":           r.get::<String, _>("title"),
                "completedAt":     r.get::<String, _>("completed_at"),
                // NULL for games completed before the startedAt migration.
                "startedAt":       r.get::<Option<String>, _>("started_at"),
                "score":           r.get::<i64, _>("score"),
                "correct":         r.get::<i64, _>("correct_guesses"),
                "incorrect":       r.get::<i64, _>("incorrect_guesses"),
                "rank":            r.get::<i64, _>("rank"),
                "participants":    r.get::<i64, _>("total_participants"),
                "gridSize":        { "w": w, "h": h },
                "durationSecs":    r.get::<Option<i64>, _>("duration_secs"),
            })
        })
        .collect();

    Ok(json!(history))
}

/// Players selectable in the H2H opponent dropdown. Ports `getAllPlayers`, but
/// scoped: it required no auth and returned EVERY user (a full name roster to any
/// visitor). Now it requires a session and a normal user only sees people they
/// share a team with; admins see everyone. (Email is still gated by
/// `visible_email`, so it's admin/own-row only.)
async fn all_players(input: &Value, ctx: &Ctx) -> Result<Value, String> {
    let user = ctx.require_user()?;
    let is_admin = matches!(user.role, Role::Admin);
    let exclude_email = input["excludeEmail"].as_str().unwrap_or("");

    let rows = if is_admin {
        sqlx::query(
            r#"SELECT id, name, email FROM "User"
               WHERE (email IS NULL OR email != $1)
               ORDER BY name ASC NULLS LAST"#,
        )
        .bind(exclude_email)
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| sanitised_db_error("list the users", &e))?
    } else {
        // Teammates only: users sharing at least one team with the caller.
        sqlx::query(
            r#"SELECT DISTINCT u.id, u.name, u.email
               FROM "User" u
               JOIN "TeamMember" tm2 ON tm2."userId" = u.id
               JOIN "TeamMember" tm1 ON tm1."teamId" = tm2."teamId"
               WHERE tm1."userId" = $1
                 AND u.id != $1
                 AND (u.email IS NULL OR u.email != $2)
               ORDER BY u.name ASC NULLS LAST"#,
        )
        .bind(&user.id)
        .bind(exclude_email)
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| sanitised_db_error("list the users", &e))?
    };

    let players: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id":    r.get::<String, _>("id"),
                "name":  r.get::<Option<String>, _>("name"),
                "email": visible_email(r.get::<Option<String>, _>("email"), ctx),
            })
        })
        .collect();

    Ok(json!(players))
}

/// True when `user` may view `opponent_id`'s comparison data: admins always,
/// otherwise only when they share a team.
async fn can_compare(
    ctx: &Ctx,
    user: &crossword_db::AuthUser,
    opponent_id: &str,
) -> Result<bool, String> {
    if matches!(user.role, Role::Admin) {
        return Ok(true);
    }
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (
              SELECT 1 FROM "TeamMember" tm1
              JOIN "TeamMember" tm2 ON tm1."teamId" = tm2."teamId"
              WHERE tm1."userId" = $1 AND tm2."userId" = $2
           )"#,
    )
    .bind(&user.id)
    .bind(opponent_id)
    .fetch_one(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("check the shared team", &e))
}

/// Head-to-head comparison between the logged-in user and an opponent.
/// Ports `getHeadToHead` (protectedProcedure).
async fn head_to_head(input: &Value, ctx: &Ctx) -> Result<Value, String> {
    let user = match ctx.require_user() {
        Ok(u) => u,
        Err(e) => return Err(e),
    };
    let opponent_id = input["opponentId"].as_str().ok_or("missing opponentId")?;

    // Authorization: you may only compare with a teammate (admins bypass). Without
    // this, any authenticated user could read any user's stats by id (IDOR).
    if !can_compare(ctx, user, opponent_id).await? {
        return Err("You can only compare stats with teammates.".to_string());
    }

    // Fetch opponent display name.
    let opp_row = sqlx::query(r#"SELECT id, name, email FROM "User" WHERE id = $1"#)
        .bind(opponent_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(|e| sanitised_db_error("load the opponent", &e))?
        .ok_or_else(|| "Opponent not found".to_string())?;

    let opp_name: Option<String> = opp_row.get("name");
    // Do NOT fall back to the opponent's email here: `opponentName` is returned
    // to the caller, so an email fallback would let any authenticated user
    // harvest a nameless opponent's address by enumerating opponentId.
    let opponent_display = opp_name.as_deref().unwrap_or("Opponent").to_string();

    // Common completed games — use EXISTS to match TS Prisma `some` semantics,
    // avoiding row multiplication if a user has >1 GameMember entry per game.
    // Per-game scores are fetched via correlated subqueries (gameStatsId path)
    // matching TS `gameStats.memberScores.find(...)` exactly.
    let rows = sqlx::query(
        r#"
        SELECT
            cg.id AS game_id,
            g.title,
            to_char(cg."createdAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS created_at,
            COALESCE((
                SELECT ms.score::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $1
                LIMIT 1
            ), 0) AS user_score,
            COALESCE((
                SELECT ms."correctGuesses"::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $1
                LIMIT 1
            ), 0) AS user_correct,
            COALESCE((
                SELECT ms."incorrectGuesses"::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $1
                LIMIT 1
            ), 0) AS user_incorrect,
            COALESCE((
                SELECT ms.score::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $2
                LIMIT 1
            ), 0) AS opponent_score,
            COALESCE((
                SELECT ms."correctGuesses"::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $2
                LIMIT 1
            ), 0) AS opponent_correct,
            COALESCE((
                SELECT ms."incorrectGuesses"::bigint
                FROM "GameMember" gm2
                JOIN "MemberScore" ms
                  ON ms."memberId" = gm2.id AND ms."gameStatsId" = gs.id
                WHERE gm2."completedGameId" = cg.id AND gm2."userId" = $2
                LIMIT 1
            ), 0) AS opponent_incorrect
        FROM "CompletedGame" cg
        JOIN "Game"      g  ON g.id  = cg."gameId"
        JOIN "GameStats" gs ON gs.id = cg."gameStatsId"
        WHERE EXISTS (
            SELECT 1 FROM "GameMember" gm
            WHERE gm."completedGameId" = cg.id AND gm."userId" = $1
        )
        AND EXISTS (
            SELECT 1 FROM "GameMember" gm
            WHERE gm."completedGameId" = cg.id AND gm."userId" = $2
        )
        ORDER BY cg."createdAt" DESC
        "#,
    )
    .bind(&user.id)
    .bind(opponent_id)
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the head-to-head history", &e))?;

    let games_played = rows.len() as i64;
    let mut user_wins = 0i64;
    let mut opponent_wins = 0i64;
    let mut ties = 0i64;
    let mut user_total_score = 0i64;
    let mut opponent_total_score = 0i64;
    let mut user_total_correct = 0i64;
    let mut opponent_total_correct = 0i64;
    let mut user_total_incorrect = 0i64;
    let mut opponent_total_incorrect = 0i64;

    let mut matches: Vec<Value> = Vec::with_capacity(rows.len());
    for r in &rows {
        let user_score: i64 = r.get("user_score");
        let opponent_score: i64 = r.get("opponent_score");
        let user_correct: i64 = r.get("user_correct");
        let opponent_correct: i64 = r.get("opponent_correct");
        let user_incorrect: i64 = r.get("user_incorrect");
        let opponent_incorrect: i64 = r.get("opponent_incorrect");

        user_total_score += user_score;
        opponent_total_score += opponent_score;
        user_total_correct += user_correct;
        opponent_total_correct += opponent_correct;
        user_total_incorrect += user_incorrect;
        opponent_total_incorrect += opponent_incorrect;

        let result = if user_score > opponent_score {
            user_wins += 1;
            "WIN"
        } else if opponent_score > user_score {
            opponent_wins += 1;
            "LOSS"
        } else {
            ties += 1;
            "TIE"
        };

        matches.push(json!({
            "gameId":        r.get::<String, _>("game_id"),
            "title":         r.get::<String, _>("title"),
            "createdAt":     r.get::<String, _>("created_at"),
            "userScore":     user_score,
            "opponentScore": opponent_score,
            "result":        result,
        }));
    }

    let user_guesses = user_total_correct + user_total_incorrect;
    let user_accuracy = if user_guesses > 0 {
        (user_total_correct as f64 / user_guesses as f64 * 100.0).round() as i64
    } else {
        0
    };
    let opp_guesses = opponent_total_correct + opponent_total_incorrect;
    let opp_accuracy = if opp_guesses > 0 {
        (opponent_total_correct as f64 / opp_guesses as f64 * 100.0).round() as i64
    } else {
        0
    };
    // Use f64 division to avoid integer truncation (matches JS Math.round).
    let user_avg = if games_played > 0 {
        (user_total_score as f64 / games_played as f64).round() as i64
    } else {
        0
    };
    let opp_avg = if games_played > 0 {
        (opponent_total_score as f64 / games_played as f64).round() as i64
    } else {
        0
    };

    Ok(json!({
        "opponentName": opponent_display,
        "gamesPlayed":  games_played,
        "record": {
            "wins":   user_wins,
            "losses": opponent_wins,
            "ties":   ties,
        },
        "scores": {
            "userTotal":     user_total_score,
            "userAvg":       user_avg,
            "opponentTotal": opponent_total_score,
            "opponentAvg":   opp_avg,
        },
        "accuracy": {
            "user":            user_accuracy,
            "opponent":        opp_accuracy,
            "userCorrect":     user_total_correct,
            "opponentCorrect": opponent_total_correct,
        },
        "matches": matches,
    }))
}

/// Full completed-game detail with ranked member scores.
/// Ports `getCompletedGame`. Returns JSON null if not found.
///
/// **Gated as of DEF-123** — deliberately, unlike `global_leaderboard` above.
/// One game's standings is finer-grained than the leaderboard's career rollup:
/// it names every player who sat at that board and their score in that round,
/// and `CompletedGame` rows exist for unpublished games too, so a public
/// read here is a per-game roster + scoreboard for games that were never
/// published. The caller is always signed in anyway — the results page is only
/// reached from a finished puzzle, and its other query (`gameList.get`) has
/// always been a protected procedure. If product ever wants a shareable
/// "look at this result" link, gate on the Game being published rather than
/// dropping this check back to public.
async fn completed_game(input: &Value, ctx: &Ctx) -> Result<Value, String> {
    ctx.require_user()?;

    let id = input["id"].as_str().ok_or("missing id")?;

    // Check existence + grab game metadata first.
    let cg_opt = sqlx::query(
        r#"
        SELECT cg.id,
               cg."gameId" AS game_id,
               to_char(cg."createdAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS created_at,
               to_char(cg."startedAt", 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS started_at,
               g.title,
               g.source::text AS source
        FROM "CompletedGame" cg
        JOIN "Game" g ON g.id = cg."gameId"
        WHERE cg.id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the game stats", &e))?;

    let cg_row = match cg_opt {
        None => return Ok(json!(null)),
        Some(r) => r,
    };

    let cg_id: String = cg_row.get("id");
    let cg_game_id: String = cg_row.get("game_id");
    let created_at: String = cg_row.get("created_at");
    // NULL for games completed before the startedAt migration (no backfill).
    let started_at: Option<String> = cg_row.get("started_at");
    let game_title: String = cg_row.get("title");
    let game_source: String = cg_row.get("source");

    // Per-game scores via gameStatsId path (matches TS gameStats.memberScores include).
    let score_rows = sqlx::query(
        r#"
        SELECT ms.id,
               ms.score::bigint                    AS score,
               ms."correctGuesses"::bigint         AS correct_guesses,
               ms."incorrectGuesses"::bigint       AS incorrect_guesses,
               gm."isOwner"                        AS is_owner,
               u.name                              AS user_name,
               u.email                             AS user_email
        FROM "CompletedGame" cg
        JOIN "GameStats"   gs ON gs.id = cg."gameStatsId"
        JOIN "MemberScore" ms ON ms."gameStatsId" = gs.id
        JOIN "GameMember"  gm ON gm.id = ms."memberId"
        JOIN "User"        u  ON u.id  = gm."userId"
        WHERE cg.id = $1
        ORDER BY ms.score DESC
        "#,
    )
    .bind(id)
    .fetch_all(&ctx.pool)
    .await
    .map_err(|e| sanitised_db_error("load the member scores", &e))?;

    let member_scores: Vec<Value> = score_rows
        .iter()
        .map(|r| {
            json!({
                "id":              r.get::<String, _>("id"),
                "score":           r.get::<i64, _>("score"),
                "correctGuesses":  r.get::<i64, _>("correct_guesses"),
                "incorrectGuesses":r.get::<i64, _>("incorrect_guesses"),
                "member": {
                    "isOwner": r.get::<bool, _>("is_owner"),
                    "user": {
                        "name":  r.get::<Option<String>, _>("user_name"),
                        "email": visible_email(r.get::<Option<String>, _>("user_email"), ctx),
                    }
                }
            })
        })
        .collect();

    Ok(json!({
        "id":        cg_id,
        "gameId":    cg_game_id,
        "createdAt": created_at,
        "startedAt": started_at,
        "game": {
            "title":     game_title,
            "source":    game_source,
            "questions": null,
        },
        "gameStats": {
            "memberScores": member_scores,
        },
    }))
}

#[cfg(test)]
mod tests {
    //! `caller_own_email` — the DEF-123 gate — in isolation.
    //!
    //! Pure, so it needs no Postgres: the pool below is never dialled, because
    //! the helper is the first thing `user_stats` does. `tests/stats_auth.rs`
    //! then re-checks the same two rejections through the real router dispatch.

    use super::*;
    use crate::mailer::Mailer;
    use crossword_auth::AuthContext;
    use crossword_db::AuthUser;
    use crossword_events::EventBus;
    use sqlx::postgres::PgPoolOptions;

    fn ctx_for(user: Option<AuthUser>) -> Ctx {
        Ctx {
            pool: PgPoolOptions::new()
                .connect_lazy("postgres://localhost:1/never-dialled")
                .expect("lazy pool"),
            auth: AuthContext {
                user,
                ..Default::default()
            },
            events: EventBus::default(),
            mailer: Mailer::from_env("test"),
        }
    }

    fn player() -> AuthUser {
        AuthUser {
            id: "user-a".to_string(),
            email: "a@example.com".to_string(),
            role: Role::User,
        }
    }

    #[tokio::test]
    async fn own_email_is_accepted_so_existing_callers_keep_working() {
        let ctx = ctx_for(Some(player()));
        let got = caller_own_email(&json!({ "email": "a@example.com" }), &ctx)
            .expect("a caller reading their own stats is allowed");
        assert_eq!(got, "a@example.com");
    }

    #[tokio::test]
    async fn own_email_match_is_case_insensitive() {
        // Session email casing and address casing can differ; the client sends
        // back whatever the session handed it.
        let ctx = ctx_for(Some(player()));
        let got = caller_own_email(&json!({ "email": "A@Example.com" }), &ctx)
            .expect("casing must not lock the owner out of their own stats");
        assert_eq!(got, "a@example.com");
    }

    #[tokio::test]
    async fn absent_email_defaults_to_the_caller() {
        let ctx = ctx_for(Some(player()));
        let got = caller_own_email(&Value::Null, &ctx).expect("email is optional now");
        assert_eq!(got, "a@example.com");
    }

    #[tokio::test]
    async fn another_players_email_is_forbidden() {
        // The DEF-123 regression: this used to fall through to the query and
        // return user B's career stats, history and global rank to user A.
        let ctx = ctx_for(Some(player()));
        let err = caller_own_email(&json!({ "email": "victim@example.com" }), &ctx)
            .expect_err("cross-user lookup must be refused");
        assert_eq!(err, "FORBIDDEN");
    }

    #[tokio::test]
    async fn anonymous_caller_is_unauthorized() {
        let ctx = ctx_for(None);
        let err = caller_own_email(&json!({ "email": "a@example.com" }), &ctx)
            .expect_err("no session, no stats");
        assert_eq!(err, "UNAUTHORIZED");
    }

    #[tokio::test]
    async fn admins_do_not_bypass_the_self_scope() {
        // `getAllPlayers` lets an admin see the roster, but reading one
        // player's full career stats stays the player's own call to make.
        let mut admin = player();
        admin.id = "admin".to_string();
        admin.email = "admin@example.com".to_string();
        admin.role = Role::Admin;
        let ctx = ctx_for(Some(admin));
        let err = caller_own_email(&json!({ "email": "a@example.com" }), &ctx)
            .expect_err("admin is not exempt from the self scope");
        assert_eq!(err, "FORBIDDEN");
    }
}
