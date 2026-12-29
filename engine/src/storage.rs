//! Storage inspection and cleanup for the data folder: artwork cache,
//! database snapshots and the database files themselves. Only derived data
//! (the artwork cache and old daily snapshots the user chooses to delete) is
//! ever removed here; the active database is never touched.
use crate::ctx::Ctx;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn data_dir(ctx: &Ctx) -> PathBuf {
    ctx.db_path.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn art_dir(ctx: &Ctx) -> PathBuf {
    ctx.cache_dir.join("art")
}

fn snapshots_dir(ctx: &Ctx) -> PathBuf {
    data_dir(ctx).join("snapshots")
}

fn covers_dir(ctx: &Ctx) -> PathBuf {
    data_dir(ctx).join("playlist-covers")
}

/// `library.db` -> `library.db-wal`, `library.db-shm`, ...
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| if m.is_file() { m.len() } else { 0 }).unwrap_or(0)
}

fn dir_usage(dir: &Path) -> (u64, u64) {
    fn walk(dir: &Path, bytes: &mut u64, files: &mut u64) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                walk(&e.path(), bytes, files);
            } else if ft.is_file() {
                if let Ok(m) = e.metadata() {
                    *bytes += m.len();
                    *files += 1;
                }
            }
        }
    }
    let mut bytes = 0;
    let mut files = 0;
    walk(dir, &mut bytes, &mut files);
    (bytes, files)
}

/// Artwork cache breakdown. New full covers are `.full.jpg`; the old
/// full-resolution `.full` files from earlier versions are reported separately
/// and removed automatically at startup (and by cleanup_legacy).
fn artwork_info(ctx: &Ctx) -> Value {
    let dir = art_dir(ctx);
    let mut full = (0u64, 0u64); // bytes, files
    let mut legacy = (0u64, 0u64);
    let mut thumb = (0u64, 0u64);
    let mut bg = (0u64, 0u64);
    let mut meta = (0u64, 0u64);
    let mut marker = (0u64, 0u64);
    let mut other = (0u64, 0u64);
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            let len = m.len();
            let slot = if name.ends_with(".full.jpg") {
                &mut full
            } else if name.ends_with(".full") {
                &mut legacy
            } else if name.ends_with(".t.jpg") {
                &mut thumb
            } else if name.ends_with(".bg.png") {
                &mut bg
            } else if name.ends_with(".json") {
                &mut meta
            } else if name.ends_with(".none") || name.ends_with(".none2") {
                &mut marker
            } else {
                &mut other
            };
            slot.0 += len;
            slot.1 += 1;
        }
    }
    json!({
        "bytes": full.0 + legacy.0 + thumb.0 + bg.0 + meta.0 + marker.0 + other.0,
        "files": full.1 + legacy.1 + thumb.1 + bg.1 + meta.1 + marker.1 + other.1,
        "full_bytes": full.0, "full_files": full.1,
        "legacy_full_bytes": legacy.0, "legacy_full_files": legacy.1,
        "thumb_bytes": thumb.0, "thumb_files": thumb.1,
        "bg_bytes": bg.0, "bg_files": bg.1,
        "meta_bytes": meta.0, "meta_files": meta.1,
        "marker_bytes": marker.0, "marker_files": marker.1,
        "other_bytes": other.0, "other_files": other.1,
    })
}

fn snapshot_items(ctx: &Ctx) -> Vec<Value> {
    let dir = snapshots_dir(ctx);
    let mut items: Vec<(String, u64, u64)> = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".db") {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            items.push((name, m.len(), modified));
        }
    }
    // newest first
    items.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
    items
        .into_iter()
        .map(|(name, bytes, modified)| {
            json!({
                "name": name,
                "bytes": bytes,
                "modified": modified,
                "daily": name.starts_with("library-"),
            })
        })
        .collect()
}

/// Sizes of everything Mothtune's engine owns in the data folder.
pub fn info(ctx: &Ctx) -> Value {
    let art = artwork_info(ctx);
    let db_bytes = file_len(&ctx.db_path);
    let wal_bytes = file_len(&sibling(&ctx.db_path, "-wal"));
    let shm_bytes = file_len(&sibling(&ctx.db_path, "-shm"));
    let db_total = db_bytes + wal_bytes + shm_bytes;
    let (covers_bytes, covers_files) = dir_usage(&covers_dir(ctx));
    let items = snapshot_items(ctx);
    let snap_bytes: u64 = items.iter().filter_map(|i| i["bytes"].as_u64()).sum();
    let snap_files = items.len() as u64;
    let total = art["bytes"].as_u64().unwrap_or(0) + db_total + covers_bytes + snap_bytes;
    json!({
        "data_dir": data_dir(ctx).to_string_lossy(),
        "cache_dir": ctx.cache_dir.to_string_lossy(),
        "art_dir": art_dir(ctx).to_string_lossy(),
        "snapshots_dir": snapshots_dir(ctx).to_string_lossy(),
        "total_bytes": total,
        "artwork": art,
        "database": {
            "bytes": db_bytes,
            "wal_bytes": wal_bytes,
            "shm_bytes": shm_bytes,
            "total_bytes": db_total,
        },
        "playlist_covers": { "bytes": covers_bytes, "files": covers_files },
        "snapshots": { "bytes": snap_bytes, "files": snap_files, "items": items },
    })
}

