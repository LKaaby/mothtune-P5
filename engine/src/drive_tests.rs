use super::*;
use parking_lot::Mutex;
use std::sync::Arc;

#[derive(Default)]
struct Fake {
    /// (id, name, content)
    files: Vec<(String, String, Vec<u8>)>,
    /// Access tokens still accepted.
    valid: Vec<String>,
    issued: usize,
    challenge: String,
    revoked: bool,
    log: Vec<String>,
}

/// A small stand-in for Google's token and Drive servers. One file per page,
/// so paging is exercised too.
fn fake() -> (Google, Arc<Mutex<Fake>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let st = Arc::new(Mutex::new(Fake::default()));
    let s2 = st.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            serve(s, &s2);
        }
    });
    (Google { auth: format!("{base}/auth"), token: format!("{base}/token"), api: base }, st)
}

fn serve(s: TcpStream, st: &Mutex<Fake>) {
    let mut r = BufReader::new(&s);
    let mut first = String::new();
    r.read_line(&mut first).unwrap();
    let (mut len, mut auth) = (0usize, String::new());
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let Some((k, v)) = h.trim().split_once(": ") else { break };
        match k.to_lowercase().as_str() {
            "content-length" => len = v.parse().unwrap(),
            "authorization" => auth = v.replace("Bearer ", ""),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    let mut p = first.split(' ');
    let (method, target) = (p.next().unwrap(), p.next().unwrap());
    let path = target.split('?').next().unwrap();
    let q = url_query(target);
    let mut f = st.lock();
    f.log.push(format!("{method} {path}"));
    let (code, out): (u16, Vec<u8>) = if path == "/token" {
        use sha2::Digest;
        let form = url_query(&format!("?{}", String::from_utf8(body).unwrap()));
        let ok = form["client_secret"] == "geheim"
            && match form["grant_type"].as_str() {
                "authorization_code" => form["code"] == "4/c+de" && base64url(&sha2::Sha256::digest(form["code_verifier"].as_bytes())) == f.challenge,
                _ => form["refresh_token"] == "lasting" && !f.revoked,
            };
        if ok {
            f.issued += 1;
            let t = format!("t{}", f.issued);
            f.valid = vec![t.clone()];
            (200, json!({"access_token": t, "refresh_token": "lasting", "scope": SCOPE}).to_string().into())
        } else {
            (400, br#"{"error":"invalid_grant"}"#.to_vec())
        }
    } else if !f.valid.contains(&auth) {
        (401, b"{}".to_vec())
    } else if let ("GET", "/drive/v3/files") = (method, path) {
        assert_eq!(q["spaces"], "appDataFolder");
        let i: usize = q.get("pageToken").map(|t| t.parse().unwrap()).unwrap_or(0);
        let mut v = json!({"files": f.files.iter().skip(i).take(1).map(|x| json!({"id": x.0, "name": x.1})).collect::<Vec<_>>()});
        if i + 1 < f.files.len() {
            v["nextPageToken"] = json!((i + 1).to_string());
        }
        (200, v.to_string().into())
    } else if method == "POST" {
        let t = String::from_utf8(body).unwrap();
        let mut parts = t.split("\r\n\r\n").skip(1).map(|p| p.split("\r\n--").next().unwrap());
        let meta: Value = serde_json::from_str(parts.next().unwrap()).unwrap();
        assert_eq!(meta["parents"], json!(["appDataFolder"]));
        let id = format!("id{}", f.files.len());
        f.files.push((id.clone(), meta["name"].as_str().unwrap().into(), parts.next().unwrap().into()));
        (200, json!({"id": id}).to_string().into())
    } else {
        let id = path.rsplit('/').next().unwrap().to_string();
        match f.files.iter_mut().find(|x| x.0 == id) {
            None => (404, br#"{"error":{"message":"File not found"}}"#.to_vec()),
            Some(x) if method == "PATCH" => {
                x.2 = body;
                (200, b"{}".to_vec())
            }
            Some(x) => (200, x.2.clone()),
        }
    };
    write!(&s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len()).unwrap();
    (&s).write_all(&out).unwrap();
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mothtune-drive-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(client_path(&d), r#"{"installed":{"client_id":"id","client_secret":"geheim","auth_uri":"x"}}"#).unwrap();
    d
}

fn connected(name: &str, g: &Google) -> Drive {
    let d = dir(name);
    write_private(&token_path(&d), br#"{"refresh_token":"lasting"}"#).unwrap();
    Drive::open(&d, g.clone()).unwrap()
}

#[test]
fn signing_in_through_the_browser() {
    let (g, st) = fake();
    let d = dir("signin");
    assert!(Drive::open(&d, g.clone()).is_err());
    let s = sign_in(client(&d).unwrap(), g).unwrap();
    let q = url_query(&s.url);
    assert_eq!((q["scope"].as_str(), q["access_type"].as_str(), q["code_challenge_method"].as_str()), (SCOPE, "offline", "S256"));
    st.lock().challenge = q["code_challenge"].clone();
    let browser = std::thread::spawn(move || {
        let back = &q["redirect_uri"];
        assert!(ureq::get(&format!("{back}/favicon.ico")).call().is_err());
        assert!(ureq::get(&format!("{back}/?state=forged&code=evil")).call().is_err());
        ureq::get(&format!("{back}/?state={}&code=4%2Fc%2Bde&scope=x", q["state"])).call().unwrap().into_string().unwrap()
    });
    s.finish(&d, Duration::from_secs(10), || false).unwrap();
    assert!(browser.join().unwrap().contains("close this tab"));
    assert!(signed_in(&d));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(token_path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    sign_out(&d).unwrap();
    sign_out(&d).unwrap();
    assert!(!signed_in(&d));
}

#[test]
fn refused_cancelled_and_forgotten_sign_ins_end() {
    let (g, _) = fake();
    let d = dir("refused");
    let c = client(&d).unwrap();
    let s = sign_in(c.clone(), g.clone()).unwrap();
    let q = url_query(&s.url);
    std::thread::spawn(move || ureq::get(&format!("{}/?state={}&error=access_denied", q["redirect_uri"], q["state"])).call());
    assert!(s.finish(&d, Duration::from_secs(10), || false).unwrap_err().to_string().contains("access_denied"));
    assert!(sign_in(c.clone(), g.clone()).unwrap().finish(&d, Duration::from_secs(10), || true).is_err());
    assert!(sign_in(c, g).unwrap().finish(&d, Duration::ZERO, || false).is_err());
    assert!(!signed_in(&d));
}

#[test]
fn files_are_created_updated_and_listed() {
    let (g, st) = fake();
    let a = connected("a", &g);
    assert!(a.list().unwrap().is_empty());
    a.put("one", b"{\"n\":1}").unwrap();
    a.put("one", b"{\"n\":2}").unwrap();
    a.put("two", "{\"n\":\"\u{e9}\"}".as_bytes()).unwrap();
    // the access token runs out between two requests
    st.lock().valid.clear();
    let b = connected("b", &g);
    let mut l = b.list().unwrap();
    l.sort();
    assert_eq!(l, ["one", "two"]);
    assert_eq!(b.get("one").unwrap(), b"{\"n\":2}");
    a.list().unwrap(); // a's token is no longer the valid one: renewed on its own
    assert_eq!(a.get("two").unwrap(), "{\"n\":\"\u{e9}\"}".as_bytes());
    assert_eq!(st.lock().files.len(), 2, "updated in place");
    st.lock().files.clear();
    assert!(a.get("one").unwrap_err().to_string().contains("File not found"));
}

#[test]
fn an_expired_sign_in_is_reported_and_forgotten() {
    let (g, st) = fake();
    let a = connected("exp", &g);
    st.lock().revoked = true;
    assert!(a.list().unwrap_err().to_string().contains("sign in again"));
    assert!(!signed_in(&a.dir));
    // being offline is something else: the sign-in stays
    let b = connected("off", &Google { token: "http://127.0.0.1:1/".into(), ..g });
    assert!(b.list().unwrap_err().to_string().contains("cannot reach"));
    assert!(signed_in(&b.dir));
}

#[test]
fn two_installations_sync_through_drive() {
    let (g, _) = fake();
    let open = || {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init(&c).unwrap();
        c
    };
    let (one, two) = (open(), open());
    crate::sync::set_rating(&one, "u:x", 4).unwrap();
    let nowhere = Path::new("/nonexistent");
    for _ in 0..2 {
        for (c, n) in [(&one, "s1"), (&two, "s2")] {
            let d = connected(n, &g);
            assert!(!crate::sync::identity_taken(c, &d, n).unwrap());
            crate::sync::run(c, &d, n, nowhere).unwrap();
        }
    }
    let r: i64 = two.query_row("SELECT rating FROM ratings WHERE identity='u:x'", [], |r| r.get(0)).unwrap();
    assert_eq!(r, 4);
}

#[test]
fn only_desktop_clients_are_accepted() {
    assert!(parse_client(r#"{"web":{"client_id":"a","client_secret":"b"}}"#).unwrap_err().to_string().contains("Desktop"));
    assert!(parse_client("{}").is_err());
    assert!(parse_client("nope").is_err());
}
