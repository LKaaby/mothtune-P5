//! Google Drive as the shared place for sync.
//!
//! Only the hidden folder of this app is used (scope `drive.appdata`):
//! Mothtune cannot see anything else in the Drive. Sign-in happens in the
//! system browser, which hands a one-time code back to a local port (OAuth for
//! desktop apps, with PKCE). The long-lived token is kept in its own file, not
//! in the database, so database copies and snapshots never contain it.
use crate::sync::Store;
use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
const MAX_FILE: u64 = 64 << 20;

/// Where Google lives (replaced by a local server in tests).
#[derive(Clone)]
pub struct Google {
    pub auth: String,
    pub token: String,
    pub api: String,
}

impl Default for Google {
    fn default() -> Self {
        Google {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            api: "https://www.googleapis.com".into(),
        }
    }
}

/// The app's registration with Google. For desktop apps the "secret" is not
/// confidential (it ships with every copy); PKCE protects the sign-in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Client {
    pub client_id: String,
    pub client_secret: String,
}

fn client_path(dir: &Path) -> PathBuf {
    dir.join("google-client.json")
}
fn token_path(dir: &Path) -> PathBuf {
    dir.join("google-token.json")
}

/// Reads the JSON file downloaded from the Google Cloud console.
pub fn parse_client(text: &str) -> anyhow::Result<Client> {
    let v: Value = serde_json::from_str(text).context("not a JSON file")?;
    if v.get("web").is_some() {
        bail!("this is a \"Web application\" client; create one of type \"Desktop app\"");
    }
    serde_json::from_value(v.get("installed").cloned().unwrap_or(Value::Null)).map_err(|_| anyhow!("not a Google \"Desktop app\" client file"))
}

/// The client built into this copy, or the one the user added.
pub fn client(dir: &Path) -> Option<Client> {
    if let Some(c) = std::fs::read_to_string(client_path(dir)).ok().and_then(|t| parse_client(&t).ok()) {
        return Some(c);
    }
    Some(Client { client_id: option_env!("MOTHTUNE_GOOGLE_ID")?.into(), client_secret: option_env!("MOTHTUNE_GOOGLE_SECRET")?.into() })
}

pub fn set_client(dir: &Path, file: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(file).context("cannot read the file")?;
    parse_client(&text)?;
    write_private(&client_path(dir), text.as_bytes())
}

pub fn signed_in(dir: &Path) -> bool {
    token_path(dir).is_file()
}

