//! Automatic sync between any number of installations (Linux, Windows, Android).
//!
//! Every installation owns exactly one file in a shared place and only ever
//! writes that one. A sync reads everybody else's file, merges it, then
//! rewrites its own. Nobody overwrites anybody, so no locking is needed and
//! the result does not depend on the order in which devices sync.
//!
//! * Play counts: a file holds the monthly totals counted on that device. Here
//!   they are kept as one replaceable snapshot per device (an import batch with
//!   mode 'sync'), so renames, repeats and lowered numbers all come out right.
//! * Resets: carried with their time. A device's numbers for a track are
//!   ignored until its file shows that it has applied the reset itself.
//! * Ratings: the most recent change wins, clearing a rating included.
//! * Playlists: see `playlists::plan`.
//!
//! Where the files live is the business of a `Store`.
use crate::db::{get_setting, new_uuid, now_ms, set_setting, LOCAL_EVENTS_SQL};
use crate::playlists::{self, SyncMode, SyncPlaylist};
use crate::stats::{identity_info, norm_path, norm_uuid, valid_month, IdentityInfo, Resolved, Resolver};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const FORMAT: &str = "mothtune-sync";
const VERSION: i64 = 1;
/// Identity under which "reset everything" is stored.
pub const ALL: &str = "*";

// ------------------------------------------------------------------ this device

/// This installation. The id never changes; the name is only for people.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

pub fn device(c: &Connection, default_name: &str) -> anyhow::Result<Device> {
    if let Some(d) = get_setting(c, "sync.device").and_then(|v| serde_json::from_value(v).ok()) {
        return Ok(d);
    }
    let d = Device { id: new_uuid(), name: default_name.to_string() };
    set_setting(c, "sync.device", &serde_json::to_value(&d)?)?;
    Ok(d)
}

pub fn rename(c: &Connection, default_name: &str, name: &str) -> anyhow::Result<Device> {
    let name = name.trim();
    anyhow::ensure!(!name.is_empty(), "the device needs a name");
    let d = Device { name: name.to_string(), ..device(c, default_name)? };
    set_setting(c, "sync.device", &serde_json::to_value(&d)?)?;
    Ok(d)
}

/// What this installation uploaded last: recent write marks, and the time up
/// to which its own plays are contained in the uploaded file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Written {
    nonces: Vec<String>,
    /// seconds
    until: i64,
}

fn written(c: &Connection) -> Written {
    get_setting(c, "sync.written").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

// ------------------------------------------------------------------ ratings and resets

/// Sets (1-5) or clears (0) a rating and remembers when.
pub fn set_rating(c: &Connection, identity: &str, rating: i64) -> anyhow::Result<()> {
    let last: i64 = rating_state(c, identity)?.map(|(_, at)| at).unwrap_or(0);
    write_rating(c, identity, rating, now_ms().max(last + 1))
}

fn write_rating(c: &Connection, identity: &str, rating: i64, at: i64) -> anyhow::Result<()> {
    if rating <= 0 {
        c.execute("DELETE FROM ratings WHERE identity=?1", [identity])?;
    } else {
        c.execute(
            "INSERT INTO ratings(identity, rating) VALUES(?1,?2) ON CONFLICT(identity) DO UPDATE SET rating=excluded.rating",
            params![identity, rating.min(5)],
        )?;
    }
    c.execute(
        "INSERT INTO rating_log(identity, at) VALUES(?1,?2) ON CONFLICT(identity) DO UPDATE SET at=excluded.at",
        params![identity, at],
    )?;
    Ok(())
}

/// (rating or 0, changed at). Ratings from before sync existed count as time 0.
fn rating_state(c: &Connection, identity: &str) -> anyhow::Result<Option<(i64, i64)>> {
    let r: Option<i64> = c.prepare_cached("SELECT rating FROM ratings WHERE identity=?1")?.query_row([identity], |r| r.get(0)).optional()?;
    let at: Option<i64> = c.prepare_cached("SELECT at FROM rating_log WHERE identity=?1")?.query_row([identity], |r| r.get(0)).optional()?;
    Ok((r.is_some() || at.is_some()).then(|| (r.unwrap_or(0), at.unwrap_or(0))))
}

/// Remembers that play counts were reset, so the reset reaches other devices.
pub fn note_reset(c: &Connection, identity: &str, at: i64) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO resets(identity, at) VALUES(?1,?2) ON CONFLICT(identity) DO UPDATE SET at=MAX(at, excluded.at)",
        params![identity, at],
    )?;
    Ok(())
}

