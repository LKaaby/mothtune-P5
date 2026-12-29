//! Lyrics: embedded only for playback; online search (LRCLIB) for finding new
//! lyrics, which are written into the file's lyrics tag only on request.
use crate::ffi;
use serde_json::{json, Value};
use std::path::Path;

pub fn is_synced(text: &str) -> bool {
    text.lines().filter(|l| parse_ts(l).is_some()).count() >= 3
}

fn parse_ts(line: &str) -> Option<(f64, usize)> {
    // [mm:ss.xx] or [mm:ss]
    let l = line.trim_start();
    if !l.starts_with('[') {
        return None;
    }
    let end = l.find(']')?;
    let inner = &l[1..end];
    let (m, s) = inner.split_once(':')?;
    let m: f64 = m.trim().parse().ok()?;
    let s: f64 = s.trim().parse().ok()?;
    Some((m * 60.0 + s, end + 1))
}

/// Parses LRC into (time, text) lines; supports several timestamps per line.
pub fn parse_lrc(text: &str) -> Vec<(f64, String)> {
    let mut out = vec![];
    let mut offset = 0.0;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(o) = line.strip_prefix("[offset:").and_then(|s| s.strip_suffix(']')) {
            offset = o.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            continue;
        }
        let mut rest = line;
        let mut times = vec![];
        while let Some((t, len)) = parse_ts(rest) {
            times.push(t);
            rest = &rest[len..];
        }
        for t in times {
            out.push(((t - offset).max(0.0), rest.trim().to_string()));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn embedded(path: &Path) -> Value {
    let td = ffi::read_tags(path);
    let mut found: Option<(String, String)> = None;
    for (k, v) in &td.props {
        if k == "LYRICS" || k.starts_with("LYRICS:") || k == "UNSYNCEDLYRICS" {
            let t = v.join("\n");
            if !t.trim().is_empty() {
                // prefer a synced variant if several exist
                if found.as_ref().map(|f| !is_synced(&f.1) && is_synced(&t)).unwrap_or(true) {
                    found = Some((k.clone(), t));
                }
            }
        }
    }
    match found {
        Some((key, text)) => {
            let synced = is_synced(&text);
            json!({
                "found": true, "key": key, "text": text, "synced": synced,
                "lines": if synced { parse_lrc(&text).into_iter().map(|(t, s)| json!([t, s])).collect::<Vec<_>>() } else { vec![] },
            })
        }
        None => json!({"found": false}),
    }
}

/// One LRCLIB record in the shape the interface uses.
fn candidate(r: &Value, duration: f64, exact: bool) -> Value {
    let d = r["duration"].as_f64().unwrap_or(0.0);
    json!({
        "id": r["id"], "title": r["trackName"], "artist": r["artistName"], "album": r["albumName"],
        "duration": d, "plain": r["plainLyrics"], "synced": r["syncedLyrics"], "instrumental": r["instrumental"],
        "duration_diff": if duration > 0.0 && d > 0.0 { (d - duration).abs() } else { 999.0 },
        "exact": exact,
    })
}

fn has_text(v: &Value) -> bool {
    ["synced", "plain"].iter().any(|k| v[*k].as_str().map(|s| !s.trim().is_empty()).unwrap_or(false))
}

/// A duration within 8 s (or unknown on either side) counts as the same recording.
fn duration_fits(v: &Value, duration: f64) -> bool {
    duration <= 0.0 || v["duration"].as_f64().unwrap_or(0.0) <= 0.0 || v["duration_diff"].as_f64().unwrap_or(999.0) <= 8.0
}

fn rank(items: &mut [Value]) {
    // exact lookups first, then synced lyrics with a matching duration
    items.sort_by(|a, b| {
        let score = |v: &Value| {
            let dd = v["duration_diff"].as_f64().unwrap_or(999.0);
            (if v["exact"].as_bool() == Some(true) { 0.0 } else { 100.0 })
                + (if has_text(v) { 0.0 } else { 200.0 })
                + (if v["synced"].is_string() { 0.0 } else { 5.0 })
                + dd.min(60.0)
        };
        score(a).partial_cmp(&score(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
}

fn search_raw(params: &[(&str, &str)], duration: f64) -> anyhow::Result<Vec<Value>> {
    let mut req = agent().get("https://lrclib.net/api/search");
    for (k, v) in params {
        req = req.query(k, v);
    }
    let resp: Value = match req.call() {
        Ok(r) => r.into_json()?,
        Err(ureq::Error::Status(404, _)) => return Ok(vec![]),
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("lyrics service answered with error {code}"),
        Err(e) => anyhow::bail!("lyrics service cannot be reached ({e})"),
    };
    Ok(resp.as_array().into_iter().flatten().map(|r| candidate(r, duration, false)).collect())
}

/// Searches LRCLIB (https://lrclib.net), a free, open lyrics database.
pub fn search_online(artist: &str, title: &str, album: &str, duration: f64) -> anyhow::Result<Value> {
    let _ = album;
    let mut params = vec![("track_name", title)];
    if !artist.is_empty() {
        params.push(("artist_name", artist));
    }
    let mut items = search_raw(&params, duration)?;
    rank(&mut items);
    Ok(Value::Array(items.into_iter().take(15).collect()))
}

/// Title without bracketed additions: "Song (Remastered 2011) [Live]" -> "Song".
pub fn clean_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for ch in title.chars() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    // "Song - 2011 Remaster" / "Song - Live"
    let lower = out.to_lowercase();
    if let Some(i) = lower.find(" - ") {
        let tail = &lower[i + 3..];
        if ["remaster", "live", "version", "edit", "mix", "mono", "stereo", "demo", "acoustic"].iter().any(|w| tail.contains(w)) {
            out.truncate(i);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The album as far as a lyrics service is concerned: a UUID there is the
/// track's identity (see `uuid_tag`), which matches nothing and is nobody's business.
fn album_name(album: &str) -> &str {
    let a = album.trim();
    if crate::config::looks_like_uuid(a) { "" } else { a }
}

/// Every plausible LRCLIB record for a track, best first, for review before
/// anything is written. Tries the exact lookup, a field search, a free-text
/// search and finally a search with a cleaned-up title, stopping once a
/// record with lyrics and a fitting duration turns up.
pub fn candidates(artist: &str, title: &str, album: &str, duration: f64) -> anyhow::Result<Vec<Value>> {
    let album = album_name(album);
    let mut items: Vec<Value> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut push = |items: &mut Vec<Value>, v: Vec<Value>| {
        for c in v {
            let key = c["id"].to_string();
            if seen.insert(key) {
                items.push(c);
            }
        }
    };
    let good = |items: &[Value]| items.iter().any(|v| has_text(v) && duration_fits(v, duration));
    if title.trim().is_empty() {
        return Ok(items);
    }
    if !artist.is_empty() {
        let mut req = agent().get("https://lrclib.net/api/get").query("artist_name", artist).query("track_name", title);
        if !album.is_empty() {
            req = req.query("album_name", album);
        }
        if duration > 0.0 {
            req = req.query("duration", &format!("{}", duration.round() as i64));
        }
        match req.call() {
            Ok(resp) => {
                let v: Value = resp.into_json()?;
                push(&mut items, vec![candidate(&v, duration, true)]);
            }
            Err(ureq::Error::Status(code, _)) if code >= 500 => anyhow::bail!("lyrics service unavailable ({code})"),
            Err(ureq::Error::Status(_, _)) => {}
            Err(e) => anyhow::bail!("lyrics service cannot be reached ({e})"),
        }
    }
    if !good(&items) {
        let mut params = vec![("track_name", title)];
        if !artist.is_empty() {
            params.push(("artist_name", artist));
        }
        push(&mut items, search_raw(&params, duration)?);
    }
    if !good(&items) {
        let q = format!("{artist} {title}");
        push(&mut items, search_raw(&[("q", q.trim())], duration)?);
    }
    let cleaned = clean_title(title);
    if !good(&items) && !cleaned.is_empty() && cleaned != title.trim() {
        let mut params = vec![("track_name", cleaned.as_str())];
        if !artist.is_empty() {
            params.push(("artist_name", artist));
        }
        push(&mut items, search_raw(&params, duration)?);
    }
    rank(&mut items);
    items.truncate(25);
    Ok(items)
}

/// Index of the candidate that would be applied automatically: lyrics present
/// and the duration fits.
pub fn best_index(items: &[Value], duration: f64) -> Option<usize> {
    items.iter().position(|v| has_text(v) && duration_fits(v, duration))
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(15)).user_agent("Mothtune music player").build()
}

fn pick_text(synced: &Value, plain: &Value, prefer_synced: bool) -> Option<String> {
    let s = synced.as_str().filter(|s| !s.trim().is_empty());
    let p = plain.as_str().filter(|s| !s.trim().is_empty());
    let t = if prefer_synced { s.or(p) } else { p.or(s) };
    t.map(String::from)
}

/// The first good match for a track, for automatic fetching. Tries LRCLIB's
/// exact lookup (artist + title + album + duration) first, then the first
/// search result whose duration fits. Instrumental or empty results don't
/// count as a match. Ok(None) = nothing found; Err = network/service error.
#[allow(dead_code)]
pub fn best_match(artist: &str, title: &str, album: &str, duration: f64, prefer_synced: bool) -> anyhow::Result<Option<String>> {
    let album = album_name(album);
    if !artist.is_empty() && !album.is_empty() && duration > 0.0 {
        let r = agent()
            .get("https://lrclib.net/api/get")
            .query("artist_name", artist)
            .query("track_name", title)
            .query("album_name", album)
            .query("duration", &format!("{}", duration.round() as i64))
            .call();
        match r {
            Ok(resp) => {
                let v: Value = resp.into_json()?;
                if let Some(t) = pick_text(&v["syncedLyrics"], &v["plainLyrics"], prefer_synced) {
                    return Ok(Some(t));
                }
            }
            Err(ureq::Error::Status(404, _)) => {}
            Err(ureq::Error::Status(code, _)) if code >= 500 => anyhow::bail!("lyrics service unavailable ({code})"),
            Err(ureq::Error::Status(_, _)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let results = search_online(artist, title, album, duration)?;
    for r in results.as_array().into_iter().flatten() {
        let dd = r["duration_diff"].as_f64().unwrap_or(999.0);
        if duration > 0.0 && r["duration"].as_f64().unwrap_or(0.0) > 0.0 && dd > 8.0 {
            continue;
        }
        if let Some(t) = pick_text(&r["synced"], &r["plain"], prefer_synced) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lrc_parsing() {
        let t = "[ar:x]\n[00:01.50]one\n[00:03.00][00:10.00]two\n[00:05]three";
        let l = parse_lrc(t);
        assert_eq!(l.len(), 4);
        assert_eq!(l[0].1, "one");
        assert!((l[3].0 - 10.0).abs() < 1e-9);
        assert!(is_synced(t));
    }

    #[test]
    fn track_ids_are_not_album_names() {
        assert_eq!(album_name("c03f926e-6971-49c8-8bff-7ff1d8a75463"), "");
        assert_eq!(album_name(" {C03F926E-6971-49C8-8BFF-7FF1D8A75463} "), "");
        assert_eq!(album_name("Abbey Road"), "Abbey Road");
    }

    #[test]
    fn title_cleaning() {
        assert_eq!(clean_title("Song (Remastered 2011) [Live]"), "Song");
        assert_eq!(clean_title("Song - 2011 Remaster"), "Song");
        assert_eq!(clean_title("Rock - Paper - Scissors"), "Rock - Paper - Scissors");
    }
}
