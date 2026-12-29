//! One condition engine for search, filters and smart playlists.
//!
//! A condition tree ({op: and|or, not, items: [...]}) compiles to SQL with
//! bound parameters; every field the UI can show can be filtered and sorted.
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Number,
    Date,
    Bool,
}

pub struct FieldDef {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub sql: &'static str,
}

pub const FIELDS: &[FieldDef] = &[
    FieldDef { name: "title", label: "Title", kind: Kind::Text, sql: "f.title" },
    FieldDef { name: "artist", label: "Artist", kind: Kind::Text, sql: "f.artist" },
    FieldDef { name: "album", label: "Album", kind: Kind::Text, sql: "f.album" },
    FieldDef { name: "albumartist", label: "Album artist", kind: Kind::Text, sql: "f.albumartist" },
    FieldDef { name: "genre", label: "Genre", kind: Kind::Text, sql: "f.genre" },
    FieldDef { name: "composer", label: "Composer", kind: Kind::Text, sql: "f.composer" },
    FieldDef { name: "date", label: "Date", kind: Kind::Text, sql: "f.date" },
    FieldDef { name: "year", label: "Year", kind: Kind::Number, sql: "f.year" },
    FieldDef { name: "tracknumber", label: "Track #", kind: Kind::Number, sql: "f.tracknumber" },
    FieldDef { name: "discnumber", label: "Disc #", kind: Kind::Number, sql: "f.discnumber" },
    FieldDef { name: "comment", label: "Comment", kind: Kind::Text, sql: "f.comment" },
    FieldDef { name: "label", label: "Label", kind: Kind::Text, sql: "f.label" },
    FieldDef { name: "uuid", label: "UUID", kind: Kind::Text, sql: "f.uuid" },
    FieldDef { name: "filename", label: "File name", kind: Kind::Text, sql: "f.filename" },
    FieldDef { name: "folder", label: "Folder", kind: Kind::Text, sql: "f.folder" },
    FieldDef { name: "path", label: "Path", kind: Kind::Text, sql: "f.path" },
    FieldDef { name: "format", label: "Format", kind: Kind::Text, sql: "f.ext" },
    FieldDef { name: "codec", label: "Codec", kind: Kind::Text, sql: "f.codec" },
    FieldDef { name: "bitrate", label: "Bitrate (kbps)", kind: Kind::Number, sql: "f.bitrate" },
    FieldDef { name: "samplerate", label: "Sample rate (Hz)", kind: Kind::Number, sql: "f.samplerate" },
    FieldDef { name: "bitdepth", label: "Bit depth", kind: Kind::Number, sql: "f.bitdepth" },
    FieldDef { name: "channels", label: "Channels", kind: Kind::Number, sql: "f.channels" },
    FieldDef { name: "duration", label: "Duration (s)", kind: Kind::Number, sql: "f.duration" },
    FieldDef { name: "size", label: "File size (bytes)", kind: Kind::Number, sql: "f.size" },
    FieldDef { name: "playcount", label: "Play count", kind: Kind::Number, sql: "COALESCE(c.total,0)" },
    FieldDef { name: "rating", label: "Rating", kind: Kind::Number, sql: "COALESCE(r.rating,0)" },
    FieldDef { name: "last_played", label: "Last played", kind: Kind::Date, sql: "c.last_played" },
    FieldDef { name: "added", label: "Date added", kind: Kind::Date, sql: "f.added_at" },
    FieldDef { name: "modified", label: "File modified", kind: Kind::Date, sql: "f.mtime" },
    FieldDef { name: "has_lyrics", label: "Has lyrics", kind: Kind::Bool, sql: "f.has_lyrics" },
    FieldDef { name: "has_artwork", label: "Has artwork", kind: Kind::Bool, sql: "(f.pictures>0)" },
    FieldDef { name: "has_uuid", label: "Has UUID", kind: Kind::Bool, sql: "(f.uuid IS NOT NULL)" },
    FieldDef { name: "available", label: "Available", kind: Kind::Bool, sql: "(f.status=0)" },
    FieldDef { name: "rg_track_gain", label: "ReplayGain track", kind: Kind::Number, sql: "f.rg_track_gain" },
    FieldDef { name: "rg_album_gain", label: "ReplayGain album", kind: Kind::Number, sql: "f.rg_album_gain" },
    FieldDef { name: "any", label: "Any field", kind: Kind::Text, sql: "f.search_text" },
];

