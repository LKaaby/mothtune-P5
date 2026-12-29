//! Listening statistics, manual play-count editing and historical imports.
//!
//! Every count is derived from two append-only tables: `plays` (one row per
//! automatically counted play, with its timestamp) and `adjustments` (signed
//! monthly deltas from manual edits and imports). Monthly and lifetime totals
//! are therefore always consistent: lifetime = sum of all months (plus the
//! special month "undated" for lifetime-only edits).
use crate::playlists::{self, SyncMode, SyncPlaylist};
use crate::db::{now, EVENTS_SQL, IDENTITY_FILE_SQL, LOCAL_EVENTS_SQL, PLAY_IDENTITY_SQL};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const UNDATED: &str = "undated";

#[derive(Debug, Clone, Deserialize)]
pub struct Range {
    pub from: String, // YYYY-MM-DD
    pub to: String,   // YYYY-MM-DD (inclusive)
}

fn ev_cte(range: Option<&Range>) -> (String, Vec<String>) {
    match range {
        Some(r) => (
            format!(
                "WITH ev AS (SELECT * FROM ({EVENTS_SQL}) WHERE (day IS NOT NULL AND day BETWEEN ?1 AND ?2) OR (day IS NULL AND month BETWEEN substr(?1,1,7) AND substr(?2,1,7))), idf AS ({IDENTITY_FILE_SQL}) "
            ),
            vec![r.from.clone(), r.to.clone()],
        ),
        None => (format!("WITH ev AS ({EVENTS_SQL}), idf AS ({IDENTITY_FILE_SQL}) "), vec![]),
    }
}

fn q_values(c: &Connection, sql: &str, p: &[String], f: impl Fn(&rusqlite::Row) -> rusqlite::Result<Value>) -> anyhow::Result<Vec<Value>> {
    let mut st = c.prepare(sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(p.iter()), |r| f(r))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// Automatic plays per day from this device and from synced ones.
/// Manual edits and imports only carry months, so they stay out of daily charts.
fn daily_timeline(c: &Connection, range: &Range) -> anyhow::Result<Vec<Value>> {
    let sql = format!(
        "WITH d AS (
           SELECT {PLAY_IDENTITY_SQL} AS identity, p.day AS day, 1 AS n
           FROM plays p LEFT JOIN files f ON f.id=p.file_id
           UNION ALL
           SELECT identity, day, plays AS n FROM sync_daily
         ), idf AS ({IDENTITY_FILE_SQL})
         SELECT d.day AS k, SUM(d.n), SUM(d.n*COALESCE(f.duration,0))
         FROM d LEFT JOIN idf ON idf.identity=d.identity LEFT JOIN files f ON f.id=idf.file_id
         WHERE d.day BETWEEN ?1 AND ?2 AND d.n<>0
         GROUP BY d.day ORDER BY d.day"
    );
    q_values(
        c,
        &sql,
        &[range.from.clone(), range.to.clone()],
        |r| Ok(json!({"key": r.get::<_, String>(0)?, "plays": r.get::<_, i64>(1)?, "seconds": r.get::<_, f64>(2)?})),
    )
}

