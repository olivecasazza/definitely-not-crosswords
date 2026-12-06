use super::run_generation;
use crossword_db::AuthUser;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

/// Run multiple generation requests with bounded concurrency. Each request keeps
/// its normal authorization, quota, persistence, and streaming behavior.
pub async fn run_generation_batch(
    pool: PgPool,
    user: AuthUser,
    inputs: Vec<Value>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    concurrency: usize,
) {
    let limit = concurrency.max(1);
    let semaphore = Arc::new(tokio::sync::Semaphore::new(limit));
    let mut tasks = Vec::with_capacity(inputs.len());
    for input in inputs {
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore closed");
        let pool = pool.clone();
        let user = user.clone();
        let emit = emit.clone();
        tasks.push(tokio::spawn(async move {
            run_generation(pool, user, input, emit).await;
            drop(permit);
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
}
