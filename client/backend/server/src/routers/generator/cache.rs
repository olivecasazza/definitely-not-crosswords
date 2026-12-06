use super::dict::RawRow;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static ROWS: LazyLock<Mutex<HashMap<(i32, i32), Vec<RawRow>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static FREQUENCY: LazyLock<Mutex<Option<HashMap<String, f64>>>> = LazyLock::new(|| Mutex::new(None));

pub fn rows_get(key: (i32, i32)) -> Option<Vec<RawRow>> {
    ROWS.lock().ok()?.get(&key).cloned()
}
pub fn rows_put(key: (i32, i32), rows: Vec<RawRow>) -> Vec<RawRow> {
    let mut cache = ROWS.lock().expect("dictionary row cache poisoned");
    cache.entry(key).or_insert_with(|| rows.clone()).clone()
}
pub fn frequency_get_or_init(load: impl FnOnce() -> HashMap<String, f64>) -> HashMap<String, f64> {
    let mut cache = FREQUENCY.lock().expect("frequency cache poisoned");
    cache.get_or_insert_with(load).clone()
}