fn daily_counts(c: &Connection, range: &Range) -> anyhow::Result<Vec<(String, i64)>> {
    let sql = format!(
        "WITH d AS (
           SELECT {PLAY_IDENTITY_SQL} AS identity, p.day AS day, 1 AS n
           FROM plays p LEFT JOIN files f ON f.id=p.file_id
           UNION ALL
           SELECT identity, day, plays AS n FROM sync_daily
         )
         SELECT day, SUM(n) FROM d
         WHERE day BETWEEN ?1 AND ?2 AND n<>0
         GROUP BY day HAVING SUM(n)>0 ORDER BY day"
    );
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map(params![range.from, range.to], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Summary + charts for a date range (None = all time).
pub fn overview(c: &Connection, range: Option<&Range>, top_n: i64) -> anyhow::Result<Value> {
    let (cte, p) = ev_cte(range);
    let totals: (i64, f64, i64) = c.query_row(
        &format!(
            "{cte} SELECT COALESCE(SUM(ev.n),0), COALESCE(SUM(ev.n * COALESCE(f.duration,0)),0), COUNT(DISTINCT CASE WHEN ev.n>0 THEN ev.identity END)
             FROM ev LEFT JOIN idf ON idf.identity=ev.identity LEFT JOIN files f ON f.id=idf.file_id"
        ),
        rusqlite::params_from_iter(p.iter()),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let top_tracks = q_values(
        c,
        &format!(
            "{cte} SELECT ev.identity, SUM(ev.n) AS plays, idf.file_id, f.title, f.artist, f.filename, f.duration
             FROM ev LEFT JOIN idf ON idf.identity=ev.identity LEFT JOIN files f ON f.id=idf.file_id
             GROUP BY ev.identity HAVING plays>0 ORDER BY plays DESC LIMIT {top_n}"
        ),
        &p,
        |r| {
            Ok(json!({"identity": r.get::<_, String>(0)?, "plays": r.get::<_, i64>(1)?, "file_id": r.get::<_, Option<i64>>(2)?,
                       "title": r.get::<_, Option<String>>(3)?, "artist": r.get::<_, Option<String>>(4)?,
                       "filename": r.get::<_, Option<String>>(5)?, "duration": r.get::<_, Option<f64>>(6)?}))
        },
    )?;
    let group = |col: &str| -> anyhow::Result<Vec<Value>> {
        q_values(
            c,
            &format!(
                "{cte} SELECT COALESCE(NULLIF({col},''),'Unknown') AS k, SUM(ev.n) AS plays, SUM(ev.n*COALESCE(f.duration,0)) AS secs, COUNT(DISTINCT ev.identity)
                 FROM ev LEFT JOIN idf ON idf.identity=ev.identity LEFT JOIN files f ON f.id=idf.file_id
                 GROUP BY k HAVING plays>0 ORDER BY plays DESC LIMIT {top_n}"
            ),
            &p,
            |r| Ok(json!({"name": r.get::<_, String>(0)?, "plays": r.get::<_, i64>(1)?, "seconds": r.get::<_, f64>(2)?, "tracks": r.get::<_, i64>(3)?})),
        )
    };
    // artists and genres hold ';'-separated values: every value gets the plays
    let group_split = |col: &str| -> anyhow::Result<Vec<Value>> {
        let mut st = c.prepare(&format!(
            "{cte} SELECT ev.identity, SUM(ev.n), SUM(ev.n*COALESCE(f.duration,0)), {col}
             FROM ev LEFT JOIN idf ON idf.identity=ev.identity LEFT JOIN files f ON f.id=idf.file_id GROUP BY ev.identity"
        ))?;
        let rows = st.query_map(rusqlite::params_from_iter(p.iter()), |r| {
            Ok((r.get::<_, i64>(1)?, r.get::<_, f64>(2)?, r.get::<_, Option<String>>(3)?))
        })?;
        let mut agg: HashMap<String, (String, i64, f64, i64)> = HashMap::new();
        for (plays, secs, val) in rows.flatten() {
            if plays <= 0 {
                continue;
            }
            let mut names: Vec<String> = val.as_deref().map(crate::ffi::split_value).unwrap_or_default();
            if names.is_empty() {
                names.push("Unknown".into());
            }
            let mut seen = HashSet::new();
            for n in names {
                if !seen.insert(n.to_lowercase()) {
                    continue;
                }
                let e = agg.entry(n.to_lowercase()).or_insert((n.clone(), 0, 0.0, 0));
                e.1 += plays;
                e.2 += secs;
                e.3 += 1;
            }
        }
        let mut v: Vec<(String, i64, f64, i64)> = agg.into_values().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        Ok(v.into_iter().take(top_n.max(0) as usize).map(|(n, p, s, t)| json!({"name": n, "plays": p, "seconds": s, "tracks": t})).collect())
    };
    let top_artists = group_split("f.artist")?;
    let top_genres = group_split("f.genre")?;
    let top_folders = group("f.folder")?;
    // timeline: daily for short ranges (plays only carry days), monthly otherwise
    let daily = range
        .map(|r| {
            let a = chrono::NaiveDate::parse_from_str(&r.from, "%Y-%m-%d");
            let b = chrono::NaiveDate::parse_from_str(&r.to, "%Y-%m-%d");
            matches!((a, b), (Ok(a), Ok(b)) if (b - a).num_days() <= 62)
        })
        .unwrap_or(false);
    let timeline = if daily {
        match range {
            Some(r) => daily_timeline(c, r)?,
            None => vec![],
        }
    } else {
        q_values(
            c,
            &format!(
                "{cte} SELECT ev.month AS k, SUM(ev.n), SUM(ev.n*COALESCE(f.duration,0))
                 FROM ev LEFT JOIN idf ON idf.identity=ev.identity LEFT JOIN files f ON f.id=idf.file_id
                 WHERE ev.month<>'undated' GROUP BY k ORDER BY k"
            ),
            &p,
            |r| Ok(json!({"key": r.get::<_, String>(0)?, "plays": r.get::<_, i64>(1)?, "seconds": r.get::<_, f64>(2)?})),
        )?
    };
    // hour-of-day / weekday habits (automatic plays only: they have exact times)
    let habits = if let Some(r) = range {
        q_values(
            c,
            "SELECT CAST(strftime('%w', ts, 'unixepoch', 'localtime') AS INTEGER), CAST(strftime('%H', ts, 'unixepoch', 'localtime') AS INTEGER), COUNT(*)
             FROM plays WHERE day BETWEEN ?1 AND ?2 GROUP BY 1,2",
            &[r.from.clone(), r.to.clone()],
            |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?])),
        )?
    } else {
        q_values(
            c,
            "SELECT CAST(strftime('%w', ts, 'unixepoch', 'localtime') AS INTEGER), CAST(strftime('%H', ts, 'unixepoch', 'localtime') AS INTEGER), COUNT(*) FROM plays GROUP BY 1,2",
            &[],
            |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?])),
        )?
    };
    Ok(json!({
        "plays": totals.0,
        "seconds": totals.1,
        "tracks": totals.2,
        "top_tracks": top_tracks,
        "top_artists": top_artists,
        "top_genres": top_genres,
        "top_folders": top_folders,
        "timeline": timeline,
        "timeline_unit": if daily { "day" } else { "month" },
        "habits": habits,
    }))
}

/// A personal recap for a period: totals, favourites, discoveries, streaks.
pub fn recap(c: &Connection, range: &Range) -> anyhow::Result<Value> {
    let mut ov = overview(c, Some(range), 10)?;
    // discoveries: identities whose first ever event falls inside the range
    let first = q_values(
        c,
        &format!(
            "WITH ev AS ({EVENTS_SQL}), idf AS ({IDENTITY_FILE_SQL}),
             firsts AS (SELECT identity, MIN(COALESCE(day, month || '-01')) AS first FROM ev WHERE month<>'undated' GROUP BY identity)
             SELECT firsts.identity, idf.file_id, f.title, f.artist, f.filename FROM firsts
             LEFT JOIN idf ON idf.identity=firsts.identity LEFT JOIN files f ON f.id=idf.file_id
             WHERE first BETWEEN ?1 AND ?2 LIMIT 500"
        ),
        &[range.from.clone(), range.to.clone()],
        |r| Ok(json!({"identity": r.get::<_, String>(0)?, "file_id": r.get::<_, Option<i64>>(1)?, "title": r.get::<_, Option<String>>(2)?, "artist": r.get::<_, Option<String>>(3)?, "filename": r.get::<_, Option<String>>(4)?})),
    )?;
    let daily = daily_counts(c, range)?;
    let days: Vec<String> = daily.iter().map(|(day, _)| day.clone()).collect();
    let mut streak = 0;
    let mut best = 0;
    let mut prev: Option<chrono::NaiveDate> = None;
    for d in &days {
        if let Ok(nd) = chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d") {
            streak = match prev {
                Some(p) if (nd - p).num_days() == 1 => streak + 1,
                _ => 1,
            };
            best = best.max(streak);
            prev = Some(nd);
        }
    }
    let mut busiest: Option<(String, i64)> = None;
    for (day, n) in &daily {
        if *n > 0 && busiest.as_ref().map(|b| *n > b.1).unwrap_or(true) {
            busiest = Some((day.clone(), *n));
        }
    }
    ov["discoveries"] = json!(first.len());
    ov["discovery_list"] = json!(first.into_iter().take(20).collect::<Vec<_>>());
    ov["active_days"] = json!(days.len());
    ov["longest_streak"] = json!(best);
    ov["busiest_day"] = json!(busiest.map(|b| json!({"day": b.0, "plays": b.1})));
    Ok(ov)
}

