use std::{collections::HashMap, sync::Arc};

use tokio::sync::Mutex;

#[derive(Default)]
pub struct SymbolLockRegistry {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl SymbolLockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn get(&self, symbol: &str) -> Arc<Mutex<()>> {
        let key = symbol.trim().to_uppercase();
        let mut guard = self.locks.lock().await;
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}