fn resets(c: &Connection) -> anyhow::Result<HashMap<String, i64>> {
    let mut st = c.prepare("SELECT identity, at FROM resets")?;
    let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(v)
}

fn reset_at(m: &HashMap<String, i64>, identity: &str) -> i64 {
    m.get(identity).copied().unwrap_or(0).max(m.get(ALL).copied().unwrap_or(0))
}

/// Applies a reset made elsewhere: whatever was counted here up to then goes.
fn apply_reset(c: &Connection, identity: &str, at: i64) -> anyhow::Result<()> {
    let s = at / 1000;
    if identity == ALL {
        c.execute("DELETE FROM plays WHERE ts<=?1", [s])?;
        c.execute("DELETE FROM adjustments WHERE created_at<=?1", [s])?;
    } else {
        c.execute(
            &format!(
                "DELETE FROM plays WHERE ts<=?2 AND id IN (SELECT p.id FROM plays p LEFT JOIN files f ON f.id=p.file_id WHERE {}=?1)",
                crate::db::PLAY_IDENTITY_SQL
            ),
            params![identity, s],
        )?;
        c.execute("DELETE FROM adjustments WHERE identity=?1 AND created_at<=?2", params![identity, s])?;
    }
    note_reset(c, identity, at)
}

// ------------------------------------------------------------------ the file

/// How a track is named in a file: by UUID, else by path inside the music folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Key {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

impl Key {
    fn of(identity: &str, info: &HashMap<String, IdentityInfo>) -> Option<Key> {
        let i = info.get(identity);
        let k = Key {
            uuid: identity.strip_prefix("u:").map(String::from),
            path: i.and_then(|i| i.path.clone()),
            title: i.and_then(|i| i.title.clone()),
        };
        (k.uuid.is_some() || k.path.is_some()).then_some(k)
    }