/// Monthly breakdown for one identity (for the play-count editor).
pub fn months_for(c: &Connection, identity: &str) -> anyhow::Result<Value> {
    let mut st = c.prepare(&format!("SELECT month, SUM(n) FROM ({EVENTS_SQL}) WHERE identity=?1 GROUP BY month ORDER BY month"))?;
    let rows: Vec<Value> = st
        .query_map([identity], |r| Ok(json!({"month": r.get::<_, String>(0)?, "plays": r.get::<_, i64>(1)?})))?
        .filter_map(|r| r.ok())
        .collect();
    let total: i64 = rows.iter().map(|r| r["plays"].as_i64().unwrap_or(0)).sum();
    let mut auto_st = c.prepare(
        "SELECT p.month, COUNT(*) FROM plays p LEFT JOIN files f ON f.id=p.file_id
         WHERE (CASE WHEN COALESCE(NULLIF(p.uuid,''), NULLIF(f.uuid,'')) IS NOT NULL THEN 'u:' || COALESCE(NULLIF(p.uuid,''), f.uuid) ELSE 'f:' || p.file_id END)=?1 GROUP BY p.month",
    )?;
    let auto: BTreeMap<String, i64> = auto_st.query_map([identity], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|r| r.ok()).collect();
    Ok(json!({"identity": identity, "months": rows, "total": total, "automatic": auto}))
}

fn month_total(c: &Connection, identity: &str, month: &str) -> i64 {
    c.query_row(&format!("SELECT COALESCE(SUM(n),0) FROM ({EVENTS_SQL}) WHERE identity=?1 AND month=?2"), params![identity, month], |r| r.get(0))
        .unwrap_or(0)
}

