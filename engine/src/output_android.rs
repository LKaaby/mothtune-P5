//! Android output through AAudio: the system's own rate, in power-saving mode,
//! and really stopped while paused.
use super::{Renderer, Shared};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::Ordering;
use std::sync::Arc;

extern "C" {
    fn na_open(
        render: extern "C" fn(*mut c_void, *mut f32, c_int),
        error: extern "C" fn(*mut c_void),
        user: *mut c_void,
        rate: *mut c_int,
        err: *mut c_char,
        errlen: c_int,
    ) -> *mut c_void;
    fn na_run(stream: *mut c_void, on: c_int) -> c_int;
    fn na_close(stream: *mut c_void);
}

struct User {
    /// Exists from the moment the rate is known, before the stream starts.
    render: Option<Renderer>,
    shared: Arc<Shared>,
}

extern "C" fn render(user: *mut c_void, data: *mut f32, frames: c_int) {
    // SAFETY: AAudio calls this from one thread at a time, with room for
    // `frames` stereo frames; `user` lives until the stream is closed.
    let (u, out) = unsafe { (&mut *(user as *mut User), std::slice::from_raw_parts_mut(data, frames as usize * 2)) };
    match u.render.as_mut() {
        Some(r) => r.fill(out),
        None => out.fill(0.0),
    }
}

extern "C" fn failed(user: *mut c_void) {
    // SAFETY: `user` lives until the stream is closed. Only `shared` is borrowed,
    // `render` may be in use by the audio thread.
    let shared: &Arc<Shared> = unsafe { &*std::ptr::addr_of!((*(user as *const User)).shared) };
    shared.device_error.store(true, Ordering::Relaxed);
}

pub struct Output {
    stream: *mut c_void,
    user: *mut User,
    running: bool,
    pub rate: u32,
    pub device_name: String,
    shared: Arc<Shared>,
}

impl Output {
    pub fn set_running(&mut self, on: bool) {
        if on == self.running {
            return;
        }
        self.running = on;
        // SAFETY: the stream is open until drop.
        if unsafe { na_run(self.stream, on as c_int) } != 0 {
            self.shared.device_error.store(true, Ordering::Relaxed);
        }
    }
    pub fn running(&self) -> bool {
        self.running
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: closing ends the callbacks, after that nobody else uses `user`.
        unsafe {
            na_close(self.stream);
            drop(Box::from_raw(self.user));
        }
    }
}

/// Android routes the sound (speaker, headphones, Bluetooth) by itself.
pub fn list_devices() -> Vec<String> {
    vec![]
}

pub fn target_changed(_out: &Output, _requested: &str) -> bool {
    false
}

pub fn open(_device: &str, shared: Arc<Shared>) -> anyhow::Result<(Output, rtrb::Producer<f32>)> {
    let user = Box::into_raw(Box::new(User { render: None, shared: shared.clone() }));
    let mut rate: c_int = 0;
    let mut err = [0 as c_char; 128];
    // SAFETY: the stream is opened but not started, so `user` is still ours.
    unsafe {
        let stream = na_open(render, failed, user as *mut c_void, &mut rate, err.as_mut_ptr(), err.len() as c_int);
        if stream.is_null() {
            drop(Box::from_raw(user));
            anyhow::bail!("{}", CStr::from_ptr(err.as_ptr()).to_string_lossy());
        }
        let (prod, r) = Renderer::new(shared.clone(), rate as u32, 2);
        (*user).render = Some(r);
        let mut out = Output { stream, user, running: false, rate: rate as u32, device_name: "Android".into(), shared };
        out.set_running(true);
        Ok((out, prod))
    }
}
