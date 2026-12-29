//! Standard and smart playlists, M3U/M3U8 import and export, and playlist
//! sync (playlists travel inside the play-count export file).
//!
//! Static playlist entries reference tracks by identity: `u:<uuid>` when the
//! track has a UUID tag, `f:<file id>` for a local file without one. Moves,
//! renames and format conversions therefore keep playlist membership. Entries
//! whose track is not in this library are kept too (`u:<uuid>`, or
//! `p:<relative path>` without a UUID): they are hidden until a matching file
//! appears. Each playlist also has its own stable `uuid` used to match it
//! across installations during export/import.
use crate::db::{new_uuid, now, now_ms};
use crate::stats::{Resolved, Resolver};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// SQL join picking one representative file for a playlist entry: an available
/// file first, then the lowest row id. Shares the identity model of ratings
/// and play counts, so duplicate UUIDs do not duplicate playlist entries and a
/// converted copy of a track is picked up as soon as the old file disappears.
const ITEM_FILE_JOIN: &str = "JOIN files f ON f.id=(SELECT x.id FROM files x WHERE x.identity=i.identity ORDER BY (x.status<>0), x.id LIMIT 1)";

pub fn list(c: &Connection) -> anyhow::Result<Value> {
    let mut st = c.prepare(&format!(
        "SELECT p.id, p.name, p.kind, p.rule_json,
                (SELECT COUNT(*) FROM playlist_items i {ITEM_FILE_JOIN} WHERE i.playlist_id=p.id),
                (SELECT COALESCE(SUM(f.duration),0) FROM playlist_items i {ITEM_FILE_JOIN} WHERE i.playlist_id=p.id),
                p.cover, p.description, p.created_at, p.position, p.uuid, p.updated_at,
                (SELECT COUNT(*) FROM playlist_items i WHERE i.playlist_id=p.id AND NOT EXISTS(SELECT 1 FROM files x WHERE x.identity=i.identity))
         FROM playlists p WHERE COALESCE(p.deleted_at,0)=0 ORDER BY p.position, p.name COLLATE NOCASE"
    ))?;
    let v: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
                       "rule": r.get::<_, Option<String>>(3)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                       "count": r.get::<_, i64>(4)?, "duration": r.get::<_, f64>(5)?,
                       "cover": r.get::<_, Option<String>>(6)?, "description": r.get::<_, Option<String>>(7)?,
                       "created_at": r.get::<_, i64>(8)?, "position": r.get::<_, i64>(9)?,
                       "uuid": r.get::<_, Option<String>>(10)?, "updated_at": r.get::<_, i64>(11)?,
                       "unresolved": r.get::<_, i64>(12)?}))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Value::Array(v))
}

pub fn create(c: &Connection, name: &str, kind: &str, rule: Option<&Value>) -> anyhow::Result<i64> {
    let pos: i64 = c.query_row("SELECT COALESCE(MAX(position),0)+1 FROM playlists", [], |r| r.get(0))?;
    let ms = now_ms();
    c.execute(
        "INSERT INTO playlists(name, kind, rule_json, position, created_at, uuid, updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![name, kind, rule.map(|r| r.to_string()), pos, now(), new_uuid(), ms],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn update(c: &Connection, id: i64, name: Option<&str>, rule: Option<&Value>, description: Option<&str>) -> anyhow::Result<()> {
    let mut changed = false;
    if let Some(n) = name {
        c.execute("UPDATE playlists SET name=?1 WHERE id=?2", params![n, id])?;
        changed = true;
    }
    if let Some(r) = rule {
        c.execute("UPDATE playlists SET rule_json=?1 WHERE id=?2", params![r.to_string(), id])?;
        changed = true;
    }
    if let Some(d) = description {
        let d = d.trim();
        c.execute("UPDATE playlists SET description=?1 WHERE id=?2", params![(!d.is_empty()).then_some(d), id])?;
        changed = true;
    }
    if changed {
        touch(c, id)?;
    }
    Ok(())
}

/// Records that a playlist's content changed (milliseconds, for sync). Always
/// moves forward, even after importing from a device whose clock runs ahead.
pub fn touch(c: &Connection, id: i64) -> anyhow::Result<()> {
    c.execute("UPDATE playlists SET updated_at=MAX(?1, updated_at+1) WHERE id=?2", params![now_ms(), id])?;
    Ok(())
}

/// Deletes a playlist for the user. A tombstone row (same uuid, timestamp)
/// stays behind so the deletion travels in exports and an older export from
/// another installation cannot resurrect it.
pub fn delete(c: &Connection, covers: &Path, id: i64) -> anyhow::Result<()> {
    remove_cover_file(c, covers, id);
    c.execute("DELETE FROM playlist_items WHERE playlist_id=?1", [id])?;
    touch(c, id)?;
    c.execute("UPDATE playlists SET deleted_at=updated_at, cover=NULL WHERE id=?1", [id])?;
    Ok(())
}

/// Stores the playlist order shown in the Playlists panel.
pub fn reorder(c: &Connection, ids: &[i64]) -> anyhow::Result<()> {
    let tx = c.unchecked_transaction()?;
    for (i, id) in ids.iter().enumerate() {
        tx.execute("UPDATE playlists SET position=?1 WHERE id=?2", params![i as i64 + 1, id])?;
    }
    tx.commit()?;
    Ok(())
}

/// Copies a playlist (items or rules, description and cover) under a new uuid.
pub fn duplicate(c: &Connection, covers: &Path, id: i64) -> anyhow::Result<i64> {
    let (name, kind, rule, desc, cover): (String, String, Option<String>, Option<String>, Option<String>) = c.query_row(
        "SELECT name, kind, rule_json, description, cover FROM playlists WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let rule_v: Option<Value> = rule.and_then(|r| serde_json::from_str(&r).ok());
    let nid = create(c, &format!("{name} (copy)"), &kind, rule_v.as_ref())?;
    if let Some(d) = desc {
        c.execute("UPDATE playlists SET description=?1 WHERE id=?2", params![d, nid])?;
    }
    if kind == "static" {
        renumber(c, nid, &entries(c, id)?)?;
    }
    if let Some(f) = cover {
        if let Ok(bytes) = std::fs::read(covers.join(&f)) {
            let _ = set_cover(c, covers, nid, Some(bytes));
        }
    }
    Ok(nid)
}

fn remove_cover_file(c: &Connection, covers: &Path, id: i64) {
    let old: Option<String> = c.query_row("SELECT cover FROM playlists WHERE id=?1", [id], |r| r.get(0)).ok().flatten();
    if let Some(f) = old {
        let _ = std::fs::remove_file(covers.join(f));
    }
}

/// Sets (Some) or removes (None) a playlist's own cover image. The image is
/// stored as a JPEG of at most 1200 px in the data folder.
pub fn set_cover(c: &Connection, covers: &Path, id: i64, bytes: Option<Vec<u8>>) -> anyhow::Result<()> {
    let file = match bytes {
        Some(b) => {
            let (data, _) = crate::metadata::prepare_image(b, Some(1200), Some("jpeg"))?;
            std::fs::create_dir_all(covers)?;
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let name = format!("pl-{id}-{stamp}.jpg");
            std::fs::write(covers.join(&name), data)?;
            Some(name)
        }
        None => None,
    };
    remove_cover_file(c, covers, id);
    c.execute("UPDATE playlists SET cover=?1 WHERE id=?2", params![file, id])?;
    touch(c, id)
}

pub fn cover_path(c: &Connection, covers: &Path, id: i64) -> Option<PathBuf> {
    let f: Option<String> = c.query_row("SELECT cover FROM playlists WHERE id=?1", [id], |r| r.get(0)).ok().flatten();
    f.map(|f| covers.join(f)).filter(|p| p.exists())
}

/// Track count, total length and a few tracks from different albums (for a
/// cover mosaic) of any playlist, smart ones included.
pub fn summary(c: &Connection, id: i64) -> anyhow::Result<Value> {
    let req = crate::query::Request { scope: crate::query::Scope { kind: "playlist".into(), id, ..Default::default() }, ..Default::default() };
    let ids = crate::query::run(c, &req)?;
    let mut duration = 0.0;
    let mut sample: Vec<i64> = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut st = c.prepare("SELECT COALESCE(duration,0), COALESCE(album,'') || '|' || folder FROM files WHERE id=?1")?;
    for fid in &ids {
        if let Ok((d, key)) = st.query_row([fid], |r| Ok((r.get::<_, f64>(0)?, r.get::<_, String>(1)?))) {
            duration += d;
            if sample.len() < 4 && seen.insert(key) {
                sample.push(*fid);
            }
        }
    }
    Ok(json!({"id": id, "count": ids.len(), "duration": duration, "sample": sample}))
}

/// One stored playlist entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub identity: String,
    /// JSON with path/artist/title, for entries whose track is not in this library.
    pub hint: Option<String>,
}

/// Identity of an entry known only by its path inside the music folder.
fn path_identity(rel: &str) -> String {
    format!("p:{}", rel.to_lowercase())
}

/// Rewrites the entries of a playlist without opening a transaction.
fn renumber_raw(c: &Connection, id: i64, items: &[Entry]) -> anyhow::Result<()> {
    c.execute("DELETE FROM playlist_items WHERE playlist_id=?1", [id])?;
    let mut st = c.prepare("INSERT INTO playlist_items(playlist_id, pos, identity, hint) VALUES(?1,?2,?3,?4)")?;
    for (i, e) in items.iter().enumerate() {
        st.execute(params![id, i as i64, e.identity, e.hint])?;
    }
    Ok(())
}

fn renumber(c: &Connection, id: i64, items: &[Entry]) -> anyhow::Result<()> {
    let tx = c.unchecked_transaction()?;
    renumber_raw(&tx, id, items)?;
    tx.commit()?;
    Ok(())
}

/// Stored entries of a playlist in order.
pub fn entries(c: &Connection, id: i64) -> anyhow::Result<Vec<Entry>> {
    let mut st = c.prepare_cached("SELECT identity, hint FROM playlist_items WHERE playlist_id=?1 ORDER BY pos, id")?;
    let v = st.query_map([id], |r| Ok(Entry { identity: r.get(0)?, hint: r.get(1)? }))?.collect::<Result<_, _>>()?;
    Ok(v)
}

/// Resolves file row ids from the UI/API to playlist entries.
pub fn entries_for_files(c: &Connection, files: &[i64]) -> Vec<Entry> {
    files
        .iter()
        .filter_map(|fid| c.query_row("SELECT identity FROM files WHERE id=?1", [fid], |r| r.get::<_, String>(0)).ok())
        .filter(|s| !s.is_empty())
        .map(|identity| Entry { identity, hint: None })
        .collect()
}

/// Stored index of every entry the UI shows. Entries whose track is not in the
/// library are hidden, so a position on screen is an index into this list.
fn visible(c: &Connection, id: i64) -> anyhow::Result<Vec<usize>> {
    let mut st = c.prepare("SELECT EXISTS(SELECT 1 FROM files x WHERE x.identity=i.identity) FROM playlist_items i WHERE i.playlist_id=?1 ORDER BY i.pos, i.id")?;
    let v: Vec<bool> = st.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(v.into_iter().enumerate().filter(|(_, x)| *x).map(|(i, _)| i).collect())
}

/// Insert entries at a position on screen (None = end). Duplicates are allowed.
pub fn add(c: &Connection, id: i64, new: &[Entry], at: Option<usize>) -> anyhow::Result<()> {
    let mut cur = entries(c, id)?;
    let at = at.and_then(|a| visible(c, id).ok()?.get(a).copied()).unwrap_or(cur.len());
    cur.splice(at..at, new.iter().cloned());
    renumber(c, id, &cur)?;
    touch(c, id)
}

/// Remove by positions on screen.
pub fn remove(c: &Connection, id: i64, positions: &[usize]) -> anyhow::Result<()> {
    let vis = visible(c, id)?;
    let gone: HashSet<usize> = positions.iter().filter_map(|p| vis.get(*p).copied()).collect();
    let next: Vec<Entry> = entries(c, id)?.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, e)| e).collect();
    renumber(c, id, &next)?;
    touch(c, id)
}