fn identities_for(c: &Connection, file_ids: &[i64]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for id in file_ids {
        if let Ok(i) = c.query_row("SELECT identity FROM files WHERE id=?1", [id], |r| r.get::<_, String>(0)) {
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    out
}

/// Manual edit. mode: "add" (delta, may be negative) or "set" (exact value)
/// for a month (YYYY-MM or "undated"). Never lets a month drop below zero.
pub fn edit_counts(c: &Connection, file_ids: &[i64], month: &str, mode: &str, value: i64) -> anyhow::Result<usize> {
    if month != UNDATED && chrono::NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").is_err() {
        anyhow::bail!("invalid month {month}");
    }
    let ids = identities_for(c, file_ids);
    let tx = c.unchecked_transaction()?;
    let mut n = 0;
    for ident in &ids {
        let cur = month_total(&tx, ident, month);
        let delta = match mode {
            "set" => value.max(0) - cur,
            _ => value.max(-cur),
        };
        if delta != 0 {
            tx.execute(
                "INSERT INTO adjustments(identity, month, delta, kind, created_at) VALUES(?1,?2,?3,'manual',?4)",
                params![ident, month, delta, now()],
            )?;
            n += 1;
        }
    }
    tx.commit()?;
    crate::db::rebuild_counts(c)?;
    Ok(n)
}

/// Sets lifetime totals: the difference goes to the "undated" bucket so that
/// monthly history stays untouched and lifetime = sum of months + undated.
pub fn set_lifetime(c: &Connection, file_ids: &[i64], value: i64) -> anyhow::Result<usize> {
    let ids = identities_for(c, file_ids);
    let tx = c.unchecked_transaction()?;
    let mut n = 0;
    for ident in &ids {
        let total: i64 = tx
            .query_row(&format!("SELECT COALESCE(SUM(n),0) FROM ({EVENTS_SQL}) WHERE identity=?1"), [ident], |r| r.get(0))
            .unwrap_or(0);
        let undated = month_total(&tx, ident, UNDATED);
        let mut delta = value.max(0) - total;
        if undated + delta < 0 {
            delta = -undated; // cannot remove dated plays from the lifetime bucket
        }
        if delta != 0 {
            tx.execute(
                "INSERT INTO adjustments(identity, month, delta, kind, created_at) VALUES(?1,?2,?3,'manual',?4)",
                params![ident, UNDATED, delta, now()],
            )?;
            n += 1;
        }
    }
    tx.commit()?;
    crate::db::rebuild_counts(c)?;
    Ok(n)
}

// ------------------------------------------------------------------ imports

#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportRecord {
    /// Track UUID (preferred key).
    pub uuid: Option<String>,
    /// Path relative to the monitored folder, '/' separated (fallback key).
    pub path: Option<String>,
    pub month: String,
    pub plays: i64,
    pub line: usize,
    #[serde(skip)]
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImportPreview {
    pub source_name: String,
    pub file_hash: String,
    pub records: Vec<ImportRecord>,
    pub errors: Vec<String>,
    /// Written by another Mothtune ("Export play counts"): monthly totals.
    pub own_export: bool,
    pub playlists: Vec<SyncPlaylist>,
    /// Installation that wrote the file (only for plays counted there).
    pub device_id: Option<String>,
}

/// "YYYY-MM" or "undated".
pub fn valid_month(m: &str) -> bool {
    norm_month(None, Some(&json!(m))).as_deref() == Some(m)
}

fn norm_month(year: Option<&Value>, month: Option<&Value>) -> Option<String> {
    let m = month?;
    if let Some(s) = m.as_str() {
        let s = s.trim();
        if s.eq_ignore_ascii_case(UNDATED) {
            return Some(UNDATED.to_string());
        }
        if s.len() == 7 && s.as_bytes()[4] == b'-' {
            return chrono::NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").ok().map(|_| s.to_string());
        }
    }
    let mi: i64 = match m {
        Value::Number(n) => n.as_i64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    let yi: i64 = match year? {
        Value::Number(n) => n.as_i64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    ((1..=12).contains(&mi) && (1900..=2200).contains(&yi)).then(|| format!("{yi:04}-{mi:02}"))
}

pub fn norm_uuid(s: Option<&str>) -> Option<String> {
    s.map(|s| s.trim().trim_start_matches('{').trim_end_matches('}').to_lowercase()).filter(|s| !s.is_empty())
}

pub fn norm_path(s: Option<&str>) -> Option<String> {
    s.map(|s| s.trim().replace('\\', "/").trim_start_matches('/').to_string()).filter(|s| !s.is_empty())
}

/// Maps imported tracks onto this library: by UUID first, then by the path
/// inside the monitored folder (identical on Windows and Linux copies).
pub struct Resolver {
    /// normalised UUID -> identity
    uuids: HashMap<String, String>,
    /// lower-case relative path -> (identity, title)
    paths: HashMap<String, (String, Option<String>)>,
}

pub enum Resolved {
    Matched(String),
    UnknownUuid(String),
    Unmatched,
}

impl Resolver {
    pub fn new(c: &Connection) -> anyhow::Result<Resolver> {
        let mut uuids = HashMap::new();
        let mut st = c.prepare("SELECT DISTINCT uuid FROM files WHERE uuid IS NOT NULL AND identity LIKE 'u:%'")?;
        for u in st.query_map([], |r| r.get::<_, String>(0))?.flatten() {
            if let Some(n) = norm_uuid(Some(&u)) {
                uuids.insert(n, format!("u:{u}"));
            }
        }
        let mut paths = HashMap::new();
        let mut st = c.prepare("SELECT f.path, r.path, f.identity, f.title FROM files f JOIN roots r ON r.id=f.root_id ORDER BY (f.status<>0), f.id")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?)))?;
        for (fp, rp, ident, title) in rows.flatten() {
            if let Some(rel) = crate::library::relative_path(&fp, &rp) {
                paths.entry(rel.to_lowercase()).or_insert((ident, title));
            }
        }
        Ok(Resolver { uuids, paths })
    }

    fn knows(&self, uuid: Option<&str>) -> bool {
        uuid.map(|u| self.uuids.contains_key(u)).unwrap_or(false)
    }

    /// Expects values cleaned by `norm_uuid` / `norm_path`.
    pub fn resolve_keys(&self, uuid: Option<&str>, path: Option<&str>, title: Option<&str>) -> Resolved {
        if let Some(ident) = uuid.and_then(|u| self.uuids.get(u)) {
            return Resolved::Matched(ident.clone());
        }
        if let Some((ident, here)) = path.and_then(|p| self.paths.get(&p.to_lowercase())) {
            // Same place but another UUID: usually the same track tagged
            // separately on each computer. A different title says otherwise.
            let other_track = uuid.is_some()
                && ident.starts_with("u:")
                && matches!((title, here), (Some(a), Some(b)) if a.trim().to_lowercase() != b.trim().to_lowercase());
            if !other_track {
                return Resolved::Matched(ident.clone());
            }
        }
        match uuid {
            Some(u) => Resolved::UnknownUuid(u.to_string()),
            None => Resolved::Unmatched,
        }
    }

    fn resolve(&self, r: &ImportRecord) -> Resolved {
        self.resolve_keys(r.uuid.as_deref(), r.path.as_deref(), r.title.as_deref())
    }
}

