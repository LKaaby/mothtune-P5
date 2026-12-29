use super::*;
use std::cell::RefCell;

/// A shared folder in memory.
#[derive(Default)]
struct Cloud(RefCell<BTreeMap<String, Vec<u8>>>);

impl Store for Cloud {
    fn list(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.0.borrow().keys().cloned().collect())
    }
    fn get(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        self.0.borrow().get(name).cloned().ok_or_else(|| anyhow::anyhow!("gone"))
    }
    fn put(&self, name: &str, data: &[u8]) -> anyhow::Result<()> {
        self.0.borrow_mut().insert(name.into(), data.to_vec());
        Ok(())
    }
}

struct Dev {
    c: Connection,
    name: &'static str,
}

/// An installation with tracks a, b (UUIDs) and c (none), each device with
/// its own folder and file type, like compressed copies on a phone.
fn dev(name: &'static str, root: &str, ext: &str) -> Dev {
    let c = Connection::open_in_memory().unwrap();
    crate::db::init(&c).unwrap();
    c.execute("INSERT INTO roots(id,path,added_at) VALUES(1,?1,0)", [root]).unwrap();
    for (id, t, uuid) in [(1, "a", Some("ua")), (2, "b", Some("ub")), (3, "c", None)] {
        let ident = uuid.map(|u| format!("u:{u}")).unwrap_or(format!("f:{id}"));
        let ext = if uuid.is_some() { ext } else { "mp3" };
        c.execute(
            "INSERT INTO files(id,root_id,path,folder,filename,sort_key,uuid,identity,title) VALUES(?1,1,?2,'x','x','x',?3,?4,?5)",
            params![id, format!("{root}/A/{t}.{ext}"), uuid, ident, t],
        )
        .unwrap();
    }
    // fixed ids: files are read in id order, and the tests rely on the worst one
    let n = ["windows", "linux", "phone", "fourth"].iter().position(|x| *x == name).unwrap();
    let id = format!("0000000{n}-0000-4000-8000-000000000000");
    set_setting(&c, "sync.device", &json!({"id": id, "name": name})).unwrap();
    Dev { c, name }
}

fn three() -> (Dev, Dev, Dev) {
    (dev("linux", "/home/u/Music", "flac"), dev("windows", "D:\\Music", "flac"), dev("phone", "/storage/sd/Music", "opus"))
}

fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(2));
}

impl Dev {
    fn sync(&self, s: &Cloud) -> Report {
        assert!(!identity_taken(&self.c, s, self.name).unwrap(), "{}", self.name);
        run(&self.c, s, self.name, Path::new("/nonexistent")).unwrap()
    }
    fn play(&self, file: i64, n: usize) {
        self.play_at(file, n, crate::db::now());
    }
    fn play_at(&self, file: i64, n: usize, ts: i64) {
        for _ in 0..n {
            self.c
                .execute(
                    "INSERT INTO plays(file_id,uuid,ts,day,month) SELECT id,uuid,?2,'2026-12-01','2026-12' FROM files WHERE id=?1",
                    params![file, ts],
                )
                .unwrap();
        }
        crate::db::rebuild_counts(&self.c).unwrap();
    }
    fn play_on_day(&self, file: i64, day: &str, n: usize) {
        for _ in 0..n {
            self.c
                .execute(
                    "INSERT INTO plays(file_id,uuid,ts,day,month) SELECT id,uuid,?2,?3,?4 FROM files WHERE id=?1",
                    params![file, crate::db::now(), day, &day[..7]],
                )
                .unwrap();
        }
        crate::db::rebuild_counts(&self.c).unwrap();
    }
    fn count(&self, file: i64) -> i64 {
        self.c.query_row("SELECT c.total FROM counts c JOIN files f ON f.identity=c.identity WHERE f.id=?1", [file], |r| r.get(0)).optional().unwrap().unwrap_or(0)
    }
    fn rate(&self, file: i64, rating: i64) {
        let i: String = self.c.query_row("SELECT identity FROM files WHERE id=?1", [file], |r| r.get(0)).unwrap();
        set_rating(&self.c, &i, rating).unwrap();
        tick();
    }
    fn rating(&self, file: i64) -> i64 {
        self.c.query_row("SELECT r.rating FROM ratings r JOIN files f ON f.identity=r.identity WHERE f.id=?1", [file], |r| r.get(0)).optional().unwrap().unwrap_or(0)
    }
    fn id(&self, name: &str) -> i64 {
        self.c.query_row("SELECT id FROM playlists WHERE name=?1 AND deleted_at IS NULL", [name], |r| r.get(0)).unwrap()
    }
    fn make(&self, name: &str, files: &[i64]) {
        playlists::create(&self.c, name, "static", None).unwrap();
        self.add(name, files);
    }
    fn add(&self, name: &str, files: &[i64]) {
        playlists::add(&self.c, self.id(name), &playlists::entries_for_files(&self.c, files), None).unwrap();
        tick();
    }
    /// name -> track titles
    fn lists(&self) -> BTreeMap<String, String> {
        let mut st = self.c.prepare("SELECT id, name FROM playlists WHERE deleted_at IS NULL").unwrap();
        let v: Vec<(i64, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
        v.into_iter()
            .map(|(id, n)| {
                let t = playlists::entries(&self.c, id)
                    .unwrap()
                    .iter()
                    .map(|e| self.c.query_row("SELECT title FROM files WHERE identity=?1", [&e.identity], |r| r.get::<_, String>(0)).unwrap_or("?".into()))
                    .collect();
                (n, t)
            })
            .collect()
    }
}

fn settle(s: &Cloud, d: &[&Dev]) {
    for _ in 0..2 {
        for x in d {
            x.sync(s);
        }
    }
}

#[test]
fn plays_of_three_devices_add_up_and_stay_put() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play(1, 10);
    w.play(1, 4);
    p.play(1, 3);
    p.play(3, 2); // no UUID: matched by path
    for _ in 0..3 {
        settle(&s, &[&l, &w, &p]);
        for d in [&l, &w, &p] {
            assert_eq!((d.count(1), d.count(3)), (17, 2), "{}", d.name);
        }
    }
    p.play(1, 1);
    settle(&s, &[&p, &w, &l]);
    assert_eq!((l.count(1), w.count(1), p.count(1)), (18, 18, 18));
    assert!(!l.sync(&s).plays_changed, "nothing new, nothing written");
    assert_eq!(crate::stats::batches(&l.c).unwrap(), json!([]), "syncs do not fill the import history");
}

