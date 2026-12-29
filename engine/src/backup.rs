//! A backup of this installation in one file: library, plays, ratings,
//! playlists with covers, settings and the sync identity. It moves an
//! installation to another device or app, or copies it there.
//!
//! The file is an ordinary copy of the database with two extra tables. The
//! Google sign-in is not in the database and so never part of it.
//!
//! An import is only prepared while the program runs (`stage`). The next start
//! puts it in place (`apply`) before anything opens the database.
use crate::db::{get_setting, now, set_setting};
use anyhow::{bail, ensure, Context};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const FORMAT: &str = "mothtune-backup";
const VERSION: i64 = 1;

fn staged(dir: &Path) -> PathBuf {
    dir.join("restore.db")
}

/// Writes the backup. `interface` is what the app keeps outside the database.
pub fn export(c: &Connection, covers: &Path, target: &Path, device: &str, moving: bool, interface: &Value) -> anyhow::Result<Value> {
    // written next to the target and renamed, so a failed export leaves no half file
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let r = write(c, covers, &tmp, device, moving, interface).and_then(|v| {
        std::fs::rename(&tmp, target)?;
        Ok(v)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn write(c: &Connection, covers: &Path, tmp: &Path, device: &str, moving: bool, interface: &Value) -> anyhow::Result<Value> {
    c.execute("VACUUM INTO ?1", [tmp.to_string_lossy()]).context("could not write the backup")?;
    let b = Connection::open(tmp)?;
    let tx = b.unchecked_transaction()?;
    tx.execute_batch("CREATE TABLE backup(info TEXT NOT NULL); CREATE TABLE backup_covers(name TEXT PRIMARY KEY, data BLOB NOT NULL);")?;
    // moved before (the file got lost, say): only this place stopped syncing, not the next one
    if get_setting(&tx, "sync.moved").is_some() {
        tx.execute("DELETE FROM settings WHERE key IN ('sync.moved','sync.auto')", [])?;
    }
    let names: Vec<String> = tx.prepare("SELECT cover FROM playlists WHERE cover IS NOT NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for n in names {
        if let Ok(data) = std::fs::read(covers.join(&n)) {
            tx.execute("INSERT OR IGNORE INTO backup_covers(name, data) VALUES(?1,?2)", params![n, data])?;
        }
    }
    let info = json!({
        "format": FORMAT, "version": VERSION, "app": env!("CARGO_PKG_VERSION"), "created_at": now(),
        "device": device, "system": std::env::consts::OS, "moving": moving, "interface": interface,
    });
    tx.execute("INSERT INTO backup(info) VALUES(?1)", [info.to_string()])?;
    tx.commit()?;
    drop(b);
    inspect(tmp)
}

/// What is in a backup file; fails when it is not a usable one.
pub fn inspect(file: &Path) -> anyhow::Result<Value> {
    let c = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).context("cannot open the file")?;
    let info: String = c.query_row("SELECT info FROM backup", [], |r| r.get(0)).ok().context("this is not a Mothtune backup")?;
    let mut info: Value = serde_json::from_str(&info).context("this is not a Mothtune backup")?;
    ensure!(info["format"] == FORMAT, "this is not a Mothtune backup");
    ensure!(info["version"].as_i64().is_some_and(|v| v <= VERSION), "this backup is from a newer version of Mothtune; update this one first");
    // Mothtune never makes triggers or views: they would run with the user's data
    let foreign: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type IN ('trigger','view')", [], |r| r.get(0))?;
    let ok: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).unwrap_or_default();
    ensure!(foreign == 0 && ok == "ok", "the backup is damaged");
    let n = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).context("the backup is damaged");
    info["tracks"] = json!(n("SELECT COUNT(*) FROM files")?);
    info["plays"] = json!(n("SELECT COUNT(*) FROM plays")?);
    info["ratings"] = json!(n("SELECT COUNT(*) FROM ratings")?);
    info["playlists"] = json!(n("SELECT COUNT(*) FROM playlists WHERE deleted_at IS NULL")?);
    Ok(info)
}