/// Move the entries at `positions` so they start at `to` (index on screen, before removal).
pub fn move_items(c: &Connection, id: i64, positions: &[usize], to: usize) -> anyhow::Result<()> {
    let vis = visible(c, id)?;
    let cur = entries(c, id)?;
    let sel: HashSet<usize> = positions.iter().filter_map(|p| vis.get(*p).copied()).collect();
    let to = vis.get(to).copied().unwrap_or(cur.len());
    let at = to - sel.iter().filter(|p| **p < to).count();
    let (moving, mut rest): (Vec<_>, Vec<_>) = cur.into_iter().enumerate().partition(|(i, _)| sel.contains(i));
    rest.splice(at..at, moving);
    let next: Vec<Entry> = rest.into_iter().map(|(_, e)| e).collect();
    renumber(c, id, &next)?;
    touch(c, id)
}

/// Entries of a playlist whose track is not in this library.
pub fn unresolved(c: &Connection, id: i64) -> anyhow::Result<Value> {
    let vis: HashSet<usize> = visible(c, id)?.into_iter().collect();
    let list = entries(c, id)?.into_iter().enumerate().filter(|(i, _)| !vis.contains(i)).map(|(_, e)| {
        let mut h: Value = e.hint.as_deref().and_then(|h| serde_json::from_str(h).ok()).filter(Value::is_object).unwrap_or(json!({}));
        h["uuid"] = json!(e.identity.strip_prefix("u:"));
        h
    });
    Ok(Value::Array(list.collect()))
}

/// Drops the entries listed by `unresolved` (explicit user action).
pub fn remove_unresolved(c: &Connection, id: i64) -> anyhow::Result<()> {
    let cur = entries(c, id)?;
    let next: Vec<Entry> = visible(c, id)?.into_iter().map(|i| cur[i].clone()).collect();
    renumber(c, id, &next)?;
    touch(c, id)
}

/// Call before deleting rows from `files`: entries that lose their last file
/// remember what they were, so they come back when the track does. A file
/// without UUID is remembered by its path, because row ids get reused.
pub fn detach_files(c: &Connection, file_ids: &[i64]) -> anyhow::Result<()> {
    for id in file_ids {
        let Some(ident) = c.query_row("SELECT identity FROM files WHERE id=?1", [id], |r| r.get::<_, String>(0)).optional()? else { continue };
        let hint = file_hint(c, &ident)?.unwrap_or(json!({}));
        if ident.starts_with("u:") {
            c.execute("UPDATE playlist_items SET hint=?1 WHERE identity=?2", params![hint.to_string(), ident])?;
        } else if let Some(p) = hint.get("path").and_then(|p| p.as_str()) {
            c.execute("UPDATE playlist_items SET identity=?1, hint=?2 WHERE identity=?3", params![path_identity(p), hint.to_string(), ident])?;
        } else {
            c.execute("DELETE FROM playlist_items WHERE identity=?1", [&ident])?;
        }
    }
    Ok(())
}

