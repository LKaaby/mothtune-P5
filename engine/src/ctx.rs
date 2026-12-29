//! Shared engine context.
use crate::config::EngineConfig;
use parking_lot::{Mutex, RwLock};
use rusqlite::Connection;
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

pub type Emitter = Arc<dyn Fn(&str, Value) + Send + Sync>;

pub struct Ctx {
    pub db: Mutex<Connection>,
    pub db_path: PathBuf,
    pub cache_dir: PathBuf,
    pub cfg: RwLock<EngineConfig>,
    pub emit: Emitter,
}

impl Ctx {
    pub fn new(db_path: PathBuf, emit: Emitter) -> anyhow::Result<Arc<Ctx>> {
        let c = crate::db::open(&db_path)?;
        crate::db::init(&c)?;
        let cfg: EngineConfig = crate::db::get_setting(&c, "engine")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let cache_dir = db_path.parent().map(|p| p.join("cache")).unwrap_or_else(|| PathBuf::from("cache"));
        std::fs::create_dir_all(cache_dir.join("art"))?;
        Ok(Arc::new(Ctx { db: Mutex::new(c), db_path, cache_dir, cfg: RwLock::new(cfg), emit }))
    }

    /// A separate connection for long-running background work.
    pub fn conn(&self) -> anyhow::Result<Connection> {
        crate::db::open(&self.db_path)
    }

    pub fn event(&self, name: &str, data: Value) {
        (self.emit)(name, data)
    }

    pub fn save_cfg(&self) {
        let v = serde_json::to_value(&*self.cfg.read()).unwrap_or_default();
        let _ = crate::db::set_setting(&self.db.lock(), "engine", &v);
    }
}

/// Writes one JSON line to stdout (the RPC channel), serialized across threads.
pub fn stdout_line(v: &Value) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.lock();
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}
