//! Admin draft review: `admin.listGames` / `admin.setGamePublished`.
//!
//! The auth gate needs no database; the review flow runs against
//! `DATABASE_URL` like the other live-DB tests.

mod common;

use crossword_db::{AuthUser, Role};
use crossword_server::routers::dispatch;
use serde_json::json;

fn player() -> AuthUser {
    AuthUser {
        id: "integration-test-player".to_string(),
        email: "player@test".to_string(),
        role: Role::User,
    }
}

#[tokio::test]
async fn non_admins_are_refused_before_any_query() {
    let pool = common::undialled_pool();
    let ctx = common::ctx(&pool, &player());
    for (proc, input) in [
        ("admin.listGames", json!({ "published": false })),
        (
            "admin.setGamePublished",
            json!({ "gameId": "x", "published": true }),
        ),
    ] {
        let err = dispatch(proc, &input, &ctx).await.expect_err(proc);
        assert!(err.contains("Forbidden"), "{proc}: {err}");
    }
    let anon = common::ctx_as(&pool, None);
    assert!(dispatch("admin.listGames", &json!({}), &anon)
        .await
        .is_err());
}

#[tokio::test]
#[ignore = "requires disposable live DB; run with --ignored and DATABASE_URL"]
async fn admin_approves_a_draft_and_takes_it_down_again() {
    let pool = common::pool().await;
    let ctx = common::ctx(&pool, &common::admin_user());
    let game_id = format!("review-test-{}", uuid::Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Game" (id, title, published, "updatedAt", "createdAt")
           VALUES ($1, 'Review test draft', false, now(), now() + interval '1 day')"#,
    )
    .bind(&game_id)
    .execute(&pool)
    .await
    .expect("insert draft");

    let listed = |published: bool| {
        let ctx = &ctx;
        let game_id = game_id.clone();
        async move {
            let page = dispatch("admin.listGames", &json!({ "published": published }), ctx)
                .await
                .expect("list games");
            page["games"]
                .as_array()
                .expect("games array")
                .iter()
                .any(|g| g["id"] == game_id.as_str())
        }
    };

    // Newest first: the draft (created "tomorrow") is on the first page.
    assert!(listed(false).await, "draft listed among drafts");
    assert!(!listed(true).await, "draft not listed as live");

    let approved = dispatch(
        "admin.setGamePublished",
        &json!({ "gameId": game_id, "published": true }),
        &ctx,
    )
    .await
    .expect("approve");
    assert_eq!(approved["published"], true);
    assert!(listed(true).await, "approved game is live");
    assert!(!listed(false).await, "approved game left the drafts");

    dispatch(
        "admin.setGamePublished",
        &json!({ "gameId": game_id, "published": false }),
        &ctx,
    )
    .await
    .expect("unpublish");
    assert!(listed(false).await, "unpublished game is a draft again");

    let missing = dispatch(
        "admin.setGamePublished",
        &json!({ "gameId": "no-such-game", "published": true }),
        &ctx,
    )
    .await
    .expect_err("unknown game");
    assert!(missing.contains("not found"), "{missing}");

    sqlx::query(r#"DELETE FROM "Game" WHERE id = $1"#)
        .bind(&game_id)
        .execute(&pool)
        .await
        .expect("clean up");
}
