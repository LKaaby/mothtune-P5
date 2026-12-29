#!/usr/bin/env python3
"""Mothtune Cloud Save Manager.

A small, local-only web app for inspecting and repairing the Google Drive
`appDataFolder` sync files written by Mothtune (mothtune-<device-id>.json).

Run:  python cloud_manager.py
Then open the URL printed in the console (normally http://127.0.0.1:8765/).

Standard library only. Credentials and backups stay on this machine.
"""
from __future__ import annotations

import argparse
import base64
import csv
import datetime as _dt
import hashlib
import html
import io
import json
import os
import re
import secrets
import sys
import threading
import time
import traceback
import urllib.error
import urllib.parse
import urllib.request
import uuid
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
UI_PATH = HERE / "ui.html"
APP_DIR_NAME = "MothtuneCloudManager"

APPDATA = Path(os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming"))
DATA_DIR = Path(os.environ.get("MOTHTUNE_CLOUD_MANAGER_DIR") or (APPDATA / APP_DIR_NAME))
CONFIG_PATH = DATA_DIR / "config.json"
BACKUP_DIR = DATA_DIR / "backups"
MANAGER_TOKEN_PATH = DATA_DIR / "token.json"
MOTHTUNE_DIR = Path(os.environ.get("MOTHTUNE_DATA_DIR") or (APPDATA / "Mothtune"))
DEFAULT_CLIENT_FILE = MOTHTUNE_DIR / "google-client.json"
DEFAULT_TOKEN_FILE = MOTHTUNE_DIR / "google-token.json"

SCOPE = "https://www.googleapis.com/auth/drive.appdata"
AUTH_URL = "https://accounts.google.com/o/oauth2/v2/auth"
OAUTH_TOKEN_URL = "https://oauth2.googleapis.com/token"
DRIVE_API = "https://www.googleapis.com/drive/v3"
UPLOAD_API = "https://www.googleapis.com/upload/drive/v3"

SYNC_FILE_RE = re.compile(
    r"^mothtune-([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\.json$"
)
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
MONTH_RE = re.compile(r"^(?:\d{4}-(?:0[1-9]|1[0-2])|undated)$")
DAY_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
BASE64_RE = re.compile(r"^[A-Za-z0-9+/]*={0,2}$")
SAFE_BACKUP_NAME_RE = re.compile(r"^[A-Za-z0-9._-]+$")
I64_MIN = -(2**63)
I64_MAX = 2**63 - 1
HISTORY_DEVICE_NAME = "History"
SYNC_FORMAT = "mothtune-sync"
SYNC_VERSION = 1
# Installations that are permanently retired and must never sync again.
RETIRED_DEVICE_LABELS = {
    "5595d041-5499-4434-bee9-ec8b5c6c657c": "old RedmiA5",
}

PORT = 8765
MAX_BODY = 64 * 1024 * 1024
ACCESS_LOCK = threading.Lock()
CONFIG_LOCK = threading.Lock()
OAUTH_LOCK = threading.Lock()
HISTORY_LOCK = threading.Lock()
ACCESS_TOKEN: str | None = None
ACCESS_EXPIRY: float = 0.0
OAUTH_PENDING: dict[str, dict] = {}
VERBOSE = False
# Random per-process secret embedded in the served page and required on /api/*.
# It keeps other web pages (and DNS-rebinding tricks) from using the local server.
SESSION_TOKEN = secrets.token_urlsafe(32)


class ApiError(Exception):
    def __init__(self, message: str, status: int = 400, payload: dict | None = None):
        super().__init__(message)
        self.message = message
        self.status = status
        self.payload = payload or {}


# ------------------------------------------------------------------ config

def default_config() -> dict:
    return {
        "client_file": str(DEFAULT_CLIENT_FILE),
        "token_file": str(DEFAULT_TOKEN_FILE),
    }


def ensure_dirs() -> None:
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    BACKUP_DIR.mkdir(parents=True, exist_ok=True)


def load_config() -> dict:
    ensure_dirs()
    with CONFIG_LOCK:
        cfg = default_config()
        if CONFIG_PATH.exists():
            try:
                loaded = json.loads(CONFIG_PATH.read_text(encoding="utf-8-sig"))
                if isinstance(loaded, dict):
                    for key in cfg:
                        value = loaded.get(key)
                        if isinstance(value, str) and value.strip():
                            cfg[key] = value.strip()
            except Exception:
                pass
    return cfg


def save_config(cfg: dict) -> None:
    ensure_dirs()
    with CONFIG_LOCK:
        tmp = CONFIG_PATH.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        os.replace(tmp, CONFIG_PATH)


def resolve_path(value: str) -> Path:
    value = os.path.expandvars(os.path.expanduser(value.strip().strip('"')))
    p = Path(value)
    if not p.is_absolute():
        p = (HERE / p).resolve()
    return p


def clear_token_cache() -> None:
    global ACCESS_TOKEN, ACCESS_EXPIRY
    with ACCESS_LOCK:
        ACCESS_TOKEN = None
        ACCESS_EXPIRY = 0.0


# ------------------------------------------------------------------ credentials / OAuth

def read_json_file(path: Path, label: str) -> dict:
    if not path.is_file():
        raise ApiError(f"{label} not found: {path}", 400)
    try:
        value = json.loads(path.read_text(encoding="utf-8-sig"))
    except Exception as exc:
        raise ApiError(f"{label} is not valid JSON: {path} ({exc})", 400)
    if not isinstance(value, dict):
        raise ApiError(f"{label} must contain a JSON object: {path}", 400)
    return value


def parse_client(path: Path) -> dict:
    raw = read_json_file(path, "Google client secrets file")
    installed = raw.get("installed") if isinstance(raw.get("installed"), dict) else None
    web = raw.get("web") if isinstance(raw.get("web"), dict) else None
    body = installed or web or raw
    client_id = body.get("client_id")
    client_secret = body.get("client_secret")
    if not isinstance(client_id, str) or not client_id.strip():
        raise ApiError("Client secrets file has no client_id (expected a Google OAuth Desktop app JSON).", 400)
    if not isinstance(client_secret, str) or not client_secret.strip():
        raise ApiError("Client secrets file has no client_secret.", 400)
    return {
        "client_id": client_id.strip(),
        "client_secret": client_secret.strip(),
        "token_uri": body.get("token_uri") if isinstance(body.get("token_uri"), str) else OAUTH_TOKEN_URL,
        "kind": "installed" if installed else ("web" if web else "flat"),
    }


def parse_token(path: Path) -> str:
    raw = read_json_file(path, "Google token file")
    refresh = raw.get("refresh_token")
    if not isinstance(refresh, str) or not refresh.strip():
        raise ApiError("Token file has no refresh_token. Use Sign in with Google to create one.", 400)
    return refresh.strip()


def form_post(url: str, fields: dict) -> dict:
    data = urllib.parse.urlencode(fields).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers={"Content-Type": "application/x-www-form-urlencoded"})
    try:
        with urllib.request.urlopen(req, timeout=45) as resp:
            body = resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", "replace")
        try:
            parsed = json.loads(body)
            msg = parsed.get("error_description") or parsed.get("error") or body
        except Exception:
            msg = body[:400] or str(exc)
        if exc.code == 400 and "invalid_grant" in body:
            msg = "invalid_grant (the sign-in expired, was revoked, or the Google account/project changed)"
        raise ApiError(f"Google OAuth error: {msg}", 400)
    except urllib.error.URLError as exc:
        raise ApiError(f"Network error talking to Google: {exc.reason}", 502)
    try:
        parsed = json.loads(body)
    except Exception:
        raise ApiError("Google returned an unexpected token response.", 502)
    if not isinstance(parsed, dict):
        raise ApiError("Google returned an unexpected token response.", 502)
    return parsed


def get_access_token(force: bool = False) -> str:
    global ACCESS_TOKEN, ACCESS_EXPIRY
    with ACCESS_LOCK:
        if not force and ACCESS_TOKEN and time.time() < ACCESS_EXPIRY - 60:
            return ACCESS_TOKEN
        cfg = load_config()
        client_path = resolve_path(cfg["client_file"])
        token_path = resolve_path(cfg["token_file"])
        client = parse_client(client_path)
        refresh = parse_token(token_path)
        response = form_post(client["token_uri"], {
            "grant_type": "refresh_token",
            "client_id": client["client_id"],
            "client_secret": client["client_secret"],
            "refresh_token": refresh,
        })
        access = response.get("access_token")
        if not isinstance(access, str) or not access:
            raise ApiError("Google did not return an access token.", 502)
        ACCESS_TOKEN = access
        ACCESS_EXPIRY = time.time() + float(response.get("expires_in", 3600) or 3600)
        return access


def get_status() -> dict:
    cfg = load_config()
    client_path = resolve_path(cfg["client_file"])
    token_path = resolve_path(cfg["token_file"])
    status = {
        "client_file": str(client_path),
        "token_file": str(token_path),
        "default_client_file": str(DEFAULT_CLIENT_FILE),
        "default_token_file": str(DEFAULT_TOKEN_FILE),
        "manager_token_file": str(MANAGER_TOKEN_PATH),
        "data_dir": str(DATA_DIR),
        "backup_dir": str(BACKUP_DIR),
        "client_exists": client_path.is_file(),
        "token_exists": token_path.is_file(),
        "client_valid": False,
        "client_kind": None,
        "token_has_refresh": False,
        "client_error": None,
        "token_error": None,
        "ok": False,
        "error": None,
    }
    try:
        client = parse_client(client_path)
        status["client_valid"] = True
        status["client_kind"] = client["kind"]
    except ApiError as exc:
        status["client_error"] = exc.message
    try:
        parse_token(token_path)
        status["token_has_refresh"] = True
    except ApiError as exc:
        status["token_error"] = exc.message
    try:
        get_access_token()
        status["ok"] = True
    except ApiError as exc:
        status["error"] = exc.message
    return status


def save_settings(body: dict) -> dict:
    cfg = load_config()
    client_value = str(body.get("client_file") or cfg["client_file"]).strip()
    token_value = str(body.get("token_file") or cfg["token_file"]).strip()
    if not client_value or not token_value:
        raise ApiError("Both the client secrets path and token path are required.", 400)
    client_path = resolve_path(client_value)
    token_path = resolve_path(token_value)
    parse_client(client_path)  # fail early with a clear message
    if token_path.exists():
        parse_token(token_path)
    cfg["client_file"] = str(client_path)
    cfg["token_file"] = str(token_path)
    save_config(cfg)
    clear_token_cache()
    return get_status()


def _pkce_pair() -> tuple[str, str]:
    verifier = base64.urlsafe_b64encode(secrets.token_bytes(48)).decode("ascii").rstrip("=")
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode("ascii")).digest()).decode("ascii").rstrip("=")
    return verifier, challenge