#[test]
fn renaming_a_device_does_not_count_twice() {
    let (l, w, _) = three();
    let s = Cloud::default();
    l.play(1, 5);
    settle(&s, &[&l, &w]);
    rename(&l.c, "linux", "living room").unwrap();
    settle(&s, &[&l, &w]);
    assert_eq!(w.count(1), 5);
}

#[test]
fn hand_imported_numbers_are_taken_over() {
    let (l, w, _) = three();
    l.play(1, 5);
    let f = std::env::temp_dir().join(format!("mothtune-hand-{}.json", std::process::id()));
    let f = f.to_str().unwrap();
    let by_hand = |src: &str| {
        crate::stats::export(&l.c, f, src, true, None).unwrap();
        let pv = crate::stats::parse_import(f).unwrap();
        crate::stats::commit_import(&w.c, &pv, src, "totals", true, SyncMode::Skip, Path::new("/nonexistent")).unwrap();
    };
    by_hand("old name");
    assert_eq!(w.count(1), 5);
    let s = Cloud::default();
    settle(&s, &[&l, &w]);
    assert_eq!(w.count(1), 5, "file import, then sync");
    by_hand("yet another name");
    assert_eq!(w.count(1), 5, "sync, then file import");
    l.play(1, 1);
    by_hand("linux");
    assert_eq!(w.count(1), 6);
    settle(&s, &[&l, &w]);
    assert_eq!(w.count(1), 6);
    // a reset also arrives through a file
    crate::stats::reset(&l.c, Some(&[1])).unwrap();
    by_hand("linux");
    assert_eq!(w.count(1), 0);
    std::fs::remove_file(f).unwrap();
}

#[test]
fn resets_reach_everybody_and_stick() {
    let (l, w, p) = three();
    let s = Cloud::default();
    let old = crate::db::now() - 100;
    for d in [&l, &w, &p] {
        d.play_at(1, 3, old);
        d.play_at(2, 1, old);
    }
    settle(&s, &[&l, &w, &p]);
    assert_eq!(l.count(1), 9);
    crate::stats::reset(&l.c, Some(&[1])).unwrap();
    l.sync(&s);
    assert_eq!(l.count(1), 0, "the old files of the others do not bring it back");
    w.play_at(1, 2, crate::db::now() + 5);
    settle(&s, &[&w, &p, &l]);
    for d in [&l, &w, &p] {
        assert_eq!((d.count(1), d.count(2)), (2, 3), "{}", d.name);
    }
    crate::stats::reset(&p.c, None).unwrap();
    settle(&s, &[&p, &l, &w]);
    for d in [&l, &w, &p] {
        assert_eq!(d.count(2), 0, "{}", d.name);
    }
}

