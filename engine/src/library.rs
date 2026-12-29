//! Library: monitored roots, incremental scanning, move detection, watching.
//!
//! Principles: files are never renamed, moved or modified here; entries are
//! never deleted automatically (missing files keep their data and come back
//! when the file reappears); identical files in different folders stay
//! separate entries.
use crate::config::{looks_like_uuid, EngineConfig};
use crate::ctx::Ctx;
use crate::db::now;
use crate::ffi;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const AUDIO_EXTS: &[&str] = &[
    "flac", "m4a", "mp4", "m4b", "alac", "wav", "wave", "aif", "aiff", "aifc", "ape", "wv", "mp3", "mp2", "aac", "ogg", "oga",
    "opus", "wma", "asf", "mpc", "mp+", "dsf", "dff", "tta", "spx",
];

pub const STATUS_OK: i64 = 0;
pub const STATUS_MISSING: i64 = 1;
pub const STATUS_OFFLINE: i64 = 2;
pub const STATUS_UNREADABLE: i64 = 3;

pub fn is_audio(p: &Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    if name.starts_with(".mothtune-tmp") {
        return false;
    }
    p.extension().map(|e| AUDIO_EXTS.contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false)
}

/// Version of the stored sort keys / tag normalisation. Bump to make
/// `migrate_format` recompute derived columns from the stored tags.
pub const LIB_FORMAT: i64 = 2;

/// Letters that do not decompose into "base + accent" but sort as their
/// base letters in every common collation (Æ = AE, Ø = O, ß = SS …).
fn fold_special(c: char, out: &mut String) -> bool {
    let s = match c {
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'ß' | 'ẞ' => "ss",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'þ' => "th",
        'ı' => "i",
        'ĳ' => "ij",
        'ŋ' => "n",
        'ħ' => "h",
        'ŧ' => "t",
        _ => return false,
    };
    out.push_str(s);
    true
}

/// Lowercase, accent-free form of a name ("Æxtra" -> "aextra", "Café" -> "cafe").
pub fn fold(s: &str) -> String {
    use unicode_normalization::char::is_combining_mark;
    use unicode_normalization::UnicodeNormalization;
    let mut out = String::with_capacity(s.len());
    for c in s.nfd().filter(|c| !is_combining_mark(*c)) {
        for l in c.to_lowercase() {
            if !fold_special(l, &mut out) {
                out.push(l);
            }
        }
    }
    out
}

/// Natural-order key component: accent-folded lowercase, digit runs
/// zero-padded, punctuation and spaces before digits and letters (like the
/// usual alphabetical order of file managers). `src/lib/sortkey.ts` is an
/// exact port of this function: the folder tree and the track lists must
/// order names identically.
pub fn natural(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut String| {
        if !digits.is_empty() {
            let d = digits.trim_start_matches('0');
            out.push_str(&format!("{:0>12}", if d.is_empty() { "0" } else { d }));
            digits.clear();
        }
    };
    for ch in fold(s).chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        flush(&mut digits, &mut out);
        if ch.is_alphanumeric() {
            out.push(ch);
        } else {
            // \u{3} sorts below every digit and letter but above the
            // \u{1}/\u{2} component markers of `sort_key`
            out.push('\u{3}');
            out.push(if ch.is_whitespace() { ' ' } else { ch });
        }
    }
    flush(&mut digits, &mut out);
    out
}

/// Ordering key that respects the folder hierarchy: every folder component is
/// prefixed with \x02 and the file name with \x01, so a folder's own files come
/// before its subfolders, and tracks of unrelated folders never interleave.
pub fn sort_key(path: &Path) -> String {
    let mut key = String::new();
    let comps: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    for (i, c) in comps.iter().enumerate() {
        if i + 1 == comps.len() {
            key.push('\u{1}');
        } else {
            key.push('\u{2}');
        }
        key.push_str(&natural(c));
    }
    key
}