/// Removes every file in the artwork cache (covers are rebuilt on demand).
pub fn clear_art(ctx: &Ctx) -> Value {
    let dir = art_dir(ctx);
    let mut freed = 0u64;
    let mut removed = 0u64;
    let mut failed = 0u64;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(e.path()).is_ok() {
                freed += len;
                removed += 1;
            } else {
                failed += 1;
            }
        }
    }
    json!({ "freed": freed, "removed": removed, "failed": failed })
}

/// Deletes the old full-resolution `.full` cache files written by earlier
/// versions (the original embedded picture bytes, sometimes many megabytes).
/// Current full covers are resized JPEGs stored as `.full.jpg`.
pub fn cleanup_legacy(ctx: &Ctx) -> (u64, u64) {
    let dir = art_dir(ctx);
    let mut freed = 0u64;
    let mut removed = 0u64;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if name.ends_with(".full") && !name.ends_with(".full.jpg") {
                let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                if std::fs::remove_file(e.path()).is_ok() {
                    freed += len;
                    removed += 1;
                }
            }
        }
    }
    (freed, removed)
}

/// Deletes one snapshot file by name (plain file name in the snapshots folder).
pub fn delete_snapshot(ctx: &Ctx, name: &str) -> anyhow::Result<Value> {
    let valid = !name.is_empty()
        && name.ends_with(".db")
        && !name.contains('/')
        && !name.contains('\\')
        && Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name);
    if !valid {
        anyhow::bail!("invalid snapshot name");
    }
    let path = snapshots_dir(ctx).join(name);
    let md = std::fs::metadata(&path).map_err(|_| anyhow::anyhow!("snapshot not found"))?;
    if !md.is_file() {
        anyhow::bail!("snapshot not found");
    }
    std::fs::remove_file(&path)?;
    Ok(json!({ "freed": md.len() }))
}

/// Deletes older automatic daily snapshots, keeping the newest `keep` of them.
/// Named safety copies (before-reset-...) are never touched.
pub fn prune_snapshots(ctx: &Ctx, keep: usize) -> Value {
    let dir = snapshots_dir(ctx);
    let keep = keep.max(1);
    let mut daily: Vec<(String, PathBuf, u64)> = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("library-") || !name.ends_with(".db") {
                continue;
            }
            if let Ok(m) = e.metadata() {
                daily.push((name, e.path(), m.len()));
            }
        }
    }
    // names contain the date, so alphabetical order is chronological
    daily.sort_by(|a, b| a.0.cmp(&b.0));
    let excess = daily.len().saturating_sub(keep);
    let mut removed = 0u64;
    let mut freed = 0u64;
    for (_, path, len) in daily.into_iter().take(excess) {
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
            freed += len;
        }
    }
    json!({ "removed": removed, "freed": freed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_ctx(name: &str) -> (Ctx, PathBuf) {
        let root = std::env::temp_dir().join(format!("mothtune-storage-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cache").join("art")).unwrap();
        std::fs::create_dir_all(root.join("snapshots")).unwrap();
        let ctx = Ctx {
            db: parking_lot::Mutex::new(rusqlite::Connection::open_in_memory().unwrap()),
            db_path: root.join("library.db"),
            cache_dir: root.join("cache"),
            cfg: parking_lot::RwLock::new(crate::config::EngineConfig::default()),
            emit: std::sync::Arc::new(|_, _| {}),
        };
        (ctx, root)
    }

    #[test]
    fn clear_legacy_and_delete_snapshots_stay_inside_data_dir() {
        let (ctx, root) = tmp_ctx("cleanup");
        let art = root.join("cache").join("art");
        std::fs::write(art.join("1-2-3.full"), vec![1u8; 100]).unwrap();
        std::fs::write(art.join("1-2-3.full.jpg"), vec![2u8; 10]).unwrap();
        std::fs::write(art.join("1-2-3.t.jpg"), vec![3u8; 20]).unwrap();
        std::fs::write(root.join("snapshots").join("library-2026-01-01.db"), b"old").unwrap();
        std::fs::write(root.join("snapshots").join("library-2026-01-02.db"), b"new").unwrap();
        std::fs::write(root.join("snapshots").join("before-reset-2026-01-02_10-00-00.db"), b"named").unwrap();
        assert!(delete_snapshot(&ctx, "../library.db").is_err());
        assert!(delete_snapshot(&ctx, "missing.db").is_err());

        let info = info(&ctx);
        assert_eq!(info["artwork"]["bytes"], 130);
        assert_eq!(info["artwork"]["legacy_full_bytes"], 100);
        assert_eq!(info["snapshots"]["files"], 3);

        let (freed, removed) = cleanup_legacy(&ctx);
        assert_eq!((freed, removed), (100, 1));
        assert!(art.join("1-2-3.full").exists() == false);
        assert!(art.join("1-2-3.full.jpg").exists());

        let left = delete_snapshot(&ctx, "library-2026-01-01.db").unwrap();
        assert_eq!(left["freed"], 3);
        std::fs::write(root.join("snapshots").join("library-2026-01-03.db"), b"newer").unwrap();
        let pruned = prune_snapshots(&ctx, 1);
        assert_eq!(pruned["removed"], 1); // keeps the newest daily copy (01-03), removes 01-02
        assert_eq!(pruned["freed"], 3);
        assert!(root.join("snapshots").join("library-2026-01-03.db").exists());
        assert!(!root.join("snapshots").join("library-2026-01-02.db").exists());
        assert!(root.join("snapshots").join("before-reset-2026-01-02_10-00-00.db").exists());

        let cleared = clear_art(&ctx);
        assert_eq!(cleared["removed"], 2);
        assert_eq!(cleared["freed"], 30);
        let _ = std::fs::remove_dir_all(&root);
    }
}