/// Parses CSV (`uuid,year,month,plays` or `uuid,month,plays` with YYYY-MM) or JSON
/// (`[{uuid, year, month, plays}]` or `{source, records:[...]}`).
pub fn parse_import(path: &str) -> anyhow::Result<ImportPreview> {
    let bytes = std::fs::read(path)?;
    let mut h: u64 = 1469598103934665603;
    for b in &bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    let text = String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string();
    let mut records = vec![];
    let mut errors = vec![];
    let mut source_name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let trimmed = text.trim_start();
    let mut own_export = false;
    let mut lists = vec![];
    let mut device_id = None;
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        let v: Value = serde_json::from_str(&text)?;
        own_export = v.get("format").and_then(|f| f.as_str()) == Some("mothtune-playcounts");
        if v["scope"] == "local" {
            device_id = v["device"].as_str().map(String::from);
        }
        let (l, e) = playlists::parse_sync(v.get("playlists"));
        lists = l;
        errors.extend(e);
        let arr = if let Some(a) = v.as_array() {
            a.clone()
        } else {
            if let Some(s) = v.get("source").and_then(|s| s.as_str()) {
                source_name = s.to_string();
            }
            v.get("records").and_then(|r| r.as_array()).cloned().unwrap_or_default()
        };
        for (i, r) in arr.iter().enumerate() {
            let uuid = norm_uuid(r.get("uuid").and_then(|u| u.as_str()));
            let path = norm_path(r.get("path").and_then(|u| u.as_str()));
            let month = norm_month(r.get("year"), r.get("month"));
            let plays = r.get("plays").or(r.get("count")).and_then(|p| p.as_i64().or_else(|| p.as_str().and_then(|s| s.trim().parse().ok())));
            match (month, plays) {
                (Some(m), Some(p)) if (uuid.is_some() || path.is_some()) && p >= 0 => {
                    let title = r.get("title").and_then(|t| t.as_str()).map(String::from);
                    records.push(ImportRecord { uuid, path, month: m, plays: p, line: i + 1, title })
                }
                _ => errors.push(format!("record {}: missing or invalid uuid/path, year/month or plays", i + 1)),
            }
        }
    } else {
        let mut lines = text.lines().enumerate();
        let delim = if text.lines().next().map(|l| l.contains(';') && !l.contains(',')).unwrap_or(false) { ';' } else { ',' };
        let header: Vec<String> = match lines.next() {
            Some((_, l)) => l.split(delim).map(|s| s.trim().trim_matches('"').to_lowercase()).collect(),
            None => vec![],
        };
        let col = |n: &[&str]| header.iter().position(|h| n.contains(&h.as_str()));
        let (cu, cy, cm, cp) = (col(&["uuid", "id"]), col(&["year"]), col(&["month", "period"]), col(&["plays", "count", "playcount"]));
        let cpath = col(&["path", "file"]);
        if (cu.is_none() && cpath.is_none()) || cm.is_none() || cp.is_none() {
            anyhow::bail!("CSV header must contain uuid (or path), month (and year unless month is YYYY-MM) and plays columns");
        }
        for (ln, l) in lines {
            if l.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = l.split(delim).map(|s| s.trim().trim_matches('"')).collect();
            let get = |c: Option<usize>| c.and_then(|c| f.get(c)).map(|s| Value::String(s.to_string()));
            let uuid = norm_uuid(get(cu).as_ref().and_then(|v| v.as_str()));
            let path = norm_path(get(cpath).as_ref().and_then(|v| v.as_str()));
            let month = norm_month(get(cy).as_ref(), get(cm).as_ref());
            let plays = get(cp).and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()));
            match (month, plays) {
                (Some(m), Some(p)) if (uuid.is_some() || path.is_some()) && p >= 0 => {
                    records.push(ImportRecord { uuid, path, month: m, plays: p, line: ln + 1, title: None })
                }
                _ => errors.push(format!("line {}: could not read \"{}\"", ln + 1, l.chars().take(80).collect::<String>())),
            }
        }
    }
    Ok(ImportPreview { source_name, file_hash: format!("{h:016x}"), records, errors, own_export, playlists: lists, device_id })
}