pub fn fingerprint(path: &Path, size: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h: u64 = 1469598103934665603;
    let mut buf = vec![0u8; 65536];
    let n = f.read(&mut buf).ok()?;
    for b in &buf[..n] {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    if size > 131072 {
        f.seek(SeekFrom::End(-65536)).ok()?;
        let n = f.read(&mut buf).ok()?;
        for b in &buf[..n] {
            h ^= *b as u64;
            h = h.wrapping_mul(1099511628211);
        }
    }
    Some(format!("{size}:{h:016x}"))
}

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn parse_num(s: Option<&str>) -> (Option<i64>, Option<i64>) {
    match s {
        None => (None, None),
        Some(s) => {
            let mut it = s.split('/');
            let a = it.next().and_then(|x| x.trim().parse().ok());
            let b = it.next().and_then(|x| x.trim().parse().ok());
            (a, b)
        }
    }
}

fn parse_gain(s: Option<&str>) -> Option<f64> {
    s.and_then(|s| s.trim().trim_end_matches("dB").trim_end_matches("db").trim().parse::<f64>().ok())
}

fn r128(s: Option<&str>) -> Option<f64> {
    // Opus R128 gains: Q7.8 fixed point relative to -23 LUFS; RG reference is -18 LUFS.
    s.and_then(|s| s.trim().parse::<f64>().ok()).map(|v| v / 256.0 + 5.0)
}

/// Everything we store about one file, extracted from tags + stream info.
#[derive(Debug, Default, Clone)]
pub struct FileRow {
    pub path: String,
    pub folder: String,
    pub filename: String,
    pub sort_key: String,
    pub size: i64,
    pub mtime: i64,
    pub status: i64,
    pub fingerprint: Option<String>,
    pub uuid: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub albumartist: Option<String>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub date: Option<String>,
    pub year: Option<i64>,
    pub tracknumber: Option<i64>,
    pub totaltracks: Option<i64>,
    pub discnumber: Option<i64>,
    pub comment: Option<String>,
    pub label: Option<String>,
    pub ext: String,
    pub codec: Option<String>,
    pub container: Option<String>,
    pub bitrate: Option<i64>,
    pub samplerate: Option<i64>,
    pub bitdepth: Option<i64>,
    pub channels: Option<i64>,
    pub duration: Option<f64>,
    pub rg: [Option<f64>; 4],
    pub pictures: i64,
    pub has_lyrics: bool,
    pub tags_json: String,
    pub search_text: String,
}

pub fn uuid_from_tags(tags: &ffi::TagData, cfg: &EngineConfig) -> Option<String> {
    let v = tags.first(&cfg.uuid_tag.trim().to_uppercase())?.trim().to_string();
    if v.is_empty() {
        return None;
    }
    if cfg.uuid_strict && !looks_like_uuid(&v) {
        return None;
    }
    Some(v.to_lowercase())
}

pub fn read_file(path: &Path, cfg: &EngineConfig) -> FileRow {
    let md = std::fs::metadata(path).ok();
    let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
    let mut row = FileRow {
        path: path.to_string_lossy().into_owned(),
        folder: path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        filename: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        sort_key: sort_key(path),
        size: size as i64,
        mtime: md.as_ref().map(mtime_of).unwrap_or(0),
        ext: path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
        fingerprint: fingerprint(path, size),
        ..Default::default()
    };
    let tags = ffi::read_tags(path);
    let stream = ffi::Decoder::open(path, 0).ok().map(|d| d.info.clone());
    if !tags.ok && stream.is_none() {
        row.status = STATUS_UNREADABLE;
        row.tags_json = "{}".into();
        row.search_text = row.filename.to_lowercase();
        return row;
    }
    row.uuid = uuid_from_tags(&tags, cfg);
    apply_tags(&mut row, &tags.props);
    row.pictures = tags.pictures.len() as i64;
    if let Some(s) = &stream {
        row.codec = Some(s.codec.clone());
        row.container = Some(s.format.clone());
        row.samplerate = Some(s.sample_rate as i64);
        row.channels = Some(s.channels as i64);
        row.bitdepth = (s.bits > 0).then_some(s.bits as i64);
        row.bitrate = (s.bitrate > 0).then_some(s.bitrate / 1000);
        row.duration = (s.duration > 0.0).then_some(s.duration);
    }
    if let Some(a) = &tags.audio {
        if row.duration.is_none() && a.length_ms > 0 {
            row.duration = Some(a.length_ms as f64 / 1000.0);
        }
        if row.bitrate.is_none() && a.bitrate > 0 {
            row.bitrate = Some(a.bitrate);
        }
    }
    row
}

/// Columns derived from the tags alone (no file access): text fields, numbers,
/// ReplayGain, lyrics flag, the JSON copy of all tags and the search text.
/// Used by scans and by `migrate_format` (which re-derives from stored tags).
pub fn apply_tags(row: &mut FileRow, props: &std::collections::BTreeMap<String, Vec<String>>) {
    let tags = ffi::TagData { ok: true, props: props.clone(), ..Default::default() };
    row.title = tags.joined("TITLE");
    row.artist = tags.joined("ARTIST");
    row.album = tags.joined("ALBUM");
    row.albumartist = tags.joined("ALBUMARTIST");
    row.genre = tags.joined("GENRE");
    row.composer = tags.joined("COMPOSER");
    row.date = tags.first("DATE").map(String::from);
    row.year = row.date.as_deref().and_then(|d| d.get(0..4)).and_then(|y| y.parse().ok());
    let (tn, tt) = parse_num(tags.first("TRACKNUMBER"));
    row.tracknumber = tn;
    row.totaltracks = tt.or_else(|| tags.first("TRACKTOTAL").or(tags.first("TOTALTRACKS")).and_then(|s| s.parse().ok()));
    row.discnumber = parse_num(tags.first("DISCNUMBER")).0;
    row.comment = tags.joined("COMMENT");
    row.label = tags.joined("LABEL").or_else(|| tags.joined("PUBLISHER"));
    row.rg = [
        parse_gain(tags.first("REPLAYGAIN_TRACK_GAIN")).or_else(|| r128(tags.first("R128_TRACK_GAIN"))),
        tags.first("REPLAYGAIN_TRACK_PEAK").and_then(|s| s.trim().parse().ok()),
        parse_gain(tags.first("REPLAYGAIN_ALBUM_GAIN")).or_else(|| r128(tags.first("R128_ALBUM_GAIN"))),
        tags.first("REPLAYGAIN_ALBUM_PEAK").and_then(|s| s.trim().parse().ok()),
    ];
    row.has_lyrics = tags.props.keys().any(|k| k == "LYRICS" || k.starts_with("LYRICS:") || k == "UNSYNCEDLYRICS");
    row.tags_json = serde_json::to_string(&tags.props).unwrap_or_else(|_| "{}".into());
    let mut st = String::new();
    for (k, vals) in &tags.props {
        if k.starts_with("LYRICS") || k == "UNSYNCEDLYRICS" {
            continue;
        }
        for v in vals {
            st.push_str(v);
            st.push(' ');
        }
    }
    st.push_str(&row.filename);
    st.push(' ');
    st.push_str(Path::new(&row.folder).file_name().map(|n| n.to_string_lossy()).unwrap_or_default().as_ref());
    // accent-free copy so "beyonce" finds "Beyoncé"
    let lower = st.to_lowercase();
    let folded = fold(&st);
    row.search_text = if folded != lower { format!("{lower} {folded}") } else { lower };
}

fn identity_for(uuid: &Option<String>, id: i64) -> String {
    match uuid {
        Some(u) if !u.is_empty() => format!("u:{u}"),
        _ => format!("f:{id}"),
    }
}

const ROW_COLS: &str = "path,folder,filename,sort_key,size,mtime,status,fingerprint,uuid,title,artist,album,albumartist,genre,composer,date,year,tracknumber,totaltracks,discnumber,comment,label,ext,codec,container,bitrate,samplerate,bitdepth,channels,duration,rg_track_gain,rg_track_peak,rg_album_gain,rg_album_peak,pictures,has_lyrics,tags_json,search_text";

fn row_params(r: &FileRow) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value as V;
    let s = |o: &Option<String>| o.clone().map(V::Text).unwrap_or(V::Null);
    let i = |o: &Option<i64>| o.map(V::Integer).unwrap_or(V::Null);
    let f = |o: &Option<f64>| o.map(V::Real).unwrap_or(V::Null);
    vec![
        V::Text(r.path.clone()),
        V::Text(r.folder.clone()),
        V::Text(r.filename.clone()),
        V::Text(r.sort_key.clone()),
        V::Integer(r.size),
        V::Integer(r.mtime),
        V::Integer(r.status),
        s(&r.fingerprint),
        s(&r.uuid),
        s(&r.title),
        s(&r.artist),
        s(&r.album),
        s(&r.albumartist),
        s(&r.genre),
        s(&r.composer),
        s(&r.date),
        i(&r.year),
        i(&r.tracknumber),
        i(&r.totaltracks),
        i(&r.discnumber),
        s(&r.comment),
        s(&r.label),
        V::Text(r.ext.clone()),
        s(&r.codec),
        s(&r.container),
        i(&r.bitrate),
        i(&r.samplerate),
        i(&r.bitdepth),
        i(&r.channels),
        f(&r.duration),
        f(&r.rg[0]),
        f(&r.rg[1]),
        f(&r.rg[2]),
        f(&r.rg[3]),
        V::Integer(r.pictures),
        V::Integer(r.has_lyrics as i64),
        V::Text(r.tags_json.clone()),
        V::Text(r.search_text.clone()),
    ]
}

pub fn insert_row(c: &Connection, root_id: i64, r: &FileRow) -> rusqlite::Result<i64> {
    let n = ROW_COLS.split(',').count();
    let ph: Vec<String> = (1..=n).map(|i| format!("?{i}")).collect();
    let sql = format!(
        "INSERT INTO files({ROW_COLS},root_id,added_at,scanned_at) VALUES({},?{},?{},?{})",
        ph.join(","),
        n + 1,
        n + 2,
        n + 3
    );
    let mut p = row_params(r);
    p.push(root_id.into());
    p.push(now().into());
    p.push(now().into());
    c.execute(&sql, rusqlite::params_from_iter(p))?;
    let id = c.last_insert_rowid();
    c.execute("UPDATE files SET identity=?1 WHERE id=?2", params![identity_for(&r.uuid, id), id])?;
    Ok(id)
}

