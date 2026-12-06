//! Process-wide caches for generator inputs that do not change between
//! generations: the whole dictionary (loaded once, filtered by word length in
//! memory, so caller-chosen length ranges cannot grow memory) and the WordNet
//! frequency table.

use super::dict::RawRow;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use tokio::sync::OnceCell;

static ROWS: OnceCell<Arc<Vec<RawRow>>> = OnceCell::const_new();
static FREQUENCY: OnceLock<Arc<HashMap<String, f64>>> = OnceLock::new();

/// The full dictionary, loaded by `load` on first use. A failed load is not
/// cached, so the next generation retries it.
pub async fn rows<F, Fut>(load: F) -> Result<Arc<Vec<RawRow>>, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<RawRow>, String>>,
{
    ROWS.get_or_try_init(|| async { load().await.map(Arc::new) })
        .await
        .cloned()
}

pub fn frequency(load: impl FnOnce() -> HashMap<String, f64>) -> Arc<HashMap<String, f64>> {
    FREQUENCY.get_or_init(|| Arc::new(load())).clone()
}