/// Links entries known only by path to files that have appeared since.
pub fn resolve_pending(c: &Connection) -> anyhow::Result<usize> {
    let pending: Vec<(i64, String)> = {
        let mut st = c.prepare("SELECT id, identity FROM playlist_items WHERE identity LIKE 'p:%'")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        v
    };
    if pending.is_empty() {
        return Ok(0);
    }
    let res = Resolver::new(c)?;
    let mut n = 0;
    for (id, ident) in pending {
        if let Resolved::Matched(new) = res.resolve_keys(None, ident.strip_prefix("p:"), None) {
            n += c.execute("UPDATE playlist_items SET identity=?1, hint=NULL WHERE id=?2", params![new, id])?;
        }
    }
    Ok(n)
}

/// Rewrites entry identities (old -> new) in one pass, for files whose
/// identity changed although they are still the same track.
pub fn follow(c: &Connection, map: &HashMap<String, String>) -> anyhow::Result<()> {
    let rows: Vec<(i64, String)> = {
        let mut st = c.prepare("SELECT id, identity FROM playlist_items")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        v
    };
    for (id, ident) in rows {
        if let Some(new) = map.get(&ident).filter(|n| **n != ident) {
            c.execute("UPDATE playlist_items SET identity=?1 WHERE id=?2", params![new, id])?;
        }
    }
    Ok(())
}

pub fn import_m3u(c: &Connection, file: &str) -> anyhow::Result<Value> {
    let bytes = std::fs::read(file)?;
    let text = match String::from_utf8(bytes.clone()) {
        Ok(s) => s,
        Err(_) => bytes.iter().map(|b| *b as char).collect(), // latin-1 fallback for legacy .m3u
    };
    let base = Path::new(file).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let mut found = vec![];
    let mut missing = vec![];
    for line in text.trim_start_matches('\u{feff}').lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let raw = l.to_string();
        // Entries are plain paths or file:// URLs (percent-encoded, with a
        // drive letter, a localhost host or a UNC server name).
        let l = if l.to_ascii_lowercase().starts_with("file:") { file_url_to_path(l).unwrap_or_else(|| raw.clone()) } else { raw.clone() };
        let norm = l.replace(['\\', '/'], std::path::MAIN_SEPARATOR_STR);
        let p = PathBuf::from(&norm);
        let abs = if p.is_absolute() { p } else { base.join(p) };
        let abs = crate::paths::canonicalize(&abs);
        let abs_s = abs.to_string_lossy().to_string();
        // Windows file systems are case-insensitive, so playlists written with
        // different capitalisation must still find their tracks.
        let path_sql = if cfg!(windows) {
            "SELECT id FROM files WHERE path=?1 COLLATE NOCASE"
        } else {
            "SELECT id FROM files WHERE path=?1"
        };
        let id: Option<i64> = c.query_row(path_sql, [&abs_s], |r| r.get(0)).ok();
        let id = id.or_else(|| {
            // fall back to matching "parent folder + file name" anywhere in the library
            let name = abs.file_name()?.to_string_lossy().to_string();
            let parent = abs.parent()?.file_name()?.to_string_lossy().to_string();
            let sql = if cfg!(windows) {
                "SELECT id FROM files WHERE filename=?1 COLLATE NOCASE AND folder LIKE ?2 COLLATE NOCASE LIMIT 1"
            } else {
                "SELECT id FROM files WHERE filename=?1 AND folder LIKE ?2 LIMIT 1"
            };
            c.query_row(sql, params![name, format!("%{}{}", std::path::MAIN_SEPARATOR, parent)], |r| r.get(0)).ok()
        });
        match id {
            Some(i) => found.push(i),
            None => missing.push(raw),
        }
    }
    let name = Path::new(file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or("Imported".into());
    let pid = create(c, &name, "static", None)?;
    add(c, pid, &entries_for_files(c, &found), None)?;
    Ok(json!({"id": pid, "added": found.len(), "missing": missing}))
}

/// Converts a `file://` URL from an M3U to a local path. Handles percent
/// encoding, `file:///C:/...`, `file://localhost/...` and `file://server/share`.
fn file_url_to_path(url: &str) -> Option<String> {
    let rest = url.get(5..)?; // after "file:"
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut p = percent_decode(rest);
    // file://localhost/C:/... -> /C:/...
    if let Some(r) = p.strip_prefix("localhost") {
        if r.is_empty() || r.starts_with('/') {
            p = r.to_string();
        }
    }
    #[cfg(windows)]
    {
        let p = p.trim_start_matches('/');
        let b = p.as_bytes();
        // file:///C:/Music -> C:/Music (also the legacy C|/ form)
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && (b[1] == b':' || b[1] == b'|') {
            return Some(if b[1] == b'|' { format!("{}:{}", &p[..1], &p[2..]) } else { p.to_string() });
        }
        // file://server/share/x -> \\server\share\x
        if !rest.starts_with('/') && !p.is_empty() {
            return Some(format!(r"\\{}", p.replace('/', "\\")));
        }
    }
    Some(p)
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn export_m3u(c: &Connection, file_ids: &[i64], out: &str, relative: bool) -> anyhow::Result<usize> {
    let out_path = PathBuf::from(out);
    let base = out_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let mut s = String::from("#EXTM3U\n");
    let mut n = 0;
    for id in file_ids {
        let row: Option<(String, Option<f64>, Option<String>, Option<String>)> = c
            .query_row("SELECT path, duration, artist, title FROM files WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .ok();
        let Some((path, dur, artist, title)) = row else { continue };
        let disp = match (artist, title) {
            (Some(a), Some(t)) => format!("{a} - {t}"),
            (None, Some(t)) => t,
            _ => Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        };
        s.push_str(&format!("#EXTINF:{},{}\n", dur.map(|d| d.round() as i64).unwrap_or(-1), disp));
        let p = if relative {
            relative_path(&base, Path::new(&path))
        } else {
            portable(&path)
        };
        s.push_str(&p);
        s.push('\n');
        n += 1;
    }
    std::fs::write(&out_path, s)?;
    Ok(n)
}

/// '/' separators keep a playlist usable on both systems. On Linux a backslash
/// is an ordinary file name character and must stay.
fn portable(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

fn relative_path(base: &Path, target: &Path) -> String {
    let b: Vec<_> = base.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let t: Vec<_> = target.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let same = |x: &String, y: &String| if cfg!(windows) { x.eq_ignore_ascii_case(y) } else { x == y };
    let common = b.iter().zip(t.iter()).take_while(|(x, y)| same(x, y)).count();
    if common == 0 {
        return portable(&target.to_string_lossy()); // different drive: keep absolute
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..b.len() {
        parts.push("..".into());
    }
    for c in &t[common..] {
        parts.push(c.clone());
    }
    // '/' separators: the playlist stays valid when moved between Windows and Linux
    parts.join("/")
}

// ------------------------------------------------------------------ sync (export / import)

/// One static playlist entry inside an export file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncItem {
    /// Track UUID when the entry is keyed by one.
    #[serde(default)]
    pub uuid: Option<String>,
    /// Path relative to the music folder (fallback for tracks without UUID).
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// A playlist inside an export file. `updated_at` (milliseconds) names the
/// version; `history` lists the versions this one was built on, which tells a
/// plain update from two devices having edited the playlist independently.
/// `deleted` marks a tombstone so deletions travel too.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncPlaylist {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub rule: Option<Value>,
    /// The playlist's own cover image (JPEG, base64).
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub history: Vec<i64>,
    /// `history` is complete: every version that ever left a device and that
    /// this one was built on is listed (files of older versions miss some).
    #[serde(default)]
    pub lineage: bool,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub items: Vec<SyncItem>,
}

/// How the playlists of an import file are applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncMode {
    /// The newer version of each playlist wins; nothing edited on both sides is lost.
    Sync,
    /// Playlists in the file replace the ones here (restoring a backup).
    Replace,
    Skip,
}

impl SyncMode {
    pub fn parse(s: Option<&str>) -> SyncMode {
        match s {
            Some("replace") => SyncMode::Replace,
            Some("skip") => SyncMode::Skip,
            _ => SyncMode::Sync,
        }
    }
}

/// Parses the `playlists` array of an export file, with per-entry errors.
pub fn parse_sync(v: Option<&Value>) -> (Vec<SyncPlaylist>, Vec<String>) {
    let mut out: Vec<SyncPlaylist> = vec![];
    let mut errors: Vec<String> = vec![];
    let Some(arr) = v.and_then(|x| x.as_array()) else {
        return (out, errors);
    };
    let clean = |s: &mut Option<String>| *s = s.take().map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, elem) in arr.iter().enumerate() {
        let mut sp: SyncPlaylist = match serde_json::from_value(elem.clone()) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("playlist {}: {e}", i + 1));
                continue;
            }
        };
        let Some(uuid) = crate::stats::norm_uuid(Some(&sp.uuid)) else {
            errors.push(format!("playlist {}: missing uuid", i + 1));
            continue;
        };
        sp.uuid = uuid;
        sp.name = sp.name.trim().to_string();
        if sp.name.is_empty() {
            sp.name = "Playlist".into();
        }
        sp.kind = if sp.kind.eq_ignore_ascii_case("smart") { "smart".into() } else { "static".into() };
        if sp.kind == "smart" {
            if !sp.deleted && sp.rule.as_ref().map(|r| !r.is_object()).unwrap_or(true) {
                errors.push(format!("playlist \"{}\": smart playlist without rules", sp.name));
                continue;
            }
            sp.items.clear();
        } else {
            sp.rule = None;
        }
        clean(&mut sp.description);
        if sp.updated_at <= 0 {
            sp.updated_at = sp.created_at.max(0) * 1000;
        }
        let before = sp.items.len();
        for it in &mut sp.items {
            it.uuid = crate::stats::norm_uuid(it.uuid.as_deref());
            it.path = crate::stats::norm_path(it.path.as_deref());
            clean(&mut it.artist);
            clean(&mut it.title);
        }
        sp.items.retain(|it| it.uuid.is_some() || it.path.is_some());
        if sp.items.len() < before {
            errors.push(format!("playlist \"{}\": {} entries without uuid or path", sp.name, before - sp.items.len()));
        }
        if let Some(prev) = index.get(&sp.uuid) {
            errors.push(format!("playlist \"{}\": duplicate uuid in file (the newer version is used)", sp.name));
            if sp.updated_at >= out[*prev].updated_at {
                out[*prev] = sp;
            }
        } else {
            index.insert(sp.uuid.clone(), out.len());
            out.push(sp);
        }
    }
    (out, errors)
}