#[test]
fn corrections_of_other_devices_plays_travel() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play(1, 10);
    settle(&s, &[&l, &w, &p]);
    crate::stats::edit_counts(&w.c, &[1], "2026-12", "set", 4).unwrap();
    settle(&s, &[&w, &l, &p]);
    assert_eq!((l.count(1), w.count(1), p.count(1)), (4, 4, 4));
}

#[test]
fn latest_rating_wins_clearing_included() {
    let (l, w, p) = three();
    let s = Cloud::default();
    // from before sync existed: no time known
    l.c.execute("INSERT INTO ratings VALUES('u:ub',2)", []).unwrap();
    w.c.execute("INSERT INTO ratings VALUES('u:ub',4)", []).unwrap();
    l.rate(1, 3);
    p.rate(1, 5);
    p.rate(3, 1);
    settle(&s, &[&l, &w, &p]);
    for d in [&l, &w, &p] {
        assert_eq!((d.rating(1), d.rating(2), d.rating(3)), (5, 4, 1), "{}", d.name);
    }
    w.rate(1, 0);
    settle(&s, &[&w, &p, &l]);
    assert_eq!((l.rating(1), w.rating(1), p.rating(1)), (0, 0, 0));
}

#[test]
fn a_late_device_sees_no_false_conflict() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.make("Mix", &[1]);
    settle(&s, &[&l, &w]);
    l.add("Mix", &[2]);
    l.sync(&s); // windows still has the old version in its file
    settle(&s, &[&p, &w, &l]);
    for d in [&l, &w, &p] {
        assert_eq!(d.lists(), BTreeMap::from([("Mix".into(), "ab".into())]), "{}", d.name);
    }
    // the same for a deletion: the stale copy does not come back
    playlists::delete(&w.c, Path::new("/nonexistent"), w.id("Mix")).unwrap();
    w.sync(&s);
    let q = dev("fourth", "/q", "ogg");
    q.sync(&s);
    assert!(q.lists().is_empty(), "not even until the next sync");
    settle(&s, &[&q, &p, &l]);
    for d in [&l, &w, &p, &q] {
        assert!(d.lists().is_empty(), "{}", d.name);
    }
}

#[test]
fn an_old_version_nobody_reported_back_is_no_conflict() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.make("Mix", &[1]);
    l.sync(&s);
    // windows reads that, but its own upload only lands after linux synced again
    let slow = Cloud(RefCell::new(s.0.borrow().clone()));
    w.sync(&slow);
    l.add("Mix", &[2]);
    l.sync(&s);
    let name = file_name(&device(&w.c, "").unwrap().id);
    s.put(&name, &slow.get(&name).unwrap()).unwrap();
    p.sync(&s);
    assert_eq!(p.lists(), BTreeMap::from([("Mix".into(), "ab".into())]));
}

#[test]
fn simultaneous_edits_survive_a_third_device() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.make("Mix", &[1]);
    settle(&s, &[&l, &w, &p]);
    l.add("Mix", &[2]);
    w.add("Mix", &[3]);
    // linux publishes, the phone takes it, windows publishes without having seen it
    l.sync(&s);
    p.sync(&s);
    let blind = Cloud::default();
    w.sync(&blind);
    s.0.borrow_mut().append(&mut blind.0.borrow_mut());
    p.sync(&s);
    let want = BTreeMap::from([("Mix".to_string(), "ac".to_string()), ("Mix (other version)".into(), "ab".into())]);
    assert_eq!(p.lists(), want, "the phone edited nothing, but holds the edit of one and gets that of the other");
    settle(&s, &[&l, &w, &p]);
    for d in [&l, &w, &p] {
        assert_eq!(d.lists(), want, "{}", d.name);
    }
}