/// Updates an existing entry in place (keeps its id, so ratings/plays/playlists follow).
pub fn update_row(c: &Connection, id: i64, root_id: i64, r: &FileRow) -> rusqlite::Result<()> {
    let sets: Vec<String> = ROW_COLS.split(',').enumerate().map(|(i, col)| format!("{col}=?{}", i + 1)).collect();
    let n = sets.len();
    let sql = format!(
        "UPDATE files SET {}, root_id=?{}, scanned_at=?{}, missing_since=NULL, identity=?{} WHERE id=?{}",
        sets.join(","),
        n + 1,
        n + 2,
        n + 3,
        n + 4
    );
    let mut p = row_params(r);
    p.push(root_id.into());
    p.push(now().into());
    p.push(identity_for(&r.uuid, id).into());
    p.push(id.into());
    c.execute(&sql, rusqlite::params_from_iter(p))?;
    if r.uuid.as_deref().map(|u| !u.is_empty()).unwrap_or(false) {
        // the file just gained (or already had) a UUID: whatever was stored
        // under its row id while it had none moves to the lasting identity
        let (old, new) = (format!("f:{id}"), identity_for(&r.uuid, id));
        c.execute("UPDATE playlist_items SET identity=?1 WHERE identity=?2", params![new, old])?;
        c.execute("UPDATE adjustments SET identity=?1 WHERE identity=?2", params![new, old])?;
    }
    Ok(())
}

fn rewrite_file_ids(v: &mut serde_json::Value, old: i64, new: i64) {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(x) = m.get_mut("file_id") {
                if x.as_i64() == Some(old) {
                    *x = json!(new);
                }
            }
            if let Some(serde_json::Value::Array(a)) = m.get_mut("files") {
                for x in a {
                    if x.as_i64() == Some(old) {
                        *x = json!(new);
                    }
                }
            }
            for (_, x) in m.iter_mut() {
                rewrite_file_ids(x, old, new);
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                rewrite_file_ids(x, old, new);
            }
        }
        _ => {}
    }
}

/// Merges an offline entry whose monitored folder was stopped into an already
/// available entry with identical content (same fingerprint). Older builds
/// failed to match such entries as moves when the folder was added again at a
/// different location, leaving an offline original and a new duplicate side by
/// side. The available entry is kept and all personal data follows it.
fn merge_detached_duplicates(tx: &Connection, roots: &[(i64, String)]) -> rusqlite::Result<usize> {
    let root_paths: HashMap<i64, String> = roots.iter().cloned().collect();
    let offline: Vec<(i64, String, String)> = {
        let mut st = tx.prepare(
            "SELECT id, fingerprint, identity, path, root_id FROM files
             WHERE status=?1 AND fingerprint IS NOT NULL AND fingerprint<>'' ORDER BY id",
        )?;
        let rows = st.query_map([STATUS_OFFLINE], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?))
        })?;
        let v: Vec<(i64, String, String, String, i64)> = rows.flatten().collect();
        v.into_iter()
            .filter(|(_, _, _, path, root_id)| match root_paths.get(root_id) {
                None => true,
                Some(rp) => !Path::new(path.as_str()).starts_with(Path::new(rp)),
            })
            .map(|(id, fp, ident, _, _)| (id, fp, ident))
            .collect()
    };
    if offline.is_empty() {
        return Ok(0);
    }
    let online: Vec<(i64, String, String)> = {
        let mut st = tx.prepare(
            "SELECT id, fingerprint, identity FROM files
             WHERE status=0 AND fingerprint IS NOT NULL AND fingerprint<>'' ORDER BY id",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let v: Vec<(i64, String, String)> = rows.flatten().collect();
        v
    };
    let mut used: HashSet<i64> = HashSet::new();
    let mut merged = 0usize;
    for (old_id, fp, old_ident) in offline {
        let Some((new_id, _, new_ident)) = online.iter().find(|(nid, nfp, _)| *nfp == fp && !used.contains(nid)).cloned() else {
            continue;
        };
        used.insert(new_id);
        tx.execute("UPDATE plays SET file_id=?1 WHERE file_id=?2", params![new_id, old_id])?;
        tx.execute("UPDATE history SET file_id=?1 WHERE file_id=?2", params![new_id, old_id])?;
        tx.execute("UPDATE adjustments SET moved_from=?1 WHERE moved_from=?2", params![format!("f:{new_id}"), format!("f:{old_id}")])?;
        // Without a UUID an identity is tied to the row id ('f:<id>').
        if old_ident != new_ident && old_ident == format!("f:{old_id}") {
            tx.execute(
                "INSERT OR IGNORE INTO ratings(identity, rating) SELECT ?1, rating FROM ratings WHERE identity=?2",
                params![new_ident, old_ident],
            )?;
            tx.execute("DELETE FROM ratings WHERE identity=?1", [&old_ident])?;
            for t in ["rating_log", "resets"] {
                tx.execute(&format!("INSERT OR IGNORE INTO {t}(identity, at) SELECT ?1, at FROM {t} WHERE identity=?2"), params![new_ident, old_ident])?;
                tx.execute(&format!("DELETE FROM {t} WHERE identity=?1"), [&old_ident])?;
            }
            tx.execute("UPDATE adjustments SET identity=?1 WHERE identity=?2", params![new_ident, old_ident])?;
            tx.execute("UPDATE playlist_items SET identity=?1 WHERE identity=?2", params![new_ident, old_ident])?;
        }
        if let Some(mut q) = crate::db::get_setting(tx, "queue") {
            rewrite_file_ids(&mut q, old_id, new_id);
            let _ = crate::db::set_setting(tx, "queue", &q);
        }
        let sessions: Vec<(i64, String)> = {
            let mut st = tx.prepare("SELECT id, json FROM queue_sessions")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            let v: Vec<(i64, String)> = rows.flatten().collect();
            v
        };
        for (sid, j) in sessions {
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&j) {
                rewrite_file_ids(&mut v, old_id, new_id);
                let _ = tx.execute("UPDATE queue_sessions SET json=?1 WHERE id=?2", params![v.to_string(), sid]);
            }
        }
        tx.execute("DELETE FROM files WHERE id=?1", [old_id])?;
        merged += 1;
    }
    Ok(merged)
}

pub struct Library {
    ctx: Arc<Ctx>,
    scan_lock: Mutex<()>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    pending: Arc<Mutex<(HashSet<PathBuf>, Option<Instant>)>>,
}

#[derive(Default, Debug, serde::Serialize)]
pub struct ScanReport {
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub missing: usize,
    pub restored: usize,
    pub offline: usize,
    pub unreadable: usize,
}

impl Library {
    pub fn new(ctx: Arc<Ctx>) -> Arc<Library> {
        Arc::new(Library { ctx, scan_lock: Mutex::new(()), watcher: Mutex::new(None), pending: Arc::new(Mutex::new((HashSet::new(), None))) })
    }

    pub fn roots(&self) -> Vec<(i64, String)> {
        let c = self.ctx.db.lock();
        let mut st = c.prepare("SELECT id, path FROM roots ORDER BY path").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().filter_map(|r| r.ok()).collect()
    }

    pub fn add_root(self: &Arc<Self>, path: &str) -> anyhow::Result<i64> {
        let p = crate::paths::canonicalize(Path::new(path));
        if !p.is_dir() {
            anyhow::bail!("not a folder: {path}");
        }
        let ps = p.to_string_lossy().to_string();
        // nested roots would create double entries: refuse them
        for (_, r) in self.roots() {
            let sep = MAIN_SEPARATOR.to_string();
            if ps == r || ps.starts_with(&(r.clone() + &sep)) {
                anyhow::bail!("this folder is already inside a monitored folder ({r})");
            }
            if r.starts_with(&(ps.clone() + &sep)) {
                anyhow::bail!("this folder contains an already monitored folder ({r}); remove that one first");
            }
        }
        let id = {
            let c = self.ctx.db.lock();
            c.execute("INSERT INTO roots(path, added_at) VALUES(?1, ?2)", params![ps, now()])?;
            c.last_insert_rowid()
        };
        self.restart_watcher();
        let me = self.clone();
        std::thread::spawn(move || {
            me.scan_all();
        });
        Ok(id)
    }

