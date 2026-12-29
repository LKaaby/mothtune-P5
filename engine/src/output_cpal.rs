//! Desktop output through cpal.
use super::{Renderer, Shared};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub struct Output {
    _stream: cpal::Stream,
    pub rate: u32,
    pub channels: u16,
    pub device_name: String,
    pub shared: Arc<Shared>,
    /// The configured output choice that was used to open this stream ("" = system default).
    requested: String,
    /// True when the configured device was found. False when we fell back to the system default
    /// because the configured device was missing/disconnected.
    exact: bool,
    device: cpal::Device,
}

impl Output {
    /// Desktop streams keep running while paused (they play silence).
    pub fn set_running(&mut self, _on: bool) {}
    pub fn running(&self) -> bool {
        true
    }
}

/// Compares two endpoints by identity rather than by stream handle or display name.
/// On Windows cpal compares the WASAPI endpoint IDs, so re-enumerating the same physical
/// device still counts as "unchanged" while plugging in headphones does not.
fn same_device(a: &cpal::Device, b: &cpal::Device) -> bool {
    #[cfg(windows)]
    {
        use cpal::platform::DeviceInner;
        #[allow(unreachable_patterns)]
        match (a.as_inner(), b.as_inner()) {
            (DeviceInner::Wasapi(a), DeviceInner::Wasapi(b)) => a == b,
            _ => a.name().ok() == b.name().ok(),
        }
    }
    #[cfg(not(windows))]
    {
        a.name().ok() == b.name().ok()
    }
}

fn output_available(host: &cpal::Host, name: &str) -> bool {
    host.output_devices()
        .map(|mut devices| devices.any(|d| d.name().map(|n| n == name).unwrap_or(false)))
        .unwrap_or(false)
}

/// Decides whether the open stream should be reopened because the configured output choice
/// now resolves to a different device. This is what makes "System default" follow Windows
/// (or PipeWire/PulseAudio) when headphones are unplugged or plugged back in, and makes an
/// explicitly selected device switch back once it is available again.
pub fn target_changed(out: &Output, requested: &str) -> bool {
    target_changed_with(
        out.requested == requested,
        requested.is_empty(),
        out.exact,
        || {
            cpal::default_host().default_output_device().map(|d| {
                // An endpoint that was just unplugged can make the backend's identity lookup
                // fail. Treat that as "different" so we reopen instead of killing the producer.
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| same_device(&d, &out.device)))
                    .unwrap_or(false)
            })
        },
        || output_available(&cpal::default_host(), requested),
    )
}

fn target_changed_with(
    same_choice: bool,
    is_default: bool,
    exact: bool,
    default_matches: impl FnOnce() -> Option<bool>,
    configured_available: impl FnOnce() -> bool,
) -> bool {
    if !same_choice {
        return true;
    }
    if is_default {
        // No default device (e.g. in the middle of an unplug) means keep what we have; the
        // stream error path will retry if our endpoint really is gone.
        default_matches().map(|same| !same).unwrap_or(false)
    } else if exact {
        // The configured device is still the one we opened. If it disappears, WASAPI/cpal
        // reports a stream error and the normal reopen path takes over.
        false
    } else {
        // We are on the fallback default while the configured device was missing: follow the
        // default in the meantime and switch back as soon as the configured device returns.
        configured_available() || default_matches().map(|same| !same).unwrap_or(false)
    }
}

pub fn list_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

/// Opens the output and returns the producer half of the ring buffer.
pub fn open(device_name: &str, shared: Arc<Shared>) -> anyhow::Result<(Output, rtrb::Producer<f32>)> {
    let host = cpal::default_host();
    let (device, exact) = if device_name.is_empty() {
        (host.default_output_device(), true)
    } else {
        match host
            .output_devices()
            .ok()
            .and_then(|mut devices| devices.find(|d| d.name().map(|n| n == device_name).unwrap_or(false)))
        {
            Some(device) => (Some(device), true),
            None => (host.default_output_device(), false),
        }
    };
    let device = device.ok_or_else(|| anyhow::anyhow!("no audio output device"))?;
    let name = device.name().unwrap_or_default();
    let def = device.default_output_config()?;
    let rate = def.sample_rate().0;
    let channels = def.channels().max(1);
    let config = cpal::StreamConfig { channels, sample_rate: cpal::SampleRate(rate), buffer_size: cpal::BufferSize::Default };
    let (prod, mut render) = Renderer::new(shared.clone(), rate, channels);
    let fill = move |data: &mut [f32]| render.fill(data);
    let sh_err = shared.clone();
    let err_fn = move |e: cpal::StreamError| {
        eprintln!("audio output error: {e}");
        sh_err.device_error.store(true, Ordering::Relaxed);
    };
    let stream = match def.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(&config, {
            let mut fill = fill;
            move |d: &mut [f32], _| fill(d)
        }, err_fn, None)?,
        cpal::SampleFormat::F64 => stream_for::<f64>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::I8 => stream_for::<i8>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::I16 => stream_for::<i16>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::I32 => stream_for::<i32>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::I64 => stream_for::<i64>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::U8 => stream_for::<u8>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::U16 => stream_for::<u16>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::U32 => stream_for::<u32>(&device, &config, fill, err_fn)?,
        cpal::SampleFormat::U64 => stream_for::<u64>(&device, &config, fill, err_fn)?,
        f => anyhow::bail!("unsupported device sample format {f:?}"),
    };
    stream.play()?;
    Ok((
        Output {
            _stream: stream,
            rate,
            channels,
            device_name: name,
            shared,
            requested: device_name.to_string(),
            exact,
            device,
        },
        prod,
    ))
}

/// Builds a stream for a device format other than f32: renders into a scratch
/// f32 buffer and converts. WASAPI shared mode is usually f32, but some drivers
/// only expose 16/24/32-bit integer or 64-bit float formats. The buffer is
/// resized only when the device changes its callback size, so the audio thread
/// does not allocate in the steady state.
fn stream_for<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let mut tmp: Vec<f32> = Vec::new();
    device.build_output_stream(
        config,
        move |d: &mut [T], _| {
            tmp.resize(d.len(), 0.0);
            fill(&mut tmp);
            for (o, s) in d.iter_mut().zip(tmp.iter()) {
                *o = cpal::Sample::from_sample(*s);
            }
        },
        err_fn,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::target_changed_with;

    #[test]
    fn output_target_follows_default_and_reconnected_devices() {
        // System default: no change while the OS points at the same endpoint, reopen when it moves.
        assert!(!target_changed_with(true, true, true, || Some(true), || false));
        assert!(target_changed_with(true, true, true, || Some(false), || false));
        // No default endpoint (unplug transition): wait for the stream error/reopen path.
        assert!(!target_changed_with(true, true, true, || None, || false));

        // User changed the Output device setting: always reopen.
        assert!(target_changed_with(false, true, true, || Some(true), || false));
        assert!(target_changed_with(false, false, true, || Some(true), || true));

        // Explicit device selected and currently active: leave the stream alone.
        assert!(!target_changed_with(true, false, true, || Some(true), || true));
        // Explicit device was missing (fallback default): follow the default meanwhile and switch
        // back as soon as the configured device exists again.
        assert!(!target_changed_with(true, false, false, || Some(true), || false));
        assert!(target_changed_with(true, false, false, || Some(false), || false));
        assert!(target_changed_with(true, false, false, || Some(true), || true));
    }
}