/// Analyses an import against the library without changing anything.
pub fn review(c: &Connection, pv: &ImportPreview, source: &str, lists: SyncMode) -> anyhow::Result<Value> {
    let res = Resolver::new(c)?;
    let mut matched = 0;
    let mut matched_plays = 0;
    let mut by_path = 0;
    let mut unmatched: BTreeMap<String, i64> = BTreeMap::new();
    let mut unmatched_paths: Vec<Value> = vec![];
    let mut overlaps = 0;
    let mut dup_keys: HashMap<(String, String), usize> = HashMap::new();
    for r in &pv.records {
        let ident = match res.resolve(r) {
            Resolved::Matched(i) => {
                matched += 1;
                matched_plays += r.plays;
                if !res.knows(r.uuid.as_deref()) {
                    by_path += 1;
                }
                Some(i)
            }
            Resolved::UnknownUuid(u) => {
                *unmatched.entry(u.clone()).or_default() += r.plays;
                Some(format!("u:{u}"))
            }
            Resolved::Unmatched => {
                if unmatched_paths.len() < 500 {
                    unmatched_paths.push(json!({"path": r.path, "plays": r.plays}));
                }
                None
            }
        };
        let key = ident.clone().unwrap_or_else(|| format!("p:{}", r.path.clone().unwrap_or_default()));
        *dup_keys.entry((key, r.month.clone())).or_default() += 1;
        if let Some(ident) = ident {
            let prev: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM adjustments a JOIN import_batches b ON b.id=a.batch_id WHERE a.identity=?1 AND a.month=?2 AND (b.source_name=?3 OR b.device_id=?4) AND b.rolled_back=0",
                    params![ident, r.month, source, pv.device_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if prev > 0 {
                overlaps += 1;
            }
        }
    }
    let same_file: Option<(i64, i64)> = c
        .query_row(
            "SELECT id, created_at FROM import_batches WHERE file_hash=?1 AND rolled_back=0 ORDER BY id DESC LIMIT 1",
            [&pv.file_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let lists = playlists::review_import(c, if lists == SyncMode::Skip { &[] } else { &pv.playlists }, &res, lists)?;
    let months: Vec<&String> = pv.records.iter().map(|r| &r.month).filter(|m| m.as_str() != UNDATED).collect();
    Ok(json!({
        "source": source,
        "records": pv.records.len(),
        "total_plays": pv.records.iter().map(|r| r.plays).sum::<i64>(),
        "matched_records": matched,
        "matched_plays": matched_plays,
        "matched_by_path": by_path,
        "own_export": pv.own_export,
        "unmatched_uuids": unmatched.iter().map(|(u, p)| json!({"uuid": u, "plays": p})).collect::<Vec<_>>(),
        "unmatched_paths": unmatched_paths,
        "errors": pv.errors,
        "overlapping_records": overlaps,
        "duplicate_rows": dup_keys.values().filter(|v| **v > 1).count(),
        "already_imported": same_file.map(|(id, at)| json!({"batch": id, "at": at})),
        "first_month": months.iter().min(),
        "last_month": months.iter().max(),
        "playlists": lists,
        "sample": pv.records.iter().take(20).collect::<Vec<_>>(),
    }))
}

/// Applies an import.
/// * mode "add": every record is added on top of existing counts.
/// * mode "totals": records are complete monthly totals from the source; earlier
///   imports from the same source for those months are replaced (local plays
///   are never touched), so re-importing an updated export never double counts.
///
/// Playlists in the file are applied in the same transaction, so an import
/// either happens completely or not at all, and one Undo reverts both.
pub fn commit_import(
    c: &Connection,
    pv: &ImportPreview,
    source: &str,
    mode: &str,
    include_unmatched: bool,
    lists: SyncMode,
    covers: &std::path::Path,
) -> anyhow::Result<Value> {
    let res = Resolver::new(c)?;
    // merge duplicate rows inside the file (keyed by resolved identity)
    let mut agg: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut listed: HashSet<(String, String)> = HashSet::new();
    for r in &pv.records {
        let ident = match res.resolve(r) {
            Resolved::Matched(i) => i,
            Resolved::UnknownUuid(u) => {
                let i = format!("u:{u}");
                if !include_unmatched {
                    listed.insert((i, r.month.clone()));
                    continue;
                }
                i
            }
            Resolved::Unmatched => continue,
        };
        *agg.entry((ident, r.month.clone())).or_default() += r.plays;
    }
    let tx = c.unchecked_transaction()?;
    let report = review(&tx, pv, source, lists)?;
    tx.execute(
        "INSERT INTO import_batches(created_at, source_name, file_hash, mode, records, matched, plays, report_json, device_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![now(), source, pv.file_hash, mode, pv.records.len() as i64, report["matched_records"].as_i64().unwrap_or(0), 0, report.to_string(), pv.device_id],
    )?;
    let batch = tx.last_insert_rowid();
    if mode == "totals" && pv.own_export {
        // the file is complete: what it no longer lists was reset or corrected to zero there
        let mut st = tx.prepare(
            "SELECT DISTINCT a.identity, a.month FROM adjustments a JOIN import_batches b ON b.id=a.batch_id
             WHERE (b.source_name=?1 OR b.device_id=?2) AND b.rolled_back=0",
        )?;
        let earlier: Vec<(String, String)> = st.query_map(params![source, pv.device_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        for k in earlier {
            if !listed.contains(&k) {
                agg.entry(k).or_insert(0);
            }
        }
    }
    let mut applied = 0i64;
    for ((ident, month), plays) in &agg {
        let delta = if mode == "totals" {
            let prev: i64 = tx.query_row(
                "SELECT COALESCE(SUM(a.delta),0) FROM adjustments a JOIN import_batches b ON b.id=a.batch_id WHERE a.identity=?1 AND a.month=?2 AND (b.source_name=?3 OR b.device_id=?5) AND b.rolled_back=0 AND a.batch_id<>?4",
                params![ident, month, source, batch, pv.device_id],
                |r| r.get(0),
            )?;
            plays - prev
        } else {
            *plays
        };
        if delta != 0 {
            tx.execute(
                "INSERT INTO adjustments(identity, month, delta, kind, batch_id, created_at) VALUES(?1,?2,?3,'import',?4,?5)",
                params![ident, month, delta, batch, now()],
            )?;
            applied += delta;
        }
    }
    tx.execute("UPDATE import_batches SET plays=?1 WHERE id=?2", params![applied, batch])?;
    if lists != SyncMode::Skip {
        playlists::commit_import(&tx, &pv.playlists, &res, lists, covers, batch)?;
    }
    tx.commit()?;
    crate::db::rebuild_counts(c)?;
    Ok(json!({"batch": batch, "applied_plays": applied, "rows": agg.len(), "playlists": report["playlists"]}))
}

pub fn batches(c: &Connection) -> anyhow::Result<Value> {
    let mut st = c.prepare("SELECT id, created_at, source_name, mode, records, matched, plays, rolled_back, report_json FROM import_batches WHERE mode<>'sync' ORDER BY id DESC")?;
    let v: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "created_at": r.get::<_, i64>(1)?, "source": r.get::<_, String>(2)?, "mode": r.get::<_, String>(3)?,
                "records": r.get::<_, i64>(4)?, "matched": r.get::<_, i64>(5)?, "plays": r.get::<_, i64>(6)?, "rolled_back": r.get::<_, i64>(7)? != 0,
                "report": serde_json::from_str::<Value>(&r.get::<_, String>(8)?).unwrap_or(Value::Null)}))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Value::Array(v))
}

pub fn rollback(c: &Connection, batch: i64) -> anyhow::Result<Value> {
    let tx = c.unchecked_transaction()?;
    tx.execute("DELETE FROM adjustments WHERE batch_id=?1", [batch])?;
    let lists = playlists::restore_batch(&tx, batch)?;
    tx.execute("UPDATE import_batches SET rolled_back=1 WHERE id=?1", [batch])?;
    tx.commit()?;
    crate::db::rebuild_counts(c)?;
    Ok(json!({"playlists": lists}))
}

// ------------------------------------------------------------------ export / reset

/// How an identity can be recognised in another library.
pub struct IdentityInfo {
    /// Path inside the monitored folder.
    pub path: Option<String>,
    pub artist: Option<String>,
    pub title: Option<String>,
}

pub fn identity_info(c: &Connection) -> anyhow::Result<HashMap<String, IdentityInfo>> {
    let mut st = c.prepare(&format!(
        "SELECT idf.identity, f.path, r.path, f.artist, f.title FROM ({IDENTITY_FILE_SQL}) idf JOIN files f ON f.id=idf.file_id LEFT JOIN roots r ON r.id=f.root_id"
    ))?;
    let rows = st.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))
    })?;
    Ok(rows
        .flatten()
        .map(|(ident, fp, rp, artist, title)| {
            let path = rp.and_then(|rp| crate::library::relative_path(&fp, &rp));
            (ident, IdentityInfo { path, artist, title })
        })
        .collect())
}