/// Prepares an import for the next start. With `keep` this installation takes
/// over the sync identity; otherwise it becomes a device of its own.
pub fn stage(dir: &Path, file: &Path, keep: bool, own_name: &str) -> anyhow::Result<Value> {
    inspect(file)?;
    let tmp = dir.join("restore.part");
    let r = prepare(&tmp, file, keep, own_name).and_then(|v| {
        std::fs::rename(&tmp, staged(dir))?;
        Ok(v)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn prepare(tmp: &Path, file: &Path, keep: bool, own_name: &str) -> anyhow::Result<Value> {
    std::fs::copy(file, tmp).context("could not copy the backup")?;
    let info = inspect(tmp)?;
    if !keep {
        let c = Connection::open(tmp)?;
        crate::sync::mark_copy(&c, info["created_at"].as_i64().unwrap_or_else(now), own_name)?;
    }
    Ok(info)
}

/// Puts a prepared import in place. The database it replaces is kept in the
/// snapshots folder. Can be interrupted at any point and simply runs again.
pub fn apply(db_path: &Path) -> anyhow::Result<bool> {
    let dir = db_path.parent().unwrap_or(Path::new("."));
    let new = staged(dir);
    if !new.is_file() {
        return Ok(false);
    }
    // after a restart the previous process may still be saving
    wait_until_closed(db_path)?;
    let r = put_in_place(db_path, dir, &new);
    if r.is_err() {
        // keep running with what was there instead of failing at every start
        let _ = std::fs::rename(&new, dir.join("restore-failed.db"));
    }
    r.map(|()| true)
}

/// Leaving WAL mode only works while nobody else has the database open.
fn wait_until_closed(db_path: &Path) -> anyhow::Result<()> {
    if !db_path.is_file() {
        return Ok(());
    }
    for _ in 0..100 {
        let c = Connection::open(db_path)?;
        if c.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get::<_, String>(0)).is_ok_and(|m| m == "delete") {
            return Ok(());
        }
        drop(c);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    bail!("the library is still in use by another Mothtune; close it and start again")
}

fn put_in_place(db_path: &Path, dir: &Path, new: &Path) -> anyhow::Result<()> {
    inspect_or_unpacked(new)?;
    let covers = dir.join("playlist-covers");
    {
        let c = Connection::open(new)?;
        if c.prepare("SELECT 1 FROM sqlite_master WHERE name='backup_covers'")?.exists([])? {
            std::fs::create_dir_all(&covers)?;
            let mut st = c.prepare("SELECT name, data FROM backup_covers")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let (name, data): (String, Vec<u8>) = (r.get(0)?, r.get(1)?);
                // plain file names only: a crafted backup must not write elsewhere
                if name.starts_with("pl-") && name.ends_with(".jpg") && !name.contains(['/', '\\', ':']) {
                    std::fs::write(covers.join(name), data)?;
                }
            }
        }
        c.execute_batch("DROP TABLE IF EXISTS backup_covers; DROP TABLE IF EXISTS backup;")?;
    }
    if db_path.is_file() {
        let snaps = dir.join("snapshots");
        std::fs::create_dir_all(&snaps)?;
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
        let old = Connection::open(db_path)?;
        old.execute("VACUUM INTO ?1", [snaps.join(format!("before-import-{stamp}.db")).to_string_lossy()]).context("could not save a safety copy of the database")?;
    }
    for end in ["-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_os_string();
        p.push(end);
        match std::fs::remove_file(PathBuf::from(p)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    std::fs::rename(new, db_path)?;
    Ok(())
}

/// A start that was cut off may have removed the backup tables already.
fn inspect_or_unpacked(file: &Path) -> anyhow::Result<()> {
    let c = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if get_setting(&c, "sync.device").is_none() && c.prepare("SELECT 1 FROM files LIMIT 1").is_err() {
        bail!("the prepared import is damaged");
    }
    Ok(())
}

/// This installation has moved away: it must not sync by itself any more, or
/// the new place would take it for a second device.
pub fn moved_away(c: &Connection) -> anyhow::Result<()> {
    if get_setting(c, "sync.auto") != Some(json!(false)) {
        set_setting(c, "sync.moved", &json!(true))?;
        set_setting(c, "sync.auto", &json!(false))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mothtune-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("playlist-covers")).unwrap();
        d
    }

    fn library(dir: &Path, plays: i64) -> Connection {
        let c = crate::db::open(&dir.join("library.db")).unwrap();
        crate::db::init(&c).unwrap();
        for i in 0..plays {
            c.execute("INSERT INTO plays(file_id, uuid, ts, day, month) VALUES(1,'a',?1,'2026-01-01','2026-01')", [i + 1000]).unwrap();
        }
        c
    }

    fn plays(c: &Connection) -> i64 {
        c.query_row("SELECT COUNT(*) FROM plays", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn moves_everything_and_keeps_the_replaced_library() {
        let (a, b) = (folder("a"), folder("b"));
        let c = library(&a, 5);
        let id = crate::sync::device(&c, "old").unwrap().id;
        let p = crate::playlists::create(&c, "Mix", "static", None).unwrap();
        std::fs::write(a.join("playlist-covers/pl-1-2.jpg"), b"picture").unwrap();
        c.execute("UPDATE playlists SET cover='pl-1-2.jpg' WHERE id=?1", [p]).unwrap();
        set_setting(&c, "ui", &json!({"theme": "x"})).unwrap();
        let f = a.join("b.mothtune");
        let i = export(&c, &a.join("playlist-covers"), &f, "old", true, &json!({"accent": "3"})).unwrap();
        assert_eq!((i["plays"].as_i64(), i["playlists"].as_i64(), i["moving"].as_bool()), (Some(5), Some(1), Some(true)));

        let old = library(&b, 2);
        let i = stage(&b, &f, true, "new").unwrap();
        assert_eq!(i["interface"]["accent"], "3");
        assert_eq!(plays(&old), 2, "nothing changes before the restart");
        let busy = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(old);
        });
        assert!(apply(&b.join("library.db")).unwrap());
        assert!(busy.is_finished(), "waits for the old process");
        assert!(!apply(&b.join("library.db")).unwrap(), "only once");
        let n = library(&b, 0);
        assert_eq!(plays(&n), 5);
        assert_eq!(crate::sync::device(&n, "new").unwrap().id, id);
        assert_eq!(get_setting(&n, "ui").unwrap()["theme"], "x");
        assert!(!n.prepare("SELECT 1 FROM sqlite_master WHERE name LIKE 'backup%'").unwrap().exists([]).unwrap());
        assert_eq!(std::fs::read(b.join("playlist-covers/pl-1-2.jpg")).unwrap(), b"picture");
        let kept = std::fs::read_dir(b.join("snapshots")).unwrap().flatten().next().unwrap().path();
        assert_eq!(plays(&Connection::open(kept).unwrap()), 2);
        for d in [a, b] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn moving_twice_does_not_carry_the_stopped_sync_along() {
        let a = folder("d");
        let c = library(&a, 1);
        let f = a.join("m.mothtune");
        let auto = |f: &Path| get_setting(&Connection::open(f).unwrap(), "sync.auto");
        moved_away(&c).unwrap();
        moved_away(&c).unwrap();
        assert_eq!(get_setting(&c, "sync.auto"), Some(json!(false)));
        export(&c, &a, &f, "d", true, &Value::Null).unwrap();
        assert_eq!(auto(&f), None, "syncs by itself again");
        // switched off by the user: stays off
        c.execute("DELETE FROM settings WHERE key='sync.moved'", []).unwrap();
        moved_away(&c).unwrap();
        export(&c, &a, &f, "d", true, &Value::Null).unwrap();
        assert_eq!(auto(&f), Some(json!(false)));
        let _ = std::fs::remove_dir_all(a);
    }

    #[test]
    fn refuses_other_files_and_writes_only_covers() {
        let a = folder("c");
        let c = library(&a, 1);
        let f = a.join("x.mothtune");
        std::fs::write(&f, b"hello").unwrap();
        assert!(inspect(&f).is_err() && stage(&a, &f, true, "n").is_err());
        assert!(inspect(&a.join("library.db")).is_err(), "a plain database is no backup");
        let _ = std::fs::remove_file(&f);
        export(&c, &a, &f, "d", false, &Value::Null).unwrap();
        let e = Connection::open(&f).unwrap();
        e.execute("INSERT INTO backup_covers VALUES('pl-/../../evil.jpg', x'00')", []).unwrap();
        stage(&a, &f, true, "n").unwrap();
        drop(c);
        apply(&a.join("library.db")).unwrap();
        assert_eq!(std::fs::read_dir(a.join("playlist-covers")).unwrap().count(), 0);
        e.execute_batch("CREATE TRIGGER t AFTER INSERT ON plays BEGIN DELETE FROM ratings; END;").unwrap();
        assert!(inspect(&f).is_err());
        e.execute_batch("DROP TRIGGER t; UPDATE backup SET info=json_set(info,'$.version',99);").unwrap();
        assert!(inspect(&f).unwrap_err().to_string().contains("newer"));
        let _ = std::fs::remove_dir_all(a);
    }
}