#[test]
fn copied_database_becomes_its_own_device() {
    let (l, _, p) = three();
    let s = Cloud::default();
    l.play_at(1, 5, crate::db::now() - 10);
    l.sync(&s);
    // the database is copied to another computer; both go on playing
    let f = std::env::temp_dir().join(format!("mothtune-clone-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&f);
    l.c.execute("VACUUM INTO ?1", [f.to_str().unwrap()]).unwrap();
    let k = Dev { c: Connection::open(&f).unwrap(), name: "clone" };
    let later = crate::db::now() + 5;
    k.play_at(1, 2, later);
    l.play_at(1, 1, later);
    l.sync(&s);
    assert!(identity_taken(&k.c, &s, "clone").unwrap());
    new_identity(&k.c, "clone").unwrap();
    settle(&s, &[&k, &l, &p]);
    assert_eq!((k.count(1), l.count(1), p.count(1)), (8, 8, 8));
    // close the clone's database handle before removing its temp file (Windows locks open files)
    drop(k);
    std::fs::remove_file(&f).unwrap();
}

/// A store whose listing fails halfway (e.g. a Drive error on page 2).
struct ListingFails<'a>(&'a Cloud);

impl Store for ListingFails<'_> {
    fn list(&self) -> anyhow::Result<Vec<String>> {
        anyhow::bail!("listing failed")
    }
    fn get(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        self.0.get(name)
    }
    fn put(&self, name: &str, data: &[u8]) -> anyhow::Result<()> {
        self.0.put(name, data)
    }
}

#[test]
fn absent_peer_snapshot_is_dropped_and_reimported_when_it_returns() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play(1, 10);
    w.play(1, 4);
    p.play(1, 3);
    w.make("Keep", &[1]);
    settle(&s, &[&l, &w, &p]);
    // data owned by windows itself: a manual edit and a rating
    crate::stats::edit_counts(&w.c, &[1], "2026-12", "add", 2).unwrap();
    w.rate(1, 5);
    assert_eq!((w.count(1), w.rating(1)), (19, 5));

    let pid = device(&p.c, "").unwrap().id;
    let pname = file_name(&pid);
    s.0.borrow_mut().remove(&pname); // phone's file is gone from Drive
    tick();
    let rep = w.sync(&s);
    assert!(rep.plays_changed);
    assert_eq!(w.count(1), 16, "4 local + 2 manual + 10 linux; the phone's 3 went");
    assert_eq!(w.rating(1), 5, "ratings are never touched by the cleanup");
    assert_eq!(w.lists(), BTreeMap::from([("Keep".into(), "a".into())]));
    let rolled: i64 = w
        .c
        .query_row("SELECT rolled_back FROM import_batches WHERE mode='sync' AND device_id=?1", [&pid], |r| r.get(0))
        .unwrap();
    assert_eq!(rolled, 1);

    // the file returns (the phone syncs again): its plays come back once
    p.sync(&s);
    w.sync(&s);
    l.sync(&s);
    p.sync(&s);
    for d in [&l, &w, &p] {
        assert_eq!(d.count(1), 19, "{}", d.name);
        assert_eq!(d.rating(1), 5, "{}", d.name);
        assert_eq!(d.lists(), BTreeMap::from([("Keep".into(), "a".into())]), "{}", d.name);
    }
    let rolled: i64 = w
        .c
        .query_row("SELECT rolled_back FROM import_batches WHERE mode='sync' AND device_id=?1", [&pid], |r| r.get(0))
        .unwrap();
    assert_eq!(rolled, 0);
    let imported: i64 = w
        .c
        .query_row(
            "SELECT COALESCE(SUM(a.delta),0) FROM adjustments a JOIN import_batches b ON b.id=a.batch_id
             WHERE b.mode='sync' AND b.device_id=?1 AND b.rolled_back=0 AND a.month='2026-12'",
            [&pid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(imported, 3, "re-imported once, not doubled");
}

#[test]
fn failed_listing_keeps_the_snapshot_of_every_peer() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play(1, 10);
    w.play(1, 4);
    p.play(1, 3);
    settle(&s, &[&l, &w, &p]);
    s.0.borrow_mut().remove(&file_name(&device(&p.c, "").unwrap().id));
    let err = run(&w.c, &ListingFails(&s), "windows", Path::new("/nonexistent")).unwrap_err();
    assert!(err.to_string().contains("listing failed"));
    assert_eq!(w.count(1), 17, "a failed listing must not drop anything");
    let active: i64 = w
        .c
        .query_row("SELECT COUNT(*) FROM import_batches WHERE mode='sync' AND rolled_back=0", [], |r| r.get(0))
        .unwrap();
    assert_eq!(active, 2);
    // the next complete listing drops the absent one
    w.sync(&s);
    assert_eq!(w.count(1), 14);
}

