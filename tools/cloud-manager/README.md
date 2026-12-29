# Mothtune Cloud Save Manager

A small local web app for looking after the sync files Mothtune keeps in your own Google Drive. It lets you inspect, validate, edit, repair, restore and back up the `mothtune-<device-id>.json` files in the Drive hidden `appDataFolder` by hand. It also includes **History archive** tools for archiving plays from retired installations, adding plays by hand, and importing play counts from CSV or JSON.

It is a single Python file (`cloud_manager.py`, standard library only) plus one web page (`ui.html`). Nothing is installed, and no data goes anywhere except the Google Drive account you sign in with.

## Start it

Double-click **`start-cloud-manager.cmd`**, or from a terminal in this folder:

```bat
python cloud_manager.py
```

The window prints `Open: http://127.0.0.1:8765/` and opens your default browser. Keep the console window open while you use the app; press `Ctrl+C` or close it to stop. If port 8765 is busy, the next free port up to 8784 is used (the printed URL is always the right one).

Options:

```bat
python cloud_manager.py --port 9000        preferred port
python cloud_manager.py --no-browser      do not open a browser automatically
python cloud_manager.py --verbose         log each HTTP request (paths only, never tokens)
```

Requires Python 3.9 or newer (developed and tested on Python 3.14, Windows).

## Where the Google credentials come from

By default the manager reuses Mothtune's own sign-in on this PC:

- Client secrets: `%APPDATA%\Mothtune\google-client.json` (a Google OAuth **Desktop app** client)
- Token: `%APPDATA%\Mothtune\google-token.json` (contains a `refresh_token`)

If `MOTHTUNE_DATA_DIR` is set, that folder is used instead of `%APPDATA%\Mothtune`.

Open **Credentials** in the app to see the paths and connection status. You can point it at other files, or use **Sign in with Google** to create a separate token for this manager. The sign-in uses the OAuth loopback flow with PKCE and asks only for `drive.appdata` (the app's own hidden Drive folder). A new sign-in token is written to:

```
%APPDATA%\MothtuneCloudManager\token.json
```

and the chosen paths are saved in `%APPDATA%\MothtuneCloudManager\config.json`. Set `MOTHTUNE_CLOUD_MANAGER_DIR` to move that whole folder (config, token, backups).

Sign-in notes: the Google Cloud project behind the client must have the **Google Drive API** enabled, and if the OAuth consent screen is in testing mode your Google account must be added as a test user. Google only returns a refresh token when it asks for consent, so if sign-in says no refresh token was returned, remove the app's access at <https://myaccount.google.com/permissions> and try again (or keep using Mothtune's existing token file).

## What you can do

- **File list** – every `mothtune-<device-id>.json` in this account's Drive `appDataFolder`, newest first, with device name, valid/invalid badge and a quick summary (tracks, plays, ratings, playlists).
- **Editor** – the file shown pretty-printed. Edit it by hand, then:
  - **Validate** checks it the way Mothtune's engine will read it (see *Validation* below).
  - **Format / Minify** pretty-print or compact the JSON.
  - **Save to Drive** sends it back to Drive. `Ctrl+S` does the same.
  - **Download** saves the editor content as a local JSON file.
  - **Reload from Drive** discards local edits and fetches the current Drive version.