/// What identifies a playlist entry to a human (and to another library) when
/// no file here carries it: relative path, artist and title.
fn file_hint(c: &Connection, ident: &str) -> anyhow::Result<Option<Value>> {
    let info = c
        .prepare_cached(
            "SELECT f.path, r.path, f.artist, f.title FROM files f LEFT JOIN roots r ON r.id=f.root_id
             WHERE f.identity=?1 ORDER BY (f.status<>0), f.id LIMIT 1",
        )?
        .query_row([ident], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?))
        })
        .optional()?;
    Ok(info.map(|(fp, rp, artist, title)| {
        let mut m = Map::new();
        if let Some(rel) = rp.and_then(|rp| crate::library::relative_path(&fp, &rp)) {
            m.insert("path".into(), json!(rel));
        }
        if let Some(a) = artist {
            m.insert("artist".into(), json!(a));
        }
        if let Some(t) = title {
            m.insert("title".into(), json!(t));
        }
        Value::Object(m)
    }))
}

fn export_item(c: &Connection, e: &Entry) -> anyhow::Result<Option<Value>> {
    // an entry whose track is not in this library still travels on with
    // everything known about it, so relaying a playlist never thins it out
    let mut v = match file_hint(c, &e.identity)? {
        Some(v) => v,
        None => e.hint.as_deref().and_then(|h| serde_json::from_str(h).ok()).filter(Value::is_object).unwrap_or(json!({})),
    };
    if let Some(u) = e.identity.strip_prefix("u:") {
        v["uuid"] = json!(u);
    }
    Ok((v.get("uuid").is_some() || v.get("path").is_some()).then_some(v))
}

/// All playlists (including tombstones) as export JSON.
pub fn export_sync(c: &Connection, covers: &Path) -> anyhow::Result<Vec<Value>> {
    use base64::Engine;
    let ids: Vec<i64> = {
        let mut st = c.prepare("SELECT id FROM playlists WHERE COALESCE(uuid,'')<>'' ORDER BY position, id")?;
        let v = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        v
    };
    let mut out = vec![];
    for id in ids {
        let l = local(c, "id", &id)?.ok_or_else(|| anyhow::anyhow!("playlist {id} disappeared"))?;
        let mut m = Map::new();
        m.insert("uuid".into(), json!(l.uuid));
        m.insert("name".into(), json!(l.name));
        m.insert("kind".into(), json!(l.kind));
        m.insert("created_at".into(), json!(l.created_at));
        m.insert("updated_at".into(), json!(l.updated_at));
        // our own earlier exports are ancestors too: without them a third device
        // would take an old file of somebody else for an independent edit
        m.insert("history".into(), json!(merge_versions(&l.history, &l.shared)));
        m.insert("lineage".into(), json!(true));
        if l.deleted_at.is_some() {
            m.insert("deleted".into(), json!(true));
            out.push(Value::Object(m));
            continue;
        }
        if let Some(d) = &l.description {
            m.insert("description".into(), json!(d));
        }
        if let Some(bytes) = l.cover.as_ref().and_then(|f| std::fs::read(covers.join(f)).ok()) {
            m.insert("cover".into(), json!(base64::engine::general_purpose::STANDARD.encode(bytes)));
        }
        if l.kind == "smart" {
            if let Some(r) = l.rule_json.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()) {
                m.insert("rule".into(), r);
            }
        } else {
            let mut list = vec![];
            for e in entries(c, id)? {
                if let Some(it) = export_item(c, &e)? {
                    list.push(it);
                }
            }
            m.insert("items".into(), Value::Array(list));
        }
        out.push(Value::Object(m));
    }
    Ok(out)
}

/// Remembers which versions left this installation, so that getting one of
/// them back later is recognised as old news instead of somebody else's edit.
pub fn mark_exported(c: &Connection) -> anyhow::Result<()> {
    let rows: Vec<(i64, i64, String)> = {
        let mut st = c.prepare("SELECT id, updated_at, COALESCE(shared,'[]') FROM playlists")?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
        v
    };
    let tx = c.unchecked_transaction()?;
    for (id, at, shared) in rows {
        tx.execute("UPDATE playlists SET shared=?1 WHERE id=?2", params![json!(merge_versions(&versions(&shared), &[at])).to_string(), id])?;
    }
    tx.commit()?;
    Ok(())
}

fn versions(s: &str) -> Vec<i64> {
    serde_json::from_str(s).unwrap_or_default()
}

/// Union of two version lists, keeping the newest 200.
fn merge_versions(a: &[i64], b: &[i64]) -> Vec<i64> {
    let mut v: Vec<i64> = a.iter().chain(b).copied().collect();
    v.sort_unstable();
    v.dedup();
    v.split_off(v.len().saturating_sub(200))
}

