//! The global leaderboard ranks real players only: a verified email, an
//! address that is not on a reserved test domain (`User."isTest"`), and at
//! least one completed game. Smoke, E2E and probe sign-ups, unverified
//! accounts and people who never finished a game used to fill the public
//! board with 0-point rows.
//!
//!   DATABASE_URL="..." cargo test -p crossword-server --test leaderboard_filters -- --ignored

mod common;

use crossword_server::routers;
use serde_json::Value;
use sqlx::PgPool;

const PREFIX: &str = "lbfilter-";

/// Insert a user, and when `completed` give them one finished game.
async fn player(pool: &PgPool, key: &str, email: &str, verified: bool, completed: bool) {
    let id = format!("{PREFIX}{key}");
    sqlx::query(
        r#"INSERT INTO "User" (id, name, email, "emailVerified")
           VALUES ($1, $1, $2, CASE WHEN $3 THEN now() END)"#,
    )
    .bind(&id)
    .bind(email)
    .bind(verified)
    .execute(pool)
    .await
    .unwrap();
    if !completed {
        return;
    }
    for sql in [
        r#"INSERT INTO "Game" (id, title, "updatedAt") VALUES ($1, $1, now())"#,
        r#"INSERT INTO "GameStats" (id, "updatedAt") VALUES ($1, now())"#,
        r#"INSERT INTO "CompletedGame" (id, "gameId", "gameStatsId", "updatedAt") VALUES ($1, $1, $1, now())"#,
        r#"INSERT INTO "GameMember" (id, "userId", "completedGameId", "updatedAt") VALUES ($1, $1, $1, now())"#,
        r#"INSERT INTO "MemberScore" (id, "memberId", score, "updatedAt") VALUES ($1, $1, 10, now())"#,
    ] {
        sqlx::query(sql).bind(&id).execute(pool).await.unwrap();
    }
}

async fn cleanup(pool: &PgPool) {
    for table in [
        "MemberScore",
        "GameMember",
        "CompletedGame",
        "GameStats",
        "Game",
        "User",
    ] {
        sqlx::query(&format!(
            r#"DELETE FROM "{table}" WHERE id LIKE '{PREFIX}%'"#
        ))
        .execute(pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires disposable live DB; run with --ignored and DATABASE_URL"]
async fn only_verified_real_players_with_a_completed_game_are_ranked() {
    let pool = common::pool().await;
    cleanup(&pool).await;
    // (key, email, verified, completed a game, ranked)
    let cases: [(&str, &str, bool, bool, bool); 8] = [
        ("real", "riley@casazza.io", true, true, true),
        ("never-finished", "maya@casazza.io", true, false, false),
        ("unverified", "smoke+def101@casazza.io", false, true, false),
        ("example-com", "def124-a@example.com", true, true, false),
        ("dot-invalid", "def242@probe.invalid", true, true, false),
        ("dot-test", "e2e-admin@crosswords.test", true, true, false),
        (
            "upper-case-test-domain",
            "Probe@EXAMPLE.ORG",
            true,
            true,
            false,
        ),
        (
            "lookalike-domain",
            "ana@example.community",
            true,
            true,
            true,
        ),
    ];
    for (key, email, verified, completed, _) in cases {
        player(&pool, key, email, verified, completed).await;
    }

    let ctx = common::ctx_as(&pool, None);
    let board = routers::dispatch("stats.getGlobalLeaderboard", &Value::Null, &ctx)
        .await
        .expect("the leaderboard is public");
    let ranked: Vec<&str> = board
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .filter_map(|id| id.strip_prefix(PREFIX))
        .collect();
    cleanup(&pool).await;

    for (key, email, _, _, expected) in cases {
        assert_eq!(
            ranked.contains(&key),
            expected,
            "{key} <{email}>: ranked = {ranked:?}"
        );
    }
}