    /// Stops monitoring a root. Entries are kept unless `forget` is true;
    /// personal data (plays, ratings) is never deleted.
    pub fn remove_root(self: &Arc<Self>, id: i64, forget: bool) -> anyhow::Result<()> {
        {
            let c = self.ctx.db.lock();
            if forget {
                let ids: Vec<i64> = c.prepare("SELECT id FROM files WHERE root_id=?1")?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
                crate::playlists::detach_files(&c, &ids)?;
            }
            c.execute("DELETE FROM roots WHERE id=?1", [id])?;
            if forget {
                c.execute("DELETE FROM files WHERE root_id=?1", [id])?;
            } else {
                c.execute("UPDATE files SET status=?1 WHERE root_id=?2", params![STATUS_OFFLINE, id])?;
            }
        }
        self.restart_watcher();
        self.ctx.event("library.changed", json!({}));
        Ok(())
    }

    pub fn scan_all(self: &Arc<Self>) -> ScanReport {
        let roots = self.roots();
        let paths: Vec<(i64, PathBuf)> = roots.into_iter().map(|(id, p)| (id, PathBuf::from(p))).collect();
        self.reconcile(&paths, true)
    }

    /// Reconciles the given subtrees (root_id, dir) with the database.
    pub fn reconcile(&self, subtrees: &[(i64, PathBuf)], full: bool) -> ScanReport {
        let _g = self.scan_lock.lock();
        let mut rep = ScanReport::default();
        let cfg = self.ctx.cfg.read().clone();
        let c = match self.ctx.conn() {
            Ok(c) => c,
            Err(_) => return rep,
        };
        let started = Instant::now();
        self.ctx.event("scan.progress", json!({"phase": "listing", "done": 0, "total": 0}));

        // 1. list files on disk / in db for each subtree
        let mut disk: HashMap<String, (i64, u64, i64)> = HashMap::new(); // path -> (root, size, mtime)
        let mut db_rows: HashMap<String, (i64, i64, i64, i64, Option<String>, Option<String>)> = HashMap::new(); // path -> (id,size,mtime,status,fp,uuid)
        let roots = self.roots();
        for (root_id, dir) in subtrees {
            let root_path = roots.iter().find(|r| r.0 == *root_id).map(|r| PathBuf::from(&r.1));
            let root_online = root_path.as_ref().map(|r| r.is_dir()).unwrap_or(false);
            let dir_s = dir.to_string_lossy().to_string();
            let lo = format!("{dir_s}{MAIN_SEPARATOR}");
            let hi = format!("{dir_s}{}", (MAIN_SEPARATOR as u8 + 1) as char);
            {
                let mut st = c
                    .prepare("SELECT id,path,size,mtime,status,fingerprint,uuid FROM files WHERE root_id=?1 AND path>=?2 AND path<?3")
                    .unwrap();
                let rows = st
                    .query_map(params![root_id, lo, hi], |r| {
                        Ok((r.get::<_, String>(1)?, (r.get(0)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
                    })
                    .unwrap();
                for r in rows.flatten() {
                    db_rows.insert(r.0, r.1);
                }
            }
            if !root_online {
                // the whole drive / folder is gone: temporary disconnection
                let n = c
                    .execute(
                        "UPDATE files SET status=?1 WHERE root_id=?2 AND status IN (0,1)",
                        params![STATUS_OFFLINE, root_id],
                    )
                    .unwrap_or(0);
                rep.offline += n;
                for p in db_rows.keys().cloned().collect::<Vec<_>>() {
                    if db_rows[&p].0 > 0 {
                        // keep them out of the missing computation below
                        disk.insert(p.clone(), (-1, 0, 0));
                    }
                }
                continue;
            }
            for e in walkdir::WalkDir::new(dir).follow_links(true).into_iter().filter_map(|e| e.ok()) {
                if !e.file_type().is_file() || !is_audio(e.path()) {
                    continue;
                }
                if let Ok(md) = e.metadata() {
                    disk.insert(e.path().to_string_lossy().into_owned(), (*root_id, md.len(), mtime_of(&md)));
                }
            }
        }

        // 2. classify
        let mut changed: Vec<(i64, i64, String)> = vec![]; // (id, root, path)
        let mut new: Vec<(i64, String)> = vec![];
        let mut restored_ids: Vec<i64> = vec![];
        for (p, (root, size, mtime)) in &disk {
            if *root < 0 {
                continue;
            }
            match db_rows.get(p) {
                Some((id, dsize, dmtime, status, _, _)) => {
                    if *dsize as u64 != *size || dmtime != mtime || *status == STATUS_UNREADABLE {
                        changed.push((*id, *root, p.clone()));
                    } else if *status != STATUS_OK {
                        restored_ids.push(*id);
                    }
                }
                None => new.push((*root, p.clone())),
            }
        }
        let gone: Vec<(String, i64)> = db_rows
            .iter()
            .filter(|(p, v)| !disk.contains_key(*p) && v.3 != STATUS_MISSING)
            .map(|(p, v)| (p.clone(), v.0))
            .collect();

        // 3. read tags for new + changed files (parallel)
        let work: Vec<String> = new.iter().map(|x| x.1.clone()).chain(changed.iter().map(|x| x.2.clone())).collect();
        let total = work.len();
        let done = std::sync::atomic::AtomicUsize::new(0);
        let results: Mutex<HashMap<String, FileRow>> = Mutex::new(HashMap::new());
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
        let last_emit = Mutex::new(Instant::now());
        std::thread::scope(|s| {
            let chunk = (total / threads).max(1);
            for part in work.chunks(chunk) {
                let cfg = &cfg;
                let results = &results;
                let done = &done;
                let last_emit = &last_emit;
                let ctx = &self.ctx;
                s.spawn(move || {
                    for p in part {
                        let row = read_file(Path::new(p), cfg);
                        results.lock().insert(p.clone(), row);
                        let d = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        let mut le = last_emit.lock();
                        if le.elapsed() > Duration::from_millis(250) {
                            *le = Instant::now();
                            ctx.event("scan.progress", json!({"phase": "reading", "done": d, "total": total}));
                        }
                    }
                });
            }
        });
        let mut results = results.into_inner();

        // 4. write: moves first (match new files against gone + stopped/missing entries)
        let mut candidates: Vec<(i64, Option<String>, Option<String>, String)> = vec![]; // id, fp, uuid, path
        let root_paths: HashMap<i64, String> = roots.iter().cloned().collect();
        for (p, id) in &gone {
            let v = &db_rows[p];
            candidates.push((*id, v.4.clone(), v.5.clone(), p.clone()));
        }
        {
            let mut st = c
                .prepare("SELECT id, fingerprint, uuid, path, root_id, status FROM files WHERE status IN (?1, ?2)")
                .unwrap();
            for r in st
                .query_map([STATUS_MISSING, STATUS_OFFLINE], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .unwrap()
                .flatten()
            {
                let eligible = if r.5 == STATUS_MISSING {
                    true
                } else {
                    // Entries of a stopped (removed) monitored folder may have
                    // moved to a newly added folder. Entries of a drive that is
                    // merely disconnected are still inside their monitored
                    // folder and come back at the same path, so leave those.
                    match root_paths.get(&r.4) {
                        None => true,
                        Some(rp) => !Path::new(&r.3).starts_with(Path::new(rp)),
                    }
                };
                if !eligible {
                    continue;
                }
                if !candidates.iter().any(|c: &(i64, Option<String>, Option<String>, String)| c.0 == r.0) {
                    candidates.push((r.0, r.1, r.2, r.3));
                }
            }
        }
        let tx = c.unchecked_transaction().unwrap();
        let mut used: HashSet<i64> = HashSet::new();
        let mut moved_from: HashSet<String> = HashSet::new();
        for (root, p) in &new {
            let Some(row) = results.get(p) else { continue };
            // exact content match first, then a unique UUID match
            let mut m = candidates
                .iter()
                .filter(|c| !used.contains(&c.0) && c.1.is_some() && c.1 == row.fingerprint)
                .map(|c| (c.0, c.3.clone()))
                .next();
            if m.is_none() {
                if let Some(u) = &row.uuid {
                    let hits: Vec<_> =
                        candidates.iter().filter(|c| !used.contains(&c.0) && c.2.as_ref() == Some(u)).collect();
                    if hits.len() == 1 {
                        m = Some((hits[0].0, hits[0].3.clone()));
                    }
                }
            }
            if let Some((id, old_path)) = m {
                used.insert(id);
                moved_from.insert(old_path);
                let _ = update_row(&tx, id, *root, row);
                rep.moved += 1;
            } else {
                let _ = insert_row(&tx, *root, row);
                rep.added += 1;
                if row.status == STATUS_UNREADABLE {
                    rep.unreadable += 1;
                }
            }
        }
        for (id, root, p) in &changed {
            if let Some(row) = results.remove(p) {
                let _ = update_row(&tx, *id, *root, &row);
                rep.updated += 1;
            }
        }
        for id in &restored_ids {
            let _ = tx.execute("UPDATE files SET status=0, missing_since=NULL WHERE id=?1", [id]);
            rep.restored += 1;
        }
        for (p, id) in &gone {
            if moved_from.contains(p) {
                continue;
            }
            let _ = tx.execute(
                "UPDATE files SET status=?1, missing_since=COALESCE(missing_since, ?2) WHERE id=?3",
                params![STATUS_MISSING, now(), id],
            );
            rep.missing += 1;
        }
        // repair duplicates left by older builds after a folder was removed and re-added elsewhere
        let merged = merge_detached_duplicates(&tx, &roots).unwrap_or(0);
        rep.moved += merged;
        let _ = tx.commit();
        if rep.moved + rep.added + rep.updated > 0 {
            // identities may have changed: keep cached totals consistent
            let _ = crate::db::rebuild_counts(&c);
            let _ = migrate_ratings(&c);
            let _ = crate::playlists::resolve_pending(&c);
        }
        let changed_any = rep.added + rep.updated + rep.moved + rep.missing + rep.restored + rep.offline > 0;
        self.ctx.event(
            "scan.progress",
            json!({"phase": "done", "done": total, "total": total, "report": rep, "ms": started.elapsed().as_millis() as u64, "full": full}),
        );
        if changed_any {
            self.ctx.event("library.changed", json!({"report": rep}));
            self.ctx.event("playlists.changed", json!({}));
        }
        rep
    }

    /// Re-checks one folder (and its subfolders) right away.
    pub fn rescan_path(self: &Arc<Self>, path: &str) -> anyhow::Result<()> {
        let roots = self.roots();
        let p = crate::paths::strip_verbatim(Path::new(path));
        let (rid, _) = roots
            .iter()
            .find(|(_, r)| p.starts_with(r))
            .ok_or_else(|| anyhow::anyhow!("this folder is not inside a monitored folder"))?;
        let rid = *rid;
        let me = self.clone();
        std::thread::spawn(move || {
            me.reconcile(&[(rid, p)], false);
        });
        Ok(())
    }

    /// Re-reads identity from the configured tag for every file (no file is written).
    pub fn reidentify(&self) -> anyhow::Result<usize> {
        let cfg = self.ctx.cfg.read().clone();
        let c = self.ctx.conn()?;
        let rows: Vec<(i64, String, String)> = {
            let mut st = c.prepare("SELECT id, tags_json, identity FROM files ORDER BY (status<>0), id")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
            r
        };
        let tx = c.unchecked_transaction()?;
        let mut n = 0;
        // the files themselves did not change, so playlists follow them to the new tag
        let mut renamed: HashMap<String, String> = HashMap::new();
        for (id, tj, old) in rows {
            let props: std::collections::BTreeMap<String, Vec<String>> = serde_json::from_str(&tj).unwrap_or_default();
            let td = ffi::TagData { ok: true, props, ..Default::default() };
            let u = uuid_from_tags(&td, &cfg);
            let new = identity_for(&u, id);
            tx.execute("UPDATE files SET uuid=?1, identity=?2 WHERE id=?3", params![u, new, id])?;
            if u.is_some() {
                // as in `update_row`: counts stored for the file itself move along
                tx.execute("UPDATE adjustments SET identity=?1, moved_from=?2 WHERE identity=?2", params![new, format!("f:{id}")])?;
            } else {
                // and come back with the old tag
                tx.execute("UPDATE adjustments SET identity=?1, moved_from=NULL WHERE moved_from=?1", [&new])?;
            }
            renamed.entry(old).or_insert(new);
            n += 1;
        }
        crate::playlists::follow(&tx, &renamed)?;
        migrate_ratings(&tx)?;
        tx.commit()?;
        crate::db::rebuild_counts(&c)?;
        self.ctx.event("library.changed", json!({"reidentified": n}));
        Ok(n)
    }

    pub fn restart_watcher(self: &Arc<Self>) {
        use notify::{RecursiveMode, Watcher};
        let pending = self.pending.clone();
        let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(ev.kind, notify::EventKind::Access(_)) {
                    return;
                }
                let mut p = pending.lock();
                for path in ev.paths {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    if name.starts_with(".mothtune-tmp") {
                        continue;
                    }
                    p.0.insert(path);
                }
                p.1 = Some(Instant::now());
            }
        });
        let mut w = match w {
            Ok(w) => w,
            Err(e) => {
                self.ctx.event("library.warning", json!({"message": format!("folder monitoring unavailable: {e}")}));
                return;
            }
        };
        for (_, r) in self.roots() {
            if let Err(e) = w.watch(Path::new(&r), RecursiveMode::Recursive) {
                self.ctx.event(
                    "library.warning",
                    json!({"message": format!("cannot monitor {r}: {e}. Changes will be picked up by rescans.")}),
                );
            }
        }
        *self.watcher.lock() = Some(w);
    }

    /// Background loop: applies debounced file-system events and periodic checks.
    pub fn run_background(self: Arc<Self>) {
        let mut last_full = Instant::now();
        let mut last_root_check = Instant::now();
        let mut root_state: HashMap<i64, bool> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let batch: Option<HashSet<PathBuf>> = {
                let mut p = self.pending.lock();
                match p.1 {
                    Some(t) if t.elapsed() > Duration::from_millis(1500) && !p.0.is_empty() => {
                        p.1 = None;
                        Some(std::mem::take(&mut p.0))
                    }
                    _ => None,
                }
            };
            if let Some(paths) = batch {
                let roots = self.roots();
                let mut subtrees: Vec<(i64, PathBuf)> = vec![];
                for path in paths {
                    let Some((rid, rpath)) = roots.iter().find(|(_, r)| path.starts_with(r)) else { continue };
                    // deepest existing directory containing the change
                    let mut d = if path.is_dir() { path.clone() } else { path.parent().map(|p| p.to_path_buf()).unwrap_or(path.clone()) };
                    while !d.is_dir() && d.starts_with(rpath) && d != Path::new(rpath) {
                        d = d.parent().map(|p| p.to_path_buf()).unwrap_or(PathBuf::from(rpath));
                    }
                    if !d.starts_with(rpath) {
                        d = PathBuf::from(rpath);
                    }
                    subtrees.push((*rid, d));
                }
                // collapse nested subtrees
                subtrees.sort_by(|a, b| a.1.cmp(&b.1));
                let mut merged: Vec<(i64, PathBuf)> = vec![];
                for s in subtrees {
                    if merged.last().map(|m| s.1.starts_with(&m.1)).unwrap_or(false) {
                        continue;
                    }
                    merged.push(s);
                }
                if !merged.is_empty() {
                    self.reconcile(&merged, false);
                }
            }
            // detect drives coming back / going away
            if last_root_check.elapsed() > Duration::from_secs(10) {
                last_root_check = Instant::now();
                let mut changed = false;
                for (id, p) in self.roots() {
                    let online = Path::new(&p).is_dir();
                    if let Some(prev) = root_state.insert(id, online) {
                        if prev != online {
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.restart_watcher();
                    self.scan_all();
                }
            }
            let interval = self.ctx.cfg.read().rescan_interval_min;
            if interval > 0 && last_full.elapsed() > Duration::from_secs(interval * 60) {
                last_full = Instant::now();
                self.scan_all();
            }
        }
    }
}

/// One-time upgrade of rows written by an older engine: recomputes sort keys
/// (accent folding, punctuation order) and every tag-derived column (';' as a
/// value separator) from the tag copy stored in the database. No file is read
/// or written; identities, ratings and statistics are untouched.
pub fn migrate_format(c: &Connection) -> anyhow::Result<usize> {
    let cur: i64 = c
        .query_row("SELECT value FROM meta WHERE key='lib_format'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    if cur >= LIB_FORMAT {
        return Ok(0);
    }
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut st = c.prepare("SELECT id, path, folder, filename, tags_json FROM files")?;
        let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.flatten().collect();
        r
    };
    let tx = c.unchecked_transaction()?;
    {
        let mut up = tx.prepare(
            "UPDATE files SET sort_key=?1, title=?2, artist=?3, album=?4, albumartist=?5, genre=?6, composer=?7, date=?8, year=?9,
             tracknumber=?10, totaltracks=?11, discnumber=?12, comment=?13, label=?14, rg_track_gain=?15, rg_track_peak=?16,
             rg_album_gain=?17, rg_album_peak=?18, has_lyrics=?19, tags_json=?20, search_text=?21 WHERE id=?22",
        )?;
        for (id, path, folder, filename, tj) in &rows {
            let mut props: std::collections::BTreeMap<String, Vec<String>> = serde_json::from_str(tj).unwrap_or_default();
            ffi::split_multi_values(&mut props);
            let mut row = FileRow { path: path.clone(), folder: folder.clone(), filename: filename.clone(), ..Default::default() };
            apply_tags(&mut row, &props);
            row.sort_key = sort_key(Path::new(path));
            up.execute(params![
                row.sort_key, row.title, row.artist, row.album, row.albumartist, row.genre, row.composer, row.date, row.year,
                row.tracknumber, row.totaltracks, row.discnumber, row.comment, row.label, row.rg[0], row.rg[1], row.rg[2], row.rg[3],
                row.has_lyrics as i64, row.tags_json, row.search_text, id
            ])?;
        }
    }
    tx.execute("INSERT INTO meta(key,value) VALUES('lib_format',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [LIB_FORMAT.to_string()])?;
    tx.commit()?;
    Ok(rows.len())
}

/// Earlier Windows builds stored canonical paths with the `\\?\` verbatim
/// prefix, which the file manager integration rejects. Strip it from roots,
/// files and folders (and refresh sort keys) so existing libraries are fixed
/// on startup. Conflicting rows are left untouched rather than failing.
pub fn migrate_verbatim_paths(c: &Connection) -> rusqlite::Result<usize> {
    let roots: Vec<(i64, String)> = {
        let mut st = c.prepare("SELECT id, path FROM roots")?;
        let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        r
    };
    let files: Vec<(i64, String, String)> = {
        let mut st = c.prepare("SELECT id, path, folder FROM files")?;
        let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
        r
    };
    let mut changed = 0usize;
    let tx = c.unchecked_transaction()?;
    for (id, path) in &roots {
        let clean = crate::paths::clean_stored_path(path);
        if clean != *path {
            changed += tx.execute("UPDATE OR IGNORE roots SET path=?1 WHERE id=?2", params![clean, id])?;
        }
    }
    {
        let mut up = tx.prepare("UPDATE OR IGNORE files SET path=?1, folder=?2, sort_key=?3 WHERE id=?4")?;
        for (id, path, folder) in &files {
            let clean = crate::paths::clean_stored_path(path);
            let clean_folder = crate::paths::clean_stored_path(folder);
            if clean != *path || clean_folder != *folder {
                changed += up.execute(params![clean, clean_folder, sort_key(Path::new(&clean)), id])?;
            }
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Path of a file relative to its monitored folder, with '/' separators
/// (the same on Windows and Linux; used to match libraries across machines).
pub fn relative_path(path: &str, root: &str) -> Option<String> {
    let rest = path.strip_prefix(root)?;
    let rest = rest.trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        return None;
    }
    Some(rest.replace('\\', "/"))
}

/// When a file without UUID (rated as 'f:<id>') gains a UUID, carry its rating
/// over to the UUID identity unless that identity already has its own rating,
/// or had one that was cleared.
pub fn migrate_ratings(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        r#"
        INSERT OR IGNORE INTO ratings(identity, rating)
          SELECT f.identity, r.rating FROM ratings r JOIN files f ON r.identity = 'f:' || f.id
          WHERE f.identity LIKE 'u:%' AND NOT EXISTS(SELECT 1 FROM rating_log l WHERE l.identity=f.identity);
        INSERT OR IGNORE INTO rating_log(identity, at)
          SELECT f.identity, l.at FROM rating_log l JOIN files f ON l.identity = 'f:' || f.id
          WHERE f.identity LIKE 'u:%';
        "#,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sort_key_keeps_hierarchy() {
        let a = sort_key(Path::new("/m/A/01 x.flac"));
        let b = sort_key(Path::new("/m/A/B/00 y.flac"));
        let c = sort_key(Path::new("/m/A/10 z.flac"));
        let d = sort_key(Path::new("/m/A/2 z.flac"));
        let e = sort_key(Path::new("/m/AB/1.flac"));
        assert!(a < c && c < b, "folder's own files before subfolders");
        assert!(d < c, "natural order");
        assert!(b < e, "A/B before AB");
    }

    /// Keys produced by src/lib/sortkey.ts (the folder tree) for the same
    /// names: both sides must stay identical or folders and tracks order differently.
    #[test]
    fn natural_keys_match_the_ui_port() {
        let cases = [
            ("Æxtra", "aextra"),
            ("Café del Mar", "cafe\u{3} del\u{3} mar"),
            ("cafe 2", "cafe\u{3} 000000000002"),
            ("Track 10", "track\u{3} 000000000010"),
            ("_Intro", "\u{3}_intro"),
            ("Øresund", "oresund"),
            ("Straße", "strasse"),
            ("İstanbul", "istanbul"),
            ("01 - Ünïcödé", "000000000001\u{3} \u{3}-\u{3} unicode"),
            ("(Live)", "\u{3}(live\u{3})"),
            ("ﬁnal", "ﬁnal"),
            ("Ⅻ Twelve", "ⅻ\u{3} twelve"),
            ("数字", "数字"),
            ("  spaced", "\u{3} \u{3} spaced"),
        ];
        for (name, key) in cases {
            assert_eq!(natural(name), key, "{name}");
        }
    }

    #[test]
    fn sort_key_folds_accents_like_the_folder_tree() {
        // "Æxtra" sorts as "aextra": before "Bob", as in the folder tree
        let ae = sort_key(Path::new("/m/P/Æxtra/1.flac"));
        let bob = sort_key(Path::new("/m/P/Bob/1.flac"));
        let zed = sort_key(Path::new("/m/P/Zed/1.flac"));
        assert!(ae < bob && bob < zed);
        assert_eq!(natural("Café"), natural("cafe"));
        assert_eq!(fold("Ærøskøbing Straße"), "aeroskobing strasse");
        // punctuation and spaces before digits and letters
        assert!(natural("_intro") < natural("01 a"));
        assert!(natural("01 a") < natural("a"));
        assert!(natural("a b") < natural("ab"));
        // a folder's own files still come before its subfolders
        let own = sort_key(Path::new("/m/P/zzz.flac"));
        assert!(own < ae);
    }

    #[test]
    fn semicolon_separates_values_except_in_free_text() {
        let mut props = std::collections::BTreeMap::new();
        props.insert("ARTIST".to_string(), vec!["Alpha; Beta".to_string(), "Gamma".to_string()]);
        props.insert("GENRE".to_string(), vec!["Rock;Pop;".to_string()]);
        props.insert("TITLE".to_string(), vec!["Love; Hate".to_string()]);
        props.insert("LYRICS".to_string(), vec!["a; b".to_string()]);
        ffi::split_multi_values(&mut props);
        assert_eq!(props["ARTIST"], vec!["Alpha", "Beta", "Gamma"]);
        assert_eq!(props["GENRE"], vec!["Rock", "Pop"]);
        assert_eq!(props["TITLE"], vec!["Love; Hate"]);
        assert_eq!(props["LYRICS"], vec!["a; b"]);
        let mut row = FileRow { filename: "x.flac".into(), folder: "/m/Café".into(), ..Default::default() };
        apply_tags(&mut row, &props);
        assert_eq!(row.artist.as_deref(), Some("Alpha; Beta; Gamma"));
        assert!(row.search_text.contains("cafe"), "accent-free copy for search");
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_paths_migration_strips_prefix() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        c.execute(r"INSERT INTO roots(id,path,added_at) VALUES(1,'\\?\C:\Music',0)", []).unwrap();
        c.execute(
            r"INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity) VALUES(1,1,'\\?\C:\Music\A\a.flac','\\?\C:\Music\A','a.flac','old','f:1')",
            [],
        )
        .unwrap();
        assert_eq!(migrate_verbatim_paths(&c).unwrap(), 2);
        let root: String = c.query_row("SELECT path FROM roots WHERE id=1", [], |r| r.get(0)).unwrap();
        assert_eq!(root, r"C:\Music");
        let (path, folder, sk): (String, String, String) =
            c.query_row("SELECT path, folder, sort_key FROM files WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(path, r"C:\Music\A\a.flac");
        assert_eq!(folder, r"C:\Music\A");
        assert_eq!(sk, sort_key(Path::new(r"C:\Music\A\a.flac")));
        assert_eq!(migrate_verbatim_paths(&c).unwrap(), 0);
    }

    #[test]
    fn migration_rederives_columns_from_stored_tags() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        c.execute(
            "INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity,tags_json) VALUES(1,1,'/m/Æ/a.flac','/m/Æ','a.flac','old','f:1',?1)",
            [r#"{"ARTIST":["A; B"],"TITLE":["T"]}"#],
        )
        .unwrap();
        assert_eq!(migrate_format(&c).unwrap(), 1);
        let (artist, tj, sk): (String, String, String) =
            c.query_row("SELECT artist, tags_json, sort_key FROM files WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(artist, "A; B");
        assert!(tj.contains(r#"["A","B"]"#));
        assert_eq!(sk, sort_key(Path::new("/m/Æ/a.flac")));
        assert_eq!(migrate_format(&c).unwrap(), 0, "runs once");
    }

    #[test]
    fn relative_paths_are_portable() {
        assert_eq!(relative_path("D:\\Music\\A\\b.flac", "D:\\Music").as_deref(), Some("A/b.flac"));
        assert_eq!(relative_path("/home/u/Music/A/b.flac", "/home/u/Music").as_deref(), Some("A/b.flac"));
    }

    fn move_test_setup(name: &str, no_uuid: bool) -> (Arc<Ctx>, Arc<Library>, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("mothtune-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join("old");
        let new = base.join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/t.flac");
        std::fs::copy(&fixture, old.join("track.flac")).unwrap();
        std::fs::copy(&fixture, new.join("track.flac")).unwrap();
        let ctx = Ctx::new(base.join("data").join("library.db"), Arc::new(|_, _| {})).unwrap();
        if no_uuid {
            ctx.cfg.write().uuid_tag = "NO_SUCH_TAG".into();
        }
        let lib = Library::new(ctx.clone());
        (ctx, lib, old, new)
    }

    /// Choosing another UUID tag: tracks that gain a UUID keep what was stored
    /// for the file itself, and switching back brings the old identity back.
    #[test]
    fn changing_the_uuid_tag_keeps_personal_data() {
        let (ctx, lib, _, _) = move_test_setup("uuid-tag", true);
        let id = "3f2a1b4c-1111-4222-8333-444455556666";
        ctx.db
            .lock()
            .execute_batch(&format!(
                r#"INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity,tags_json) VALUES(1,1,'/m/a.flac','/m','a.flac','a','f:1','{{"MYID":["{id}"]}}');
                   INSERT INTO ratings(identity,rating) VALUES('f:1',4);
                   INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(1,NULL,100,'2026-01-01','2026-01');
                   INSERT INTO playlist_items(playlist_id,pos,identity) VALUES(1,0,'f:1');
                   INSERT INTO adjustments(identity,month,delta,kind,created_at) VALUES('f:1','2026-01',2,'manual',0);"#
            ))
            .unwrap();
        let state = || -> (String, i64, i64, String) {
            ctx.db
                .lock()
                .query_row(
                    "SELECT identity, COALESCE((SELECT rating FROM ratings r WHERE r.identity=f.identity),0),
                     COALESCE((SELECT total FROM counts c WHERE c.identity=f.identity),0), (SELECT identity FROM playlist_items) FROM files f",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap()
        };
        let known = (format!("u:{id}"), 4, 3, format!("u:{id}"));
        ctx.cfg.write().uuid_tag = " myid ".into();
        lib.reidentify().unwrap();
        assert_eq!(state(), known);
        ctx.cfg.write().uuid_tag = "NO_SUCH_TAG".into();
        lib.reidentify().unwrap();
        // back without one: everything the file had before is there again
        assert_eq!(state(), ("f:1".into(), 4, 3, "f:1".into()));
        // what belongs to the UUID itself stays with it
        let c = ctx.db.lock();
        c.execute("INSERT INTO adjustments(identity,month,delta,kind,created_at) VALUES(?1,'2026-02',5,'manual',0)", [format!("u:{id}")]).unwrap();
        drop(c);
        lib.reidentify().unwrap();
        assert_eq!(state().2, 3);
        ctx.db.lock().execute("DELETE FROM adjustments WHERE month='2026-02'", []).unwrap();
        ctx.cfg.write().uuid_tag = "MYID".into();
        lib.reidentify().unwrap();
        assert_eq!(state(), known);
    }

    fn insert_root(ctx: &Ctx, path: &Path) -> i64 {
        let c = ctx.db.lock();
        c.execute("INSERT INTO roots(path,added_at) VALUES(?1,0)", [path.to_string_lossy()]).unwrap();
        c.last_insert_rowid()
    }

    /// Removing the old monitored folder and adding the new location must
    /// re-attach the moved files to their original entries (same id, so
    /// playlists, plays and ratings follow) instead of leaving the old entries
    /// offline next to new duplicates.
    #[test]
    fn moving_folder_keeps_entry_and_personal_data() {
        let (ctx, lib, old, new) = move_test_setup("move-reattach", false);
        let old_root = insert_root(&ctx, &old);
        let r1 = lib.reconcile(&[(old_root, old.clone())], true);
        assert_eq!((r1.added, r1.moved), (1, 0));
        let (id, identity): (i64, String) = ctx
            .db
            .lock()
            .query_row("SELECT id, identity FROM files", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        {
            let c = ctx.db.lock();
            c.execute("INSERT INTO playlist_items(playlist_id,pos,identity) VALUES(1,0,?1)", [&identity]).unwrap();
            c.execute("INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(?1,NULL,100,'2026-01-01','2026-01')", [id]).unwrap();
            c.execute("INSERT INTO ratings(identity,rating) VALUES(?1,5)", [&identity]).unwrap();
        }
        lib.remove_root(old_root, false).unwrap();
        // adding the new folder may reuse the deleted root id
        let new_root = insert_root(&ctx, &new);
        let r2 = lib.reconcile(&[(new_root, new.clone())], true);
        assert_eq!(r2.moved, 1, "moved file reattaches to its old entry");
        assert_eq!(r2.added, 0, "no duplicate entry is created");
        let c = ctx.db.lock();
        let (count, path, status, id2, identity2): (i64, String, i64, i64, String) = c
            .query_row("SELECT (SELECT COUNT(*) FROM files), path, status, id, identity FROM files", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap();
        assert_eq!((count, status, id2), (1, 0, id));
        assert_eq!(path, new.join("track.flac").to_string_lossy());
        assert_eq!(identity2, identity);
        let pl: i64 = c.query_row("SELECT f.id FROM playlist_items i JOIN files f ON f.identity=i.identity", [], |r| r.get(0)).unwrap();
        let play: i64 = c.query_row("SELECT file_id FROM plays", [], |r| r.get(0)).unwrap();
        let rating: i64 = c.query_row("SELECT rating FROM ratings WHERE identity=?1", [&identity], |r| r.get(0)).unwrap();
        assert_eq!((pl, play, rating), (id, id, 5));
    }

    /// Libraries already affected by the old behaviour (old offline entry plus
    /// a new available duplicate) are repaired on the next scan.
    #[test]
    fn existing_offline_duplicate_is_merged_into_available_entry() {
        let (ctx, lib, old, new) = move_test_setup("move-merge", true);
        let old_root = insert_root(&ctx, &old);
        lib.reconcile(&[(old_root, old.clone())], true);
        let old_id: i64 = ctx.db.lock().query_row("SELECT id FROM files", [], |r| r.get(0)).unwrap();
        {
            let c = ctx.db.lock();
            c.execute("INSERT INTO playlist_items(playlist_id,pos,identity) VALUES(1,0,?1)", [format!("f:{old_id}")]).unwrap();
            c.execute("INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(?1,NULL,100,'2026-01-01','2026-01')", [old_id]).unwrap();
            c.execute("INSERT INTO history(file_id,ts) VALUES(?1,100)", [old_id]).unwrap();
            c.execute("INSERT INTO ratings(identity,rating) VALUES(?1,4)", [format!("f:{old_id}")]).unwrap();
            c.execute(
                "INSERT INTO adjustments(identity,month,delta,kind,created_at) VALUES(?1,'2026-01',2,'manual',0)",
                [format!("f:{old_id}")],
            )
            .unwrap();
        }
        lib.remove_root(old_root, false).unwrap();
        let new_root = insert_root(&ctx, &new);
        let cfg = ctx.cfg.read().clone();
        let row = read_file(&new.join("track.flac"), &cfg);
        let new_id = insert_row(&ctx.db.lock(), new_root, &row).unwrap();
        let r = lib.reconcile(&[(new_root, new.clone())], true);
        assert_eq!(r.moved, 1);
        let c = ctx.db.lock();
        let (count, only_id, status): (i64, i64, i64) = c
            .query_row("SELECT COUNT(*), MAX(id), MAX(status) FROM files", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((count, only_id, status), (1, new_id, 0));
        let pl: i64 = c.query_row("SELECT f.id FROM playlist_items i JOIN files f ON f.identity=i.identity", [], |r| r.get(0)).unwrap();
        let play: i64 = c.query_row("SELECT file_id FROM plays", [], |r| r.get(0)).unwrap();
        let hist: i64 = c.query_row("SELECT file_id FROM history", [], |r| r.get(0)).unwrap();
        let rating: i64 = c.query_row("SELECT rating FROM ratings WHERE identity=?1", [format!("f:{new_id}")], |r| r.get(0)).unwrap();
        let adj: i64 = c
            .query_row("SELECT delta FROM adjustments WHERE identity=?1", [format!("f:{new_id}")], |r| r.get(0))
            .unwrap();
        assert_eq!((pl, play, hist, rating, adj), (new_id, new_id, new_id, 4, 2));
    }

    /// Files on a drive that is merely disconnected stay offline entries and
    /// are not mistaken for moves when identical files appear elsewhere.
    #[test]
    fn disconnected_root_entries_are_not_move_candidates() {
        let (ctx, lib, old, new) = move_test_setup("move-disconnected", false);
        let old_root = insert_root(&ctx, &old);
        lib.reconcile(&[(old_root, old.clone())], true);
        std::fs::remove_dir_all(&old).unwrap();
        let r = lib.reconcile(&[(old_root, old.clone())], true);
        assert_eq!(r.offline, 1);
        let new_root = insert_root(&ctx, &new);
        let r2 = lib.reconcile(&[(new_root, new.clone())], true);
        assert_eq!((r2.added, r2.moved), (1, 0), "disconnected root stays offline");
        let offline: i64 = ctx.db.lock().query_row("SELECT COUNT(*) FROM files WHERE status=2", [], |r| r.get(0)).unwrap();
        assert_eq!(offline, 1);
    }
}