/// A playlist row as stored here (also the format of undo backups).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Local {
    id: i64,
    uuid: String,
    name: String,
    kind: String,
    rule_json: Option<String>,
    description: Option<String>,
    cover: Option<String>,
    created_at: i64,
    updated_at: i64,
    deleted_at: Option<i64>,
    history: Vec<i64>,
    shared: Vec<i64>,
}

fn local(c: &Connection, key: &str, val: &dyn rusqlite::ToSql) -> anyhow::Result<Option<Local>> {
    Ok(c.query_row(
        &format!(
            "SELECT id, COALESCE(uuid,''), name, kind, rule_json, description, cover, created_at, updated_at, deleted_at,
                    COALESCE(history,'[]'), COALESCE(shared,'[]') FROM playlists WHERE {key}=?1"
        ),
        [val],
        |r| {
            Ok(Local {
                id: r.get(0)?,
                uuid: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                rule_json: r.get(4)?,
                description: r.get(5)?,
                cover: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                deleted_at: r.get(9)?,
                history: versions(&r.get::<_, String>(10)?),
                shared: versions(&r.get::<_, String>(11)?),
            })
        },
    )
    .optional()?)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Add,
    Update,
    Delete,
    /// The version here is newer (or the user asked to keep it).
    Keep,
    /// Both sides already hold the same version.
    Same,
    /// Deleted on the other side and never known here.
    Ignore,
}

/// When both sides changed a playlist since they last met, the newer version
/// wins and the other one is saved next to it as a separate playlist.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SaveCopy {
    None,
    Local,
    Incoming,
}

struct Plan {
    action: Action,
    copy: SaveCopy,
    local: Option<Local>,
    items: Vec<Entry>,
    /// Entries whose track is not in this library (kept, but not visible yet).
    unresolved: usize,
}

fn plan(c: &Connection, sp: &SyncPlaylist, res: &Resolver, mode: SyncMode) -> anyhow::Result<Plan> {
    let (items, unresolved) = resolve_items(sp, res);
    let l = local(c, "uuid", &sp.uuid)?;
    let (action, mut copy) = match &l {
        None if sp.deleted => (Action::Ignore, SaveCopy::None),
        None => (Action::Add, SaveCopy::None),
        Some(l) if mode == SyncMode::Replace => {
            if sp.deleted {
                (Action::Keep, SaveCopy::None)
            } else if l.updated_at == sp.updated_at && l.deleted_at.is_none() {
                (Action::Same, SaveCopy::None)
            } else {
                (Action::Update, SaveCopy::None)
            }
        }
        Some(l) if l.updated_at == sp.updated_at => (Action::Same, SaveCopy::None),
        Some(l) if sp.updated_at > l.updated_at => {
            // The other side built on our version. "Untouched here since the last
            // import" is not enough with three devices: the version we hold may be
            // one device's edit and the incoming one another's.
            let based_on_ours = sp.history.contains(&l.updated_at) || (!sp.lineage && l.history.contains(&l.updated_at));
            let copy = if based_on_ours || l.deleted_at.is_some() { SaveCopy::None } else { SaveCopy::Local };
            (if sp.deleted { Action::Delete } else { Action::Update }, copy)
        }
        Some(l) => {
            let old_news = l.history.contains(&sp.updated_at) || l.shared.contains(&sp.updated_at);
            (Action::Keep, if old_news || sp.deleted { SaveCopy::None } else { SaveCopy::Incoming })
        }
    };
    if copy != SaveCopy::None {
        let l = l.as_ref().expect("a conflict needs a local version");
        let mine = entries(c, l.id)?;
        let same_content = l.deleted_at.is_none()
            && !sp.deleted
            && l.name == sp.name
            && l.kind == sp.kind
            && l.description == sp.description
            && l.rule_json.as_deref().and_then(|r| serde_json::from_str::<Value>(r).ok()) == sp.rule
            && mine.iter().map(|e| &e.identity).eq(items.iter().map(|e| &e.identity));
        let loser = if copy == SaveCopy::Local { l.updated_at } else { sp.updated_at };
        if same_content || local(c, "uuid", &copy_uuid(&sp.uuid, loser))?.is_some() {
            copy = SaveCopy::None;
        }
    }
    Ok(Plan { action, copy, local: l, items, unresolved })
}

/// Stable id of the saved copy of a conflicting version: both devices derive
/// the same one, so exchanging files in both directions creates it only once.
fn copy_uuid(uuid: &str, version: i64) -> String {
    let h = |seed: u64| {
        format!("{uuid}|{version}").bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(1099511628211))
    };
    let s = format!("{:016x}{:016x}", h(1469598103934665603), h(0x9e3779b97f4a7c15));
    format!("{}-{}-{}-{}-{}", &s[0..8], &s[8..12], &s[12..16], &s[16..20], &s[20..32])
}

fn resolve_items(sp: &SyncPlaylist, res: &Resolver) -> (Vec<Entry>, usize) {
    let mut out = vec![];
    let mut unresolved = 0;
    for it in &sp.items {
        let identity = match res.resolve_keys(it.uuid.as_deref(), it.path.as_deref(), it.title.as_deref()) {
            Resolved::Matched(identity) => {
                out.push(Entry { identity, hint: None });
                continue;
            }
            Resolved::UnknownUuid(u) => format!("u:{u}"),
            Resolved::Unmatched => match &it.path {
                Some(p) => path_identity(p),
                None => continue,
            },
        };
        unresolved += 1;
        let hint = json!({"path": it.path, "artist": it.artist, "title": it.title}).to_string();
        out.push(Entry { identity, hint: Some(hint) });
    }
    (out, unresolved)
}

/// Analyses the playlists of an import file against this library (read-only).
pub fn review_import(c: &Connection, lists: &[SyncPlaylist], res: &Resolver, mode: SyncMode) -> anyhow::Result<Value> {
    let mut n: HashMap<&str, usize> = HashMap::new();
    let (mut conflicts, mut tracks, mut unresolved) = (0usize, 0usize, 0usize);
    let mut list = vec![];
    let mut missing: Vec<Value> = vec![];
    for sp in lists {
        let p = plan(c, sp, res, mode)?;
        let action = match p.action {
            Action::Add => "add",
            Action::Update => "update",
            Action::Delete => "delete",
            Action::Keep => "keep",
            Action::Same => "same",
            Action::Ignore => continue,
        };
        *n.entry(action).or_default() += 1;
        if p.copy != SaveCopy::None {
            conflicts += 1;
        }
        let writes = matches!(p.action, Action::Add | Action::Update) || p.copy == SaveCopy::Incoming;
        if writes {
            tracks += p.items.len();
            unresolved += p.unresolved;
            for e in p.items.iter().filter(|e| e.hint.is_some()).take(200usize.saturating_sub(missing.len())) {
                let mut h: Value = e.hint.as_deref().and_then(|h| serde_json::from_str(h).ok()).unwrap_or(json!({}));
                h["playlist"] = json!(sp.name);
                h["uuid"] = json!(e.identity.strip_prefix("u:"));
                missing.push(h);
            }
        }
        list.push(json!({
            "uuid": sp.uuid, "name": sp.name, "kind": sp.kind, "action": action, "conflict": p.copy != SaveCopy::None,
            "tracks": p.items.len(), "unresolved": if writes { p.unresolved } else { 0 },
        }));
    }
    let g = |k: &str| n.get(k).copied().unwrap_or(0);
    Ok(json!({
        "total": list.len(), "add": g("add"), "update": g("update"), "delete": g("delete"), "keep": g("keep"), "same": g("same"),
        "conflicts": conflicts, "tracks": tracks, "unresolved": unresolved, "entries": list, "missing": missing,
    }))
}