#[test]
fn corrupt_present_peer_keeps_its_snapshot() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play(1, 10);
    w.play(1, 4);
    p.play(1, 3);
    settle(&s, &[&l, &w, &p]);
    let pname = file_name(&device(&p.c, "").unwrap().id);
    let good = s.get(&pname).unwrap();
    s.put(&pname, b"{\"format\":\"broken").unwrap();
    tick();
    let rep = w.sync(&s);
    assert_eq!(rep.warnings.len(), 1);
    assert_eq!(w.count(1), 17, "a present but damaged file keeps what it said before");
    let rolled: i64 = w
        .c
        .query_row(
            "SELECT rolled_back FROM import_batches WHERE mode='sync' AND device_id=?1",
            [&device(&p.c, "").unwrap().id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rolled, 0);
    // repaired file: same numbers, nothing counted twice
    s.put(&pname, &good).unwrap();
    tick();
    assert!(w.sync(&s).warnings.is_empty());
    assert_eq!(w.count(1), 17);
}

#[test]
fn daily_activity_of_all_devices_is_shared() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play_on_day(1, "2026-12-01", 2);
    w.play_on_day(1, "2026-12-01", 3);
    w.play_on_day(2, "2026-12-02", 1);
    p.play_on_day(1, "2026-12-02", 4);
    settle(&s, &[&l, &w, &p]);
    let want = vec![("2026-12-01".to_string(), 5), ("2026-12-02".to_string(), 5)];
    let timeline = |d: &Dev| -> Vec<(String, i64)> {
        let range = crate::stats::Range { from: "2026-12-01".into(), to: "2026-12-31".into() };
        let r = crate::stats::overview(&d.c, Some(&range), 10).unwrap();
        r["timeline"].as_array().unwrap().iter().map(|x| (x["key"].as_str().unwrap().to_string(), x["plays"].as_i64().unwrap())).collect()
    };
    for d in [&l, &w, &p] {
        assert_eq!(timeline(d), want, "{}", d.name);
        let range = crate::stats::Range { from: "2026-12-01".into(), to: "2026-12-31".into() };
        let rec = crate::stats::recap(&d.c, &range).unwrap();
        assert_eq!(rec["active_days"], 2, "{}", d.name);
        assert_eq!(rec["longest_streak"], 2, "{}", d.name);
        assert_eq!(rec["busiest_day"]["plays"], 5, "{}", d.name);
    }
    // another full round keeps the same daily totals
    settle(&s, &[&l, &w, &p]);
    for d in [&l, &w, &p] {
        assert_eq!(timeline(d), want, "{}", d.name);
    }
}

#[test]
fn daily_activity_follows_resets_and_absent_files() {
    let (l, w, p) = three();
    let s = Cloud::default();
    l.play_on_day(1, "2026-12-01", 2);
    w.play_on_day(1, "2026-12-01", 3);
    p.play_on_day(2, "2026-12-03", 4);
    settle(&s, &[&l, &w, &p]);
    let timeline = |d: &Dev| -> Vec<(String, i64)> {
        let range = crate::stats::Range { from: "2026-12-01".into(), to: "2026-12-31".into() };
        let r = crate::stats::overview(&d.c, Some(&range), 10).unwrap();
        r["timeline"].as_array().unwrap().iter().map(|x| (x["key"].as_str().unwrap().to_string(), x["plays"].as_i64().unwrap())).collect()
    };
    assert_eq!(timeline(&l), vec![("2026-12-01".into(), 5), ("2026-12-03".into(), 4)]);
    // a device whose file disappears no longer contributes daily plays
    let pname = file_name(&device(&p.c, "").unwrap().id);
    let kept = s.0.borrow_mut().remove(&pname).unwrap();
    l.sync(&s);
    assert_eq!(timeline(&l), vec![("2026-12-01".into(), 5)]);
    s.0.borrow_mut().insert(pname, kept);
    settle(&s, &[&l, &w, &p]);
    // resetting a track removes its daily plays from all devices as they sync
    crate::stats::reset(&l.c, Some(&[1])).unwrap();
    settle(&s, &[&l, &w, &p]);
    for d in [&l, &w, &p] {
        assert_eq!(timeline(d), vec![("2026-12-03".to_string(), 4)], "{}", d.name);
    }
}

#[test]
fn sync_file_without_daily_still_parses() {
    let doc: Doc = serde_json::from_value(json!({
        "format": "mothtune-sync", "version": 1,
        "device": {"id": "00000000-0000-4000-8000-000000000000", "name": "old"},
        "nonce": "n", "exported_at": 1, "records": [], "resets": [], "ratings": [], "playlists": []
    }))
    .unwrap();
    assert!(doc.daily.is_empty());
}