def oauth_start() -> dict:
    cfg = load_config()
    client = parse_client(resolve_path(cfg["client_file"]))
    state = secrets.token_urlsafe(24)
    verifier, challenge = _pkce_pair()
    now = time.time()
    with OAUTH_LOCK:
        for key in [k for k, v in OAUTH_PENDING.items() if now - v.get("created", 0) > 900]:
            OAUTH_PENDING.pop(key, None)
        OAUTH_PENDING[state] = {"created": now, "verifier": verifier}
    redirect_uri = f"http://127.0.0.1:{PORT}/oauth/callback"
    params = {
        "client_id": client["client_id"],
        "redirect_uri": redirect_uri,
        "response_type": "code",
        "scope": SCOPE,
        "state": state,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
        "access_type": "offline",
        "prompt": "consent",
        "include_granted_scopes": "true",
    }
    return {"url": AUTH_URL + "?" + urllib.parse.urlencode(params)}


def oauth_callback(query: dict) -> tuple[int, str]:
    if "error" in query:
        message = html.escape(str(query.get("error")))
        return 400, _oauth_html(False, f"Google refused the sign-in: {message}")
    state = query.get("state") or ""
    code = query.get("code") or ""
    with OAUTH_LOCK:
        entry = OAUTH_PENDING.pop(state, None)
    if not entry or not code or time.time() - entry.get("created", 0) > 900:
        return 400, _oauth_html(False, "The sign-in response was invalid or expired. Go back and try again.")
    try:
        cfg = load_config()
        client = parse_client(resolve_path(cfg["client_file"]))
        redirect_uri = f"http://127.0.0.1:{PORT}/oauth/callback"
        response = form_post(client["token_uri"], {
            "grant_type": "authorization_code",
            "code": code,
            "client_id": client["client_id"],
            "client_secret": client["client_secret"],
            "redirect_uri": redirect_uri,
            "code_verifier": entry.get("verifier", ""),
        })
        granted_scope = response.get("scope")
        if isinstance(granted_scope, str) and SCOPE not in granted_scope.split(" "):
            raise ApiError(
                "Google did not grant access to the app's own Drive folder (drive.appdata). Sign in again and leave the permission ticked.",
                400,
            )
        refresh = response.get("refresh_token")
        if not isinstance(refresh, str) or not refresh.strip():
            raise ApiError(
                "Google did not return a refresh token. Remove Mothtune from your Google account's third-party access "
                "(myaccount.google.com/permissions) and sign in again, or use Mothtune's existing token file.",
                400,
            )
        ensure_dirs()
        MANAGER_TOKEN_PATH.write_text(
            json.dumps({"refresh_token": refresh.strip(), "obtained_at": int(time.time() * 1000)}, indent=2),
            encoding="utf-8",
        )
        cfg["token_file"] = str(MANAGER_TOKEN_PATH)
        save_config(cfg)
        clear_token_cache()
    except ApiError as exc:
        return 400, _oauth_html(False, exc.message)
    except Exception as exc:
        return 500, _oauth_html(False, f"Unexpected error during sign-in: {exc}")
    # Redirect back into the app; this also refreshes its status.
    return 302, "/?signed_in=1"


def _oauth_html(ok: bool, message: str) -> str:
    title = "Signed in" if ok else "Sign-in failed"
    color = "#34d399" if ok else "#f87171"
    return f"""<!doctype html><html><head><meta charset="utf-8"><title>{html.escape(title)}</title>
<style>body{{font-family:system-ui,Segoe UI,sans-serif;background:#0b0d12;color:#e8ebf5;display:grid;place-items:center;height:100vh;margin:0}}
.card{{max-width:560px;background:#121621;border:1px solid #252c3f;border-radius:14px;padding:28px 32px}}
h1{{margin:0 0 10px;font-size:20px;color:{color}}}p{{color:#aab2c8;line-height:1.55}}a{{color:#a99cff}}</style></head>
<body><div class="card"><h1>{html.escape(title)}</h1><p>{html.escape(message)}</p>
<p><a href="/">Return to Mothtune Cloud Save Manager</a></p></div></body></html>"""


# ------------------------------------------------------------------ Drive API

def drive_call(method: str, url: str, data: bytes | None = None, content_type: str | None = None,
               raw: bool = False, retry_auth: bool = True):
    for attempt in range(2 if retry_auth else 1):
        token = get_access_token(force=(attempt > 0))
        headers = {"Authorization": "Bearer " + token}
        if content_type:
            headers["Content-Type"] = content_type
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=90) as resp:
                body = resp.read()
                if raw:
                    return body
                if not body:
                    return {}
                try:
                    return json.loads(body.decode("utf-8", "replace"))
                except Exception:
                    raise ApiError("Drive returned an unexpected response.", 502)
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", "replace")
            if exc.code == 401 and attempt == 0 and retry_auth:
                clear_token_cache()
                continue
            try:
                parsed = json.loads(body)
                msg = (parsed.get("error") or {}).get("message") or parsed.get("error_description") or body
            except Exception:
                msg = body[:400] or str(exc)
            raise ApiError(f"Google Drive error ({exc.code}): {msg}", 502 if exc.code >= 500 else 400)
        except urllib.error.URLError as exc:
            raise ApiError(f"Network error talking to Google Drive: {exc.reason}", 502)
    raise ApiError("Google Drive request failed after refreshing the token.", 502)


def list_remote_files() -> list[dict]:
    files: list[dict] = []
    page = ""
    while True:
        params = {
            "spaces": "appDataFolder",
            "pageSize": "100",
            "fields": "nextPageToken,files(id,name,size,createdTime,modifiedTime,mimeType)",
        }
        if page:
            params["pageToken"] = page
        value = drive_call("GET", f"{DRIVE_API}/files?{urllib.parse.urlencode(params)}")
        for f in value.get("files") or []:
            if isinstance(f, dict):
                files.append(f)
        page = value.get("nextPageToken") or ""
        if not page:
            break
    return files


def get_file_meta(fid: str) -> dict:
    fields = "id,name,size,createdTime,modifiedTime,mimeType"
    return drive_call("GET", f"{DRIVE_API}/files/{urllib.parse.quote(fid, safe='')}?fields={fields}")


def get_file_content(fid: str) -> bytes:
    return drive_call("GET", f"{DRIVE_API}/files/{urllib.parse.quote(fid, safe='')}?alt=media", raw=True)


def patch_file_content(fid: str, content: bytes) -> None:
    drive_call(
        "PATCH",
        f"{UPLOAD_API}/files/{urllib.parse.quote(fid, safe='')}?uploadType=media",
        data=content,
        content_type="application/json",
    )


def delete_remote_file(fid: str) -> None:
    drive_call("DELETE", f"{DRIVE_API}/files/{urllib.parse.quote(fid, safe='')}", raw=True)


def list_revisions(fid: str) -> list[dict]:
    revs: list[dict] = []
    page = ""
    while True:
        params = {"fields": "nextPageToken,revisions(id,modifiedTime,size,mimeType,keepForever)"}
        if page:
            params["pageToken"] = page
        value = drive_call("GET", f"{DRIVE_API}/files/{urllib.parse.quote(fid, safe='')}/revisions?{urllib.parse.urlencode(params)}")
        for r in value.get("revisions") or []:
            if isinstance(r, dict):
                revs.append(r)
        page = value.get("nextPageToken") or ""
        if not page:
            break
    revs.sort(key=lambda r: r.get("modifiedTime") or "", reverse=True)
    return revs


def get_revision_content(fid: str, rid: str) -> bytes:
    url = f"{DRIVE_API}/files/{urllib.parse.quote(fid, safe='')}/revisions/{urllib.parse.quote(rid, safe='')}?alt=media"
    return drive_call("GET", url, raw=True)


# ------------------------------------------------------------------ validation / summary

def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and I64_MIN <= value <= I64_MAX


def _is_ms(value) -> bool:
    # Every timestamp in a sync file is a Rust i64, so JSON floats are not valid here.
    return _is_int(value)


def _norm_uuid(value) -> str | None:
    if not isinstance(value, str):
        return None
    out = value.strip().strip("{}").lower()
    return out or None


def _norm_path(value) -> str | None:
    if not isinstance(value, str):
        return None
    out = value.strip().replace("\\", "/").lstrip("/")
    return out or None


def _strict_json_loads(text: str):
    """json.loads that rejects NaN/Infinity, which are not valid JSON and that Rust rejects."""
    def reject(token: str):
        raise ValueError(f"{token} is not valid JSON")
    return json.loads(text, parse_constant=reject)


def _local_time(ms) -> str | None:
    if not _is_ms(ms):
        return None
    try:
        return _dt.datetime.fromtimestamp(ms / 1000.0).strftime("%Y-%m-%d %H:%M:%S")
    except Exception:
        return None


def _key_summary(obj: dict) -> tuple[str | None, str | None]:
    """Return (identity key, label) using uuid first then path (same precedence Mothtune uses)."""
    uuid = _norm_uuid(obj.get("uuid"))
    path = _norm_path(obj.get("path"))
    title = obj.get("title")
    label = title.strip() if isinstance(title, str) and title.strip() else None
    if uuid:
        return "u:" + uuid, label or uuid
    if path:
        return "p:" + path.lower(), label or path
    return None, None


def _validate_key(obj: dict, where: str, errors: list[str], require: bool = True,
                  fields: tuple[str, ...] = ("uuid", "path", "title")) -> None:
    for field in fields:
        if field in obj and obj[field] is not None and not isinstance(obj[field], str):
            errors.append(f"{where}.{field} must be a string or null")
    has_uuid = _norm_uuid(obj.get("uuid")) is not None
    has_path = _norm_path(obj.get("path")) is not None
    if require and not has_uuid and not has_path:
        errors.append(f"{where}: needs a non-empty 'uuid' or 'path' (Mothtune ignores entries without one)")