/// Saves the state of a playlist before an import changes it.
fn backup(tx: &Connection, batch: i64, uuid: &str, before: Option<&Local>) -> anyhow::Result<()> {
    let items = before.map(|l| entries(tx, l.id)).transpose()?;
    tx.execute(
        "INSERT INTO import_playlist_backup(batch_id, playlist_uuid, row_json, items_json) VALUES(?1,?2,?3,?4)",
        params![
            batch,
            uuid,
            before.map(serde_json::to_string).transpose()?,
            items.map(|i| serde_json::to_string(&i)).transpose()?
        ],
    )?;
    Ok(())
}

/// Stores an imported cover, reusing `current` when the picture is unchanged.
/// A broken picture is ignored rather than failing the import.
fn store_cover(covers: &Path, uuid: &str, b64: Option<&str>, current: Option<&str>) -> Option<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64?).ok()?;
    if let Some(cur) = current {
        if std::fs::read(covers.join(cur)).map(|b| b == bytes).unwrap_or(false) {
            return Some(cur.to_string());
        }
    }
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    let hash = bytes.iter().fold(1469598103934665603u64, |h, b| (h ^ *b as u64).wrapping_mul(1099511628211));
    let safe: String = uuid.chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect();
    let name = format!("pl-{safe}-{hash:016x}.jpg");
    std::fs::create_dir_all(covers).ok()?;
    std::fs::write(covers.join(&name), bytes).ok()?;
    Some(name)
}

/// Inserts a playlist at the end of the list and fills in its entries.
fn insert(tx: &Connection, l: &Local, items: &[Entry]) -> anyhow::Result<()> {
    let pos: i64 = tx.query_row("SELECT COALESCE(MAX(position),0)+1 FROM playlists", [], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO playlists(name, kind, rule_json, position, created_at, cover, description, uuid, updated_at, history)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![l.name, l.kind, l.rule_json, pos, l.created_at, l.cover, l.description, l.uuid, l.updated_at, json!(l.history).to_string()],
    )?;
    renumber_raw(tx, tx.last_insert_rowid(), items)
}

/// Applies the playlists of an import inside the caller's transaction. The
/// state before each change is kept for `restore_batch` (Undo import).
pub fn commit_import(tx: &Connection, lists: &[SyncPlaylist], res: &Resolver, mode: SyncMode, covers: &Path, batch: i64) -> anyhow::Result<()> {
    for sp in lists {
        let p = plan(tx, sp, res, mode)?;
        let incoming = |uuid: &str, name: String, current: Option<&str>| Local {
            id: 0,
            uuid: uuid.to_string(),
            name,
            kind: sp.kind.clone(),
            rule_json: sp.rule.as_ref().map(|r| r.to_string()),
            description: sp.description.clone(),
            cover: store_cover(covers, uuid, sp.cover.as_deref(), current),
            created_at: if sp.created_at > 0 { sp.created_at } else { now() },
            updated_at: sp.updated_at,
            deleted_at: None,
            history: merge_versions(&sp.history, &[sp.updated_at]),
            shared: vec![],
        };
        // 1. keep the version that is about to lose
        if p.copy != SaveCopy::None {
            let l = p.local.as_ref().expect("a conflict needs a local version");
            let (row, items) = if p.copy == SaveCopy::Local {
                let uuid = copy_uuid(&sp.uuid, l.updated_at);
                let cover = l.cover.as_ref().and_then(|f| {
                    // its own file: deleting one playlist must not take the other's cover along
                    let name = format!("pl-{uuid}.jpg");
                    std::fs::copy(covers.join(f), covers.join(&name)).ok().map(|_| name)
                });
                let row = Local { name: format!("{} (other version)", l.name), history: vec![l.updated_at], uuid, cover, ..l.clone() };
                (row, entries(tx, l.id)?)
            } else {
                let uuid = copy_uuid(&sp.uuid, sp.updated_at);
                (incoming(&uuid, format!("{} (other version)", sp.name), None), p.items.clone())
            };
            backup(tx, batch, &row.uuid, None)?;
            insert(tx, &row, &items)?;
        }
        // 2. apply the winner
        match (p.action, &p.local) {
            (Action::Add, _) => {
                backup(tx, batch, &sp.uuid, None)?;
                insert(tx, &incoming(&sp.uuid, sp.name.clone(), None), &p.items)?;
            }
            (Action::Update, Some(l)) => {
                backup(tx, batch, &sp.uuid, Some(l))?;
                let n = incoming(&sp.uuid, sp.name.clone(), l.cover.as_deref());
                // a restored backup counts as a fresh edit, so it also wins on other devices
                let at = if mode == SyncMode::Replace { now_ms().max(l.updated_at + 1) } else { sp.updated_at };
                tx.execute(
                    "UPDATE playlists SET name=?1, kind=?2, rule_json=?3, description=?4, cover=?5, created_at=?6,
                            updated_at=?7, deleted_at=NULL WHERE id=?8",
                    params![n.name, n.kind, n.rule_json, n.description, n.cover, n.created_at, at, l.id],
                )?;
                renumber_raw(tx, l.id, &p.items)?;
            }
            (Action::Delete, Some(l)) => {
                backup(tx, batch, &sp.uuid, Some(l))?;
                tx.execute("DELETE FROM playlist_items WHERE playlist_id=?1", [l.id])?;
                tx.execute("UPDATE playlists SET deleted_at=?1, updated_at=?1 WHERE id=?2", params![sp.updated_at, l.id])?;
            }
            _ => {}
        }
        // 3. both versions are known here from now on
        if let Some(l) = &p.local {
            let mut seen = merge_versions(&merge_versions(&l.history, &sp.history), &[sp.updated_at]);
            if matches!(p.action, Action::Update | Action::Delete) {
                seen = merge_versions(&seen, &[l.updated_at]);
            }
            tx.execute("UPDATE playlists SET history=?1 WHERE id=?2", params![json!(seen).to_string(), l.id])?;
        }
    }
    tx.execute(
        "UPDATE import_playlist_backup SET applied_at=(SELECT p.updated_at FROM playlists p WHERE p.uuid=playlist_uuid) WHERE batch_id=?1",
        [batch],
    )?;
    Ok(())
}

