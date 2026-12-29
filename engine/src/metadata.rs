//! Safe metadata writing.
//!
//! For each file: copy it to a temporary file in the same folder, write the
//! tags there, verify (audio payload hash unchanged, tags read back), flush to
//! disk and atomically rename over the original. If anything fails the
//! original is untouched and the temporary file is removed. No backups or
//! duplicate files are left behind. Only fields the user changed are written.
use crate::ffi::{self, NewPicture};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PicOp {
    /// Remove every picture.
    RemoveAll,
    /// Remove pictures of one type (e.g. "Front Cover").
    RemoveType { kind: String },
    /// Remove the picture at an index (individual editing).
    RemoveIndex { index: usize },
    /// Add a picture; with `replace` other pictures of the same type are removed.
    Add {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        data_b64: Option<String>,
        kind: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        replace: bool,
        /// Resize so the longest side is at most this many pixels.
        #[serde(default)]
        max_size: Option<u32>,
        /// "jpeg" | "png" | "webp" | "keep"
        #[serde(default)]
        format: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WriteRequest {
    pub file_ids: Vec<i64>,
    /// key -> values; an empty list (or null) removes the field.
    #[serde(default)]
    pub set: BTreeMap<String, Option<Vec<String>>>,
    #[serde(default)]
    pub pictures: Vec<PicOp>,
}

pub const PICTURE_TYPES: &[&str] = &[
    "Front Cover", "Back Cover", "Media", "Leaflet Page", "Artist", "Lead Artist", "Band", "Conductor", "Composer", "Lyricist",
    "Recording Location", "During Recording", "During Performance", "Movie Screen Capture", "Illustration", "Band Logo",
    "Publisher Logo", "File Icon", "Other File Icon", "Coloured Fish", "Other",
];

/// Loads and optionally converts / resizes an image.
pub fn prepare_image(data: Vec<u8>, max_size: Option<u32>, format: Option<&str>) -> anyhow::Result<(Vec<u8>, String)> {
    let guessed = image::guess_format(&data).ok();
    let mime_of = |f: Option<image::ImageFormat>| match f {
        Some(image::ImageFormat::Png) => "image/png",
        Some(image::ImageFormat::WebP) => "image/webp",
        Some(image::ImageFormat::Gif) => "image/gif",
        Some(image::ImageFormat::Bmp) => "image/bmp",
        _ => "image/jpeg",
    };
    let fmt = format.unwrap_or("keep");
    let needs_resize = max_size.is_some();
    if fmt == "keep" && !needs_resize {
        return Ok((data, mime_of(guessed).to_string()));
    }
    let mut img = image::load_from_memory(&data)?;
    if let Some(m) = max_size {
        if img.width() > m || img.height() > m {
            img = img.resize(m, m, image::imageops::FilterType::Lanczos3);
        }
    }
    let target = match fmt {
        "png" => image::ImageFormat::Png,
        "webp" => image::ImageFormat::WebP,
        "jpeg" | "jpg" => image::ImageFormat::Jpeg,
        _ => guessed.unwrap_or(image::ImageFormat::Jpeg),
    };
    let mut out = std::io::Cursor::new(Vec::new());
    if target == image::ImageFormat::Jpeg {
        let rgb = img.to_rgb8();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
        enc.encode_image(&rgb)?;
    } else {
        img.write_to(&mut out, target)?;
    }
    Ok((out.into_inner(), mime_of(Some(target)).to_string()))
}

fn load_existing_pictures(path: &Path, metas: &[ffi::PictureMeta]) -> Vec<NewPicture> {
    metas
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            ffi::read_picture(path, i).map(|(data, mime)| NewPicture {
                data,
                mime: if mime.is_empty() { m.mime.clone() } else { mime },
                kind: m.kind.clone(),
                description: m.description.clone(),
            })
        })
        .collect()
}

