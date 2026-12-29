//! Safe wrappers around the C/C++ shims (FFmpeg decoder, TagLib tags).
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_long, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[repr(C)]
#[derive(Clone, Copy)]
struct NdInfo {
    sample_rate: c_int,
    channels: c_int,
    bits: c_int,
    bitrate: i64,
    duration: f64,
    out_rate: c_int,
    codec: [c_char; 48],
    format: [c_char; 48],
}

extern "C" {
    fn nd_open(path: *const c_char, out_rate: c_int, err: *mut c_char, errlen: c_int) -> *mut c_void;
    fn nd_info_get(h: *mut c_void, out: *mut NdInfo) -> c_int;
    fn nd_read(h: *mut c_void, out: *mut f32, max_frames: c_int) -> c_int;
    fn nd_seek(h: *mut c_void, seconds: f64) -> c_int;
    fn nd_close(h: *mut c_void);
    fn nd_packet_hash(path: *const c_char, out_hash: *mut u64, out_packets: *mut i64) -> c_int;

    fn nt_free(p: *mut c_void);
    fn nt_read(path: *const c_char) -> *mut c_char;
    fn nt_picture(path: *const c_char, index: c_int, data: *mut *mut u8, mime: *mut c_char, mimelen: c_int) -> c_long;
    fn nt_open_write(path: *const c_char) -> *mut c_void;
    fn nt_set(h: *mut c_void, key: *const c_char, values: *const *const c_char, n: c_int);
    fn nt_pictures_begin(h: *mut c_void);
    fn nt_add_picture(h: *mut c_void, data: *const u8, len: c_long, mime: *const c_char, ty: *const c_char, desc: *const c_char);
    fn nt_save(h: *mut c_void) -> *mut c_char;
    fn nt_close_write(h: *mut c_void);
}