/// Reverts the playlist changes of an import batch (Undo import). Playlists
/// edited since the import are left alone. Caller owns the transaction.
pub fn restore_batch(tx: &Connection, batch: i64) -> anyhow::Result<Value> {
    type Row = (String, Option<String>, Option<String>, Option<i64>);
    let rows: Vec<Row> = {
        let mut st = tx.prepare("SELECT playlist_uuid, row_json, items_json, applied_at FROM import_playlist_backup WHERE batch_id=?1")?;
        let v = st.query_map([batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        v
    };
    let mut restored = 0usize;
    let mut skipped: Vec<String> = vec![];
    for (uuid, row, items, applied_at) in rows {
        let Some(cur) = local(tx, "uuid", &uuid)? else { continue };
        if Some(cur.updated_at) != applied_at {
            if cur.deleted_at.is_none() {
                skipped.push(cur.name);
            }
            continue;
        }
        match row {
            None => {
                tx.execute("DELETE FROM playlist_items WHERE playlist_id=?1", [cur.id])?;
                tx.execute("DELETE FROM playlists WHERE id=?1", [cur.id])?;
            }
            Some(j) => {
                let l: Local = serde_json::from_str(&j)?;
                let items: Vec<Entry> = items.as_deref().map(serde_json::from_str).transpose()?.unwrap_or_default();
                tx.execute(
                    "UPDATE playlists SET name=?1, kind=?2, rule_json=?3, description=?4, cover=?5, created_at=?6,
                            updated_at=?7, deleted_at=?8, history=?9 WHERE id=?10",
                    params![l.name, l.kind, l.rule_json, l.description, l.cover, l.created_at, l.updated_at, l.deleted_at, json!(l.history).to_string(), cur.id],
                )?;
                renumber_raw(tx, cur.id, &items)?;
            }
        }
        restored += 1;
    }
    tx.execute("DELETE FROM import_playlist_backup WHERE batch_id=?1", [batch])?;
    Ok(json!({"restored": restored, "skipped": skipped}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relative_paths() {
        assert_eq!(relative_path(Path::new("/m/lists"), Path::new("/m/a/b.flac")), "../a/b.flac");
        assert_eq!(relative_path(Path::new("/m"), Path::new("/m/a/b.flac")), "a/b.flac");
    }

    #[cfg(windows)]
    #[test]
    fn windows_file_urls() {
        assert_eq!(file_url_to_path("file:///C:/Music/A%20B/x.mp3").as_deref(), Some("C:/Music/A B/x.mp3"));
        assert_eq!(file_url_to_path("file://localhost/C:/Music/x.mp3").as_deref(), Some("C:/Music/x.mp3"));
        assert_eq!(file_url_to_path("file:///C|/Music/x.mp3").as_deref(), Some("C:/Music/x.mp3"));
        assert_eq!(file_url_to_path("file://server/share/x.mp3").as_deref(), Some(r"\\server\share\x.mp3"));
    }

    #[cfg(not(windows))]
    #[test]
    fn posix_file_urls() {
        assert_eq!(file_url_to_path("file:///home/u/A%20B/x.mp3").as_deref(), Some("/home/u/A B/x.mp3"));
        assert_eq!(file_url_to_path("file://localhost/home/u/x.mp3").as_deref(), Some("/home/u/x.mp3"));
    }

    // ---------------------------------------------------------------- sync

    struct Pc {
        c: Connection,
        dir: PathBuf,
    }

    /// A Mothtune installation with files (id, relative path, uuid, title).
    fn pc(name: &str, root: &str, files: &[(i64, &str, Option<&str>, &str)]) -> Pc {
        let dir = std::env::temp_dir().join(format!("mothtune-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        c.execute("INSERT INTO roots(id,path,added_at) VALUES(1,?1,0)", [root]).unwrap();
        let p = Pc { c, dir };
        for f in files {
            p.file(root, f);
        }
        p
    }

    impl Pc {
        fn file(&self, root: &str, (id, rel, uuid, title): &(i64, &str, Option<&str>, &str)) {
            let ident = uuid.map(|u| format!("u:{u}")).unwrap_or(format!("f:{id}"));
            self.c
                .execute(
                    "INSERT INTO files(id,root_id,path,folder,filename,sort_key,uuid,identity,title) VALUES(?1,1,?2,'x','x','x',?3,?4,?5)",
                    params![id, format!("{root}/{rel}"), uuid, ident, title],
                )
                .unwrap();
        }
        fn make(&self, name: &str, files: &[i64]) -> i64 {
            let id = create(&self.c, name, "static", None).unwrap();
            add(&self.c, id, &entries_for_files(&self.c, files), None).unwrap();
            id
        }
        fn export(&self) -> String {
            let f = self.dir.join("out.json").to_string_lossy().to_string();
            crate::stats::export(&self.c, &f, "pc", true, Some(&self.dir)).unwrap();
            f
        }
        fn import(&self, file: &str, mode: SyncMode) -> Value {
            let pv = crate::stats::parse_import(file).unwrap();
            assert!(pv.errors.is_empty(), "{:?}", pv.errors);
            crate::stats::commit_import(&self.c, &pv, "pc", "totals", true, mode, &self.dir).unwrap()
        }
        /// name -> titles on screen
        fn show(&self) -> std::collections::BTreeMap<String, Vec<String>> {
            let l = list(&self.c).unwrap();
            l.as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), self.titles(p["id"].as_i64().unwrap()))).collect()
        }
        fn titles(&self, id: i64) -> Vec<String> {
            let req: crate::query::Request = serde_json::from_value(json!({"scope": {"kind": "playlist", "id": id}})).unwrap();
            let ids = crate::query::run(&self.c, &req).unwrap();
            ids.iter().map(|i| self.c.query_row("SELECT title FROM files WHERE id=?1", [i], |r| r.get(0)).unwrap()).collect()
        }
        fn id(&self, name: &str) -> i64 {
            self.c.query_row("SELECT id FROM playlists WHERE name=?1 AND deleted_at IS NULL", [name], |r| r.get(0)).unwrap()
        }
    }

    const A: (i64, &str, Option<&str>, &str) = (1, "A/a.flac", Some("ua"), "a");
    const B: (i64, &str, Option<&str>, &str) = (2, "A/b.flac", Some("ub"), "b");
    const C: (i64, &str, Option<&str>, &str) = (3, "A/c.flac", None, "c");

    fn moved(f: (i64, &'static str, Option<&'static str>, &'static str), id: i64, rel: &'static str) -> (i64, &'static str, Option<&'static str>, &'static str) {
        (id, rel, f.2, f.3)
    }

    #[test]
    fn playlists_travel_and_missing_tracks_come_back_in_place() {
        let one = pc("t1", "D:\\Music", &[A, B, C]);
        one.make("Mix", &[1, 2, 3, 1]);
        // other machine: other ids, paths and format; b and c are not there yet
        let two = pc("t2", "/home/u/Music", &[moved(A, 41, "Other/renamed.mp3")]);
        let r = two.import(&one.export(), SyncMode::Sync);
        assert_eq!((&r["playlists"]["add"], &r["playlists"]["unresolved"]), (&json!(1), &json!(2)));
        assert_eq!(two.show()["Mix"], ["a", "a"]);
        assert_eq!(list(&two.c).unwrap()[0]["unresolved"], 2);
        // relaying the playlist to a third machine loses nothing
        let three = pc("t3", "/m", &[A, B, C]);
        three.import(&two.export(), SyncMode::Sync);
        assert_eq!(three.show()["Mix"], ["a", "b", "c", "a"]);
        // the files arrive: by UUID anywhere, without UUID at the same relative path
        two.file("/home/u/Music", &moved(B, 42, "x.opus"));
        two.file("/home/u/Music", &moved(C, 43, "a/C.flac"));
        assert_eq!(resolve_pending(&two.c).unwrap(), 1);
        assert_eq!(two.show()["Mix"], ["a", "b", "c", "a"]);
    }

    #[test]
    fn editing_with_hidden_entries_hits_the_right_tracks() {
        let p = pc("hid", "/m", &[A, B, C]);
        let id = p.make("Mix", &[1, 2, 3]);
        let ghost = Entry { identity: "u:zz".into(), hint: None };
        add(&p.c, id, &[ghost.clone()], Some(0)).unwrap();
        add(&p.c, id, &[ghost.clone()], Some(1)).unwrap();
        // stored: zz a zz b c
        assert_eq!(p.titles(id), ["a", "b", "c"]);
        move_items(&p.c, id, &[2], 0).unwrap();
        assert_eq!(p.titles(id), ["c", "a", "b"]);
        move_items(&p.c, id, &[0], 3).unwrap();
        assert_eq!(p.titles(id), ["a", "b", "c"]);
        remove(&p.c, id, &[1]).unwrap();
        assert_eq!(p.titles(id), ["a", "c"]);
        assert_eq!(unresolved(&p.c, id).unwrap().as_array().unwrap().len(), 2);
        remove_unresolved(&p.c, id).unwrap();
        assert_eq!(entries(&p.c, id).unwrap().len(), 2);
    }

    #[test]
    fn back_and_forth_edits_update_without_conflicts() {
        let (one, two) = (pc("b1", "/m", &[A, B, C]), pc("b2", "/n", &[A, B, C]));
        one.make("Mix", &[1]);
        let first = one.export();
        two.import(&first, SyncMode::Sync);
        for i in 0..3 {
            let (x, y) = if i % 2 == 0 { (&two, &one) } else { (&one, &two) };
            add(&x.c, x.id("Mix"), &entries_for_files(&x.c, &[2]), None).unwrap();
            let r = y.import(&x.export(), SyncMode::Sync);
            assert_eq!((&r["playlists"]["update"], &r["playlists"]["conflicts"]), (&json!(1), &json!(0)), "round {i}");
        }
        assert_eq!(one.show()["Mix"], ["a", "b", "b", "b"]);
        // nothing new: no change; an unedited file from the other side is not a conflict either
        assert_eq!(one.import(&two.export(), SyncMode::Sync)["playlists"]["conflicts"], 0);
        assert_eq!(one.show().len(), 1);
        // deletions travel, and an old export does not bring the playlist back
        delete(&one.c, &one.dir, one.id("Mix")).unwrap();
        two.import(&one.export(), SyncMode::Sync);
        assert!(two.show().is_empty());
        let three = pc("b3", "/o", &[A]);
        assert_eq!(three.import(&two.export(), SyncMode::Sync)["playlists"]["total"], 0);
    }

    #[test]
    fn edits_on_both_sides_are_both_kept() {
        let (one, two) = (pc("c1", "/m", &[A, B, C]), pc("c2", "/n", &[A, B, C]));
        one.make("Mix", &[1]);
        two.import(&one.export(), SyncMode::Sync);
        add(&one.c, one.id("Mix"), &entries_for_files(&one.c, &[2]), None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        add(&two.c, two.id("Mix"), &entries_for_files(&two.c, &[3]), None).unwrap();
        // both export before either imports
        let (f1, f2) = (one.export(), two.export());
        assert_eq!(one.import(&f2, SyncMode::Sync)["playlists"]["conflicts"], 1);
        assert_eq!(two.import(&f1, SyncMode::Sync)["playlists"]["conflicts"], 1);
        let want = |p: &Pc| {
            assert_eq!(p.show().len(), 2);
            assert_eq!(p.show()["Mix"], ["a", "c"]);
            assert_eq!(p.show()["Mix (other version)"], ["a", "b"]);
        };
        want(&one);
        want(&two);
        // further exchanges are stable
        one.import(&two.export(), SyncMode::Sync);
        two.import(&one.export(), SyncMode::Sync);
        two.import(&f1, SyncMode::Sync);
        want(&one);
        want(&two);
    }

    #[test]
    fn undo_restores_playlists_unless_edited_since() {
        let (one, two) = (pc("u1", "/m", &[A, B]), pc("u2", "/n", &[A, B]));
        one.make("Mix", &[1]);
        one.make("Other", &[2]);
        two.import(&one.export(), SyncMode::Sync);
        add(&one.c, one.id("Mix"), &entries_for_files(&one.c, &[2]), None).unwrap();
        delete(&one.c, &one.dir, one.id("Other")).unwrap();
        let r = two.import(&one.export(), SyncMode::Sync);
        assert_eq!(two.show().len(), 1);
        crate::stats::rollback(&two.c, r["batch"].as_i64().unwrap()).unwrap();
        assert_eq!(two.show()["Mix"], ["a"]);
        assert_eq!(two.show()["Other"], ["b"]);
        // import again, then edit: undo keeps the edited playlist
        let r = two.import(&one.export(), SyncMode::Sync);
        add(&two.c, two.id("Mix"), &entries_for_files(&two.c, &[1]), None).unwrap();
        let u = crate::stats::rollback(&two.c, r["batch"].as_i64().unwrap()).unwrap();
        assert_eq!(u["playlists"]["skipped"], json!(["Mix"]));
        assert_eq!(two.show()["Mix"], ["a", "b", "a"]);
        assert_eq!(two.show()["Other"], ["b"]);
    }

    #[test]
    fn replace_mode_restores_a_backup() {
        let one = pc("r1", "/m", &[A, B]);
        one.make("Mix", &[1, 2]);
        let file = one.export();
        remove(&one.c, one.id("Mix"), &[0]).unwrap();
        one.import(&file, SyncMode::Sync);
        assert_eq!(one.show()["Mix"], ["b"], "own older export is no conflict");
        delete(&one.c, &one.dir, one.id("Mix")).unwrap();
        one.import(&file, SyncMode::Replace);
        assert_eq!(one.show()["Mix"], ["a", "b"]);
        assert_eq!(one.show().len(), 1);
        let two = pc("r2", "/m", &[A, B]);
        two.import(&file, SyncMode::Skip);
        assert!(two.show().is_empty());
    }

    #[test]
    fn smart_rules_descriptions_and_covers_travel() {
        let (one, two) = (pc("s1", "/m", &[A]), pc("s2", "/n", &[A]));
        let rule = json!({"root": {"all": []}, "limit": 5});
        let id = create(&one.c, "Smart", "smart", Some(&rule)).unwrap();
        update(&one.c, id, None, None, Some("d\u{e9}sc")).unwrap();
        let mut png = std::io::Cursor::new(vec![]);
        image::DynamicImage::new_rgb8(8, 8).write_to(&mut png, image::ImageFormat::Png).unwrap();
        set_cover(&one.c, &one.dir, id, Some(png.into_inner())).unwrap();
        two.import(&one.export(), SyncMode::Sync);
        let l = list(&two.c).unwrap();
        assert_eq!((&l[0]["rule"], &l[0]["description"]), (&rule, &json!("d\u{e9}sc")));
        let (a, b) = (cover_path(&one.c, &one.dir, id).unwrap(), cover_path(&two.c, &two.dir, two.id("Smart")).unwrap());
        assert_eq!(std::fs::read(a).unwrap(), std::fs::read(b).unwrap());
    }

    #[test]
    fn damaged_entries_are_reported_not_fatal() {
        let v = json!([
            {"uuid": "p1", "name": "ok", "items": [{"uuid": "{UA}"}, {"title": "nothing to match"}]},
            {"name": "no uuid"}, 5, {"uuid": "p2", "kind": "smart"}, {"uuid": "p3", "items": "x"}
        ]);
        let (l, e) = parse_sync(Some(&v));
        assert_eq!((l.len(), l[0].items.len(), e.len()), (1, 1, 5));
        assert_eq!(l[0].items[0].uuid.as_deref(), Some("ua"));
        assert_eq!(parse_sync(None).0.len(), 0);
    }

    #[test]
    fn same_path_with_another_uuid() {
        let p = pc("mm", "/m", &[A]);
        let res = Resolver::new(&p.c).unwrap();
        let m = |t| matches!(res.resolve_keys(Some("zz"), Some("a/A.flac"), t), Resolved::Matched(_));
        assert!(m(Some("A")), "tagged separately on both computers");
        assert!(m(None));
        assert!(!m(Some("something else")), "a different track at the same place");
    }

    #[test]
    fn forgotten_files_leave_a_trace() {
        let p = pc("fg", "/m", &[A, C]);
        let id = p.make("Mix", &[1, 3]);
        detach_files(&p.c, &[1, 3]).unwrap();
        p.c.execute("DELETE FROM files", []).unwrap();
        // the row id is reused by an unrelated file: it must not slip into the playlist
        p.file("/m", &(3, "new.flac", None, "intruder"));
        assert!(p.titles(id).is_empty());
        p.file("/m", &(7, "A/c.flac", None, "c"));
        p.file("/m", &(8, "z.mp3", Some("ua"), "a"));
        resolve_pending(&p.c).unwrap();
        assert_eq!(p.titles(id), ["a", "c"]);
    }
}