/// Forgets the sign-in here. (Revoking it at Google would sign out the user's
/// other devices as well.)
pub fn sign_out(dir: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(token_path(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn write_private(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(data)?;
    Ok(())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout(Duration::from_secs(60)).user_agent("Mothtune music player").build()
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn base64url(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn random() -> String {
    base64url(&rand::random::<[u8; 32]>())
}

// ------------------------------------------------------------------ sign-in

/// A sign-in waiting for the browser.
pub struct SignIn {
    /// To be opened in the system browser.
    pub url: String,
    listener: TcpListener,
    redirect: String,
    state: String,
    verifier: String,
    client: Client,
    google: Google,
}

pub fn sign_in(client: Client, google: Google) -> anyhow::Result<SignIn> {
    use sha2::Digest;
    let listener = TcpListener::bind("127.0.0.1:0").context("cannot open a local port for the sign-in")?;
    listener.set_nonblocking(true)?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let (state, verifier) = (random(), random());
    let challenge = base64url(&sha2::Sha256::digest(verifier.as_bytes()));
    let q = [
        ("client_id", client.client_id.as_str()),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "consent"),
    ];
    let url = format!("{}?{}", google.auth, q.map(|(k, v)| format!("{k}={}", encode(v))).join("&"));
    Ok(SignIn { url, listener, redirect, state, verifier, client, google })
}

impl SignIn {
    /// Waits for the browser to come back and stores the token.
    pub fn finish(self, dir: &Path, limit: Duration, cancelled: impl Fn() -> bool) -> anyhow::Result<()> {
        let end = Instant::now() + limit;
        let code = loop {
            if cancelled() {
                bail!("cancelled");
            }
            if Instant::now() > end {
                bail!("the sign-in was not completed in time");
            }
            match self.listener.accept() {
                Ok((s, _)) => {
                    // browsers also ask for /favicon.ico; strangers don't know the state
                    if let Some(r) = self.answer(s) {
                        break r?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(e.into()),
            }
        };
        let v = token_request(
            &self.google,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &self.client.client_id),
                ("client_secret", &self.client.client_secret),
                ("redirect_uri", &self.redirect),
                ("code_verifier", &self.verifier),
            ],
        )?;
        if !v["scope"].as_str().unwrap_or(SCOPE).split(' ').any(|s| s == SCOPE) {
            bail!("access to the app's own Drive folder was not granted; sign in again and leave it ticked");
        }
        let token = v["refresh_token"].as_str().ok_or_else(|| anyhow!("Google sent no lasting sign-in"))?;
        write_private(&token_path(dir), json!({"refresh_token": token}).to_string().as_bytes())
    }

    fn answer(&self, s: TcpStream) -> Option<anyhow::Result<String>> {
        s.set_nonblocking(false).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut r = BufReader::new((&s).take(16 << 10));
        let mut line = String::new();
        r.read_line(&mut line).ok()?;
        // read the headers too: closing with unread data can lose the answer
        let mut h = String::new();
        while r.read_line(&mut h).ok()? > 2 {
            h.clear();
        }
        let url = url_query(line.split(' ').nth(1)?);
        let result = if url.get("state") != Some(&self.state) {
            None
        } else if let Some(c) = url.get("code") {
            Some(Ok(c.clone()))
        } else {
            Some(Err(anyhow!("Google refused the sign-in ({})", url.get("error").map(String::as_str).unwrap_or("unknown"))))
        };
        let (status, text) = match &result {
            None => ("404 Not Found", ""),
            Some(Ok(_)) => ("200 OK", "Almost done. You can close this tab and go back to Mothtune."),
            Some(Err(_)) => ("200 OK", "Mothtune was not connected. You can close this tab."),
        };
        let _ = write!(&s, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        result
    }
}

fn url_query(target: &str) -> HashMap<String, String> {
    let q = target.split_once('?').map(|x| x.1).unwrap_or("");
    let dec = |s: &str| crate::playlists::percent_decode(&s.replace('+', " "));
    q.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (dec(k), dec(v))).collect()
}

fn token_request(g: &Google, form: &[(&str, &str)]) -> anyhow::Result<Value> {
    match agent().post(&g.token).send_form(form) {
        Ok(r) => Ok(r.into_json()?),
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = r.into_json().unwrap_or(Value::Null);
            Err(anyhow!("{}", v["error"].as_str().unwrap_or("unknown error")).context(format!("Google refused the sign-in ({code})")))
        }
        Err(e) => Err(anyhow!("cannot reach Google: {e}")),
    }
}

// ------------------------------------------------------------------ files

pub struct Drive {
    google: Google,
    client: Client,
    dir: PathBuf,
    access: RefCell<Option<String>>,
    /// name -> Drive file id, from the last listing
    ids: RefCell<HashMap<String, String>>,
}

impl Drive {
    pub fn open(dir: &Path, google: Google) -> anyhow::Result<Drive> {
        let client = client(dir).ok_or_else(|| anyhow!("Google Drive is not set up"))?;
        anyhow::ensure!(signed_in(dir), "not signed in to Google Drive");
        Ok(Drive { google, client, dir: dir.into(), access: RefCell::new(None), ids: Default::default() })
    }

    fn refresh(&self) -> anyhow::Result<String> {
        let v: Value = serde_json::from_slice(&std::fs::read(token_path(&self.dir))?)?;
        let r = token_request(
            &self.google,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", v["refresh_token"].as_str().unwrap_or("")),
                ("client_id", &self.client.client_id),
                ("client_secret", &self.client.client_secret),
            ],
        );
        let v = r.map_err(|e| {
            if e.root_cause().to_string() == "invalid_grant" {
                let _ = sign_out(&self.dir);
                return anyhow!("the Google sign-in has expired; sign in again");
            }
            e
        })?;
        let t = v["access_token"].as_str().ok_or_else(|| anyhow!("Google sent no access token"))?.to_string();
        *self.access.borrow_mut() = Some(t.clone());
        Ok(t)
    }

    fn send(&self, method: &str, path: &str, body: Option<(&str, &[u8])>) -> anyhow::Result<ureq::Response> {
        let mut fresh = false;
        loop {
            let known = self.access.borrow().clone();
            let token = match known {
                Some(t) => t,
                None => {
                    fresh = true;
                    self.refresh()?
                }
            };
            let req = agent().request(method, &format!("{}{path}", self.google.api)).set("Authorization", &format!("Bearer {token}"));
            let r = match body {
                Some((ty, b)) => req.set("Content-Type", ty).send_bytes(b),
                None => req.call(),
            };
            match r {
                Ok(r) => return Ok(r),
                Err(ureq::Error::Status(401, _)) if !fresh => *self.access.borrow_mut() = None,
                Err(ureq::Error::Status(code, r)) => {
                    let v: Value = r.into_json().unwrap_or(Value::Null);
                    bail!("Google Drive answered with error {code}: {}", v["error"]["message"].as_str().unwrap_or("no details"));
                }
                Err(e) => bail!("cannot reach Google Drive: {e}"),
            }
        }
    }
}

impl Store for Drive {
    fn list(&self) -> anyhow::Result<Vec<String>> {
        let mut ids = HashMap::new();
        let mut page = String::new();
        loop {
            let v: Value = self
                .send("GET", &format!("/drive/v3/files?spaces=appDataFolder&orderBy=modifiedTime&pageSize=100&fields=nextPageToken,files(id,name){page}"), None)?
                .into_json()?;
            // oldest first: should a name ever exist twice, the newest file counts
            for f in v["files"].as_array().into_iter().flatten() {
                if let (Some(id), Some(name)) = (f["id"].as_str(), f["name"].as_str()) {
                    ids.insert(name.to_string(), id.to_string());
                }
            }
            match v["nextPageToken"].as_str() {
                Some(t) => page = format!("&pageToken={}", encode(t)),
                None => break,
            }
        }
        let names = ids.keys().cloned().collect();
        *self.ids.borrow_mut() = ids;
        Ok(names)
    }

    fn get(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        let id = self.ids.borrow().get(name).cloned().ok_or_else(|| anyhow!("no such file"))?;
        let mut out = vec![];
        self.send("GET", &format!("/drive/v3/files/{}?alt=media", encode(&id)), None)?.into_reader().take(MAX_FILE).read_to_end(&mut out)?;
        Ok(out)
    }

    fn put(&self, name: &str, data: &[u8]) -> anyhow::Result<()> {
        let known = self.ids.borrow().get(name).cloned();
        if let Some(id) = known {
            self.send("PATCH", &format!("/upload/drive/v3/files/{}?uploadType=media", encode(&id)), Some(("application/json", data)))?;
            return Ok(());
        }
        let b = format!("mothtune{}", random());
        let meta = json!({"name": name, "parents": ["appDataFolder"]});
        let mut body = format!("--{b}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{b}\r\nContent-Type: application/json\r\n\r\n").into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{b}--").as_bytes());
        let v: Value =
            self.send("POST", "/upload/drive/v3/files?uploadType=multipart&fields=id", Some((&format!("multipart/related; boundary={b}"), &body)))?.into_json()?;
        if let Some(id) = v["id"].as_str() {
            self.ids.borrow_mut().insert(name.into(), id.into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