impl Default for NdInfo {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

fn cpath(p: &Path) -> CString {
    CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default()
}

fn cstr_field(a: &[c_char]) -> String {
    let bytes: Vec<u8> = a.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct StreamInfo {
    pub sample_rate: u32,
    pub channels: u32,
    pub bits: u32,
    pub bitrate: i64,
    pub duration: f64,
    pub out_rate: u32,
    pub codec: String,
    pub format: String,
}

pub struct Decoder {
    h: *mut c_void,
    pub info: StreamInfo,
}

// The handle is only ever used from one thread at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    /// Opens a file; output is stereo f32 at `out_rate` (0 = native rate).
    pub fn open(path: &Path, out_rate: u32) -> anyhow::Result<Decoder> {
        let p = cpath(path);
        let mut err = [0 as c_char; 256];
        let h = unsafe { nd_open(p.as_ptr(), out_rate as c_int, err.as_mut_ptr(), err.len() as c_int) };
        if h.is_null() {
            anyhow::bail!("cannot decode {}: {}", path.display(), cstr_field(&err));
        }
        let mut ni = NdInfo::default();
        unsafe { nd_info_get(h, &mut ni) };
        Ok(Decoder {
            h,
            info: StreamInfo {
                sample_rate: ni.sample_rate.max(0) as u32,
                channels: ni.channels.max(0) as u32,
                bits: ni.bits.max(0) as u32,
                bitrate: ni.bitrate,
                duration: ni.duration,
                out_rate: ni.out_rate.max(0) as u32,
                codec: cstr_field(&ni.codec),
                format: cstr_field(&ni.format),
            },
        })
    }

    /// Reads up to buf.len()/2 stereo frames. Ok(0) means end of stream.
    pub fn read(&mut self, buf: &mut [f32]) -> anyhow::Result<usize> {
        let n = unsafe { nd_read(self.h, buf.as_mut_ptr(), (buf.len() / 2) as c_int) };
        if n < 0 {
            anyhow::bail!("decode error {n}");
        }
        Ok(n as usize)
    }

    pub fn seek(&mut self, seconds: f64) -> bool {
        unsafe { nd_seek(self.h, seconds) >= 0 }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { nd_close(self.h) }
    }
}

/// Hash of the compressed audio packets (tags excluded).
pub fn audio_payload_hash(path: &Path) -> Option<(u64, i64)> {
    let p = cpath(path);
    let mut h = 0u64;
    let mut n = 0i64;
    let r = unsafe { nd_packet_hash(p.as_ptr(), &mut h, &mut n) };
    (r == 0).then_some((h, n))
}

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct PictureMeta {
    pub mime: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct AudioProps {
    pub length_ms: i64,
    pub bitrate: i64,
    pub sample_rate: i64,
    pub channels: i64,
}

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct TagData {
    pub ok: bool,
    #[serde(default)]
    pub props: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub unsupported: Vec<String>,
    #[serde(default)]
    pub pictures: Vec<PictureMeta>,
    #[serde(default)]
    pub audio: Option<AudioProps>,
}

impl TagData {
    pub fn first(&self, key: &str) -> Option<&str> {
        self.props.get(key).and_then(|v| v.first()).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }
    pub fn joined(&self, key: &str) -> Option<String> {
        self.props.get(key).filter(|v| !v.is_empty()).map(|v| v.join("; ")).filter(|s| !s.is_empty())
    }
}

/// Free-text fields: a ';' inside them is punctuation, not a value separator.
pub fn is_free_text(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k == "TITLE"
        || k.starts_with("LYRICS")
        || k == "UNSYNCEDLYRICS"
        || k.starts_with("COMMENT")
        || k == "DESCRIPTION"
        || k == "COPYRIGHT"
        || k.starts_with("ENCOD")
}

/// Splits one tag value on ';' (the in-tag separator for multiple values).
pub fn split_value(v: &str) -> Vec<String> {
    v.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Treats ';' as an in-tag separator: "A; B" in one field becomes two values,
/// exactly as if the file stored them as separate values. Free-text fields
/// (title, comment, lyrics …) are left alone.
pub fn split_multi_values(props: &mut std::collections::BTreeMap<String, Vec<String>>) {
    for (k, vals) in props.iter_mut() {
        if is_free_text(k) || !vals.iter().any(|v| v.contains(';')) {
            continue;
        }
        let mut out: Vec<String> = Vec::with_capacity(vals.len() + 1);
        for v in vals.iter() {
            for part in split_value(v) {
                if !out.contains(&part) {
                    out.push(part);
                }
            }
        }
        *vals = out;
    }
}

/// Serializes TagLib reads of the same file. On Windows TagLib fails to open a
/// file that another thread is reading at the same moment ("Could not open
/// file"), which happens when a file is scanned while its artwork or tags are
/// being displayed. Different files still load in parallel.
fn read_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = crate::paths::strip_verbatim(path);
    let mut m = LOCKS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 4096 {
        m.retain(|_, v| Arc::strong_count(v) > 1);
    }
    m.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

pub fn read_tags(path: &Path) -> TagData {
    let lock = read_lock(path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let p = cpath(path);
    let mut td: TagData = unsafe {
        let s = nt_read(p.as_ptr());
        if s.is_null() {
            return TagData::default();
        }
        let txt = CStr::from_ptr(s).to_string_lossy().into_owned();
        nt_free(s as *mut c_void);
        serde_json::from_str(&txt).unwrap_or_default()
    };
    split_multi_values(&mut td.props);
    td
}

pub fn read_picture(path: &Path, index: usize) -> Option<(Vec<u8>, String)> {
    let lock = read_lock(path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let p = cpath(path);
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut mime = [0 as c_char; 64];
    let n = unsafe { nt_picture(p.as_ptr(), index as c_int, &mut data, mime.as_mut_ptr(), 64) };
    if n < 0 || data.is_null() {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(data, n as usize).to_vec() };
    unsafe { nt_free(data as *mut c_void) };
    Some((v, cstr_field(&mime)))
}

pub struct NewPicture {
    pub data: Vec<u8>,
    pub mime: String,
    pub kind: String,
    pub description: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct SaveResult {
    pub ok: bool,
    pub pictures_ok: bool,
    pub rejected: Vec<String>,
}

/// Writes tag changes to `path` in place. Used only on a temporary copy by
/// the metadata writer, never directly on the user's file.
pub fn write_tags(
    path: &Path,
    set: &[(String, Vec<String>)],
    pictures: Option<&[NewPicture]>,
) -> anyhow::Result<SaveResult> {
    let p = cpath(path);
    let h = unsafe { nt_open_write(p.as_ptr()) };
    if h.is_null() {
        anyhow::bail!("this file format cannot be tagged");
    }
    for (k, vals) in set {
        let ck = CString::new(k.as_str())?;
        let cvals: Vec<CString> = vals.iter().map(|v| CString::new(v.replace('\0', "")).unwrap_or_default()).collect();
        let ptrs: Vec<*const c_char> = cvals.iter().map(|c| c.as_ptr()).collect();
        unsafe { nt_set(h, ck.as_ptr(), ptrs.as_ptr(), ptrs.len() as c_int) };
    }
    if let Some(pics) = pictures {
        unsafe { nt_pictures_begin(h) };
        for pic in pics {
            let m = CString::new(pic.mime.as_str())?;
            let t = CString::new(pic.kind.as_str())?;
            let d = CString::new(pic.description.as_str())?;
            unsafe { nt_add_picture(h, pic.data.as_ptr(), pic.data.len() as c_long, m.as_ptr(), t.as_ptr(), d.as_ptr()) };
        }
    }
    let res = unsafe {
        let s = nt_save(h);
        let txt = CStr::from_ptr(s).to_string_lossy().into_owned();
        nt_free(s as *mut c_void);
        nt_close_write(h);
        txt
    };
    Ok(serde_json::from_str(&res)?)
}
