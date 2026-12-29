//! Artwork cache: thumbnails, full covers and the pre-blurred full-window
//! background (with brightness/colour analysis so the UI can adapt its
//! overlay for readable text over any cover).
use crate::ctx::Ctx;
use crate::ffi;
use image::GenericImageView;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const FOLDER_IMAGES: &[&str] = &["cover", "folder", "front", "album", "albumart", "albumartsmall"];
/// Longest side of the cached full cover. The original embedded picture can be
/// many megabytes; the sidebar shows it at a few hundred pixels, so a resized
/// JPEG is visually identical and keeps the cache small.
const FULL_MAX: u32 = 1024;

fn front_index(meta: &[ffi::PictureMeta]) -> Option<usize> {
    meta.iter().position(|p| p.kind == "Front Cover").or(if meta.is_empty() { None } else { Some(0) })
}

enum Cover {
    Bytes(Vec<u8>),
    /// The file is readable and simply has no cover (safe to cache).
    NoArt,
    /// The file could not be read right now (locked, racing access, ...):
    /// do not cache the miss, a later request should try again.
    Failed,
}

/// Raw bytes of the best cover for a file (embedded first, then folder image).
pub fn cover_bytes(path: &Path, folder_fallback: bool) -> Cover {
    let td = ffi::read_tags(path);
    if !td.ok {
        return Cover::Failed;
    }
    if let Some(i) = front_index(&td.pictures) {
        return match ffi::read_picture(path, i) {
            Some((d, _)) if !d.is_empty() => Cover::Bytes(d),
            _ => Cover::Failed,
        };
    }
    if folder_fallback {
        let Some(dir) = path.parent() else { return Cover::NoArt };
        let mut found: Option<PathBuf> = None;
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                if FOLDER_IMAGES.contains(&stem.as_str()) && ["jpg", "jpeg", "png", "webp"].contains(&ext.as_str()) {
                    found = Some(p);
                    break;
                }
            }
        }
        if let Some(p) = found {
            return match std::fs::read(&p) {
                Ok(b) if !b.is_empty() => Cover::Bytes(b),
                _ => Cover::Failed,
            };
        }
    }
    Cover::NoArt
}