fn apply_pic_ops(existing: Vec<NewPicture>, ops: &[PicOp], loaded: &mut BTreeMap<usize, (Vec<u8>, String)>) -> anyhow::Result<Vec<NewPicture>> {
    let mut pics: Vec<Option<NewPicture>> = existing.into_iter().map(Some).collect();
    for (oi, op) in ops.iter().enumerate() {
        match op {
            PicOp::RemoveAll => pics.iter_mut().for_each(|p| *p = None),
            PicOp::RemoveType { kind } => pics.iter_mut().for_each(|p| {
                if p.as_ref().map(|x| &x.kind == kind).unwrap_or(false) {
                    *p = None
                }
            }),
            PicOp::RemoveIndex { index } => {
                if let Some(p) = pics.get_mut(*index) {
                    *p = None;
                }
            }
            PicOp::Add { path, data_b64, kind, description, replace, max_size, format } => {
                if !loaded.contains_key(&oi) {
                    let raw = match (path, data_b64) {
                        (Some(p), _) => std::fs::read(p)?,
                        (None, Some(b)) => base64::engine::general_purpose::STANDARD.decode(b.trim())?,
                        _ => anyhow::bail!("picture has no data"),
                    };
                    loaded.insert(oi, prepare_image(raw, *max_size, format.as_deref())?);
                }
                let (data, mime) = loaded[&oi].clone();
                if *replace {
                    pics.iter_mut().for_each(|p| {
                        if p.as_ref().map(|x| &x.kind == kind).unwrap_or(false) {
                            *p = None
                        }
                    });
                }
                let pic = Some(NewPicture { data, mime, kind: kind.clone(), description: description.clone() });
                // a new front cover goes first: players that ignore picture types
                // (and MP4/M4A, which cannot store them) show the first picture
                if kind == "Front Cover" {
                    pics.insert(0, pic);
                } else {
                    pics.push(pic);
                }
            }
        }
    }
    Ok(pics.into_iter().flatten().collect())
}

fn temp_path(orig: &Path) -> PathBuf {
    let ext = orig.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let n: u32 = rand::random();
    orig.with_file_name(format!(".mothtune-tmp-{n:08x}.{ext}"))
}

/// Replaces `dst` with `src` atomically where the platform allows it. Windows
/// refuses the rename while another process (antivirus scanner, search indexer,
/// another player) still has the original open, so retry briefly before
/// reporting failure; the temporary file is then removed by the caller.
fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut last = None;
        for attempt in 0..20 {
            match std::fs::rename(src, dst) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    if attempt < 19 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("could not replace the original")))
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(src, dst)
    }
}

/// Removes a temporary file unless it was moved into place.
struct TempGuard(PathBuf);
impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Temporarily allows creating files in `dir` when only the directory's mode
/// blocks it (for example Windows folders exposed as read-only by ntfs3, or a
/// read-only library folder containing a writable file). The original mode is
/// restored when the guard is dropped, including on errors.
struct DirWriteGuard {
    dir: PathBuf,
    original: std::fs::Permissions,
}
impl DirWriteGuard {
    fn enable(dir: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(dir).ok()?;
            if !meta.is_dir() {
                return None;
            }
            let original = meta.permissions();
            let mode = original.mode();
            if mode & 0o300 == 0o300 {
                return None;
            }
            if std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o300)).is_err() {
                return None;
            }
            return Some(DirWriteGuard { dir: dir.to_path_buf(), original });
        }
        #[cfg(not(unix))]
        {
            let _ = dir;
            None
        }
    }
}
impl Drop for DirWriteGuard {
    fn drop(&mut self) {
        if let Err(e) = std::fs::set_permissions(&self.dir, self.original.clone()) {
            eprintln!("mothtune: could not restore permissions of {}: {e}", self.dir.display());
        }
    }
}

enum SiblingError {
    /// The folder refused a new file (permission denied); an atomic swap may
    /// still be possible after adjusting the folder mode.
    TempDenied,
    Other(anyhow::Error),
}

/// Writes and verifies tags on a temporary copy (already made from the
/// original), then flushes it to disk. Does not replace the original.
fn write_and_verify(
    tmp: &Path,
    set: &[(String, Vec<String>)],
    pictures: Option<&[NewPicture]>,
    before: &ffi::TagData,
    hash_before: (u64, i64),
) -> anyhow::Result<Vec<String>> {
    let mut warnings = vec![];
    let res = ffi::write_tags(tmp, set, pictures)?;
    if !res.ok {
        anyhow::bail!("the tag library could not save this file");
    }
    if !res.pictures_ok {
        warnings.push("this format does not support the requested artwork changes".to_string());
    }
    for k in &res.rejected {
        warnings.push(format!("field {k} is not supported by this format"));
    }
    // verify
    let hash_after = ffi::audio_payload_hash(tmp);
    if hash_after != Some(hash_before) {
        anyhow::bail!("verification failed: audio data would change; original left untouched");
    }
    let after = ffi::read_tags(tmp);
    if !after.ok {
        anyhow::bail!("verification failed: written tags unreadable; original left untouched");
    }
    for (k, vals) in set {
        if res.rejected.contains(k) {
            continue;
        }
        let got = after.props.get(k).cloned().unwrap_or_default();
        if !vals.is_empty() && got.is_empty() {
            warnings.push(format!("field {k} was not stored by this format"));
        }
    }
    // untouched fields must be unchanged
    for (k, v) in &before.props {
        if set.iter().any(|(sk, _)| sk == k) {
            continue;
        }
        if after.props.get(k) != Some(v) {
            anyhow::bail!("verification failed: field {k} would change unexpectedly; original left untouched");
        }
    }
    let f = std::fs::OpenOptions::new().write(true).open(tmp)?;
    f.sync_all()?;
    drop(f);
    Ok(warnings)
}