/// Writes play counts as a Mothtune import file (JSON). `local_only` leaves
/// out plays that were themselves imported, so two installations (e.g.
/// Windows and Linux) can exchange exports without counting anything twice.
/// Every record carries the UUID when known and the path inside the monitored
/// folder, so tracks without UUID still match a mirrored library. With
/// `covers` (the cover folder) the file also carries every playlist.
pub fn export(c: &Connection, out: &str, source: &str, local_only: bool, covers: Option<&std::path::Path>) -> anyhow::Result<Value> {
    let events = if local_only { LOCAL_EVENTS_SQL } else { EVENTS_SQL };
    let files = identity_info(c)?;
    let mut st = c.prepare(&format!("SELECT identity, month, SUM(n) FROM ({events}) GROUP BY identity, month HAVING SUM(n) > 0 ORDER BY identity, month"))?;
    let rows: Vec<(String, String, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
    let mut records = vec![];
    let mut plays = 0i64;
    let mut skipped = 0usize;
    let mut tracks = HashSet::new();
    for (ident, month, n) in rows {
        let info = files.get(&ident);
        let uuid = ident.strip_prefix("u:").map(String::from);
        let path = info.and_then(|i| i.path.clone());
        if uuid.is_none() && path.is_none() {
            skipped += 1; // a forgotten file without UUID: nothing could ever match it
            continue;
        }
        let mut rec = serde_json::Map::new();
        if let Some(u) = uuid {
            rec.insert("uuid".into(), json!(u));
        }
        if let Some(p) = path {
            rec.insert("path".into(), json!(p));
        }
        if let Some(IdentityInfo { artist: a, title: t, .. }) = info {
            if let Some(a) = a {
                rec.insert("artist".into(), json!(a));
            }
            if let Some(t) = t {
                rec.insert("title".into(), json!(t));
            }
        }
        rec.insert("month".into(), json!(month));
        rec.insert("plays".into(), json!(n));
        records.push(Value::Object(rec));
        plays += n;
        tracks.insert(ident);
    }
    let mut doc = json!({
        "format": "mothtune-playcounts",
        "version": 2, // 2 added "playlists"; version 1 readers ignore it
        "source": source,
        "device": crate::sync::device(c, source)?.id,
        "exported_at": now(),
        "scope": if local_only { "local" } else { "all" },
        "records": records,
    });
    let mut lists = 0;
    if let Some(covers) = covers {
        let v = playlists::export_sync(c, covers)?;
        lists = v.iter().filter(|p| p.get("deleted").is_none()).count();
        doc["playlists"] = Value::Array(v);
    }
    std::fs::write(out, serde_json::to_string_pretty(&doc)?)?;
    if covers.is_some() {
        playlists::mark_exported(c)?;
    }
    Ok(json!({"path": out, "playlists": lists, "records": doc["records"].as_array().map(|a| a.len()).unwrap_or(0), "plays": plays, "tracks": tracks.len(), "skipped": skipped}))
}

/// Resets play counts to zero: everything (None) or the given tracks. Plays,
/// manual edits and imports of those tracks are removed; "recently played"
/// is kept. Callers take a database snapshot first.
pub fn reset(c: &Connection, file_ids: Option<&[i64]>) -> anyhow::Result<i64> {
    let tx = c.unchecked_transaction()?;
    let removed: i64 = match file_ids {
        None => {
            let n: i64 = tx.query_row(&format!("SELECT COALESCE(SUM(n),0) FROM ({EVENTS_SQL})"), [], |r| r.get(0))?;
            tx.execute("DELETE FROM plays", [])?;
            tx.execute("DELETE FROM adjustments", [])?;
            tx.execute("UPDATE import_batches SET rolled_back=1", [])?;
            tx.execute("DELETE FROM import_playlist_backup", [])?;
            crate::sync::note_reset(&tx, crate::sync::ALL, crate::db::now_ms())?;
            n
        }
        Some(ids) => {
            let mut n = 0;
            for ident in identities_for(&tx, ids) {
                n += tx.query_row(&format!("SELECT COALESCE(SUM(n),0) FROM ({EVENTS_SQL}) WHERE identity=?1"), [&ident], |r| r.get::<_, i64>(0))?;
                tx.execute(
                    &format!("DELETE FROM plays WHERE id IN (SELECT p.id FROM plays p LEFT JOIN files f ON f.id=p.file_id WHERE {PLAY_IDENTITY_SQL}=?1)"),
                    [&ident],
                )?;
                tx.execute("DELETE FROM adjustments WHERE identity=?1", [&ident])?;
                crate::sync::note_reset(&tx, &ident, crate::db::now_ms())?;
            }
            n
        }
    };
    tx.commit()?;
    crate::db::rebuild_counts(c)?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        c.execute("INSERT INTO files(id,root_id,path,folder,filename,sort_key,uuid,identity,duration) VALUES(1,1,'/a.flac','/','a.flac','a','abc','u:abc',200)", []).unwrap();
        c
    }

    #[test]
    fn monthly_and_lifetime_stay_in_sync() {
        let c = mem();
        edit_counts(&c, &[1], "2024-03", "add", 5).unwrap();
        edit_counts(&c, &[1], "2024-03", "add", -9).unwrap(); // clamps at zero
        edit_counts(&c, &[1], "2024-04", "set", 7).unwrap();
        set_lifetime(&c, &[1], 10).unwrap();
        let m = months_for(&c, "u:abc").unwrap();
        assert_eq!(m["total"], 10);
        let total: i64 = c.query_row("SELECT total FROM counts WHERE identity='u:abc'", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 10);
    }

    #[test]
    fn totals_mode_reimport_does_not_double_count() {
        let c = mem();
        let dir = std::env::temp_dir().join(format!("nimp{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.csv");
        std::fs::write(&p, "uuid,year,month,plays\nabc,2024,1,3\nzzz,2024,1,4\n").unwrap();
        let pv = parse_import(p.to_str().unwrap()).unwrap();
        let rv = review(&c, &pv, "phone", SyncMode::Sync).unwrap();
        assert_eq!(rv["matched_records"], 1);
        assert_eq!(rv["unmatched_uuids"].as_array().unwrap().len(), 1);
        commit_import(&c, &pv, "phone", "totals", false, SyncMode::Sync, std::path::Path::new("/nonexistent")).unwrap();
        std::fs::write(&p, "uuid,year,month,plays\nabc,2024,1,5\n").unwrap();
        let pv2 = parse_import(p.to_str().unwrap()).unwrap();
        commit_import(&c, &pv2, "phone", "totals", false, SyncMode::Sync, std::path::Path::new("/nonexistent")).unwrap();
        let total: i64 = c.query_row("SELECT total FROM counts WHERE identity='u:abc'", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 5);
        // add mode adds on top, rollback removes it again
        let r = commit_import(&c, &pv2, "phone", "add", false, SyncMode::Sync, std::path::Path::new("/nonexistent")).unwrap();
        let total: i64 = c.query_row("SELECT total FROM counts WHERE identity='u:abc'", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 10);
        rollback(&c, r["batch"].as_i64().unwrap()).unwrap();
        let total: i64 = c.query_row("SELECT total FROM counts WHERE identity='u:abc'", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 5);
    }

    fn two_files() -> Connection {
        let c = mem();
        c.execute("INSERT INTO roots(id,path,added_at) VALUES(1,'/m',0)", []).unwrap();
        c.execute("UPDATE files SET path='/m/A/a.flac', folder='/m/A' WHERE id=1", []).unwrap();
        c.execute("INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity,duration,artist) VALUES(2,1,'/m/B/b.flac','/m/B','b.flac','b','f:2',100,'X; Y')", []).unwrap();
        c
    }

    #[test]
    fn export_then_import_on_another_machine() {
        // machine 1: local plays + an imported batch that must not be re-exported
        let a = two_files();
        a.execute("INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(1,'abc',1,'2024-01-02','2024-01'),(2,NULL,2,'2024-01-03','2024-01'),(2,NULL,3,'2024-02-01','2024-02')", []).unwrap();
        a.execute("INSERT INTO import_batches(id,created_at,source_name,file_hash,mode,records,matched,plays,report_json) VALUES(9,0,'other','h','add',1,1,5,'{}')", []).unwrap();
        a.execute("INSERT INTO adjustments(identity,month,delta,kind,batch_id,created_at) VALUES('u:abc','2023-12',5,'import',9,0)", []).unwrap();
        crate::db::rebuild_counts(&a).unwrap();
        let dir = std::env::temp_dir().join(format!("nexp{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("plays.json");
        let r = export(&a, out.to_str().unwrap(), "Windows PC", true, None).unwrap();
        assert_eq!(r["plays"], 3, "imported plays are not exported");
        // machine 2: same files under another root (e.g. Linux), no plays yet
        let b = Connection::open_in_memory().unwrap();
        crate::db::init(&b).unwrap();
        b.execute("INSERT INTO roots(id,path,added_at) VALUES(1,'/home/u/Music',0)", []).unwrap();
        b.execute("INSERT INTO files(id,root_id,path,folder,filename,sort_key,uuid,identity) VALUES(1,1,'/home/u/Music/A/a.flac','/home/u/Music/A','a.flac','a','abc','u:abc')", []).unwrap();
        b.execute("INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity) VALUES(7,1,'/home/u/Music/B/b.flac','/home/u/Music/B','b.flac','b','f:7')", []).unwrap();
        let pv = parse_import(out.to_str().unwrap()).unwrap();
        assert_eq!(pv.source_name, "Windows PC");
        let rv = review(&b, &pv, "Windows PC", SyncMode::Sync).unwrap();
        assert_eq!(rv["matched_records"], 3);
        assert_eq!(rv["matched_by_path"], 2, "file without UUID matched by its path");
        commit_import(&b, &pv, "Windows PC", "totals", false, SyncMode::Sync, std::path::Path::new("/nonexistent")).unwrap();
        let t = |c: &Connection, i: &str| c.query_row("SELECT total FROM counts WHERE identity=?1", [i], |r| r.get::<_, i64>(0)).unwrap_or(0);
        assert_eq!(t(&b, "u:abc"), 1);
        assert_eq!(t(&b, "f:7"), 2);
        // re-importing the same totals does not double count
        let pv = parse_import(out.to_str().unwrap()).unwrap();
        commit_import(&b, &pv, "Windows PC", "totals", false, SyncMode::Sync, std::path::Path::new("/nonexistent")).unwrap();
        assert_eq!(t(&b, "f:7"), 2);
    }

    #[test]
    fn reset_selected_and_all() {
        let c = two_files();
        c.execute("INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(1,'abc',1,'2024-01-02','2024-01'),(2,NULL,2,'2024-01-03','2024-01')", []).unwrap();
        edit_counts(&c, &[2], "2024-03", "add", 4).unwrap();
        assert_eq!(reset(&c, Some(&[2])).unwrap(), 5);
        let t = |i: &str| c.query_row("SELECT total FROM counts WHERE identity=?1", [i], |r| r.get::<_, i64>(0)).unwrap_or(0);
        assert_eq!(t("f:2"), 0);
        assert_eq!(t("u:abc"), 1);
        reset(&c, None).unwrap();
        assert_eq!(t("u:abc"), 0);
    }

    #[test]
    fn top_artists_split_on_semicolon() {
        let c = two_files();
        c.execute("UPDATE files SET artist='X' WHERE id=1", []).unwrap();
        c.execute("INSERT INTO plays(file_id,uuid,ts,day,month) VALUES(1,'abc',1,'2024-01-02','2024-01'),(2,NULL,2,'2024-01-03','2024-01')", []).unwrap();
        let o = overview(&c, None, 10).unwrap();
        let a = o["top_artists"].as_array().unwrap();
        assert_eq!(a[0]["name"], "X");
        assert_eq!(a[0]["plays"], 2);
        assert_eq!(a[1]["name"], "Y");
    }
}