- **Conflict protection** – every save sends the Drive `modifiedTime` the page loaded. If another device changed the file in the meantime, nothing is written; the app asks whether to **Overwrite Drive with mine** (after asking again), **Reload Drive version**, or **Keep editing**. Overwriting takes a backup first.
- **Revisions** – lists the file's Google Drive revision history. **View** shows an older revision with its validation result and lets you download it; **Load in editor** puts it into the editor. Saving then replaces the Drive content with that older version (a backup of what was on Drive is kept first). The page warns you while an older revision is loaded.
- **Upload / restore file…** – creates a new `mothtune-<device-id>.json` in the Drive app folder from a local file or pasted JSON. The name must match the document's `device.id`. Existing names are never overwritten (you are offered to open the existing file instead). A copy of the uploaded content is kept in local backups.
- **Delete file…** – deletes the selected sync file from Drive after confirmation, keeping a local backup of its content first.
- **Backups** – every save, force-overwrite, upload and delete stores a copy of the Drive content in `%APPDATA%\MothtuneCloudManager\backups\`. The Backups dialog lets you download any of them.
- **History archive…** – creates and edits a synthetic plays-only History file, adds plays by hand, imports CSV/JSON play counts, and migrates plays from a retired device file before deleting it. See *History archive* below.
- **Credentials** – paths, connection test, status lines, and Sign in with Google.

## History archive

History is a synthetic sync file named `mothtune-<fresh-uuid>.json` with `device.name = "History"` that no installation owns. Because players only ever publish their own device file, sync never overwrites History. Its `records` hold play counts only; `resets`, `ratings` and `playlists` are always empty. Updated players import History as a peer on their next sync, so its plays are added to their own totals without copying or touching their local plays, ratings or playlists.

Open **History archive…** in the header (it shows a pending count if a migration needs retrying). Every write to History is previewed first, uses the Drive `modifiedTime` checked during preview, and keeps a local backup first.

- **Add plays** – enter a track `uuid` (or fallback `path`), optional `title`, `month` (`YYYY-MM` or `undated`) and `plays` (a 64-bit integer; negative values are kept as corrections). Counts are summed into the existing History record for the same track + month. Track identity prefers `uuid`, otherwise `path` compared case-insensitively; zero totals are dropped.
- **CSV / JSON import** – paste or pick a local file. CSV accepts `uuid,path,title,month,plays` (or aliases such as `id`, `file`, `period`, `count`) with comma, semicolon or tab separators. JSON may be an array of record objects or `{"records": [...]}`. Each row is validated and previewed; applying merges by track + month (negatives kept, zero totals dropped) and keeps a backup. Format can be auto-detected, CSV or JSON.
- **Migrate device…** – choose a regular device sync file, preview the merge, then confirm. Only its play `records` are migrated; its ratings, resets and playlists are not copied. The manager backs up both files, saves the merged History archive (creating one if needed), and then deletes the source device file from Drive. If deleting the source fails, the History write is rolled back and both backups stay. If the rollback also fails, the migration is kept as **pending** in `%APPDATA%\MothtuneCloudManager\pending_migrations.json`; the page shows a **Retry delete** button and the History button shows the pending count. Retrying finishes by deleting the source; History already holds the merged plays and is not written again.
- **Retired devices** – only migrate an installation that is permanently retired and will never sync or be reinstalled. The old RedmiA5 (`5595d041-5499-4434-bee9-ec8b5c6c657c`) is retired; preview warns about it by name and reminds you it must never sync again. If a retired device starts again and recreates its file, or another old-version device syncs, its plays could be counted twice until updated.
- **Players' absent-file cleanup** – the sync engine in rebuilt players drops locally imported play snapshots that came from a peer sync file which is no longer in a complete, successful Drive listing. If the file returns, its plays are re-imported once; failed listings or present-but-damaged files leave existing snapshots alone. Own local plays, manual imports and adjustments, ratings and playlists are not affected. Older-version players do not do this cleanup, so they can double count migrated plays until they update.

History tools back-end endpoints (all require the session token): `GET/POST /api/history`, `POST /api/history/add-plays/preview`, `POST /api/history/add-plays`, `POST /api/history/import/preview`, `POST /api/history/import`, `POST /api/migrate/preview`, `POST /api/migrate`, `GET /api/history/pending`, and `POST /api/history/pending/retry` (aliases under `/api/migrations/...`).

## Validation

Validation mirrors the parser in Mothtune's Rust engine (`sync.rs`, `playlists.rs`, `stats.rs`), and is deliberately strict and advisory:

- **Errors** (red) are things Mothtune will reject, skip, ignore, or normalize in a way you probably did not intend. Examples: wrong `format`/`version`, missing or wrongly typed top-level arrays, non-string/non-integer JSON types where Rust expects an integer (`plays`, timestamps, playlist counters), `device.id` not matching the `mothtune-<uuid>.json` file name, invalid `month` (must be `YYYY-MM` or `undated`), records/ratings/resets/playlist items without a usable `uuid` or `path`, non-positive timestamps, smart playlists without an object `rule`, duplicate playlist UUIDs, wrong field types that make Mothtune skip a playlist.
- **Warnings** (amber) are tolerated or normalized by Mothtune: zero or negative play counts, repeated track/month records, empty device/playlist names, unknown `kind` or unknown top-level keys, missing/non-positive `updated_at`, leftover `items` on smart playlists or tombstones, ratings outside 0–5 (clamped), suspicious cover base64.

The editor validates as you type (after a short pause). **Save to Drive** refuses documents with errors unless you explicitly confirm "Save anyway?" — the server enforces the same rule (`allow_invalid`). Files that are not `mothtune-<device-id>.json` can be read but not modified, uploaded over, or deleted by this tool.

## Things worth knowing before you change a file

- Mothtune treats each `mothtune-<device-id>.json` as the snapshot published by that installation. On a sync, each device reads the other devices' files and merges them, then republishes **its own** file from its local database. So a manual fix to device A's file is picked up by the other devices on their next sync, but if device A itself syncs before the others, it may overwrite your manual edit with its own state. The conflict check catches the file changing while you are editing, not later syncs.
- Playlist deletions travel as **tombstones** (`"deleted": true`), and Mothtune keeps the newest version of a playlist by `updated_at` across all files. Restoring playlist content by editing one file can be re-deleted by a newer tombstone in another file; you may need to clear the matching tombstones in the other sync files (or remove `updated_at`/tombstones consistently) for a restore to stick. Keep a backup and check the summary after saving.
- Device names are labels only. Two files named `RedmiA5` can exist: a reinstall creates a new device id and a new file while the old one (with its play history) stays in Drive. Deleting the old file removes that device's play snapshot from future merges.
- Play counts are stored per device and per month, with negative values allowed as manual corrections. Ratings and resets are merged by timestamp.
- Google Drive revision history is kept by Google for a limited time; download a revision you want to keep.

## Security and local data

- The server binds to `127.0.0.1` only. Requests must have a loopback `Host` header (`127.0.0.1:<port>` or `localhost:<port>`), and every `/api/*` call must carry a random per-run token that is embedded in the page served from `/`. This stops other websites and DNS-rebinding tricks from driving the local API.
- Responses carry a strict Content-Security-Policy (`default-src 'none'`, inline script/style only, `connect-src 'self'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store`.
- Client secrets and refresh tokens are read from local files and sent only to Google's OAuth token endpoint (the `token_uri` from your client secrets file) — never to this app's server logs or any other host. The page never displays them; it only shows paths and status.
- The manager only uses the `drive.appdata` scope, so it only sees the app's own hidden folder, not the rest of your Google Drive.
- Local state lives in `%APPDATA%\MothtuneCloudManager\` (`config.json`, optional `token.json`, `pending_migrations.json`, `backups\`). Delete that folder to remove the manager's settings, pending-migration records and backup copies; it does not touch Mothtune's own database or settings.

## Backups on disk: naming

Backup files are named `<local time>_<reason>_<drive file name>`:

| Reason | When |
| --- | --- |
| `before-save` | Content on Drive just before a normal save or force-overwrite |
| `uploaded` | Copy of the content just uploaded as a new file |
| `before-delete` | Content on Drive just before a delete |
| `before-history` | Existing History archive just before adding plays or importing into it |
| `before-migrate` | Existing History archive just before a migration merge |
| `before-migrate-source` | Source device file just before a migration deletes it |

Each write checks for an existing backup name and adds `-1`, `-2`, … if needed.

## Files in this folder

| File | Role |
| --- | --- |
| `cloud_manager.py` | Local server, validation, Google OAuth + Drive calls, backup handling |
| `ui.html` | Single-page interface (no external scripts, fonts or styles) |
| `start-cloud-manager.cmd` | Windows launcher (finds `py` or `python`) |
| `README.md` | This file |

## Verification notes

At the time of writing, the backend was exercised against an in-process mock Drive (save, conflict/409, invalid save/422, force overwrite, revisions, backups, delete, create/upload including duplicate names and invalid files, OAuth PKCE callback, token guard and Host guard, History creation/shape guards, Add plays summation/negatives/zero-drop/i64 bounds/stale preview, CSV and JSON imports with validation/merge/backup, migration success, delete-failure rollback for new and existing History, rollback-failure pending persistence + retry, and retired RedmiA5 preview handling), and the full page was driven end-to-end in headless Chromium (Electron): open file, edit/validate/save, conflict + force overwrite, view/load/save a revision, upload + validation errors + cancel, delete, backups, credentials panel, History create + Add plays + CSV import preview/apply + pending migration retry UI + retired RedmiA5 migration, with no console or CSP errors. Against the real Google Drive, only read-only operations were used: status, file listing, file details, revisions and validation; no live sync file, Drive content or Mothtune database was modified by those checks.