/// Normal safe write: temp file next to the original, verify, atomic rename.
fn write_via_sibling(
    path: &Path,
    set: &[(String, Vec<String>)],
    pictures: Option<&[NewPicture]>,
    before: &ffi::TagData,
    hash_before: (u64, i64),
) -> Result<Vec<String>, SiblingError> {
    let tmp = temp_path(path);
    let _guard = TempGuard(tmp.clone());
    std::fs::copy(path, &tmp).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            SiblingError::TempDenied
        } else {
            SiblingError::Other(anyhow::anyhow!("cannot create temporary file: {e}"))
        }
    })?;
    let warnings = write_and_verify(&tmp, set, pictures, before, hash_before).map_err(SiblingError::Other)?;
    replace_file(&tmp, path).map_err(|e| SiblingError::Other(anyhow::anyhow!("could not replace the original: {e}")))?;
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(warnings)
}

fn private_temp_name(ext: &str) -> PathBuf {
    let n: u32 = rand::random();
    let ext = ext.trim_start_matches('.');
    if ext.is_empty() {
        std::env::temp_dir().join(format!("mothtune-tmp-{n:08x}"))
    } else {
        std::env::temp_dir().join(format!("mothtune-tmp-{n:08x}.{ext}"))
    }
}

/// Copies `src` to a new private file in the system temp folder (never
/// overwriting an existing path, mode 0600 on Unix).
fn copy_to_private_temp(src: &Path, ext: &str) -> std::io::Result<PathBuf> {
    for _ in 0..16 {
        let dst = private_temp_name(ext);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut out = match opts.open(&dst) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let r = (|| -> std::io::Result<()> {
            let mut input = std::fs::File::open(src)?;
            std::io::copy(&mut input, &mut out)?;
            out.sync_all()?;
            Ok(())
        })();
        drop(out);
        if let Err(e) = r {
            let _ = std::fs::remove_file(&dst);
            return Err(e);
        }
        return Ok(dst);
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not create a temporary file"))
}

/// Last-resort write when the folder cannot be made writable (e.g. read-only
/// directory on a filesystem that does not allow chmod): build and verify the
/// new file in the system temp folder, keep a backup of the original, then
/// overwrite the original in place and restore the backup on failure.
fn write_in_place(
    path: &Path,
    set: &[(String, Vec<String>)],
    pictures: Option<&[NewPicture]>,
    before: &ffi::TagData,
    hash_before: (u64, i64),
) -> anyhow::Result<Vec<String>> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = copy_to_private_temp(path, &ext).map_err(|e| anyhow::anyhow!("cannot create temporary file: {e}"))?;
    let _tmp_guard = TempGuard(tmp.clone());
    let warnings = write_and_verify(&tmp, set, pictures, before, hash_before)?;
    let backup = copy_to_private_temp(path, "orig").map_err(|e| anyhow::anyhow!("cannot back up the original: {e}"))?;
    let _backup_guard = TempGuard(backup.clone());
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| anyhow::anyhow!("cannot write the file: {e}"))?;
    let res = (|| -> std::io::Result<()> {
        dst.set_len(0)?;
        dst.seek(SeekFrom::Start(0))?;
        let mut src = std::fs::File::open(&tmp)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.flush()?;
        dst.sync_all()?;
        Ok(())
    })();
    if let Err(e) = res {
        drop(dst);
        let restored = (|| -> std::io::Result<()> {
            let mut dst = std::fs::OpenOptions::new().write(true).open(path)?;
            dst.set_len(0)?;
            dst.seek(SeekFrom::Start(0))?;
            let mut src = std::fs::File::open(&backup)?;
            std::io::copy(&mut src, &mut dst)?;
            dst.flush()?;
            dst.sync_all()?;
            Ok(())
        })();
        if restored.is_ok() {
            anyhow::bail!("could not write the file in place: {e}; the original was restored");
        }
        anyhow::bail!("could not write the file in place: {e}; restoring the original also failed");
    }
    Ok(warnings)
}