#[test]
fn damaged_and_foreign_files_do_no_harm() {
    let (l, w, _) = three();
    let s = Cloud::default();
    l.play(1, 5);
    settle(&s, &[&l, &w]);
    let name = file_name(&device(&l.c, "").unwrap().id);
    let good = s.get(&name).unwrap();
    s.put(&name, &good[..good.len() / 2]).unwrap();
    s.put("mothtune-x.sync-conflict-1.json", b"{}").unwrap();
    assert_eq!(w.sync(&s).warnings.len(), 1);
    assert_eq!(w.count(1), 5, "earlier numbers stay");
    l.sync(&s); // its own damaged file is simply written again
    assert!(w.sync(&s).warnings.is_empty());
    let newer = String::from_utf8(good).unwrap().replacen("\"version\":1", "\"version\":2", 1);
    s.put(&name, newer.as_bytes()).unwrap();
    assert!(w.sync(&s).warnings[0].contains("newer Mothtune"));
}

/// Exports `d` to a file and imports it as another installation.
fn through_backup(d: &Dev, keep: bool, name: &'static str) -> Dev {
    let dir = std::env::temp_dir().join(format!("mothtune-sync-{name}-{}", new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("b.mothtune");
    crate::backup::export(&d.c, &dir, &file, d.name, keep, &Value::Null).unwrap();
    crate::backup::stage(&dir, &file, keep, name).unwrap();
    crate::backup::apply(&dir.join("library.db")).unwrap();
    let c = crate::db::open(&dir.join("library.db")).unwrap();
    crate::db::init(&c).unwrap();
    Dev { c, name }
}

fn count_plays(d: &Dev) -> i64 {
    d.c.query_row("SELECT COUNT(*) FROM plays", [], |r| r.get(0)).unwrap()
}

fn shown(d: &Dev) -> i64 {
    crate::db::rebuild_counts(&d.c).unwrap();
    d.c.query_row("SELECT COALESCE(SUM(total),0) FROM counts", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_moved_installation_stays_the_same_device() {
    let cloud = Cloud::default();
    let (linux, _, phone) = three();
    for ts in [10, 20] {
        phone.c.execute("INSERT INTO plays(file_id, uuid, ts, day, month) VALUES(1,'ua',?1,'2026-01-01','2026-01')", [ts]).unwrap();
    }
    phone.sync(&cloud);
    linux.sync(&cloud);
    let moved = through_backup(&phone, true, "phone");
    moved.c.execute("INSERT INTO plays(file_id, uuid, ts, day, month) VALUES(1,'ua',?1,'2026-01-01','2026-01')", [crate::db::now()]).unwrap();
    moved.sync(&cloud); // asserts that the identity is not taken
    linux.sync(&cloud);
    assert_eq!(cloud.0.borrow().len(), 2, "no new device");
    assert_eq!((shown(&moved), shown(&linux)), (3, 3));
    // the old app synced again by hand: it is the one that becomes a new device
    assert!(identity_taken(&phone.c, &cloud, "phone").unwrap());
}

#[test]
fn a_copied_installation_becomes_its_own_device() {
    let cloud = Cloud::default();
    let (_, _, phone) = three();
    let add = |d: &Dev, ts: i64| {
        d.c.execute("INSERT INTO plays(file_id, uuid, ts, day, month) VALUES(1,'ua',?1,'2026-01-01','2026-01')", [ts]).unwrap();
    };
    add(&phone, 10);
    let copy = through_backup(&phone, false, "tablet");
    assert_eq!(count_plays(&copy), 1, "complete also without the cloud");
    assert!(identity_taken(&copy.c, &cloud, "tablet").is_err(), "the original has to sync first");
    phone.sync(&cloud);
    add(&phone, crate::db::now() - 5); // not uploaded yet when the second copy is made
    let copy = through_backup(&phone, false, "tablet");
    phone.sync(&cloud);
    assert!(identity_taken(&copy.c, &cloud, "tablet").unwrap());
    let d = new_identity(&copy.c, "tablet").unwrap();
    assert_eq!(d.name, "tablet");
    copy.sync(&cloud);
    add(&copy, crate::db::now());
    copy.sync(&cloud);
    phone.sync(&cloud);
    assert_eq!(cloud.0.borrow().len(), 2);
    assert_eq!((shown(&copy), shown(&phone)), (3, 3), "nothing twice, nothing lost");
}