    /// The identity here. A track that is not in this library is kept by its
    /// UUID; without one there is nothing to hold on to until the file arrives.
    fn resolve(&self, res: &Resolver) -> Option<String> {
        let (uuid, path) = (norm_uuid(self.uuid.as_deref()), norm_path(self.path.as_deref()));
        match res.resolve_keys(uuid.as_deref(), path.as_deref(), self.title.as_deref()) {
            Resolved::Matched(i) => Some(i),
            Resolved::UnknownUuid(u) => Some(format!("u:{u}")),
            Resolved::Unmatched => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Plays {
    #[serde(flatten)]
    key: Key,
    month: String,
    /// Can be negative: a manual correction of plays counted on another device.
    plays: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Daily {
    #[serde(flatten)]
    key: Key,
    day: String, // YYYY-MM-DD, local to the device that counted it
    plays: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reset {
    #[serde(flatten)]
    key: Key,
    #[serde(default)]
    all: bool,
    at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rating {
    #[serde(flatten)]
    key: Key,
    rating: i64,
    at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Doc {
    format: String,
    version: i64,
    device: Device,
    nonce: String,
    exported_at: i64,
    records: Vec<Plays>,
    /// Optional automatic-play counts per track and day. Kept optional and
    /// additive so older installations can still read and write version 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    daily: Vec<Daily>,
    resets: Vec<Reset>,
    ratings: Vec<Rating>,
    playlists: Value,
}

fn build(c: &Connection, me: &Device, covers: &Path) -> anyhow::Result<Doc> {
    let info = identity_info(c)?;
    let exported_at = now_ms();
    let mut st = c.prepare(&format!("SELECT identity, month, SUM(n) FROM ({LOCAL_EVENTS_SQL}) GROUP BY identity, month HAVING SUM(n)<>0 ORDER BY identity, month"))?;
    let rows: Vec<(String, String, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let records = rows.into_iter().filter_map(|(i, month, plays)| Some(Plays { key: Key::of(&i, &info)?, month, plays })).collect();
    let daily = {
        let mut st = c.prepare(
            "SELECT identity, day, COUNT(*) FROM (
               SELECT CASE WHEN COALESCE(NULLIF(p.uuid,''), NULLIF(f.uuid,'')) IS NOT NULL
                           THEN 'u:' || COALESCE(NULLIF(p.uuid,''), f.uuid)
                           ELSE 'f:' || p.file_id END AS identity,
                      p.day AS day
               FROM plays p LEFT JOIN files f ON f.id=p.file_id
             ) WHERE day<>'' GROUP BY identity, day ORDER BY identity, day",
        )?;
        let rows: Vec<(String, String, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
        rows.into_iter()
            .filter(|(_, _, plays)| *plays > 0)
            .filter_map(|(i, day, plays)| Some(Daily { key: Key::of(&i, &info)?, day, plays }))
            .collect()
    };
    let resets = resets(c)?
        .into_iter()
        .filter_map(|(i, at)| {
            let all = i == ALL;
            Some(Reset { key: if all { Key::default() } else { Key::of(&i, &info)? }, all, at })
        })
        .collect();
    let mut st = c.prepare(
        "SELECT identity, COALESCE((SELECT rating FROM ratings r WHERE r.identity=x.identity),0),
                COALESCE((SELECT at FROM rating_log l WHERE l.identity=x.identity),0)
         FROM (SELECT identity FROM ratings UNION SELECT identity FROM rating_log) x",
    )?;
    let rows: Vec<(String, i64, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let ratings = rows.into_iter().filter_map(|(i, rating, at)| Some(Rating { key: Key::of(&i, &info)?, rating, at })).collect();
    Ok(Doc {
        format: FORMAT.into(),
        version: VERSION,
        device: me.clone(),
        nonce: new_uuid(),
        exported_at,
        records,
        daily,
        resets,
        ratings,
        playlists: Value::Array(playlists::export_sync(c, covers)?),
    })
}

fn parse(bytes: &[u8]) -> anyhow::Result<Doc> {
    let v: Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(v["format"] == FORMAT, "not a Mothtune sync file");
    let ver = v["version"].as_i64().unwrap_or(0);
    anyhow::ensure!(ver <= VERSION, "written by a newer Mothtune; update this one to read it");
    Ok(serde_json::from_value(v)?)
}

// ------------------------------------------------------------------ merge

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    /// Names of the other devices found.
    pub devices: Vec<String>,
    pub plays_changed: bool,
    pub activity_changed: bool,
    pub ratings_changed: usize,
    pub playlists_changed: bool,
    pub warnings: Vec<String>,
}

/// The import batch that holds the snapshot of a device (created on demand).
fn device_batch(c: &Connection, d: &Device) -> anyhow::Result<i64> {
    let id: Option<i64> = c.query_row("SELECT id FROM import_batches WHERE mode='sync' AND device_id=?1", [&d.id], |r| r.get(0)).optional()?;
    if let Some(id) = id {
        c.execute("UPDATE import_batches SET source_name=?1, rolled_back=0 WHERE id=?2", params![d.name, id])?;
        return Ok(id);
    }
    c.execute(
        "INSERT INTO import_batches(created_at, source_name, file_hash, mode, records, matched, plays, report_json, device_id)
         VALUES(?1,?2,'','sync',0,0,0,'{}',?3)",
        params![crate::db::now(), d.name, d.id],
    )?;
    Ok(c.last_insert_rowid())
}

fn playlist_state(c: &Connection) -> anyhow::Result<Vec<(String, i64)>> {
    let mut st = c.prepare("SELECT uuid, updated_at FROM playlists ORDER BY uuid")?;
    let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(v)
}

/// Forgets the play snapshots imported from devices whose files are no longer
/// in a complete, successful listing. Their local data is untouched; a file
/// that comes back is imported again from scratch.
fn cleanup_absent(c: &Connection, me: &Device, present: &HashSet<String>) -> anyhow::Result<(bool, bool)> {
    let mut st = c.prepare(
        "SELECT id, device_id FROM import_batches
         WHERE mode='sync' AND rolled_back=0 AND device_id IS NOT NULL AND device_id<>?1",
    )?;
    let batches: Vec<(i64, String)> = st
        .query_map([&me.id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(st);
    let mut changed = false;
    for (batch, device) in batches {
        if present.contains(&device) {
            continue;
        }
        let removed = c.execute("DELETE FROM adjustments WHERE batch_id=?1", [batch])?;
        c.execute("UPDATE import_batches SET rolled_back=1 WHERE id=?1", [batch])?;
        if removed > 0 {
            changed = true;
        }
    }
    let mut st = c.prepare("SELECT DISTINCT device_id FROM sync_daily WHERE device_id<>?1")?;
    let devices: Vec<String> = st.query_map([&me.id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(st);
    let mut daily_changed = false;
    for device in devices {
        if present.contains(&device) {
            continue;
        }
        if c.execute("DELETE FROM sync_daily WHERE device_id=?1", [&device])? > 0 {
            daily_changed = true;
        }
    }
    Ok((changed, daily_changed))
}

fn valid_day(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// Merges the files of other devices. All or nothing.
fn merge(c: &Connection, docs: &[Doc], me: &Device, present: &HashSet<String>, covers: &Path) -> anyhow::Result<Report> {
    let mut rep = Report { devices: docs.iter().map(|d| d.device.name.clone()).collect(), ..Default::default() };
    let tx = Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
    let res = Resolver::new(&tx)?;

    // 0. a device whose file is gone from Drive no longer contributes its
    //    imported snapshot here (it is imported again if the file returns)
    let (plays_removed, daily_removed) = cleanup_absent(&tx, me, present)?;
    if plays_removed {
        rep.plays_changed = true;
    }
    if daily_removed {
        rep.activity_changed = true;
    }

    // 1. resets of everybody first: they decide which numbers still count
    let mut acks: Vec<HashMap<String, i64>> = vec![];
    for d in docs {
        let mut ack: HashMap<String, i64> = HashMap::new();
        for r in &d.resets {
            let ident = if r.all { Some(ALL.to_string()) } else { r.key.resolve(&res) };
            if let Some(i) = ident {
                let e = ack.entry(i).or_default();
                *e = r.at.max(*e);
            }
        }
        for (i, at) in &ack {
            if *at > reset_at(&resets(&tx)?, i) {
                apply_reset(&tx, i, *at)?;
                rep.plays_changed = true;
            }
        }
        acks.push(ack);
    }
    let known = resets(&tx)?;

    // 2. play counts: replace the snapshot of each device
    for (d, ack) in docs.iter().zip(&acks) {
        // 2a. daily automatic plays (optional field; old files simply have none)
        let mut want_daily: BTreeMap<(String, String), i64> = BTreeMap::new();
        for r in &d.daily {
            if !valid_day(&r.day) || r.plays <= 0 {
                continue;
            }
            if let Some(i) = r.key.resolve(&res).filter(|i| reset_at(ack, i) >= reset_at(&known, i)) {
                *want_daily.entry((i, r.day.clone())).or_default() += r.plays;
            }
        }
        let have_daily: BTreeMap<(String, String), i64> = {
            let mut st = tx.prepare("SELECT identity, day, plays FROM sync_daily WHERE device_id=?1")?;
            let v = st.query_map([&d.device.id], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?.collect::<Result<_, _>>()?;
            v
        };
        if have_daily != want_daily {
            rep.activity_changed = true;
            tx.execute("DELETE FROM sync_daily WHERE device_id=?1", [&d.device.id])?;
            let mut ins = tx.prepare("INSERT INTO sync_daily(device_id, identity, day, plays) VALUES(?1, ?2, ?3, ?4)")?;
            for ((i, day), n) in &want_daily {
                ins.execute(params![&d.device.id, i, day, n])?;
            }
        }

        let mut want: BTreeMap<(String, String), i64> = BTreeMap::new();
        for r in &d.records {
            if !valid_month(&r.month) {
                continue;
            }
            if let Some(i) = r.key.resolve(&res).filter(|i| reset_at(ack, i) >= reset_at(&known, i)) {
                *want.entry((i, r.month.clone())).or_default() += r.plays;
            }
        }
        want.retain(|_, n| *n != 0);
        let batch = device_batch(&tx, &d.device)?;
        // numbers of this device that were imported by hand are part of the snapshot
        let mut stale: Vec<i64> = {
            let mut st = tx.prepare(
                "SELECT id FROM import_batches WHERE mode='totals' AND rolled_back=0 AND (device_id=?1 OR (device_id IS NULL AND source_name=?2))",
            )?;
            let v = st.query_map(params![d.device.id, d.device.name], |r| r.get(0))?.collect::<Result<_, _>>()?;
            v
        };
        for b in &stale {
            tx.execute("UPDATE import_batches SET rolled_back=1 WHERE id=?1", [b])?;
        }
        let have: BTreeMap<(String, String), i64> = {
            let mut st = tx.prepare("SELECT identity, month, SUM(delta) FROM adjustments WHERE batch_id=?1 GROUP BY identity, month")?;
            let v = st.query_map([batch], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?.collect::<Result<_, _>>()?;
            v
        };
        if have == want && stale.is_empty() {
            continue;
        }
        rep.plays_changed = true;
        stale.push(batch);
        for b in &stale {
            tx.execute("DELETE FROM adjustments WHERE batch_id=?1", [b])?;
        }
        let at = crate::db::now();
        let mut ins = tx.prepare("INSERT INTO adjustments(identity, month, delta, kind, batch_id, created_at) VALUES(?1,?2,?3,'import',?4,?5)")?;
        for ((i, month), n) in &want {
            ins.execute(params![i, month, n, batch, at])?;
        }
        tx.execute(
            "UPDATE import_batches SET created_at=?1, records=?2, matched=?2, plays=?3 WHERE id=?4",
            params![at, want.len() as i64, want.values().sum::<i64>(), batch],
        )?;
    }

    // 3. ratings: latest change wins; the higher one on a tie, so all agree
    for r in docs.iter().flat_map(|d| &d.ratings) {
        let Some(i) = r.key.resolve(&res) else { continue };
        let rating = r.rating.clamp(0, 5);
        let (mine, at) = rating_state(&tx, &i)?.unwrap_or((0, -1));
        if (r.at, rating) > (at, mine) {
            write_rating(&tx, &i, rating, r.at)?;
            rep.ratings_changed += (rating != mine) as usize;
        }
    }

    // 4. playlists: all versions in the order they were made, whoever holds them
    let mut lists: Vec<SyncPlaylist> = vec![];
    for d in docs {
        let (l, errors) = playlists::parse_sync(Some(&d.playlists));
        lists.extend(l);
        rep.warnings.extend(errors.into_iter().map(|e| format!("{}: {e}", d.device.name)));
    }
    lists.sort_by_key(|p| p.updated_at);
    let before = playlist_state(&tx)?;
    playlists::commit_import(&tx, &lists, &res, SyncMode::Sync, covers, 0)?;
    tx.execute("DELETE FROM import_playlist_backup WHERE batch_id=0", [])?; // nothing to undo
    rep.playlists_changed = before != playlist_state(&tx)?;

    if rep.plays_changed {
        crate::db::rebuild_counts(&tx)?;
    }
    tx.commit()?;
    Ok(rep)
}

// ------------------------------------------------------------------ transport

/// The shared place: a flat set of small named files.
pub trait Store {
    fn list(&self) -> anyhow::Result<Vec<String>>;
    fn get(&self, name: &str) -> anyhow::Result<Vec<u8>>;
    /// Replaces the file as a whole; readers never see half of it.
    fn put(&self, name: &str, data: &[u8]) -> anyhow::Result<()>;
}

/// A plain directory (Syncthing, a network share, a mounted cloud drive).
pub struct FolderStore(pub PathBuf);

impl Store for FolderStore {
    fn list(&self) -> anyhow::Result<Vec<String>> {
        let rd = std::fs::read_dir(&self.0).map_err(|e| anyhow::anyhow!("cannot open the sync folder: {e}"))?;
        Ok(rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
    }
    fn get(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        Ok(std::fs::read(self.0.join(name))?)
    }
    fn put(&self, name: &str, data: &[u8]) -> anyhow::Result<()> {
        let tmp = self.0.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, self.0.join(name))?;
        Ok(())
    }
}

fn file_name(id: &str) -> String {
    format!("mothtune-{id}.json")
}

/// The device id in a sync file name; None for anything else in the folder
/// (such as Syncthing's "….sync-conflict-….json").
fn id_of(name: &str) -> Option<&str> {
    let id = name.strip_prefix("mothtune-")?.strip_suffix(".json")?;
    (id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then_some(id)
}

/// True when this installation's file was last written by somebody else: the
/// database was copied to another computer, or an old copy was restored.
pub fn identity_taken(c: &Connection, store: &dyn Store, default_name: &str) -> anyhow::Result<bool> {
    let name = file_name(&device(c, default_name)?.id);
    if !store.list()?.contains(&name) {
        let w = written(c);
        anyhow::ensure!(!w.nonces.is_empty() || w.until == 0, "this is a copy of another device: let that one sync first, then this one");
        return Ok(false);
    }
    // our own file cut off halfway: simply write it again
    let Ok(v) = serde_json::from_slice::<Value>(&store.get(&name)?) else { return Ok(false) };
    Ok(!written(c).nonces.iter().any(|n| v["nonce"] == n.as_str()))
}

/// Turns this database, taken from a backup made at `at` (seconds), into a copy
/// next to the original. The first sync finds the identity taken and continues
/// as a new device; everything up to `at` then comes from the original's file.
pub fn mark_copy(c: &Connection, at: i64, name: &str) -> anyhow::Result<()> {
    let w = Written { nonces: vec![], until: at.max(written(c).until).max(1) };
    let d = Device { name: name.to_string(), ..device(c, name)? };
    set_setting(c, "sync.device", &serde_json::to_value(&d)?)?;
    set_setting(c, "sync.written", &serde_json::to_value(&w)?)?;
    c.execute("DELETE FROM settings WHERE key='sync.last'", [])?;
    Ok(())
}

/// Continues as a new device after `identity_taken`. The plays up to the last
/// upload stay with the old identity's file and come back from there; keeping
/// them here as well would count them twice. Take a snapshot first.
pub fn new_identity(c: &Connection, default_name: &str) -> anyhow::Result<Device> {
    let until = written(c).until;
    let tx = Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
    let d = Device { id: new_uuid(), name: device(&tx, default_name)?.name };
    tx.execute("DELETE FROM plays WHERE ts<=?1", [until])?;
    tx.execute("DELETE FROM adjustments WHERE kind<>'import' AND created_at<=?1", [until])?;
    set_setting(&tx, "sync.device", &serde_json::to_value(&d)?)?;
    set_setting(&tx, "sync.written", &serde_json::to_value(Written::default())?)?;
    crate::db::rebuild_counts(&tx)?;
    tx.commit()?;
    Ok(d)
}

/// One full sync: read the others, merge, publish our own state.
/// Callers check `identity_taken` first and do not run two at a time.
pub fn run(c: &Connection, store: &dyn Store, default_name: &str, covers: &Path) -> anyhow::Result<Report> {
    let me = device(c, default_name)?;
    let mut docs = vec![];
    let mut warnings = vec![];
    let names = store.list()?;
    let present: HashSet<String> = names.iter().filter_map(|name| id_of(name).map(String::from)).collect();
    for name in names {
        let Some(id) = id_of(&name).filter(|id| *id != me.id) else { continue };
        // a damaged file must not stop the others; what it said before stays
        match store.get(&name).and_then(|b| parse(&b)) {
            Ok(d) if d.device.id == id => docs.push(d),
            Ok(_) => warnings.push(format!("{name}: belongs to another device")),
            Err(e) => warnings.push(format!("{name}: {e:#}")),
        }
    }
    docs.sort_by(|a, b| a.device.id.cmp(&b.device.id));
    let mut rep = merge(c, &docs, &me, &present, covers)?;
    rep.warnings.extend(warnings);

    let doc = build(c, &me, covers)?;
    // noted before the upload: if it is cut off afterwards we still know our own file
    let mut w = written(c);
    w.nonces.insert(0, doc.nonce.clone());
    w.nonces.truncate(8);
    playlists::mark_exported(c)?;
    set_setting(c, "sync.written", &serde_json::to_value(&w)?)?;
    store.put(&file_name(&me.id), &serde_json::to_vec(&doc)?)?;
    w.until = doc.exported_at / 1000;
    set_setting(c, "sync.written", &serde_json::to_value(&w)?)?;
    set_setting(c, "sync.last", &json!({"at": now_ms(), "report": rep}))?;
    Ok(rep)
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