pub const FROM: &str = "files f LEFT JOIN counts c ON c.identity=f.identity LEFT JOIN ratings r ON r.identity=f.identity";

pub fn fields_json() -> Value {
    Value::Array(FIELDS.iter().map(|f| json!({"name": f.name, "label": f.label, "kind": f.kind})).collect())
}

/// Resolves a field name (built-in or `tag:NAME` for any tag) to SQL.
pub fn field(name: &str) -> Option<(String, Kind)> {
    if let Some(tag) = name.strip_prefix("tag:") {
        // all values of the tag joined with "; " (tags_json stores arrays)
        let t = tag.to_uppercase().replace(['"', '\'', '\\'], "");
        if t.is_empty() {
            return None;
        }
        return Some((format!("(SELECT group_concat(value, '; ') FROM json_each(f.tags_json, '$.\"{t}\"'))"), Kind::Text));
    }
    FIELDS.iter().find(|f| f.name == name).map(|f| (f.sql.to_string(), f.kind))
}

/// Fields holding several values separated by ';'. "is", "is not" and
/// "is any of" compare against each value instead of the whole text.
pub fn is_multi_value(name: &str) -> bool {
    name.starts_with("tag:") || matches!(name, "artist" | "albumartist" | "genre" | "composer" | "label" | "album")
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Group {
    #[serde(default = "and")]
    pub op: String,
    #[serde(default)]
    pub not: bool,
    #[serde(default)]
    pub items: Vec<Node>,
}
fn and() -> String {
    "and".into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Node {
    // Cond first: a Group has only optional fields and would match anything
    Cond(Cond),
    Group(Group),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Cond {
    pub field: String,
    pub cmp: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub value2: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SortKey {
    pub field: String,
    #[serde(default)]
    pub desc: bool,
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn as_num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        _ => 0.0,
    }
}

/// Date values: unix seconds, "YYYY-MM-DD", or relative days via cmp in_last/not_in_last.
fn as_ts(v: &Value) -> f64 {
    if let Value::String(s) = v {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d") {
            return d.and_hms_opt(0, 0, 0).map(|x| x.and_utc().timestamp() as f64).unwrap_or(0.0);
        }
    }
    as_num(v)
}

pub fn compile(node: &Node, params: &mut Vec<SqlValue>) -> String {
    match node {
        Node::Group(g) => {
            let parts: Vec<String> = g.items.iter().map(|n| compile(n, params)).filter(|s| !s.is_empty()).collect();
            if parts.is_empty() {
                return String::new();
            }
            let j = if g.op.eq_ignore_ascii_case("or") { " OR " } else { " AND " };
            let inner = format!("({})", parts.join(j));
            if g.not {
                format!("NOT {inner}")
            } else {
                inner
            }
        }
        Node::Cond(c) => compile_cond(c, params),
    }
}

fn compile_cond(c: &Cond, p: &mut Vec<SqlValue>) -> String {
    let Some((expr, kind)) = field(&c.field) else { return String::new() };
    let cmp = c.cmp.as_str();
    match cmp {
        "empty" => return format!("({expr} IS NULL OR CAST({expr} AS TEXT)='')"),
        "not_empty" => return format!("({expr} IS NOT NULL AND CAST({expr} AS TEXT)<>'')"),
        "true" | "is_true" => return format!("COALESCE({expr},0)<>0"),
        "false" | "is_false" => return format!("COALESCE({expr},0)=0"),
        _ => {}
    }
    match kind {
        Kind::Text => {
            let v = as_text(&c.value).trim().to_lowercase();
            let multi = is_multi_value(&c.field);
            match cmp {
                "is" if multi => {
                    p.push(SqlValue::Text(v));
                    format!("has_value({expr},?)")
                }
                "is_not" if multi => {
                    p.push(SqlValue::Text(v));
                    format!("NOT has_value({expr},?)")
                }
                "is" => {
                    p.push(SqlValue::Text(v));
                    format!("ulower(COALESCE({expr},''))=?")
                }
                "is_not" => {
                    p.push(SqlValue::Text(v));
                    format!("ulower(COALESCE({expr},''))<>?")
                }
                "starts" => {
                    p.push(SqlValue::Text(v));
                    format!("instr(ulower(COALESCE({expr},'')),?)=1")
                }
                "ends" => {
                    let n = v.chars().count() as i64;
                    p.push(SqlValue::Text(v));
                    format!("substr(ulower(COALESCE({expr},'')),-{n})=?")
                }
                "not_contains" => {
                    p.push(SqlValue::Text(v));
                    format!("instr(ulower(COALESCE({expr},'')),?)=0")
                }
                "in" => {
                    // any of several values (one per line or separated by ';')
                    let vals: Vec<String> = v.split([';', '\n']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    if vals.is_empty() {
                        return String::new();
                    }
                    if multi {
                        let parts: Vec<String> = vals.iter().map(|_| format!("has_value({expr},?)")).collect();
                        for x in vals {
                            p.push(SqlValue::Text(x));
                        }
                        return format!("({})", parts.join(" OR "));
                    }
                    let qs = vals.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                    for x in vals {
                        p.push(SqlValue::Text(x));
                    }
                    format!("ulower(COALESCE({expr},'')) IN ({qs})")
                }
                _ => {
                    p.push(SqlValue::Text(v));
                    format!("instr(ulower(COALESCE({expr},'')),?)>0")
                }
            }
        }
        Kind::Number | Kind::Bool => {
            let v = as_num(&c.value);
            let op = match cmp {
                "is" | "eq" | "=" => "=",
                "is_not" | "ne" | "!=" => "<>",
                "gt" | ">" => ">",
                "gte" | ">=" => ">=",
                "lt" | "<" => "<",
                "lte" | "<=" => "<=",
                "between" => {
                    p.push(SqlValue::Real(v));
                    p.push(SqlValue::Real(as_num(&c.value2)));
                    return format!("({expr} BETWEEN ? AND ?)");
                }
                _ => "=",
            };
            p.push(SqlValue::Real(v));
            format!("COALESCE({expr},0){op}?")
        }
        Kind::Date => {
            let now = crate::db::now() as f64;
            match cmp {
                "in_last" => {
                    p.push(SqlValue::Real(now - as_num(&c.value) * 86400.0));
                    format!("{expr}>=?")
                }
                "not_in_last" => {
                    p.push(SqlValue::Real(now - as_num(&c.value) * 86400.0));
                    format!("({expr} IS NULL OR {expr}<?)")
                }
                "before" | "lt" => {
                    p.push(SqlValue::Real(as_ts(&c.value)));
                    format!("{expr}<?")
                }
                "after" | "gt" => {
                    p.push(SqlValue::Real(as_ts(&c.value)));
                    format!("{expr}>?")
                }
                "between" => {
                    p.push(SqlValue::Real(as_ts(&c.value)));
                    p.push(SqlValue::Real(as_ts(&c.value2) + 86399.0));
                    format!("({expr} BETWEEN ? AND ?)")
                }
                _ => String::new(),
            }
        }
    }
}

pub fn order_by(sort: &[SortKey]) -> String {
    let mut parts = vec![];
    for s in sort {
        if s.field == "path_order" {
            parts.push(format!("f.sort_key {}", if s.desc { "DESC" } else { "ASC" }));
            continue;
        }
        if let Some((expr, kind)) = field(&s.field) {
            let dir = if s.desc { "DESC" } else { "ASC" };
            // empty values always last
            parts.push(format!("({expr} IS NULL OR CAST({expr} AS TEXT)='')"));
            match kind {
                Kind::Text => parts.push(format!("{expr} COLLATE NOCASE {dir}")),
                _ => parts.push(format!("{expr} {dir}")),
            }
        }
    }
    parts.push("f.sort_key".into());
    parts.join(", ")
}

/// Registers helper SQL functions on a connection.
pub fn register(c: &Connection) {
    let flags = rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC | rusqlite::functions::FunctionFlags::SQLITE_UTF8;
    let _ = c.create_scalar_function("ulower", 1, flags, |ctx| {
        let s: Option<String> = ctx.get(0).ok();
        Ok(s.map(|s| s.to_lowercase()))
    });
    // has_value('A; B', 'b') = 1: one of the ';'-separated values equals the needle
    let _ = c.create_scalar_function("has_value", 2, flags, |ctx| {
        let hay: Option<String> = ctx.get(0).ok();
        let needle: String = ctx.get::<Option<String>>(1).ok().flatten().unwrap_or_default();
        Ok(hay.map(|h| has_value(&h, &needle)).unwrap_or(false))
    });
}

pub fn has_value(hay: &str, needle: &str) -> bool {
    let n = needle.trim().to_lowercase();
    hay.split(';').any(|v| v.trim().to_lowercase() == n)
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Scope {
    #[serde(default)]
    pub kind: String, // all | folder | playlist | missing | offline | unreadable | no_uuid | conflicts | ids
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub ids: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Request {
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub filter: Option<Node>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub sort: Vec<SortKey>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SmartRule {
    #[serde(default)]
    pub filter: Option<Node>,
    #[serde(default)]
    pub sort: Vec<SortKey>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Runs a library query and returns matching file ids in display order.
pub fn run(c: &Connection, req: &Request) -> anyhow::Result<Vec<i64>> {
    let mut wh: Vec<String> = vec![];
    let mut p: Vec<SqlValue> = vec![];
    let mut sort = req.sort.clone();
    let mut limit = req.limit;
    let mut playlist_order = false;
    let mut from = FROM.to_string();
    let sep = std::path::MAIN_SEPARATOR;
    match req.scope.kind.as_str() {
        "folder" => {
            let dir = req.scope.path.trim_end_matches(sep).to_string();
            p.push(SqlValue::Text(format!("{dir}{sep}")));
            p.push(SqlValue::Text(format!("{dir}{}", (sep as u8 + 1) as char)));
            wh.push("f.path>=? AND f.path<?".into());
        }
        "playlist" => {
            let (kind, rule): (String, Option<String>) =
                c.query_row("SELECT kind, rule_json FROM playlists WHERE id=?1", [req.scope.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if kind == "smart" {
                let rule: SmartRule = rule.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default();
                if let Some(f) = &rule.filter {
                    let s = compile(f, &mut p);
                    if !s.is_empty() {
                        wh.push(s);
                    }
                }
                if sort.is_empty() {
                    sort = rule.sort.clone();
                }
                if limit.is_none() {
                    limit = rule.limit;
                }
            } else {
                // the playlist join must come before FROM's own LEFT JOINs; entries are keyed by
                // track identity, and with duplicate UUIDs an available file is preferred
                from = format!(
                    "playlist_items pi JOIN {}",
                    FROM.replacen(
                        "files f",
                        "files f ON f.id=(SELECT x.id FROM files x WHERE x.identity=pi.identity ORDER BY (x.status<>0), x.id LIMIT 1)",
                        1
                    )
                );
                wh.push("pi.playlist_id=?".into());
                p.push(SqlValue::Integer(req.scope.id));
                playlist_order = sort.is_empty();
            }
        }
        "missing" => wh.push("f.status=1".into()),
        "offline" => wh.push("f.status=2".into()),
        "unreadable" => wh.push("f.status=3".into()),
        "no_uuid" => wh.push("f.uuid IS NULL".into()),
        "conflicts" => wh.push("f.uuid IN (SELECT uuid FROM files WHERE uuid IS NOT NULL GROUP BY uuid HAVING COUNT(*)>1)".into()),
        "ids" => {
            if req.scope.ids.is_empty() {
                return Ok(vec![]);
            }
            let list = req.scope.ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
            wh.push(format!("f.id IN ({list})"));
        }
        _ => {}
    }
    if let Some(f) = &req.filter {
        let s = compile(f, &mut p);
        if !s.is_empty() {
            wh.push(s);
        }
    }
    for term in req.text.split_whitespace() {
        // search_text holds an accent-free copy, so a folded term always matches
        let t = crate::library::fold(term);
        p.push(SqlValue::Text(t));
        wh.push("instr(f.search_text, ?)>0".into());
    }
    let where_sql = if wh.is_empty() { String::new() } else { format!("WHERE {}", wh.join(" AND ")) };
    let order = if playlist_order { "pi.pos".to_string() } else { order_by(&sort) };
    let lim = limit.filter(|l| *l > 0).map(|l| format!(" LIMIT {l}")).unwrap_or_default();
    let sql = format!("SELECT f.id FROM {from} {where_sql} ORDER BY {order}{lim}");
    let mut st = c.prepare(&sql)?;
    let ids = st.query_map(rusqlite::params_from_iter(p), |r| r.get::<_, i64>(0))?.filter_map(|r| r.ok()).collect();
    Ok(ids)
}

/// Row data for display.
pub fn rows(c: &Connection, ids: &[i64]) -> anyhow::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let list = ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT f.id,f.path,f.folder,f.filename,f.status,f.uuid,f.identity,f.title,f.artist,f.album,f.albumartist,f.genre,f.composer,f.date,f.year,
                f.tracknumber,f.discnumber,f.comment,f.label,f.ext,f.codec,f.bitrate,f.samplerate,f.bitdepth,f.channels,f.duration,f.size,
                f.pictures,f.has_lyrics,COALESCE(c.total,0),COALESCE(r.rating,0),c.last_played,f.added_at,f.rg_track_gain,f.rg_album_gain,f.totaltracks,f.tags_json
         FROM {FROM} WHERE f.id IN ({list})"
    );
    let mut st = c.prepare(&sql)?;
    let mut map: std::collections::HashMap<i64, Value> = std::collections::HashMap::new();
    let rows = st.query_map([], |r| {
        let id: i64 = r.get(0)?;
        Ok((
            id,
            json!({
                "id": id, "path": r.get::<_, String>(1)?, "folder": r.get::<_, String>(2)?, "filename": r.get::<_, String>(3)?,
                "status": r.get::<_, i64>(4)?, "uuid": r.get::<_, Option<String>>(5)?, "identity": r.get::<_, String>(6)?,
                "title": r.get::<_, Option<String>>(7)?, "artist": r.get::<_, Option<String>>(8)?, "album": r.get::<_, Option<String>>(9)?,
                "albumartist": r.get::<_, Option<String>>(10)?, "genre": r.get::<_, Option<String>>(11)?, "composer": r.get::<_, Option<String>>(12)?,
                "date": r.get::<_, Option<String>>(13)?, "year": r.get::<_, Option<i64>>(14)?, "tracknumber": r.get::<_, Option<i64>>(15)?,
                "discnumber": r.get::<_, Option<i64>>(16)?, "comment": r.get::<_, Option<String>>(17)?, "label": r.get::<_, Option<String>>(18)?,
                "format": r.get::<_, String>(19)?, "codec": r.get::<_, Option<String>>(20)?, "bitrate": r.get::<_, Option<i64>>(21)?,
                "samplerate": r.get::<_, Option<i64>>(22)?, "bitdepth": r.get::<_, Option<i64>>(23)?, "channels": r.get::<_, Option<i64>>(24)?,
                "duration": r.get::<_, Option<f64>>(25)?, "size": r.get::<_, i64>(26)?, "pictures": r.get::<_, i64>(27)?,
                "has_lyrics": r.get::<_, i64>(28)? != 0, "playcount": r.get::<_, i64>(29)?, "rating": r.get::<_, i64>(30)?,
                "last_played": r.get::<_, Option<i64>>(31)?, "added": r.get::<_, i64>(32)?,
                "rg_track_gain": r.get::<_, Option<f64>>(33)?, "rg_album_gain": r.get::<_, Option<f64>>(34)?,
                "totaltracks": r.get::<_, Option<i64>>(35)?,
                "tags": serde_json::from_str::<Value>(&r.get::<_, String>(36)?).unwrap_or(Value::Null),
            }),
        ))
    })?;
    for r in rows.flatten() {
        map.insert(r.0, r.1);
    }
    Ok(ids.iter().filter_map(|i| map.remove(i)).collect())
}

/// Every track as `[id, folder, filename, title, artist, duration, rating, plays, added, available,
/// album, albumartist, genre, year, tracknumber, discnumber, format, bitrate, samplerate, last_played,
/// has_lyrics, composer, label, comment, size]`, in folder and file name order.
pub fn brief(c: &Connection) -> anyhow::Result<Value> {
    let mut st = c.prepare(&format!(
        "SELECT f.id,f.folder,f.filename,COALESCE(f.title,''),COALESCE(f.artist,''),COALESCE(f.duration,0),COALESCE(r.rating,0),COALESCE(c.total,0),f.added_at,f.status=0,
                COALESCE(f.album,''),COALESCE(f.albumartist,''),COALESCE(f.genre,''),COALESCE(f.year,0),COALESCE(f.tracknumber,0),COALESCE(f.discnumber,0),
                f.ext,COALESCE(f.bitrate,0),COALESCE(f.samplerate,0),COALESCE(c.last_played,0),COALESCE(f.has_lyrics,0)<>0,
                COALESCE(f.composer,''),COALESCE(f.label,''),substr(COALESCE(f.comment,''),1,120),f.size
         FROM {FROM} ORDER BY f.folder COLLATE NOCASE, f.filename COLLATE NOCASE"
    ))?;
    let v = st
        .query_map([], |r| {
            Ok(json!([
                r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?,
                r.get::<_, f64>(5)?, r.get::<_, i64>(6)?, r.get::<_, i64>(7)?, r.get::<_, i64>(8)?, r.get::<_, bool>(9)?,
                r.get::<_, String>(10)?, r.get::<_, String>(11)?, r.get::<_, String>(12)?, r.get::<_, i64>(13)?, r.get::<_, i64>(14)?, r.get::<_, i64>(15)?,
                r.get::<_, String>(16)?, r.get::<_, i64>(17)?, r.get::<_, i64>(18)?, r.get::<_, i64>(19)?, r.get::<_, bool>(20)?,
                r.get::<_, String>(21)?, r.get::<_, String>(22)?, r.get::<_, String>(23)?, r.get::<_, i64>(24)?
            ]))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_conditions_compile() {
        let n: Node = serde_json::from_value(json!({
            "op": "and",
            "items": [
                {"field": "format", "cmp": "is", "value": "flac"},
                {"op": "or", "items": [
                    {"field": "bitdepth", "cmp": "gte", "value": 24},
                    {"field": "samplerate", "cmp": "gt", "value": 48000}
                ]},
                {"field": "tag:MOOD", "cmp": "contains", "value": "calm"}
            ]
        }))
        .unwrap();
        let mut p = vec![];
        let sql = compile(&n, &mut p);
        assert_eq!(p.len(), 4);
        assert!(sql.contains(" OR "));
        assert!(sql.contains("MOOD"));
    }

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        register(&c);
        let rows = [
            (1, "Alpha; Beta", r#"{"ARTIST":["Alpha","Beta"],"MOOD":["calm","dark"]}"#, "alpha beta"),
            (2, "Alphaville", r#"{"ARTIST":["Alphaville"],"MOOD":["happy"]}"#, "alphaville café cafe"),
            (3, "Beta", r#"{"ARTIST":["Beta"]}"#, "beta"),
        ];
        for (id, artist, tj, st) in rows {
            c.execute(
                "INSERT INTO files(id,root_id,path,folder,filename,sort_key,identity,artist,tags_json,search_text) VALUES(?1,1,?2,'/m','x',?2,?3,?4,?5,?6)",
                rusqlite::params![id, format!("/m/{id}"), format!("f:{id}"), artist, tj, st],
            )
            .unwrap();
        }
        c
    }

    fn q(c: &Connection, filter: Value, text: &str) -> Vec<i64> {
        let req = Request { filter: Some(serde_json::from_value(filter).unwrap()), text: text.into(), ..Default::default() };
        run(c, &req).unwrap()
    }

    #[test]
    fn multi_value_fields_match_each_value() {
        let c = mem();
        assert_eq!(q(&c, json!({"field": "artist", "cmp": "is", "value": "beta"}), ""), vec![1, 3]);
        assert_eq!(q(&c, json!({"field": "artist", "cmp": "is_not", "value": "Beta"}), ""), vec![2]);
        assert_eq!(q(&c, json!({"field": "artist", "cmp": "in", "value": "alphaville; alpha"}), ""), vec![1, 2]);
        assert_eq!(q(&c, json!({"field": "tag:MOOD", "cmp": "is", "value": "dark"}), ""), vec![1]);
        assert_eq!(q(&c, json!({"field": "tag:MOOD", "cmp": "starts", "value": "hap"}), ""), vec![2]);
        assert_eq!(q(&c, json!({"op": "and", "items": []}), "Café"), vec![2], "accent-insensitive search");
    }

    #[test]
    fn static_playlist_scope() {
        let c = mem();
        c.execute("INSERT INTO playlists(id,name,kind,created_at) VALUES(7,'p','static',0)", []).unwrap();
        for (pos, f) in ["f:3", "f:1"].iter().enumerate() {
            c.execute("INSERT INTO playlist_items(playlist_id,pos,identity) VALUES(7,?1,?2)", rusqlite::params![pos as i64, f]).unwrap();
        }
        let scope = Scope { kind: "playlist".into(), id: 7, ..Default::default() };
        let req = Request { scope: scope.clone(), ..Default::default() };
        assert_eq!(run(&c, &req).unwrap(), vec![3, 1], "playlist order");
        let req: Request = serde_json::from_value(json!({"scope": {"kind": "playlist", "id": 7}, "sort": [{"field": "playcount", "desc": true}]})).unwrap();
        assert_eq!(run(&c, &req).unwrap().len(), 2, "sorting joins counts/ratings");
    }

    #[test]
    fn playlist_entries_follow_identity_and_prefer_available_files() {
        let c = mem();
        // two rows share UUID "track-x": 4 is missing, 5 is available
        for (id, status) in [(4i64, 1i64), (5i64, 0i64)] {
            c.execute(
                "INSERT INTO files(id,root_id,path,folder,filename,sort_key,uuid,identity,status) VALUES(?1,1,?2,'/m','x',?2,'track-x','u:track-x',?3)",
                rusqlite::params![id, format!("/m/{id}"), status],
            )
            .unwrap();
        }
        c.execute("INSERT INTO playlists(id,name,kind,created_at,uuid) VALUES(7,'p','static',0,'pl-1')", []).unwrap();
        // duplicate entries are preserved, order follows pos; a copy converted to another format
        // appears automatically as soon as it is the available row with the same identity
        c.execute("INSERT INTO playlist_items(playlist_id,pos,identity) VALUES(7,0,'u:track-x'),(7,1,'f:1'),(7,2,'u:track-x')", []).unwrap();
        let req: Request = serde_json::from_value(json!({"scope": {"kind": "playlist", "id": 7}})).unwrap();
        assert_eq!(run(&c, &req).unwrap(), vec![5, 1, 5]);
        // deleting the available copy leaves the playlist pointing at the same identity (now missing)
        c.execute("DELETE FROM files WHERE id=5", []).unwrap();
        assert_eq!(run(&c, &req).unwrap(), vec![4, 1, 4]);
    }
}