def validate_doc(doc, filename: str | None = None) -> dict:
    errors: list[str] = []
    warnings: list[str] = []
    summary: dict = {"format": None, "version": None, "device": None, "records": 0, "tracks": 0,
                     "total_plays": 0, "daily": 0, "ratings": 0, "resets": 0, "playlists": [],
                     "playlists_active": 0, "playlists_deleted": 0, "playlist_items": 0,
                     "months": {}, "exported_at": None, "nonce": None}
    if not isinstance(doc, dict):
        return {"ok": False, "errors": ["Top-level JSON value must be an object."], "warnings": [], "summary": summary}

    fmt = doc.get("format")
    version = doc.get("version")
    summary["format"] = fmt
    summary["version"] = version
    if fmt != "mothtune-sync":
        errors.append("format must be \"mothtune-sync\"")
    if not _is_int(version):
        errors.append("version must be an integer")
    elif version > 1:
        errors.append(f"version {version} is newer than this version of Mothtune understands (max 1); Mothtune will refuse the file")
    elif version < 1:
        errors.append("version must be 1")

    known_top = {"format", "version", "device", "nonce", "exported_at", "records", "daily", "resets", "ratings", "playlists"}
    for key in doc:
        if key not in known_top:
            warnings.append(f"Unknown top-level field '{key}' (Mothtune ignores it).")

    device = doc.get("device")
    device_id = None
    if not isinstance(device, dict):
        errors.append("device must be an object with 'id' and 'name'")
    else:
        device_id = device.get("id")
        device_name = device.get("name")
        if not isinstance(device_id, str) or not UUID_RE.match(device_id):
            errors.append("device.id must be a UUID string (8-4-4-4-12 hex characters, no spaces)")
        if not isinstance(device_name, str) or not device_name.strip():
            errors.append("device.name must be a non-empty string")
        summary["device"] = {"id": device_id, "name": device_name}
        if filename:
            m = SYNC_FILE_RE.match(filename)
            if not m:
                errors.append("File name must be mothtune-<device-id>.json")
            elif isinstance(device_id, str) and device_id != m.group(1):
                errors.append(
                    f"device.id ({device_id}) does not match the file name ({m.group(1)}). "
                    "Mothtune rejects files whose device id differs from the file name."
                )

    nonce = doc.get("nonce")
    summary["nonce"] = nonce
    if not isinstance(nonce, str) or not nonce.strip():
        errors.append("nonce must be a non-empty string")
    exported_at = doc.get("exported_at")
    summary["exported_at"] = exported_at if _is_ms(exported_at) else None
    if not _is_int(exported_at) or exported_at <= 0:
        errors.append("exported_at must be a positive epoch-millisecond integer")

    # records (plays)
    records = doc.get("records")
    if not isinstance(records, list):
        errors.append("records must be an array")
        records = []
    seen_record: dict[tuple[str, str], int] = {}
    tracks: set[str] = set()
    months: dict[str, int] = {}
    total_plays = 0
    for i, rec in enumerate(records):
        where = f"records[{i}]"
        if not isinstance(rec, dict):
            errors.append(f"{where} must be an object")
            continue
        _validate_key(rec, where, errors)
        month = rec.get("month")
        if not isinstance(month, str) or not MONTH_RE.match(month):
            errors.append(f"{where}.month must be YYYY-MM or \"undated\" (Mothtune skips records with any other month)")
        plays = rec.get("plays")
        if not _is_int(plays):
            errors.append(f"{where}.plays must be a 64-bit integer")
        else:
            total_plays += plays
            if plays == 0:
                warnings.append(f"{where} has plays=0; Mothtune ignores zero records.")
            elif plays < 0:
                warnings.append(f"{where} has negative plays ({plays}) — treated as a manual correction.")
            if isinstance(month, str):
                months[month] = months.get(month, 0) + plays
        key, _label = _key_summary(rec)
        if key:
            tracks.add(key)
            if isinstance(month, str) and MONTH_RE.match(month):
                pair = (key, month)
                seen_record[pair] = seen_record.get(pair, 0) + 1
                if seen_record[pair] == 2:
                    warnings.append(f"{where} repeats the same track/month as an earlier record (Mothtune sums them).")
    summary["records"] = len(records)
    summary["tracks"] = len(tracks)
    summary["total_plays"] = total_plays
    summary["months"] = months

    # daily automatic plays (optional; older files do not have this field)
    daily = doc.get("daily", [])
    if not isinstance(daily, list):
        errors.append("daily must be an array when present (optional, for automatic plays per day)")
        daily = []
    seen_daily: dict[tuple[str, str], int] = {}
    for i, item in enumerate(daily):
        where = f"daily[{i}]"
        if not isinstance(item, dict):
            errors.append(f"{where} must be an object")
            continue
        _validate_key(item, where, errors)
        day = item.get("day")
        valid_day = isinstance(day, str) and DAY_RE.match(day) is not None
        if valid_day:
            try:
                _dt.date.fromisoformat(day)
            except ValueError:
                valid_day = False
        if not valid_day:
            errors.append(f"{where}.day must be YYYY-MM-DD (Mothtune skips daily entries with any other day)")
        plays = item.get("plays")
        if not _is_int(plays):
            errors.append(f"{where}.plays must be a 64-bit integer")
        elif plays <= 0:
            warnings.append(f"{where}.plays is {plays}; Mothtune ignores daily entries that are not positive.")
        key, _label = _key_summary(item)
        if key and valid_day:
            pair = (key, day)
            seen_daily[pair] = seen_daily.get(pair, 0) + 1
            if seen_daily[pair] == 2:
                warnings.append(f"{where} repeats the same track/day as an earlier entry (Mothtune sums them).")
    summary["daily"] = len(daily)

    # ratings
    ratings = doc.get("ratings")
    if not isinstance(ratings, list):
        errors.append("ratings must be an array")
        ratings = []
    for i, rat in enumerate(ratings):
        where = f"ratings[{i}]"
        if not isinstance(rat, dict):
            errors.append(f"{where} must be an object")
            continue
        _validate_key(rat, where, errors)
        rating = rat.get("rating")
        if not _is_int(rating):
            errors.append(f"{where}.rating must be a 64-bit integer")
        elif not (0 <= rating <= 5):
            warnings.append(f"{where}.rating is {rating}; Mothtune clamps ratings to 0..5 (it stores {max(0, min(5, rating))}).")
        if not _is_int(rat.get("at")) or rat.get("at", 0) <= 0:
            errors.append(f"{where}.at must be a positive epoch-millisecond integer (Mothtune ignores the rating otherwise)")
    summary["ratings"] = len(ratings)

    # resets
    resets = doc.get("resets")
    if not isinstance(resets, list):
        errors.append("resets must be an array")
        resets = []
    for i, rst in enumerate(resets):
        where = f"resets[{i}]"
        if not isinstance(rst, dict):
            errors.append(f"{where} must be an object")
            continue
        if "all" in rst and not isinstance(rst.get("all"), bool):
            errors.append(f"{where}.all must be true or false")
        all_flag = rst.get("all") is True
        _validate_key(rst, where, errors, require=not all_flag)
        if not _is_int(rst.get("at")) or rst.get("at", 0) <= 0:
            errors.append(f"{where}.at must be a positive epoch-millisecond integer (Mothtune ignores the reset otherwise)")
    summary["resets"] = len(resets)

    # playlists
    playlists = doc.get("playlists")
    if not isinstance(playlists, list):
        errors.append("playlists must be an array (Mothtune silently ignores playlists that are not an array)")
        playlists = []
    seen_pl: dict[str, int] = {}
    active = deleted = items_total = 0
    pl_summaries = []
    for i, pl in enumerate(playlists):
        where = f"playlists[{i}]"
        if not isinstance(pl, dict):
            errors.append(f"{where} must be an object")
            continue
        uuid = pl.get("uuid")
        uuid_norm = _norm_uuid(uuid)
        if not uuid_norm:
            errors.append(f"{where}.uuid must be a non-empty string")
        else:
            if uuid_norm in seen_pl:
                errors.append(f"{where}: duplicate playlist uuid {uuid} (Mothtune keeps the newer version and drops this one from its import list)")
            seen_pl[uuid_norm] = i

        name = pl.get("name")
        if "name" in pl and not isinstance(name, str):
            errors.append(f"{where}.name must be a string (Mothtune skips a playlist whose fields have the wrong type)")
            name = ""
        elif not isinstance(name, str) or not name.strip():
            warnings.append(f"{where}.name is empty; Mothtune will display it as \"Playlist\".")
            name = name if isinstance(name, str) else ""

        kind_raw = pl.get("kind", "static")
        if "kind" in pl and not isinstance(kind_raw, str):
            errors.append(f"{where}.kind must be a string (\"static\" or \"smart\")")
            kind = "static"
        else:
            kind = kind_raw if isinstance(kind_raw, str) else "static"
            if "kind" in pl and kind.lower() not in ("static", "smart"):
                warnings.append(f"{where}.kind '{kind}' is unknown; Mothtune treats it as \"static\".")
        is_smart = kind.lower() == "smart"

        deleted_flag = pl.get("deleted", False)
        if "deleted" in pl and not isinstance(deleted_flag, bool):
            errors.append(f"{where}.deleted must be true or false")
            deleted_flag = False

        for field in ("created_at", "updated_at"):
            if field in pl and not _is_int(pl[field]):
                errors.append(f"{where}.{field} must be a 64-bit integer (epoch milliseconds)")
        updated_val = pl.get("updated_at")
        if "updated_at" not in pl or not _is_int(updated_val) or updated_val <= 0:
            warnings.append(f"{where}.updated_at is missing or <= 0; Mothtune derives it from created_at.")

        if "history" in pl:
            history = pl.get("history")
            if not isinstance(history, list) or any(not _is_int(x) for x in history):
                errors.append(f"{where}.history must be an array of 64-bit epoch-millisecond integers")
        if "lineage" in pl and not isinstance(pl.get("lineage"), bool):
            errors.append(f"{where}.lineage must be true or false")
        if "cover" in pl and pl.get("cover") is not None:
            cover = pl.get("cover")
            if not isinstance(cover, str):
                errors.append(f"{where}.cover must be a base64 string")
            elif len(cover) > 0 and (len(cover) % 4 != 0 or not BASE64_RE.match(cover)):
                warnings.append(f"{where}.cover does not look like valid base64 JPEG data.")
        if "description" in pl and pl.get("description") is not None and not isinstance(pl.get("description"), str):
            errors.append(f"{where}.description must be a string or null")
        rule = pl.get("rule")
        if is_smart and not deleted_flag and not isinstance(rule, dict):
            errors.append(f"{where}: smart playlist without an object 'rule' (Mothtune skips it)")

        # Items are parsed by Mothtune even when they are ignored (smart/deleted), so type
        # errors matter in every playlist; only active static playlists keep their entries.
        items = pl.get("items", [])
        if "items" in pl and not isinstance(items, list):
            errors.append(f"{where}.items must be an array")
            items = []
        if not isinstance(items, list):
            items = []
        for j, it in enumerate(items):
            iw = f"{where}.items[{j}]"
            if not isinstance(it, dict):
                errors.append(f"{iw} must be an object (Mothtune skips the whole playlist)")
                continue
            _validate_key(it, iw, errors, require=False, fields=("uuid", "path", "title", "artist"))

        item_count = 0
        if deleted_flag:
            deleted += 1
            if items:
                warnings.append(f"{where}: deleted tombstone has {len(items)} 'items' (Mothtune drops them).")
        else:
            active += 1
            if is_smart:
                if items:
                    warnings.append(f"{where}: smart playlist has {len(items)} 'items' (Mothtune clears them; smart playlists are rule-based).")
            else:
                for j, it in enumerate(items):
                    iw = f"{where}.items[{j}]"
                    if not isinstance(it, dict):
                        continue  # reported above
                    if _norm_uuid(it.get("uuid")) is not None or _norm_path(it.get("path")) is not None:
                        item_count += 1
                    else:
                        errors.append(f"{iw}: needs a non-empty 'uuid' or 'path' (Mothtune drops this entry)")
                items_total += item_count
        pl_summaries.append({
            "index": i,
            "uuid": uuid_norm,
            "name": name,
            "kind": "smart" if is_smart else "static",
            "deleted": deleted_flag,
            "items": item_count,
            "updated_at": updated_val if _is_int(updated_val) else None,
        })
    summary["playlists"] = pl_summaries
    summary["playlists_active"] = active
    summary["playlists_deleted"] = deleted
    summary["playlist_items"] = items_total
    summary["exported_at_text"] = _local_time(summary["exported_at"])
    summary["exported_at_utc"] = (
        _dt.datetime.fromtimestamp(summary["exported_at"] / 1000.0, _dt.timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
        if summary["exported_at"] else None
    )
    return {"ok": len(errors) == 0, "errors": errors, "warnings": warnings, "summary": summary}


def validation_from_text(text: str, filename: str | None = None) -> tuple[dict | None, dict]:
    try:
        doc = _strict_json_loads(text)
    except Exception as exc:
        return None, {
            "ok": False,
            "errors": [f"Not valid JSON: {exc}"],
            "warnings": [],
            "summary": {},
        }
    return doc, validate_doc(doc, filename)


# ------------------------------------------------------------------ History archive / migrations

def _now_ms() -> int:
    return int(time.time() * 1000)


def _new_uuid() -> str:
    return str(uuid.uuid4())


def _parse_i64_value(value) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if I64_MIN <= value <= I64_MAX else None
    if isinstance(value, str) and re.fullmatch(r"[+-]?\d+", value.strip()):
        number = int(value.strip())
        return number if I64_MIN <= number <= I64_MAX else None
    return None


def _normalize_history_month(value) -> str | None:
    if not isinstance(value, str):
        return None
    text = value.strip()
    if text.lower() == "undated":
        return "undated"
    return text if MONTH_RE.match(text) else None


def _row_to_record(row: dict, where: str, errors: list[str], warnings: list[str]) -> dict | None:
    before = len(errors)

    def fail(message: str) -> None:
        errors.append(f"{where}: {message}")

    uuid_raw = row.get("uuid")
    if uuid_raw is not None and not isinstance(uuid_raw, str):
        fail("uuid must be text")
        uuid_value = None
    else:
        uuid_value = _norm_uuid(uuid_raw)

    path_raw = row.get("path")
    if path_raw is not None and not isinstance(path_raw, str):
        fail("path must be text")
        path_value = None
    else:
        path_value = _norm_path(path_raw)

    title_raw = row.get("title")
    if title_raw is not None and not isinstance(title_raw, str):
        fail("title must be text")
        title_value = None
    else:
        title_value = title_raw.strip() if isinstance(title_raw, str) and title_raw.strip() else None

    month = _normalize_history_month(row.get("month"))
    if month is None:
        fail("month must be YYYY-MM or \"undated\"")

    plays = _parse_i64_value(row.get("plays"))
    if plays is None:
        fail("plays must be a 64-bit integer (negative values are manual corrections)")

    if not uuid_value and not path_value:
        fail("needs a non-empty uuid or path")

    if len(errors) > before:
        return None
    if plays == 0:
        warnings.append(f"{where}: plays is 0 and will not be stored")
    elif plays < 0:
        warnings.append(f"{where}: plays is negative ({plays}) and is kept as a manual correction")
    record: dict = {}
    if uuid_value:
        record["uuid"] = uuid_value
    if path_value:
        record["path"] = path_value
    if title_value:
        record["title"] = title_value
    record["month"] = month
    record["plays"] = plays
    return record


def _records_from_rows(rows: list, errors: list[str], warnings: list[str], prefix: str = "row") -> tuple[list[dict], int]:
    records: list[dict] = []
    for i, row in enumerate(rows):
        where = f"{prefix} {i + 1}"
        if not isinstance(row, dict):
            errors.append(f"{where} must be an object")
            continue
        rec = _row_to_record(row, where, errors, warnings)
        if rec is not None:
            records.append(rec)
    return records, len(rows)


def _parse_csv_history_text(text: str) -> tuple[list[dict], list[str], list[str], int]:
    errors: list[str] = []
    warnings: list[str] = []
    records: list[dict] = []
    lines = [line for line in text.splitlines() if line.strip()]
    if not lines:
        return [], ["Nothing to import: the CSV text is empty."], [], 0
    first = lines[0]
    delimiter = ";" if (";" in first and "," not in first) else ("\t" if ("\t" in first and "," not in first) else ",")
    reader = csv.reader(io.StringIO(text), delimiter=delimiter)
    header: list[str] | None = None
    line_no = 0
    headers_map: dict[str, int] = {}
    aliases = {
        "uuid": ("uuid", "id"),
        "path": ("path", "file"),
        "title": ("title",),
        "month": ("month", "period"),
        "plays": ("plays", "count", "playcount"),
    }
    row_count = 0
    try:
        for cells in reader:
            line_no = reader.line_num
            if not any(str(c).strip() for c in cells):
                continue
            if header is None:
                header = [str(c).strip().lstrip("\ufeff").lower() for c in cells]
                for canonical, names in aliases.items():
                    for idx, cell in enumerate(header):
                        if cell in names:
                            headers_map[canonical] = idx
                            break
                if ("uuid" not in headers_map and "path" not in headers_map) or "month" not in headers_map or "plays" not in headers_map:
                    return [], [
                        "CSV header must contain uuid (or path), month (YYYY-MM or undated) and plays columns "
                        f"(got: {', '.join(header) or 'empty'})"
                    ], [], 0
                continue
            row_count += 1
            raw = {key: (cells[idx] if idx < len(cells) else "") for key, idx in headers_map.items()}
            rec = _row_to_record(raw, f"line {line_no}", errors, warnings)
            if rec is not None:
                records.append(rec)
    except csv.Error as exc:
        errors.append(f"CSV error near line {line_no}: {exc}")
    return records, errors, warnings, row_count


def _parse_history_input(body: dict, kind: str) -> tuple[list[dict], list[str], list[str], int]:
    errors: list[str] = []
    warnings: list[str] = []
    records: list[dict] = []
    row_count = 0

    if kind == "add":
        raw_rows = body.get("rows")
        if raw_rows is None and any(k in body for k in ("uuid", "path", "title", "month", "plays")):
            raw_rows = [body]
        if not isinstance(raw_rows, list):
            return [], ["Add-plays needs a 'rows' array (or one row with uuid/path, month and plays)."], [], 0
        if not raw_rows:
            return [], ["Add-plays needs at least one row."], [], 0
        records, row_count = _records_from_rows(raw_rows, errors, warnings, "row")
        return records, errors, warnings, row_count

    # CSV / JSON import
    if isinstance(body.get("rows"), list):
        if not body["rows"]:
            return [], ["Nothing to import: no rows."], [], 0
        records, row_count = _records_from_rows(body["rows"], errors, warnings, "row")
        return records, errors, warnings, row_count

    text = body.get("text")
    if not isinstance(text, str) or not text.strip():
        return [], ["Nothing to import: paste CSV or JSON text (or encode file bytes as UTF-8 text)."], [], 0
    cleaning = text.lstrip("\ufeff").lstrip()
    fmt = body.get("format")
    fmt = fmt.strip().lower() if isinstance(fmt, str) else "auto"
    if fmt not in ("auto", "csv", "json"):
        return [], [f"Unknown format '{fmt}' (use csv, json or auto)."], [], 0
    if fmt == "json" or (fmt == "auto" and cleaning.startswith(("[", "{"))):
        try:
            value = _strict_json_loads(cleaning)
        except Exception as exc:
            return [], [f"Not valid JSON: {exc}"], [], 0
        if isinstance(value, list):
            arr = value
        elif isinstance(value, dict) and isinstance(value.get("records"), list):
            arr = value["records"]
        else:
            return [], ["JSON must be an array of records or an object with a 'records' array."], [], 0
        if not arr:
            return [], ["Nothing to import: the JSON array has no records."], [], 0
        records, row_count = _records_from_rows(arr, errors, warnings, "record")
        return records, errors, warnings, row_count
    return _parse_csv_history_text(cleaning)


def _track_key(rec: dict) -> tuple[str, str]:
    if rec.get("uuid"):
        return ("u", str(rec["uuid"]).lower())
    return ("p", str(rec.get("path") or "").lower())


def _record_fields(rec: dict) -> dict:
    out: dict = {}
    if rec.get("uuid"):
        out["uuid"] = rec["uuid"]
    if rec.get("path"):
        out["path"] = rec["path"]
    if rec.get("title"):
        out["title"] = rec["title"]
    out["month"] = rec["month"]
    out["plays"] = int(rec["plays"])
    return out


def _records_from_doc(doc: dict, label: str, errors: list[str]) -> list[dict]:
    records: list[dict] = []
    raw = doc.get("records") if isinstance(doc, dict) else None
    if not isinstance(raw, list):
        return records
    ignored_warnings: list[str] = []
    for i, row in enumerate(raw):
        if not isinstance(row, dict):
            continue
        rec = _row_to_record(row, f"{label}.records[{i}]", errors, ignored_warnings)
        if rec is not None:
            records.append(rec)
    return records


def _merge_records(existing: list[dict], incoming: list[dict]) -> tuple[list[dict], int]:
    """Sums plays by track + month; keeps negative corrections and drops zero totals."""
    groups: dict[tuple[tuple[str, str], str], dict] = {}
    order: list[tuple[tuple[str, str], str]] = []
    for rec in list(existing) + list(incoming):
        key = (_track_key(rec), rec["month"])
        group = groups.get(key)
        if group is None:
            group = {"uuid": rec.get("uuid"), "path": rec.get("path"), "title": rec.get("title"),
                     "month": rec["month"], "plays": 0}
            groups[key] = group
            order.append(key)
        else:
            for field in ("uuid", "path", "title"):
                if not group.get(field) and rec.get(field):
                    group[field] = rec[field]
        group["plays"] += int(rec["plays"])
    merged: list[dict] = []
    dropped = 0
    for key in order:
        group = groups[key]
        if group["plays"] == 0:
            dropped += 1
            continue
        merged.append(_record_fields(group))
    return merged, dropped


def _record_totals(records: list[dict]) -> dict[tuple[tuple[str, str], str], int]:
    totals: dict[tuple[tuple[str, str], str], int] = {}
    for rec in records:
        key = (_track_key(rec), rec["month"])
        totals[key] = totals.get(key, 0) + int(rec["plays"])
    return totals


def _changed_records(existing: list[dict], merged: list[dict]) -> list[dict]:
    before = _record_totals(existing)
    merged_keys = {(_track_key(rec), rec["month"]) for rec in merged}
    changed = []
    for rec in merged:
        key = (_track_key(rec), rec["month"])
        if before.get(key) != int(rec["plays"]):
            changed.append(rec)
    removed: set[tuple[tuple[str, str], str]] = set()
    for rec in existing:
        key = (_track_key(rec), rec["month"])
        if key in merged_keys or key in removed:
            continue
        removed.add(key)
        entry = _record_fields(rec)
        entry["plays"] = 0
        entry["removed"] = True
        changed.append(entry)
    return changed


def _summarize_records(records: list[dict]) -> dict:
    return {
        "records": len(records),
        "tracks": len({_track_key(r) for r in records}),
        "total_plays": sum(int(r["plays"]) for r in records),
    }


def _history_problem(doc) -> list[str]:
    if not isinstance(doc, dict):
        return ["A History archive must be a JSON object."]
    errors: list[str] = []
    device = doc.get("device")
    if not isinstance(device, dict) or device.get("name") != HISTORY_DEVICE_NAME:
        name = device.get("name") if isinstance(device, dict) else None
        errors.append(
            "The destination must be a History archive (device.name must be \"History\"); "
            f"regular device files cannot be written by History tools (this one is named {name!r})."
        )
    if not isinstance(doc.get("resets"), list) or doc.get("resets"):
        errors.append("A History archive must have an empty resets array (migrate plays only).")
    if not isinstance(doc.get("ratings"), list) or doc.get("ratings"):
        errors.append("A History archive must have an empty ratings array (migrate plays only).")
    if not isinstance(doc.get("playlists"), list) or doc.get("playlists"):
        errors.append("A History archive must have an empty playlists array (migrate plays only).")
    if not isinstance(doc.get("records"), list):
        errors.append("A History archive must have a records array.")
    return errors


def _history_doc(device_id: str, records: list[dict]) -> dict:
    return {
        "format": SYNC_FORMAT,
        "version": SYNC_VERSION,
        "device": {"id": device_id, "name": HISTORY_DEVICE_NAME},
        "nonce": _new_uuid(),
        "exported_at": _now_ms(),
        "records": records,
        "resets": [],
        "ratings": [],
        "playlists": [],
    }


def _doctext(doc: dict) -> str:
    return json.dumps(doc, ensure_ascii=False, indent=2)


def _load_history_by_id(fid: str) -> dict:
    meta = get_file_meta(fid)
    name = meta.get("name") or ""
    if not SYNC_FILE_RE.match(name):
        raise ApiError("A History archive must be a mothtune-<device-id>.json sync file; this file is not.", 400)
    raw = get_file_content(fid)
    raw_text = raw.decode("utf-8", "replace")
    doc, validation = validation_from_text(raw_text, name)
    if doc is None or not validation["ok"]:
        raise ApiError("The selected file is not a valid sync/History archive.", 422, {"validation": validation})
    problems = _history_problem(doc)
    if problems:
        raise ApiError(" ".join(problems), 422, {"validation": validation, "history_errors": problems})
    records_errors: list[str] = []
    records = _records_from_doc(doc, name, records_errors)
    if records_errors:
        raise ApiError("The History archive has invalid play records.", 422, {"history_errors": records_errors})
    return {"id": fid, "name": name, "meta": meta, "raw": raw, "text": raw_text,
            "doc": doc, "validation": validation, "records": records}


def _find_histories() -> list[dict]:
    found: list[dict] = []
    for f in list_remote_files():
        name = f.get("name") or ""
        if not SYNC_FILE_RE.match(name):
            continue
        try:
            raw = get_file_content(f.get("id"))
            doc, _ = validation_from_text(raw.decode("utf-8", "replace"), name)
        except Exception:
            continue
        device = doc.get("device") if isinstance(doc, dict) else None
        if isinstance(device, dict) and device.get("name") == HISTORY_DEVICE_NAME:
            found.append({"id": f.get("id"), "name": name})
    found.sort(key=lambda x: x["name"])
    return found


def _select_history(history_id) -> dict | None:
    if history_id is not None and history_id != "":
        if not isinstance(history_id, str):
            raise ApiError("history_id must be a string.", 400)
        return _load_history_by_id(history_id.strip())
    candidates = _find_histories()
    if not candidates:
        return None
    if len(candidates) > 1:
        raise ApiError(
            "More than one History archive exists; choose which one to use with history_id.",
            409,
            {"histories": candidates},
        )
    return _load_history_by_id(candidates[0]["id"])


def _history_ref(hist: dict | None) -> dict:
    if hist is None:
        return {"id": None, "name": None, "exists": False, "device_name": HISTORY_DEVICE_NAME,
                "modified_time": None, "expected_modified_time": None,
                "records": 0, "tracks": 0, "total_plays": 0}
    summary = _summarize_records(hist["records"])
    return {
        "id": hist["id"],
        "name": hist["name"],
        "exists": True,
        "device_name": HISTORY_DEVICE_NAME,
        "modified_time": hist["meta"].get("modifiedTime"),
        "expected_modified_time": hist["meta"].get("modifiedTime"),
        **summary,
    }


def _preview_history_mutation(body: dict, kind: str) -> tuple[dict, dict | None, list[dict]]:
    records, errors, warnings, row_count = _parse_history_input(body, kind)
    history_id = body.get("history_id")
    hist = _select_history(history_id)
    existing = hist["records"] if hist else []
    merged, dropped = _merge_records(existing, records)
    changed = _changed_records(existing, merged)
    ok = not errors
    result = {
        "ok": ok,
        "mode": kind,
        "errors": errors,
        "warnings": warnings,
        "history": _history_ref(hist),
        "existing": _summarize_records(existing),
        "incoming": {"rows": row_count, "records": len(records), "total_plays": sum(int(r["plays"]) for r in records)},
        "merged": _summarize_records(merged),
        "dropped_zero": dropped,
        "changed": len(changed),
        "sample": changed[:100],
        "sample_total": len(changed),
    }
    return result, hist, merged


def preview_history_add(body: dict) -> dict:
    result, _, _ = _preview_history_mutation(body, "add")
    return result


def preview_history_import(body: dict) -> dict:
    result, _, _ = _preview_history_mutation(body, "import")
    return result


def _apply_history_mutation(body: dict, kind: str) -> dict:
    with HISTORY_LOCK:
        result, hist, merged = _preview_history_mutation(body, kind)
        if not result["ok"]:
            raise ApiError("Fix the validation errors before writing History.", 422, result)
        expected = body.get("expected_modified_time")
        if hist is not None:
            current_time = hist["meta"].get("modifiedTime")
            if isinstance(expected, str) and expected and expected != current_time:
                raise ApiError(
                    "The History archive changed on Google Drive since the preview. Preview again.",
                    409,
                    {"conflict": True, "preview": result, "remote_modified_time": current_time},
                )
        merged_result_summary = result["merged"]
        if hist is None:
            device_id = _new_uuid()
            name = f"mothtune-{device_id}.json"
            doc = _history_doc(device_id, merged)
            text = _doctext(doc)
            validation = validate_doc(doc, name)
            if not validation["ok"]:
                raise ApiError("Internal error: built History archive is invalid.", 500, {"validation": validation})
            created = create_file({"name": name, "text": text})
            meta = created.get("meta") or {}
            return {
                "ok": True,
                "action": "created",
                "mode": kind,
                "history": {"id": meta.get("id"), "name": name, "exists": True,
                            "device_name": HISTORY_DEVICE_NAME,
                            "modified_time": meta.get("modifiedTime"),
                            "expected_modified_time": meta.get("modifiedTime"),
                            **merged_result_summary},
                "backup": created.get("backup"),
                "meta": meta,
                "validation": validation,
                "summary": result,
                "message": f"Created History archive {name} with {merged_result_summary['records']} records.",
            }

        # Re-check just before patching (another sync or manager window may have written it).
        meta_now = get_file_meta(hist["id"])
        if meta_now.get("modifiedTime") != hist["meta"].get("modifiedTime"):
            raise ApiError(
                "The History archive changed on Google Drive since it was read. Preview again.",
                409,
                {"conflict": True, "preview": result, "remote_modified_time": meta_now.get("modifiedTime")},
            )
        current = get_file_content(hist["id"])
        if current != hist["raw"]:
            raise ApiError("The History archive content changed on Google Drive since it was read. Preview again.",
                           409, {"conflict": True, "preview": result})
        device_id = hist["doc"]["device"]["id"]
        doc = _history_doc(device_id, merged)
        text = _doctext(doc)
        validation = validate_doc(doc, hist["name"])
        if not validation["ok"]:
            raise ApiError("Internal error: built History archive is invalid.", 500, {"validation": validation})
        backup = make_backup(hist["name"], hist["raw"], "before-history")
        patch_file_content(hist["id"], text.encode("utf-8"))
        try:
            meta_after = get_file_meta(hist["id"])
        except ApiError:
            meta_after = dict(hist["meta"])
            meta_after["modifiedTime"] = None
        return {
            "ok": True,
            "action": "saved",
            "mode": kind,
            "history": {"id": hist["id"], "name": hist["name"], "exists": True,
                        "device_name": HISTORY_DEVICE_NAME,
                        "modified_time": meta_after.get("modifiedTime"),
                        "expected_modified_time": meta_after.get("modifiedTime"),
                        **merged_result_summary},
            "backup": backup,
            "meta": meta_after,
            "validation": validation,
            "summary": result,
            "message": f"Updated {hist['name']} ({merged_result_summary['records']} records, {merged_result_summary['total_plays']} plays); backup kept locally.",
        }


def apply_history_add(body: dict) -> dict:
    return _apply_history_mutation(body, "add")


def apply_history_import(body: dict) -> dict:
    return _apply_history_mutation(body, "import")


def create_history(_body: dict | None = None) -> dict:
    with HISTORY_LOCK:
        existing = _select_history(None)
        if existing is not None:
            raise ApiError(
                f"A History archive already exists: {existing['name']}. Use Add plays or Import into it, or select it explicitly.",
                409,
                {"history": _history_ref(existing)},
            )
        device_id = _new_uuid()
        name = f"mothtune-{device_id}.json"
        doc = _history_doc(device_id, [])
        text = _doctext(doc)
        validation = validate_doc(doc, name)
        if not validation["ok"]:
            raise ApiError("Internal error: built History archive is invalid.", 500, {"validation": validation})
        created = create_file({"name": name, "text": text})
        meta = created.get("meta") or {}
        return {
            "ok": True,
            "created": True,
            "history": {"id": meta.get("id"), "name": name, "exists": True,
                        "device_name": HISTORY_DEVICE_NAME, "modified_time": meta.get("modifiedTime"),
                        "expected_modified_time": meta.get("modifiedTime"), "records": 0, "tracks": 0, "total_plays": 0},
            "backup": created.get("backup"),
            "meta": meta,
            "validation": validation,
            "message": f"Created empty History archive {name}.",
        }


def _pending_path() -> Path:
    return DATA_DIR / "pending_migrations.json"


def _read_pending() -> list[dict]:
    ensure_dirs()
    path = _pending_path()
    if not path.is_file():
        return []
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return []
    return [x for x in value if isinstance(x, dict)] if isinstance(value, list) else []


def _write_pending(entries: list[dict]) -> None:
    ensure_dirs()
    path = _pending_path()
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(entries, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, path)


def list_pending() -> dict:
    return {"pending": _read_pending()}


def list_histories() -> dict:
    histories = []
    for candidate in _find_histories():
        try:
            hist = _load_history_by_id(candidate["id"])
            histories.append(_history_ref(hist))
        except ApiError as exc:
            histories.append({"id": candidate.get("id"), "name": candidate.get("name"), "exists": False,
                              "valid": False, "error": exc.message})
    return {"histories": histories, "pending": _read_pending()}


def _preview_migration(body: dict) -> tuple[dict, dict | None, list[dict], dict | None, bytes | None]:
    source_id = body.get("source_id")
    if not isinstance(source_id, str) or not source_id.strip():
        raise ApiError("Missing source_id.", 400)
    source_id = source_id.strip()
    source_meta = get_file_meta(source_id)
    source_name = source_meta.get("name") or ""
    history_id = body.get("history_id")
    hist = _select_history(history_id)
    errors: list[str] = []
    warnings: list[str] = []
    source_records: list[dict] = []
    raw_source: bytes | None = None
    source_doc: dict | None = None
    source_validation: dict = {"ok": False, "errors": [], "warnings": [], "summary": {}}
    device_name = None
    device_id = None

    if not SYNC_FILE_RE.match(source_name):
        errors.append("Source must be a mothtune-<device-id>.json sync file.")
    else:
        raw_source = get_file_content(source_id)
        text = raw_source.decode("utf-8", "replace")
        source_doc, source_validation = validation_from_text(text, source_name)
        device = source_doc.get("device") if isinstance(source_doc, dict) else None
        device_name = device.get("name") if isinstance(device, dict) else None
        device_id = device.get("id") if isinstance(device, dict) else None
        if source_doc is None or not source_validation["ok"]:
            errors.extend(source_validation["errors"] or ["Source is not a valid sync file."])
        else:
            if device_name == HISTORY_DEVICE_NAME:
                errors.append("The selected source is itself a History archive; choose a device sync file to archive.")
            elif hist is not None and source_id == hist["id"]:
                errors.append("The source and destination are the same file.")
            else:
                record_errors: list[str] = []
                source_records = _records_from_doc(source_doc, source_name, record_errors)
                errors.extend(record_errors)
                if not source_records:
                    warnings.append("The source has no play records; migrating it only retires/deletes the source file.")
                retired = RETIRED_DEVICE_LABELS.get(str(device_id or "").lower())
                if retired:
                    warnings.append(
                        f"This is the retired {retired} installation ({device_id}). It must never sync again; "
                        "its file is deleted permanently, so never reinstall or sign that installation back in."
                    )
                else:
                    warnings.append(
                        f"Only migrate an installation that is retired and will never sync again. If {device_name or 'this device'} "
                        "syncs again or its file is recreated, its plays would be counted twice (History + its file)."
                    )
        # keep warnings that matter, without repeating every duplicate-record warning endlessly
        warnings.extend(source_validation.get("warnings") or [])

    existing = hist["records"] if hist else []
    if errors:
        merged = existing
        dropped = 0
    else:
        merged, dropped = _merge_records(existing, source_records)
    changed = _changed_records(existing, merged) if not errors else []
    ok = not errors
    source_summary = _summarize_records(source_records) if ok else {"records": 0, "tracks": 0, "total_plays": 0}
    result = {
        "ok": ok,
        "mode": "migrate",
        "errors": errors,
        "warnings": warnings,
        "source": {
            "id": source_id,
            "name": source_name,
            "device_id": device_id,
            "device_name": device_name,
            "retired": isinstance(device_id, str) and device_id.lower() in RETIRED_DEVICE_LABELS,
            "modified_time": source_meta.get("modifiedTime"),
            "records": source_summary["records"],
            "tracks": source_summary["tracks"],
            "total_plays": source_summary["total_plays"],
            "valid": bool(source_doc is not None and source_validation.get("ok")),
        },
        "history": _history_ref(hist),
        "existing": _summarize_records(existing),
        "incoming": source_summary,
        "merged": _summarize_records(merged),
        "dropped_zero": dropped,
        "changed": len(changed),
        "sample": changed[:100],
        "sample_total": len(changed),
    }
    return result, hist, merged, source_meta, raw_source


def preview_migration(body: dict) -> dict:
    result, _, _, _, _ = _preview_migration(body)
    return result


def apply_migration(body: dict) -> dict:
    with HISTORY_LOCK:
        result, hist, merged, source_meta, source_raw = _preview_migration(body)
        if not result["ok"]:
            raise ApiError("Fix the migration errors first; nothing was changed.", 422, result)
        if source_raw is None:
            raise ApiError("Source content could not be read.", 400, result)
        source_id = result["source"]["id"]
        source_name = result["source"]["name"]
        expected = body.get("expected_modified_time")
        if hist is not None:
            current_time = hist["meta"].get("modifiedTime")
            if isinstance(expected, str) and expected and expected != current_time:
                raise ApiError(
                    "The History archive changed on Google Drive since the preview. Preview again.",
                    409,
                    {"conflict": True, "preview": result, "remote_modified_time": current_time},
                )
            meta_now = get_file_meta(hist["id"])
            if meta_now.get("modifiedTime") != current_time:
                raise ApiError(
                    "The History archive changed on Google Drive since it was read. Preview again.",
                    409,
                    {"conflict": True, "preview": result, "remote_modified_time": meta_now.get("modifiedTime")},
                )
            if get_file_content(hist["id"]) != hist["raw"]:
                raise ApiError("The History archive content changed on Google Drive since it was read. Preview again.",
                               409, {"conflict": True, "preview": result})
            # make sure the source itself did not change underneath the preview
            source_now = get_file_meta(source_id)
            if source_now.get("modifiedTime") != source_meta.get("modifiedTime"):
                raise ApiError("The source file changed on Google Drive since the preview. Preview again.",
                               409, {"conflict": True, "preview": result, "source_modified_time": source_now.get("modifiedTime")})
        else:
            source_now = get_file_meta(source_id)
            if source_now.get("modifiedTime") != source_meta.get("modifiedTime"):
                raise ApiError("The source file changed on Google Drive since the preview. Preview again.",
                               409, {"conflict": True, "preview": result, "source_modified_time": source_now.get("modifiedTime")})

        source_backup = make_backup(source_name, source_raw, "before-migrate-source")
        history_created = False
        history_id = None
        history_name = None
        history_backup = None

        if hist is None:
            device_id = _new_uuid()
            history_name = f"mothtune-{device_id}.json"
            doc = _history_doc(device_id, merged)
            text = _doctext(doc)
            validation = validate_doc(doc, history_name)
            if not validation["ok"]:
                raise ApiError("Internal error: built History archive is invalid.", 500, {"validation": validation})
            created = create_file({"name": history_name, "text": text})
            meta = created.get("meta") or {}
            history_id = meta.get("id")
            if not history_id:
                raise ApiError("Google Drive did not return the new History archive's id.", 502)
            history_created = True
            history_backup = created.get("backup")
            history_meta = meta
        else:
            history_id = hist["id"]
            history_name = hist["name"]
            history_backup = make_backup(hist["name"], hist["raw"], "before-migrate")
            device_id = hist["doc"]["device"]["id"]
            doc = _history_doc(device_id, merged)
            text = _doctext(doc)
            validation = validate_doc(doc, hist["name"])
            if not validation["ok"]:
                raise ApiError("Internal error: built History archive is invalid.", 500, {"validation": validation})
            patch_file_content(hist["id"], text.encode("utf-8"))
            try:
                history_meta = get_file_meta(hist["id"])
            except ApiError:
                history_meta = dict(hist["meta"])
                history_meta["modifiedTime"] = None

        pending_id = _new_uuid()
        pending_entry = {
            "id": pending_id,
            "created_at": _now_ms(),
            "source_id": source_id,
            "source_name": source_name,
            "history_id": history_id,
            "history_name": history_name,
            "history_created": history_created,
            "source_backup": source_backup,
            "history_backup": history_backup,
            "reason": "source deletion failed; retry completes the migration by deleting the source",
        }
        pending_written = False
        try:
            entries = _read_pending()
            entries.append(pending_entry)
            _write_pending(entries)
            pending_written = True
            delete_remote_file(source_id)
        except Exception as delete_exc:
            # The source is still there: undo the History write so nothing is double counted.
            rollback_error = None
            try:
                if history_created:
                    delete_remote_file(history_id)
                else:
                    previous = hist["raw"] if hist is not None else b""
                    patch_file_content(history_id, previous)
            except Exception as rollback_exc:
                rollback_error = str(rollback_exc)
            if pending_written:
                try:
                    entries = [e for e in _read_pending() if e.get("id") != pending_id]
                    if rollback_error is None:
                        _write_pending(entries)
                    else:
                        current = _read_pending()
                        for e in current:
                            if e.get("id") == pending_id:
                                e["last_error"] = f"delete: {delete_exc}; rollback: {rollback_error}"
                        _write_pending(current)
                except Exception:
                    pass
            if rollback_error is None:
                message = (
                    "Could not delete the source file, so the migration was rolled back and History was restored. "
                    f"Source backup: {source_backup}. Details: {delete_exc}"
                )
                raise ApiError(message, 502, {
                    "rolled_back": True,
                    "pending": False,
                    "source_backup": source_backup,
                    "history_backup": history_backup,
                    "source_id": source_id,
                    "history_id": history_id,
                    "preview": result,
                })
            message = (
                "Could not delete the source file and could not restore History automatically. "
                f"The History change ({history_name}, id {history_id}) is still in place; retry the pending migration "
                f"to finish deleting the source ({source_name}, id {source_id}). "
                f"Source backup: {source_backup}; History backup: {history_backup}."
            )
            raise ApiError(message, 502, {
                "rolled_back": False,
                "pending": True,
                "pending_id": pending_id,
                "source_id": source_id,
                "source_name": source_name,
                "history_id": history_id,
                "history_name": history_name,
                "source_backup": source_backup,
                "history_backup": history_backup,
                "delete_error": getattr(delete_exc, "message", str(delete_exc)),
                "rollback_error": rollback_error,
                "preview": result,
            })
        # source deleted: migration is complete
        try:
            _write_pending([e for e in _read_pending() if e.get("id") != pending_id])
        except Exception:
            pass
        return {
            "ok": True,
            "action": "migrated",
            "source": result["source"],
            "source_deleted": True,
            "history": {
                "id": history_id,
                "name": history_name,
                "exists": True,
                "created": history_created,
                "device_name": HISTORY_DEVICE_NAME,
                "modified_time": history_meta.get("modifiedTime"),
                "expected_modified_time": history_meta.get("modifiedTime"),
                **result["merged"],
            },
            "backups": {"source": source_backup, "history": history_backup},
            "meta": history_meta,
            "summary": result,
            "message": (
                f"Migrated {result['source']['records']} play records ({result['source']['total_plays']} plays) into "
                f"{history_name} and deleted source {source_name}. Both files were backed up locally."
            ),
        }


def retry_pending_migration(body: dict) -> dict:
    with HISTORY_LOCK:
        entries = _read_pending()
        if not entries:
            raise ApiError("There are no pending migrations to retry.", 404)
        pid = body.get("id")
        if pid is not None:
            if not isinstance(pid, str):
                raise ApiError("id must be a string.", 400)
            matches = [e for e in entries if e.get("id") == pid]
            if not matches:
                raise ApiError("Pending migration not found.", 404)
            entry = matches[0]
        elif len(entries) == 1:
            entry = entries[0]
        else:
            raise ApiError("More than one migration is pending; choose one with id.", 400, {"pending": entries})
        source_id = entry.get("source_id")
        if not isinstance(source_id, str) or not source_id:
            raise ApiError("Pending migration entry is missing source_id.", 500)
        try:
            delete_remote_file(source_id)
            completed = True
        except ApiError as exc:
            if "(404)" in exc.message:
                completed = True  # already gone: the migration's goal is reached
            else:
                entry["last_error"] = exc.message
                try:
                    _write_pending(entries)
                except Exception:
                    pass
                raise ApiError(
                    f"Still could not delete source {entry.get('source_name')} (id {source_id}): {exc.message}. "
                    "The migration remains pending.",
                    502,
                    {"pending": entry},
                )
        try:
            _write_pending([e for e in _read_pending() if e.get("id") != entry.get("id")])
        except Exception:
            pass
        return {
            "ok": True,
            "completed": completed,
            "entry": entry,
            "message": f"Pending migration completed: source {entry.get('source_name')} is gone; History {entry.get('history_name')} stays.",
        }


# ------------------------------------------------------------------ app operations

def _backup_name(name: str, prefix: str) -> str:
    safe = re.sub(r"[^A-Za-z0-9._-]", "_", name)
    stamp = _dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    candidate = f"{stamp}_{prefix}_{safe}"
    n = 1
    while (BACKUP_DIR / candidate).exists():
        n += 1
        candidate = f"{stamp}_{prefix}-{n}_{safe}"
    return candidate


def make_backup(name: str, content: bytes, prefix: str) -> str:
    ensure_dirs()
    target = BACKUP_DIR / _backup_name(name, prefix)
    target.write_bytes(content)
    return target.name


def list_backups() -> list[dict]:
    ensure_dirs()
    result = []
    for p in BACKUP_DIR.iterdir():
        if p.is_file():
            st = p.stat()
            result.append({
                "name": p.name,
                "size": st.st_size,
                "modified": _dt.datetime.fromtimestamp(st.st_mtime).strftime("%Y-%m-%d %H:%M:%S"),
                "mtime": st.st_mtime,
            })
    result.sort(key=lambda x: x["mtime"], reverse=True)
    return result


def list_files_summary() -> dict:
    files = list_remote_files()
    out = []
    for f in files:
        name = f.get("name") or ""
        if not SYNC_FILE_RE.match(name):
            continue
        item = {
            "id": f.get("id"),
            "name": name,
            "size": f.get("size"),
            "createdTime": f.get("createdTime"),
            "modifiedTime": f.get("modifiedTime"),
            "mimeType": f.get("mimeType"),
            "valid": False,
            "validation": None,
        }
        try:
            raw = get_file_content(item["id"])
            text = raw.decode("utf-8", "replace")
            _, validation = validation_from_text(text, name)
            item["validation"] = validation
            item["valid"] = bool(validation["ok"])
        except ApiError as exc:
            item["validation"] = {"ok": False, "errors": [exc.message], "warnings": [], "summary": {}}
        summary = (item.get("validation") or {}).get("summary") or {}
        device = summary.get("device") if isinstance(summary.get("device"), dict) else {}
        item["device_name"] = device.get("name")
        item["is_history"] = device.get("name") == HISTORY_DEVICE_NAME
        out.append(item)
    out.sort(key=lambda x: x.get("modifiedTime") or "", reverse=True)
    return {"files": out}


def get_file_detail(fid: str) -> dict:
    meta = get_file_meta(fid)
    name = meta.get("name") or ""
    raw = get_file_content(fid)
    raw_text = raw.decode("utf-8", "replace")
    try:
        doc = _strict_json_loads(raw_text)
        text = json.dumps(doc, ensure_ascii=False, indent=2)
        validation = validate_doc(doc, name)
    except Exception as exc:
        text = raw_text
        validation = {"ok": False, "errors": [f"Not valid JSON: {exc}"], "warnings": [], "summary": {}}
    return {"meta": meta, "text": text, "validation": validation, "sync_file": bool(SYNC_FILE_RE.match(name))}


def save_file(fid: str, body: dict) -> dict:
    meta_before = get_file_meta(fid)
    name = meta_before.get("name") or ""
    if not SYNC_FILE_RE.match(name):
        raise ApiError("Only mothtune-<device-id>.json sync files can be edited by this tool.", 400)
    text = body.get("text")
    if not isinstance(text, str):
        raise ApiError("Missing edited file text.", 400)
    doc, validation = validation_from_text(text, name)
    allow_invalid = bool(body.get("allow_invalid"))
    if not validation["ok"] and not allow_invalid:
        raise ApiError("Validation failed; fix the errors before saving.", 422, {"validation": validation})
    force = bool(body.get("force"))
    base = body.get("base_modified_time")
    if not force:
        if not isinstance(base, str) or not base:
            raise ApiError("base_modified_time is required (load the file again, or explicitly force).", 400)
        if meta_before.get("modifiedTime") != base:
            raise ApiError(
                "This file was changed on Google Drive since you loaded it (another device may have synced).",
                409,
                {
                    "conflict": True,
                    "validation": validation,
                    "remote_modified_time": meta_before.get("modifiedTime"),
                    "remote_size": meta_before.get("size"),
                },
            )
    current = get_file_content(fid)
    # Re-check after downloading the backup candidate, in case a device wrote meanwhile.
    meta_now = meta_before if force else get_file_meta(fid)
    if not force and meta_now.get("modifiedTime") != base:
        raise ApiError(
            "This file was changed on Google Drive since you loaded it (another device may have synced).",
            409,
            {
                "conflict": True,
                "validation": validation,
                "remote_modified_time": meta_now.get("modifiedTime"),
                "remote_size": meta_now.get("size"),
            },
        )
    backup = make_backup(name, current, "before-save")
    patch_file_content(fid, text.encode("utf-8"))
    try:
        meta_after = get_file_meta(fid)
    except ApiError:
        meta_after = dict(meta_before)
        meta_after["modifiedTime"] = None
        meta_after["size"] = None
    return {
        "ok": True,
        "meta": meta_after,
        "validation": validation,
        "backup": backup,
        "message": "Saved to Google Drive (backup kept locally).",
    }


def delete_file(fid: str) -> dict:
    meta = get_file_meta(fid)
    name = meta.get("name") or ""
    if not SYNC_FILE_RE.match(name):
        raise ApiError("Only mothtune-<device-id>.json sync files can be deleted by this tool.", 400)
    raw = get_file_content(fid)
    backup = make_backup(name, raw, "before-delete")
    delete_remote_file(fid)
    return {"ok": True, "deleted": name, "backup": backup, "message": f"Deleted {name} from Google Drive (backup kept locally)."}


def create_file(body: dict) -> dict:
    """Create a new mothtune-<device-id>.json in appDataFolder (e.g. to restore a deleted file)."""
    name = body.get("name")
    if not isinstance(name, str) or not SYNC_FILE_RE.match(name.strip()):
        raise ApiError("File name must look like mothtune-<device-id>.json (UUID in 8-4-4-4-12 hex characters).", 400)
    name = name.strip()
    text = body.get("text")
    if not isinstance(text, str):
        raise ApiError("Missing file text.", 400)
    doc, validation = validation_from_text(text, name)
    allow_invalid = bool(body.get("allow_invalid"))
    if not validation["ok"] and not allow_invalid:
        raise ApiError("Validation failed; fix the errors before uploading.", 422, {"validation": validation})
    existing = next((f for f in list_remote_files() if str(f.get("name") or "").lower() == name.lower()), None)
    if existing:
        raise ApiError(
            f"A sync file named {name} already exists in Google Drive (id {existing.get('id')}). "
            "Open it from the list and edit it there, or delete it first.",
            409,
            {"existing_id": existing.get("id"), "validation": validation},
        )
    boundary = "mothtune-" + secrets.token_hex(12)
    meta = {"name": name, "parents": ["appDataFolder"], "mimeType": "application/json"}
    content = text.encode("utf-8")
    payload = (
        f"--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n".encode("ascii")
        + json.dumps(meta).encode("utf-8")
        + f"\r\n--{boundary}\r\nContent-Type: application/json\r\n\r\n".encode("ascii")
        + content
        + f"\r\n--{boundary}--\r\n".encode("ascii")
    )
    created = drive_call(
        "POST",
        f"{UPLOAD_API}/files?uploadType=multipart&fields=id,name,size,createdTime,modifiedTime,mimeType",
        data=payload,
        content_type=f"multipart/related; boundary={boundary}",
    )
    if not isinstance(created, dict) or not created.get("id"):
        raise ApiError("Google Drive did not return the new file's id.", 502)
    backup = make_backup(name, content, "uploaded")
    return {
        "ok": True,
        "meta": created,
        "validation": validation,
        "backup": backup,
        "message": f"Created {name} in Google Drive.",
    }


def get_revision_detail(fid: str, rid: str, filename: str) -> dict:
    raw = get_revision_content(fid, rid)
    raw_text = raw.decode("utf-8", "replace")
    try:
        doc = _strict_json_loads(raw_text)
        text = json.dumps(doc, ensure_ascii=False, indent=2)
        validation = validate_doc(doc, filename)
    except Exception as exc:
        text = raw_text
        validation = {"ok": False, "errors": [f"Not valid JSON: {exc}"], "warnings": [], "summary": {}}
    return {"text": text, "validation": validation}


# ------------------------------------------------------------------ HTTP server

class Handler(BaseHTTPRequestHandler):
    server_version = "MothtuneCloudSaveManager/1.0"

    def log_message(self, fmt, *args):
        if VERBOSE:
            super().log_message(fmt, *args)

    # -- helpers
    def send_bytes(self, data: bytes, content_type: str, status: int = 200, extra: dict | None = None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        if content_type.startswith("text/html"):
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; "
                "connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            )
        if extra:
            for key, value in extra.items():
                self.send_header(key, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def send_json(self, data, status: int = 200):
        self.send_bytes(json.dumps(data, ensure_ascii=False).encode("utf-8"), "application/json; charset=utf-8", status)

    def send_error_json(self, exc: ApiError):
        payload = {"error": exc.message}
        payload.update(exc.payload)
        self.send_json(payload, exc.status)

    def redirect(self, location: str, status: int = 302):
        self.send_response(status)
        self.send_header("Location", location)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def read_json_body(self) -> dict:
        try:
            length = int(self.headers.get("Content-Length") or "0")
        except ValueError:
            raise ApiError("Invalid Content-Length.", 400)
        if length > MAX_BODY:
            raise ApiError("Request body is too large.", 413)
        raw = self.rfile.read(length) if length > 0 else b""
        if not raw:
            return {}
        try:
            value = json.loads(raw.decode("utf-8"))
        except Exception:
            raise ApiError("Request body must be valid JSON.", 400)
        if not isinstance(value, dict):
            raise ApiError("Request body must be a JSON object.", 400)
        return value

    def run_safely(self, fn):
        try:
            fn()
        except ApiError as exc:
            self.send_error_json(exc)
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as exc:
            traceback.print_exc()
            try:
                self.send_error_json(ApiError(f"Unexpected server error: {exc}", 500))
            except Exception:
                pass

    # -- routing
    def host_allowed(self) -> bool:
        host = (self.headers.get("Host") or "").strip().lower()
        port = int(self.server.server_address[1])
        return host in (f"127.0.0.1:{port}", f"localhost:{port}")

    def token_allowed(self) -> bool:
        return secrets.compare_digest(self.headers.get("X-Cloud-Manager-Token") or "", SESSION_TOKEN)

    def begin(self, api: bool = False) -> bool:
        if not self.host_allowed():
            self.send_error_json(ApiError("Forbidden: unexpected Host header.", 403))
            return False
        if api and not self.token_allowed():
            self.send_error_json(ApiError("Forbidden: missing or wrong X-Cloud-Manager-Token. Reload the page from the printed URL.", 403))
            return False
        return True

    def do_GET(self):
        if not self.begin(api=urllib.parse.urlparse(self.path).path.startswith("/api/")):
            return
        self.run_safely(self.route_get)

    def do_POST(self):
        if not self.begin(api=True):
            return
        self.run_safely(self.route_post)

    def do_PUT(self):
        if not self.begin(api=True):
            return
        self.run_safely(self.route_put)

    def do_DELETE(self):
        if not self.begin(api=True):
            return
        self.run_safely(self.route_delete)

    def current_port(self) -> int:
        return int(self.server.server_address[1])

    def route_get(self):
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        query = {k: v[-1] for k, v in urllib.parse.parse_qs(parsed.query, keep_blank_values=True).items()}
        if path in ("/", "/index.html"):
            if not UI_PATH.is_file():
                raise ApiError("ui.html is missing next to cloud_manager.py", 500)
            text = UI_PATH.read_text(encoding="utf-8")
            if "__MANAGER_TOKEN__" not in text:
                raise ApiError("ui.html is missing the __MANAGER_TOKEN__ placeholder", 500)
            self.send_bytes(text.replace("__MANAGER_TOKEN__", SESSION_TOKEN).encode("utf-8"), "text/html; charset=utf-8")
            return
        if path == "/favicon.ico":
            self.send_bytes(b"", "image/x-icon", 204)
            return
        if path == "/oauth/callback":
            status, result = oauth_callback(query)
            if status == 302:
                self.redirect(result)
            else:
                self.send_bytes(result.encode("utf-8"), "text/html; charset=utf-8", status)
            return
        if path == "/api/status":
            self.send_json(get_status())
            return
        if path == "/api/files":
            self.send_json(list_files_summary())
            return
        if path == "/api/backups":
            self.send_json({"backups": list_backups(), "dir": str(BACKUP_DIR)})
            return
        if path == "/api/history":
            self.send_json(list_histories())
            return
        if path in ("/api/history/pending", "/api/migrations/pending"):
            self.send_json(list_pending())
            return

        parts = [urllib.parse.unquote(p) for p in path.strip("/").split("/")]
        # /api/files/<id>
        if len(parts) == 3 and parts[0] == "api" and parts[1] == "files":
            self.send_json(get_file_detail(parts[2]))
            return
        # /api/files/<id>/revisions
        if len(parts) == 4 and parts[0] == "api" and parts[1] == "files" and parts[3] == "revisions":
            fid = parts[2]
            meta = get_file_meta(fid)
            revs = list_revisions(fid)
            self.send_json({"file": {"id": fid, "name": meta.get("name")}, "revisions": revs})
            return
        # /api/files/<id>/revisions/<rev>
        if len(parts) == 5 and parts[0] == "api" and parts[1] == "files" and parts[3] == "revisions":
            fid, rid = parts[2], parts[4]
            meta = get_file_meta(fid)
            self.send_json(get_revision_detail(fid, rid, meta.get("name") or ""))
            return
        # /api/backups/<name>
        if len(parts) == 3 and parts[0] == "api" and parts[1] == "backups":
            name = parts[2]
            if not SAFE_BACKUP_NAME_RE.match(name) or name in (".", ".."):
                raise ApiError("Invalid backup name.", 400)
            target = BACKUP_DIR / name
            if not target.is_file():
                raise ApiError("Backup not found.", 404)
            data = target.read_bytes()
            self.send_bytes(
                data,
                "application/json; charset=utf-8",
                200,
                {"Content-Disposition": f'attachment; filename="{name}"'},
            )
            return
        raise ApiError("Not found.", 404)

    def route_post(self):
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        if path == "/api/files":
            body = self.read_json_body()
            self.send_json(create_file(body))
            return
        if path == "/api/validate":
            body = self.read_json_body()
            text = body.get("text")
            if not isinstance(text, str):
                raise ApiError("Missing 'text'.", 400)
            filename = body.get("filename") if isinstance(body.get("filename"), str) else None
            _, validation = validation_from_text(text, filename)
            self.send_json(validation)
            return
        if path == "/api/settings":
            body = self.read_json_body()
            self.send_json(save_settings(body))
            return
        if path == "/api/oauth/start":
            self.send_json(oauth_start())
            return
        if path == "/api/history":
            body = self.read_json_body()
            self.send_json(create_history(body))
            return
        if path == "/api/history/add-plays/preview":
            body = self.read_json_body()
            self.send_json(preview_history_add(body))
            return
        if path == "/api/history/add-plays":
            body = self.read_json_body()
            self.send_json(apply_history_add(body))
            return
        if path == "/api/history/import/preview":
            body = self.read_json_body()
            self.send_json(preview_history_import(body))
            return
        if path == "/api/history/import":
            body = self.read_json_body()
            self.send_json(apply_history_import(body))
            return
        if path == "/api/migrate/preview":
            body = self.read_json_body()
            self.send_json(preview_migration(body))
            return
        if path == "/api/migrate":
            body = self.read_json_body()
            self.send_json(apply_migration(body))
            return
        if path in ("/api/history/pending/retry", "/api/migrations/pending/retry"):
            body = self.read_json_body()
            self.send_json(retry_pending_migration(body))
            return
        raise ApiError("Not found.", 404)

    def route_put(self):
        parts = [urllib.parse.unquote(p) for p in urllib.parse.urlparse(self.path).path.strip("/").split("/")]
        if len(parts) == 3 and parts[0] == "api" and parts[1] == "files":
            body = self.read_json_body()
            self.send_json(save_file(parts[2], body))
            return
        raise ApiError("Not found.", 404)

    def route_delete(self):
        parts = [urllib.parse.unquote(p) for p in urllib.parse.urlparse(self.path).path.strip("/").split("/")]
        if len(parts) == 3 and parts[0] == "api" and parts[1] == "files":
            self.send_json(delete_file(parts[2]))
            return
        raise ApiError("Not found.", 404)


class ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def bind_server(preferred_port: int) -> ReusableThreadingHTTPServer:
    last_error = None
    for port in range(preferred_port, preferred_port + 20):
        try:
            return ReusableThreadingHTTPServer(("127.0.0.1", port), Handler)
        except OSError as exc:
            last_error = exc
    raise SystemExit(f"Could not bind a local port starting at {preferred_port}: {last_error}")


def main(argv=None) -> int:
    global PORT, VERBOSE
    parser = argparse.ArgumentParser(description="Local manager for Mothtune cloud sync files")
    parser.add_argument("--port", type=int, default=8765, help="preferred local port (default 8765; tries next ports if busy)")
    parser.add_argument("--no-browser", action="store_true", help="do not open the browser automatically")
    parser.add_argument("--verbose", action="store_true", help="log HTTP requests")
    args = parser.parse_args(argv)
    VERBOSE = args.verbose
    ensure_dirs()
    server = bind_server(args.port)
    PORT = int(server.server_address[1])
    url = f"http://127.0.0.1:{PORT}/"
    print("Mothtune Cloud Save Manager")
    print(f"Open: {url}")
    print(f"Config/backups: {DATA_DIR}")
    print("Press Ctrl+C to stop.")
    if not args.no_browser:
        try:
            webbrowser.open(url)
        except Exception:
            pass
    try:
        server.serve_forever(poll_interval=0.3)
    except KeyboardInterrupt:
        print("\nStopped.")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