fn file_key(c: &rusqlite::Connection, file_id: i64) -> Option<(String, String)> {
    c.query_row("SELECT path, mtime, size FROM files WHERE id=?1", [file_id], |r| {
        Ok((r.get::<_, String>(0)?, format!("{}-{}-{}", file_id, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
    })
    .ok()
}

fn read_cached(target: &Path, meta_path: &Path) -> Option<(PathBuf, Value)> {
    let ok = std::fs::metadata(target).map(|m| m.is_file() && m.len() > 0).unwrap_or(false);
    if !ok {
        return None;
    }
    let meta = std::fs::read_to_string(meta_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    Some((target.to_path_buf(), meta))
}

/// Per-track lock for cache generation. The UI requests the thumbnail, the
/// full cover and the backdrop of a track at the same time; TagLib cannot open
/// the same file from several threads concurrently on Windows ("Could not open
/// file"), which used to write a stale `.none` marker for one of the racing
/// requests and hide the cover for good.
fn key_lock(key: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut m = LOCKS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 4096 {
        m.retain(|_, v| Arc::strong_count(v) > 1);
    }
    m.entry(key.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

/// Returns a cached image path for kind = thumb | full | bg. None if no artwork.
pub fn get(ctx: &Ctx, c: &rusqlite::Connection, file_id: i64, kind: &str) -> Option<(PathBuf, Value)> {
    let (path, key) = file_key(c, file_id)?;
    let dir = ctx.cache_dir.join("art");
    // Versioned marker: markers written by older builds can be stale (a
    // concurrent request failed while another generated the cover), so they
    // are ignored and removed instead of trusted.
    let none_marker = dir.join(format!("{key}.none2"));
    let legacy_none = dir.join(format!("{key}.none"));
    let target = match kind {
        "thumb" => dir.join(format!("{key}.t.jpg")),
        "bg" => dir.join(format!("{key}.bg.png")),
        _ => dir.join(format!("{key}.full.jpg")),
    };
    let meta_path = dir.join(format!("{key}.json"));

    // A cached image always wins over a "no artwork" marker.
    if let Some(hit) = read_cached(&target, &meta_path) {
        let _ = std::fs::remove_file(&none_marker);
        let _ = std::fs::remove_file(&legacy_none);
        return Some(hit);
    }
    if none_marker.exists() {
        return None;
    }

    let lock = key_lock(&key);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    // another request may have finished while this one waited for the lock
    if let Some(hit) = read_cached(&target, &meta_path) {
        let _ = std::fs::remove_file(&none_marker);
        let _ = std::fs::remove_file(&legacy_none);
        return Some(hit);
    }
    if none_marker.exists() {
        return None;
    }

    let fallback = ctx.cfg.read().folder_art_fallback;
    let bytes = match cover_bytes(Path::new(&path), fallback) {
        Cover::Bytes(b) => b,
        Cover::NoArt => {
            let _ = std::fs::write(&none_marker, b"");
            let _ = std::fs::remove_file(&legacy_none);
            return None;
        }
        Cover::Failed => return None,
    };
    let img = match image::load_from_memory(&bytes) {
        Ok(i) => i,
        Err(_) => {
            let _ = std::fs::write(&none_marker, b"");
            let _ = std::fs::remove_file(&legacy_none);
            return None;
        }
    };
    // analysis: average luminance + a vivid accent colour
    let small = img.resize_exact(32, 32, image::imageops::FilterType::Triangle).to_rgb8();
    let (mut lum, mut best, mut best_score) = (0.0f64, [180u8, 180, 200], -1.0f64);
    let (mut ar, mut ag, mut ab) = (0f64, 0f64, 0f64);
    for p in small.pixels() {
        let [r, g, b] = p.0;
        let (rf, gf, bf) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
        let l = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
        lum += l;
        ar += rf;
        ag += gf;
        ab += bf;
        let mx = rf.max(gf).max(bf);
        let mn = rf.min(gf).min(bf);
        let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        let score = sat * (1.0 - (l - 0.55).abs());
        if score > best_score {
            best_score = score;
            best = [r, g, b];
        }
    }
    let n = (32 * 32) as f64;
    let meta = json!({
        "luminance": lum / n,
        "average": [(ar / n * 255.0) as u8, (ag / n * 255.0) as u8, (ab / n * 255.0) as u8],
        "accent": best,
        "width": img.width(),
        "height": img.height(),
    });
    let _ = std::fs::write(&meta_path, meta.to_string());
    // write all variants at once (the cover is decoded only once)
    let thumb = img.thumbnail(320, 320).to_rgb8();
    let thumb_path = dir.join(format!("{key}.t.jpg"));
    let thumb_ok = thumb.save_with_format(&thumb_path, image::ImageFormat::Jpeg).is_ok();
    let (w, h) = img.dimensions();
    let bw = 96u32;
    let bh = ((h as f64 / w.max(1) as f64) * bw as f64).round().max(1.0) as u32;
    let bg = img.resize_exact(bw, bh, image::imageops::FilterType::Triangle);
    let bg = image::imageops::blur(&bg.to_rgba8(), 3.0);
    let bg_path = dir.join(format!("{key}.bg.png"));
    let bg_ok = bg.save_with_format(&bg_path, image::ImageFormat::Png).is_ok();
    // Full cover: resize to at most FULL_MAX px and re-encode as JPEG so PNG /
    // BMP / oversized embedded pictures do not bloat the cache.
    let full_path = dir.join(format!("{key}.full.jpg"));
    let full_img = if img.width() > FULL_MAX || img.height() > FULL_MAX {
        img.resize(FULL_MAX, FULL_MAX, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let full_ok = full_img.to_rgb8().save_with_format(&full_path, image::ImageFormat::Jpeg).is_ok();
    if !thumb_ok || !bg_ok || !full_ok {
        return None;
    }
    let _ = std::fs::remove_file(&none_marker);
    let _ = std::fs::remove_file(&legacy_none);
    Some((target, meta))
}