/// Writes one file safely. Returns warnings (e.g. fields the format can't store).
pub fn write_file(path: &Path, set: &[(String, Vec<String>)], pic_ops: &[PicOp], loaded: &mut BTreeMap<usize, (Vec<u8>, String)>) -> anyhow::Result<Vec<String>> {
    let before = ffi::read_tags(path);
    if !before.ok {
        anyhow::bail!("tags cannot be read from this file");
    }
    let hash_before = ffi::audio_payload_hash(path).ok_or_else(|| anyhow::anyhow!("cannot read audio data"))?;
    let pictures = if pic_ops.is_empty() {
        None
    } else {
        let existing = load_existing_pictures(path, &before.pictures);
        if existing.len() != before.pictures.len() {
            anyhow::bail!("existing artwork could not be read completely; refusing to rewrite pictures");
        }
        Some(apply_pic_ops(existing, pic_ops, loaded)?)
    };
    let pics = pictures.as_deref();
    match write_via_sibling(path, set, pics, &before, hash_before) {
        Ok(w) => return Ok(w),
        Err(SiblingError::Other(e)) => return Err(e),
        Err(SiblingError::TempDenied) => {}
    }
    // Folders exposed as read-only by the OS (common on Windows filesystems
    // mounted on Linux) still often contain writable files. Make the folder
    // writable just for the atomic swap, then restore its mode.
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    if let Some(guard) = DirWriteGuard::enable(parent) {
        let retry = write_via_sibling(path, set, pics, &before, hash_before);
        drop(guard);
        match retry {
            Ok(w) => return Ok(w),
            Err(SiblingError::Other(e)) => return Err(e),
            Err(SiblingError::TempDenied) => {}
        }
    }
    // If the folder itself cannot be changed, fall back to an in-place overwrite.
    write_in_place(path, set, pics, &before, hash_before)
}

/// Bulk edit summary for the editor: per field, the common value or "mixed".
pub fn summarize(c: &rusqlite::Connection, file_ids: &[i64]) -> anyhow::Result<Value> {
    let mut fields: BTreeMap<String, Vec<Option<Vec<String>>>> = BTreeMap::new();
    let mut files = vec![];
    for (i, id) in file_ids.iter().enumerate() {
        let path: String = c.query_row("SELECT path FROM files WHERE id=?1", [id], |r| r.get(0))?;
        let td = ffi::read_tags(Path::new(&path));
        for k in td.props.keys() {
            fields.entry(k.clone()).or_insert_with(|| vec![None; i]);
        }
        for (k, v) in fields.iter_mut() {
            v.push(td.props.get(k).cloned());
        }
        files.push(json!({
            "id": id, "path": path, "ok": td.ok, "unsupported": td.unsupported,
            "pictures": td.pictures, "audio": td.audio,
        }));
    }
    let mut out = serde_json::Map::new();
    for (k, vals) in fields {
        let first = &vals[0];
        let same = vals.iter().all(|v| v == first);
        out.insert(
            k,
            if same {
                json!({"mixed": false, "values": first.clone().unwrap_or_default()})
            } else {
                json!({"mixed": true, "values": []})
            },
        );
    }
    Ok(json!({"fields": out, "files": files, "picture_types": PICTURE_TYPES}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/t.flac")
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let n: u32 = rand::random();
        let dir = std::env::temp_dir().join(format!("mothtune-meta-{tag}-{n:08x}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Editing a file whose folder only has read/execute mode (e.g. a Windows
    /// folder exposed as 0555 by ntfs3 on Linux) must keep working, even while
    /// the file is open in the decoder, and the folder mode must be restored.
    #[cfg(unix)]
    #[test]
    fn writes_in_read_only_folder_while_file_is_open() {
        let dir = temp_dir("rodir");
        let path = dir.join("track.flac");
        std::fs::copy(fixture(), &path).unwrap();
        let before_hash = ffi::audio_payload_hash(&path).unwrap();
        let _dec = ffi::Decoder::open(&path, 0).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = write_file(&path, &[("TITLE".into(), vec!["Edited".into()])], &[], &mut BTreeMap::new());
        let mode_after = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        let tags = ffi::read_tags(&path);
        let hash_after = ffi::audio_payload_hash(&path);
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        drop(_dec);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(res.is_ok(), "write failed: {:?}", res.err());
        assert_eq!(mode_after, 0o555, "folder mode must be restored");
        assert_eq!(entries, vec![std::ffi::OsString::from("track.flac")], "no temporary files may be left");
        assert_eq!(tags.first("TITLE"), Some("Edited"));
        assert_eq!(hash_after, Some(before_hash), "audio payload must stay unchanged");
    }

    #[test]
    fn in_place_fallback_updates_tags_and_preserves_audio() {
        let dir = temp_dir("inplace");
        let path = dir.join("track.flac");
        std::fs::copy(fixture(), &path).unwrap();
        let before = ffi::read_tags(&path);
        let before_hash = ffi::audio_payload_hash(&path).unwrap();
        let res = write_in_place(&path, &[("TITLE".into(), vec!["In place".into()])], None, &before, before_hash);
        let tags = ffi::read_tags(&path);
        let hash_after = ffi::audio_payload_hash(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(res.is_ok(), "in-place write failed: {:?}", res.err());
        assert_eq!(tags.first("TITLE"), Some("In place"));
        assert_eq!(hash_after, Some(before_hash));
    }
}
