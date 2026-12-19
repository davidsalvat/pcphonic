//! Low-latency render into "CABLE Input" without cpal (own-driver plan, stage 1, Task 1.2).
//!
//! cpal 0.18 always opens VB-CABLE in shared mode with a 10 ms period and a ~22 ms ring
//! (experiment E1). This module opens the stream itself, through WASAPI, in one of two ways:
//!
//! - `iac3`: shared mode through `IAudioClient3::InitializeSharedAudioStream` at the smallest
//!   engine period the endpoint reports (`GetSharedModeEnginePeriod`). Other apps keep mixing.
//! - `exclusive`: exclusive mode, event driven, at the endpoint's minimum device period
//!   (`GetDevicePeriod`), re-aligned on `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`. Locks every other
//!   writer out of "CABLE Input" while it runs.
//!
//! Microsoft's references: "Exclusive-Mode Streams", "Low Latency Audio" and the
//! `IAudioClient3` pages of the Core Audio documentation (learn.microsoft.com/windows/win32/coreaudio).
//!
//! The pure parts (period choice, sample conversion, the latency estimate) are safe code with
//! unit tests. The Win32 part is the only `unsafe` here: COM calls on interfaces this module
//! owns, and the raw buffer WASAPI lends between `GetBuffer` and `ReleaseBuffer`.
//!
//! Real-time rules on the render thread: no allocation, lock, log or I/O after the stream
//! starts. The scratch buffer is allocated once, before `Start`; errors go to [`StreamHealth`]
//! atomics.

#![allow(unsafe_code)]
// Without Windows only the stubs are used: the pure helpers stay for their tests.
#![cfg_attr(not(windows), allow(dead_code))]

/// The shared-mode engine periods an endpoint reports, in frames (`GetSharedModeEnginePeriod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct EnginePeriods {
    pub default: u32,
    pub fundamental: u32,
    pub min: u32,
    pub max: u32,
}

impl EnginePeriods {
    /// The low-latency period `iac3` asks `IAudioClient3` for: the minimum, only when it is below
    /// the default (`None`: the endpoint offers nothing shorter, `iac3` then runs at the default).
    pub fn low_latency(&self) -> Option<u32> {
        (self.min > 0 && self.min < self.default).then_some(self.min)
    }
}

/// The period `iac3` opens at: `requested` (frames) rounded down to a multiple of the fundamental
/// period and kept within the endpoint's limits, or [`EnginePeriods::low_latency`] (the default
/// when there is nothing shorter) without a request.
pub fn iac3_period(p: &EnginePeriods, requested: Option<u32>) -> u32 {
    match requested {
        None => p.low_latency().unwrap_or(p.default),
        Some(r) => {
            let f = p.fundamental.max(1);
            (r / f * f).clamp(p.min, p.max.max(p.min))
        }
    }
}

/// `frames` at `rate` Hz as a `REFERENCE_TIME` (100 ns units), rounded to nearest.
pub fn frames_to_hns(frames: u32, rate: u32) -> i64 {
    let rate = u64::from(rate.max(1));
    i64::try_from((u64::from(frames) * 10_000_000 + rate / 2) / rate).unwrap_or(i64::MAX)
}

/// What a render stream adds after the frames written now: the frames already queued and not yet
/// consumed by the device (`written` at `rate` minus the clock `position` at `clock_freq`), plus
/// the stream latency WASAPI reports (`GetStreamLatency`, 100 ns units). The same estimate cpal
/// reports as `playback − callback`, so the two paths compare like for like.
pub fn render_latency_us(
    written_frames: u64,
    rate: u32,
    position: u64,
    clock_freq: u64,
    stream_latency_hns: i64,
) -> u64 {
    let written_us = written_frames.saturating_mul(1_000_000) / u64::from(rate.max(1));
    let consumed_us = position.saturating_mul(1_000_000) / clock_freq.max(1);
    let stream_us = u64::try_from(stream_latency_hns.max(0) / 10).unwrap_or(0);
    written_us.saturating_sub(consumed_us) + stream_us
}

/// The sample layouts this module writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SampleKind {
    F32,
    I16,
    /// 24 valid bits, left-aligned in a 32-bit container.
    I24In32,
    I32,
}

impl SampleKind {
    pub fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::F32 | Self::I24In32 | Self::I32 => 4,
        }
    }
}

/// `WAVE_FORMAT_PCM`, `WAVE_FORMAT_IEEE_FLOAT`, `WAVE_FORMAT_EXTENSIBLE`.
const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;

/// The layout of a format: its tag, container bits, valid bits (extensible only) and, for an
/// extensible format, whether its subformat is IEEE float (`None` if it is neither PCM nor float).
pub fn sample_kind(
    tag: u16,
    bits: u16,
    valid_bits: u16,
    extensible_float: Option<bool>,
) -> Option<SampleKind> {
    let float = match tag {
        TAG_PCM => false,
        TAG_FLOAT => true,
        TAG_EXTENSIBLE => extensible_float?,
        _ => return None,
    };
    match (float, bits, valid_bits) {
        (true, 32, _) => Some(SampleKind::F32),
        (false, 16, _) => Some(SampleKind::I16),
        (false, 32, 24) => Some(SampleKind::I24In32),
        (false, 32, _) => Some(SampleKind::I32),
        _ => None,
    }
}

/// Writes `src` (interleaved f32, nominally −1..1) into `dst` in `kind`, little endian. Integer
/// formats are clamped. Writes `min(src.len(), dst.len() / kind.bytes())` samples. Real-time
/// safe: no allocation.
pub fn write_samples(kind: SampleKind, src: &[f32], dst: &mut [u8]) {
    let n = kind.bytes();
    for (s, d) in src.iter().zip(dst.chunks_exact_mut(n)) {
        let v = s.clamp(-1.0, 1.0);
        match kind {
            SampleKind::F32 => d.copy_from_slice(&s.to_le_bytes()),
            SampleKind::I16 => d.copy_from_slice(&((v * 32_767.0) as i16).to_le_bytes()),
            SampleKind::I24In32 => {
                let x = (v * 8_388_607.0) as i32;
                d.copy_from_slice(&(x << 8).to_le_bytes());
            }
            SampleKind::I32 => {
                d.copy_from_slice(&((f64::from(v) * 2_147_483_647.0) as i32).to_le_bytes());
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::cable_endpoint;
#[cfg(windows)]
pub use imp::{LowLatStream, now_instant, probe};
#[cfg(not(windows))]
pub use stub::{LowLatStream, now_instant, probe};

/// How the low-latency stream was opened (for the console and the result JSON).
#[derive(Debug, Clone, serde::Serialize)]
pub struct StreamInfo {
    pub mode: RenderMode,
    pub device: String,
    pub channels: u16,
    pub kind: SampleKind,
    /// Frames per buffer event (the engine or device period).
    pub period_frames: u32,
    /// The endpoint buffer, frames.
    pub buffer_frames: u32,
    pub stream_latency_us: i64,
}

/// Elsewhere than Windows there is no WASAPI: the low-latency modes refuse to start, so the
/// crate still builds (and its pure parts are tested) on the Linux CI job.
#[cfg(not(windows))]
mod stub {
    use std::sync::Arc;

    use anyhow::bail;
    use cpal::StreamInstant;

    use super::{RenderMode, StreamInfo};
    use crate::health::StreamHealth;

    pub struct LowLatStream {
        pub info: StreamInfo,
    }

    impl LowLatStream {
        pub fn start<F>(
            mode: RenderMode,
            _period: Option<u32>,
            _health: Arc<StreamHealth>,
            _fill: F,
        ) -> anyhow::Result<Self>
        where
            F: FnMut(&mut [f32], usize, u64, u64) + Send + 'static,
        {
            bail!("the {mode:?} render mode needs Windows")
        }
    }

    pub fn now_instant() -> StreamInstant {
        StreamInstant::new(0, 0)
    }

    pub fn probe() -> anyhow::Result<serde_json::Value> {
        bail!("cable-info needs Windows")
    }
}

/// Which render path writes into "CABLE Input" (hidden `--render-mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderMode {
    /// cpal, WASAPI shared mode, 10 ms period (what every earlier phase measured).
    #[default]
    Cpal,
    /// `IAudioClient3` shared mode at the smallest engine period.
    Iac3,
    /// WASAPI exclusive mode at the minimum device period.
    Exclusive,
}

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use anyhow::{Context as _, anyhow, bail};
    use cpal::{ErrorKind, StreamInstant};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_SHAREMODE_EXCLUSIVE,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE, EDataFlow, IAudioClient,
        IAudioClient3, IAudioClock, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eCapture,
        eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        STGM_READ,
    };
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
        WaitForSingleObject,
    };
    use windows::core::{GUID, HSTRING, Interface as _};

    use super::{
        EnginePeriods, RenderMode, SampleKind, StreamInfo, TAG_EXTENSIBLE, frames_to_hns,
        iac3_period, render_latency_us, sample_kind, write_samples,
    };
    use crate::devices;
    use crate::health::StreamHealth;

    const RATE: u32 = devices::REQUIRED_RATE;
    /// `KSDATAFORMAT_SUBTYPE_PCM` and `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`.
    const SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
    const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
    /// How long the render thread waits for a buffer event before checking the stop flag.
    const EVENT_WAIT_MS: u32 = 200;

    /// COM for this thread (multithreaded apartment). A thread that already chose another
    /// apartment keeps it: COM is usable either way.
    pub(crate) fn com_init() {
        // SAFETY: plain COM initialization with no reserved pointer.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    /// QueryPerformanceCounter now, as the `StreamInstant` cpal's WASAPI timestamps use (100 ns
    /// grid), so [`crate::clock::PcClock`] can be anchored to it.
    pub fn now_instant() -> StreamInstant {
        let (mut counter, mut freq) = (0i64, 0i64);
        // SAFETY: both pointers are valid locals.
        unsafe {
            let _ = QueryPerformanceCounter(&mut counter);
            let _ = QueryPerformanceFrequency(&mut freq);
        }
        let counter = u128::from(u64::try_from(counter).unwrap_or(0));
        let freq = u128::from(u64::try_from(freq).unwrap_or(1).max(1));
        let nanos = counter * 10_000_000 / freq * 100;
        StreamInstant::new(
            u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX),
            u32::try_from(nanos % 1_000_000_000).unwrap_or(0),
        )
    }

    /// The active endpoint of `flow` that VB-CABLE's naming rule picks (the same rule as the
    /// cpal path: [`devices::cable_playback`] / [`devices::cable_capture`]).
    pub(crate) fn cable_endpoint(flow: EDataFlow) -> anyhow::Result<(IMMDevice, String)> {
        com_init();
        // SAFETY: COM calls on interfaces owned here; the friendly-name PROPVARIANT clears
        // itself on drop.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .context("cannot list the audio devices")?;
            let all = enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
                .context("cannot list the audio devices")?;
            let mut found = Vec::new();
            for i in 0..all.GetCount()? {
                let dev = all.Item(i)?;
                let name = dev
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                found.push((name, dev));
            }
            let names: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
            let pick = if flow == eRender {
                devices::cable_playback(&names)?
            } else {
                devices::cable_capture(&names)?
            }
            .to_owned();
            let dev = found
                .into_iter()
                .find(|(n, _)| *n == pick)
                .map(|(_, d)| d)
                .ok_or_else(|| anyhow!("the VB-CABLE device disappeared"))?;
            Ok((dev, pick))
        }
    }

    /// A format WASAPI allocated (`GetMixFormat`), freed with `CoTaskMemFree` on drop.
    struct MixFormat(*mut WAVEFORMATEX);

    impl MixFormat {
        fn get(client: &IAudioClient) -> anyhow::Result<Self> {
            // SAFETY: WASAPI returns a CoTaskMemAlloc'd format or an error.
            let p = unsafe { client.GetMixFormat() }.context("cannot read the mix format")?;
            if p.is_null() {
                bail!("the device reported no mix format");
            }
            Ok(Self(p))
        }

        fn ptr(&self) -> *const WAVEFORMATEX {
            self.0
        }

        /// Channels, rate and sample layout.
        fn describe(&self) -> (u16, u32, Option<SampleKind>) {
            // SAFETY: WASAPI's contract: a valid WAVEFORMATEX, extensible when its tag says so.
            unsafe { describe(self.0) }
        }
    }

    impl Drop for MixFormat {
        fn drop(&mut self) {
            // SAFETY: allocated by WASAPI with CoTaskMemAlloc, freed once.
            unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
        }
    }

    /// # Safety
    /// `p` points to a valid `WAVEFORMATEX`, extended to `WAVEFORMATEXTENSIBLE` when its tag is
    /// `WAVE_FORMAT_EXTENSIBLE`. Both are packed: read unaligned, by value.
    unsafe fn describe(p: *const WAVEFORMATEX) -> (u16, u32, Option<SampleKind>) {
        // SAFETY: the caller's contract.
        let wf = unsafe { p.read_unaligned() };
        let (tag, bits, ch, rate, cb) = (
            wf.wFormatTag,
            wf.wBitsPerSample,
            wf.nChannels,
            wf.nSamplesPerSec,
            wf.cbSize,
        );
        let (valid, float) = if tag == TAG_EXTENSIBLE && cb >= 22 {
            // SAFETY: an extensible format, per the caller's contract.
            let x = unsafe { p.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
            // SAFETY: every member of the union is a u16.
            let valid = unsafe { x.Samples.wValidBitsPerSample };
            let sub = x.SubFormat;
            let float = if sub == SUBTYPE_FLOAT {
                Some(true)
            } else if sub == SUBTYPE_PCM {
                Some(false)
            } else {
                None
            };
            (valid, float)
        } else {
            (bits, None)
        };
        (ch, rate, sample_kind(tag, bits, valid, float))
    }

    /// An extensible format at 48 kHz.
    fn extensible(channels: u16, kind: SampleKind) -> WAVEFORMATEXTENSIBLE {
        let bytes = u16::try_from(kind.bytes()).unwrap_or(4);
        let block = channels * bytes;
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: TAG_EXTENSIBLE,
                nChannels: channels,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * u32::from(block),
                nBlockAlign: block,
                wBitsPerSample: bytes * 8,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: if kind == SampleKind::I24In32 {
                    24
                } else {
                    bytes * 8
                },
            },
            // Front left + right (mono: front center).
            dwChannelMask: if channels == 1 { 0x4 } else { 0x3 },
            SubFormat: if kind == SampleKind::F32 {
                SUBTYPE_FLOAT
            } else {
                SUBTYPE_PCM
            },
        }
    }

    /// What `measure cable-info` reports about "CABLE Input" and "CABLE Output".
    #[derive(Debug, serde::Serialize)]
    pub struct Probe {
        pub render: EndpointProbe,
        pub capture: EndpointProbe,
        /// Exclusive-mode formats "CABLE Input" accepts at 48 kHz.
        pub render_exclusive_formats: Vec<String>,
    }

    #[derive(Debug, serde::Serialize)]
    pub struct EndpointProbe {
        pub name: String,
        pub mix: String,
        /// `None`: `IAudioClient3` or `GetSharedModeEnginePeriod` unavailable.
        pub engine_periods: Option<EnginePeriods>,
        pub device_period_default_hns: i64,
        pub device_period_min_hns: i64,
    }

    fn endpoint_probe(flow: EDataFlow) -> anyhow::Result<(IMMDevice, EndpointProbe)> {
        let (dev, name) = cable_endpoint(flow)?;
        // SAFETY: COM calls on interfaces owned here; the mix format outlives the calls that
        // read it.
        let probe = unsafe {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let mix = MixFormat::get(&client)?;
            let (mut def, mut min) = (0i64, 0i64);
            client.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
            let engine_periods = client.cast::<IAudioClient3>().ok().and_then(|c3| {
                let mut p = EnginePeriods::default();
                c3.GetSharedModeEnginePeriod(
                    mix.ptr(),
                    &mut p.default,
                    &mut p.fundamental,
                    &mut p.min,
                    &mut p.max,
                )
                .ok()
                .map(|()| p)
            });
            let (ch, rate, kind) = mix.describe();
            EndpointProbe {
                name,
                mix: format!("{ch} ch, {rate} Hz, {kind:?}"),
                engine_periods,
                device_period_default_hns: def,
                device_period_min_hns: min,
            }
        };
        Ok((dev, probe))
    }

    /// Reads VB-CABLE's periods and the exclusive formats of "CABLE Input". Opens no stream.
    pub fn probe() -> anyhow::Result<Probe> {
        let (render_dev, render) = endpoint_probe(eRender)?;
        let (_, capture) = endpoint_probe(eCapture)?;
        let mut render_exclusive_formats = Vec::new();
        // SAFETY: COM calls on an interface owned here; each format is a local that outlives the
        // call reading it.
        unsafe {
            let client: IAudioClient = render_dev.Activate(CLSCTX_ALL, None)?;
            for ch in [2u16, 1] {
                for kind in ALL_KINDS {
                    let f = extensible(ch, kind);
                    if client
                        .IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, (&raw const f).cast(), None)
                        .is_ok()
                    {
                        render_exclusive_formats.push(format!("{ch} ch {kind:?}"));
                    }
                }
            }
        }
        Ok(Probe {
            render,
            capture,
            render_exclusive_formats,
        })
    }

    const ALL_KINDS: [SampleKind; 4] = [
        SampleKind::F32,
        SampleKind::I16,
        SampleKind::I24In32,
        SampleKind::I32,
    ];

    /// A running render stream on "CABLE Input". Stops and joins its thread on drop.
    pub struct LowLatStream {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
        pub info: StreamInfo,
    }

    impl Drop for LowLatStream {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// An auto-reset event handle, closed on drop.
    struct Event(HANDLE);

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: a handle this module created, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Everything the render loop needs, created on the render thread.
    struct Opened {
        client: IAudioClient,
        render: IAudioRenderClient,
        clock: IAudioClock,
        event: Event,
        info: StreamInfo,
        stream_latency_hns: i64,
    }

    impl LowLatStream {
        /// Opens "CABLE Input" in `mode` (`Iac3` or `Exclusive`) at `period` frames (`None`: the
        /// shortest the endpoint offers) and starts it. `fill` gets an
        /// interleaved f32 buffer to fill, its channel count, the PC time (µs) its first frame is
        /// handed over and the latency the stream reports after that (as cpal's
        /// `playback − callback`). It runs on the render thread and must be real-time safe.
        pub fn start<F>(
            mode: RenderMode,
            period: Option<u32>,
            health: Arc<StreamHealth>,
            fill: F,
        ) -> anyhow::Result<Self>
        where
            F: FnMut(&mut [f32], usize, u64, u64) + Send + 'static,
        {
            if mode == RenderMode::Cpal {
                bail!("the cpal render mode does not use this stream");
            }
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::sync_channel::<anyhow::Result<StreamInfo>>(1);
            let thread_stop = Arc::clone(&stop);
            let thread = thread::Builder::new()
                .name("pcphonic-render".to_owned())
                .spawn(move || render_thread(mode, period, &thread_stop, &health, fill, &tx))
                .context("cannot start the render thread")?;
            let info = match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(info)) => info,
                Ok(Err(e)) => {
                    let _ = thread.join();
                    return Err(e);
                }
                Err(_) => {
                    stop.store(true, Ordering::Relaxed);
                    bail!("the {mode:?} render stream did not start");
                }
            };
            Ok(Self {
                stop,
                thread: Some(thread),
                info,
            })
        }
    }

    fn open(mode: RenderMode, period: Option<u32>) -> anyhow::Result<Opened> {
        let (dev, name) = cable_endpoint(eRender)?;
        // SAFETY: COM calls on interfaces owned here. Every format pointer handed to WASAPI is a
        // local or a `MixFormat` that outlives the call.
        unsafe {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let mix = MixFormat::get(&client)?;
            let (mix_ch, mix_rate, mix_kind) = mix.describe();
            if mix_rate != RATE {
                bail!("\"{name}\" runs at {mix_rate} Hz, not {RATE} Hz");
            }
            let (client, channels, kind, period) = match mode {
                RenderMode::Iac3 => {
                    let kind = mix_kind.ok_or_else(|| anyhow!("unsupported mix format"))?;
                    let c3: IAudioClient3 = client.cast()?;
                    let mut p = EnginePeriods::default();
                    c3.GetSharedModeEnginePeriod(
                        mix.ptr(),
                        &mut p.default,
                        &mut p.fundamental,
                        &mut p.min,
                        &mut p.max,
                    )
                    .context("GetSharedModeEnginePeriod failed")?;
                    let period = iac3_period(&p, period);
                    c3.InitializeSharedAudioStream(
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        period,
                        mix.ptr(),
                        None,
                    )
                    .with_context(|| format!("InitializeSharedAudioStream({period}) failed"))?;
                    (c3.cast::<IAudioClient>()?, mix_ch, kind, period)
                }
                RenderMode::Exclusive => open_exclusive(&dev, client, mix_ch, period)?,
                RenderMode::Cpal => bail!("not a low-latency mode"),
            };
            let event = Event(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(event.0)?;
            let buffer_frames = client.GetBufferSize()?;
            let stream_latency_hns = client.GetStreamLatency().unwrap_or(0);
            let render: IAudioRenderClient = client.GetService()?;
            let clock: IAudioClock = client.GetService()?;
            Ok(Opened {
                info: StreamInfo {
                    mode,
                    device: name,
                    channels,
                    kind,
                    period_frames: period,
                    buffer_frames,
                    stream_latency_us: stream_latency_hns / 10,
                },
                client,
                render,
                clock,
                event,
                stream_latency_hns,
            })
        }
    }

    /// Exclusive mode at the minimum device period, in the first format the endpoint accepts
    /// (f32, then 16-bit, 24-in-32 and 32-bit PCM), re-aligned once if WASAPI asks for it
    /// ("Exclusive-Mode Streams", Microsoft Learn).
    fn open_exclusive(
        dev: &IMMDevice,
        client: IAudioClient,
        channels: u16,
        period: Option<u32>,
    ) -> anyhow::Result<(IAudioClient, u16, SampleKind, u32)> {
        // SAFETY: COM calls on interfaces owned here; `fmt` outlives every call that reads it.
        unsafe {
            let kind = ALL_KINDS
                .into_iter()
                .find(|k| {
                    let f = extensible(channels, *k);
                    client
                        .IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, (&raw const f).cast(), None)
                        .is_ok()
                })
                .ok_or_else(|| {
                    anyhow!("\"CABLE Input\" accepts no exclusive-mode format this app writes")
                })?;
            let fmt = extensible(channels, kind);
            let (mut def, mut min) = (0i64, 0i64);
            client.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
            let init = |c: &IAudioClient, hns: i64| {
                c.Initialize(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    hns,
                    hns,
                    (&raw const fmt).cast(),
                    None,
                )
            };
            let hns = period.map_or(min, |f| frames_to_hns(f, RATE).max(min));
            match init(&client, hns) {
                Ok(()) => {
                    let frames = client.GetBufferSize()?;
                    Ok((client, channels, kind, frames))
                }
                Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                    let frames = client.GetBufferSize()?;
                    drop(client);
                    let again: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                    init(&again, frames_to_hns(frames, RATE))
                        .context("exclusive mode refused the aligned buffer")?;
                    let frames = again.GetBufferSize()?;
                    Ok((again, channels, kind, frames))
                }
                Err(e) => Err(anyhow!(e).context(
                    "cannot open \"CABLE Input\" in exclusive mode (another app may be using it, \
                     or exclusive mode is off in its Windows sound settings)",
                )),
            }
        }
    }

    /// One buffer event: how many frames to write (exclusive: the whole buffer; shared: what is
    /// free), the clock, the fill and the copy into WASAPI's buffer. No allocation.
    #[allow(clippy::too_many_arguments)]
    fn serve<F>(
        o: &Opened,
        exclusive: bool,
        scratch: &mut [f32],
        written: &mut u64,
        clock_freq: u64,
        health: &StreamHealth,
        fill: &mut F,
    ) -> windows::core::Result<()>
    where
        F: FnMut(&mut [f32], usize, u64, u64),
    {
        let ch = usize::from(o.info.channels.max(1));
        let buffer = o.info.buffer_frames;
        // SAFETY: COM calls on interfaces owned by the render thread. WASAPI lends exactly
        // `frames * channels * kind.bytes()` bytes between GetBuffer and ReleaseBuffer; the slice
        // over them lives only in between.
        unsafe {
            let frames = if exclusive {
                buffer
            } else {
                buffer.saturating_sub(o.client.GetCurrentPadding()?)
            };
            if frames == 0 {
                return Ok(());
            }
            let (mut pos, mut qpc) = (0u64, 0u64);
            o.clock.GetPosition(&mut pos, Some(&mut qpc))?;
            let callback_us = qpc / 10;
            let latency_us =
                render_latency_us(*written, RATE, pos, clock_freq, o.stream_latency_hns);
            let samples = frames as usize * ch;
            let buf = &mut scratch[..samples];
            health.on_callback_at(frames as usize, callback_us);
            fill(buf, ch, callback_us, latency_us);
            let data = o.render.GetBuffer(frames)?;
            let bytes = std::slice::from_raw_parts_mut(data, samples * o.info.kind.bytes());
            write_samples(o.info.kind, buf, bytes);
            o.render.ReleaseBuffer(frames, 0)?;
            *written += u64::from(frames);
        }
        Ok(())
    }

    /// The render thread: opens the stream, reports how it went, then serves buffer events until
    /// `stop`. After `Start`: no allocation, lock, log or I/O.
    fn render_thread<F>(
        mode: RenderMode,
        period: Option<u32>,
        stop: &AtomicBool,
        health: &StreamHealth,
        mut fill: F,
        ready: &mpsc::SyncSender<anyhow::Result<StreamInfo>>,
    ) where
        F: FnMut(&mut [f32], usize, u64, u64),
    {
        com_init();
        let o = match open(mode, period) {
            Ok(o) => o,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let ch = usize::from(o.info.channels.max(1));
        let buffer = o.info.buffer_frames;
        // Allocated once, before the stream starts.
        let mut scratch = vec![0.0f32; buffer as usize * ch].into_boxed_slice();
        let mut task_index = 0u32;
        // SAFETY: a valid task name and out pointer; reverted when the loop ends.
        let mmcss =
            unsafe { AvSetMmThreadCharacteristicsW(&HSTRING::from("Pro Audio"), &mut task_index) };
        // SAFETY: COM calls on interfaces owned by this thread. The silent pre-fill lends the
        // whole buffer and writes nothing into it (required before Start in exclusive mode).
        let started = unsafe {
            let freq = o.clock.GetFrequency().unwrap_or(u64::from(RATE));
            o.render
                .GetBuffer(buffer)
                .and_then(|_| {
                    o.render
                        .ReleaseBuffer(buffer, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                })
                .and_then(|()| o.client.Start())
                .map(|()| freq)
        };
        let clock_freq = match started {
            Ok(f) => f,
            Err(e) => {
                let _ = ready.send(Err(anyhow!(e).context("cannot start the render stream")));
                return;
            }
        };
        let _ = ready.send(Ok(o.info.clone()));
        let exclusive = mode == RenderMode::Exclusive;
        let mut written = u64::from(buffer);
        while !stop.load(Ordering::Relaxed) {
            // SAFETY: a handle owned by `o`.
            if unsafe { WaitForSingleObject(o.event.0, EVENT_WAIT_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            let step = serve(
                &o,
                exclusive,
                &mut scratch,
                &mut written,
                clock_freq,
                health,
                &mut fill,
            );
            if step.is_err() {
                health.on_error(ErrorKind::DeviceNotAvailable);
                break;
            }
        }
        // SAFETY: COM call on an interface owned by this thread; the MMCSS handle is ours.
        unsafe {
            let _ = o.client.Stop();
            if let Ok(h) = mmcss {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_latency_period_only_below_the_default() {
        let p = |min, default| EnginePeriods {
            default,
            fundamental: 32,
            min,
            max: default,
        };
        assert_eq!(p(128, 480).low_latency(), Some(128));
        assert_eq!(p(480, 480).low_latency(), None);
        assert_eq!(p(0, 480).low_latency(), None);
    }

    #[test]
    fn iac3_period_honours_a_request_within_the_endpoint_limits() {
        let p = EnginePeriods {
            default: 480,
            fundamental: 32,
            min: 128,
            max: 480,
        };
        assert_eq!(iac3_period(&p, None), 128);
        assert_eq!(iac3_period(&p, Some(240)), 224);
        assert_eq!(iac3_period(&p, Some(256)), 256);
        assert_eq!(iac3_period(&p, Some(16)), 128);
        assert_eq!(iac3_period(&p, Some(4_800)), 480);
        let fixed = EnginePeriods {
            default: 480,
            fundamental: 480,
            min: 480,
            max: 480,
        };
        assert_eq!(iac3_period(&fixed, Some(128)), 480);
        assert_eq!(iac3_period(&EnginePeriods::default(), None), 0);
    }

    #[test]
    fn frames_to_hns_rounds_to_nearest() {
        assert_eq!(frames_to_hns(480, 48_000), 100_000);
        assert_eq!(frames_to_hns(128, 48_000), 26_667);
        assert_eq!(frames_to_hns(1, 0), 10_000_000);
    }

    #[test]
    fn render_latency_is_queued_plus_stream_latency() {
        // 960 frames written, 480 consumed (clock at 48 kHz): 10 ms queued, plus 3 ms reported.
        assert_eq!(render_latency_us(960, 48_000, 480, 48_000, 30_000), 13_000);
        // Exclusive mode can report the clock in bytes per second: the ratio is what counts.
        assert_eq!(render_latency_us(960, 48_000, 1_920, 192_000, 0), 10_000);
        // A clock ahead of what was written never goes negative.
        assert_eq!(render_latency_us(0, 48_000, 480, 48_000, -5), 0);
    }

    #[test]
    fn sample_kind_reads_plain_and_extensible_formats() {
        assert_eq!(sample_kind(3, 32, 0, None), Some(SampleKind::F32));
        assert_eq!(sample_kind(1, 16, 0, None), Some(SampleKind::I16));
        assert_eq!(
            sample_kind(0xFFFE, 32, 32, Some(true)),
            Some(SampleKind::F32)
        );
        assert_eq!(
            sample_kind(0xFFFE, 32, 24, Some(false)),
            Some(SampleKind::I24In32)
        );
        assert_eq!(
            sample_kind(0xFFFE, 32, 32, Some(false)),
            Some(SampleKind::I32)
        );
        assert_eq!(sample_kind(0xFFFE, 32, 32, None), None);
        assert_eq!(sample_kind(1, 8, 0, None), None);
        assert_eq!(sample_kind(0x55, 16, 0, None), None);
    }

    #[test]
    fn write_samples_converts_and_clamps() {
        let mut b = [0u8; 6];
        write_samples(SampleKind::I16, &[1.0, -2.0, 0.0], &mut b);
        assert_eq!(b, [0xFF, 0x7F, 0x01, 0x80, 0, 0]);

        let mut f = [0u8; 4];
        write_samples(SampleKind::F32, &[0.25], &mut f);
        assert_eq!(f32::from_le_bytes(f), 0.25);

        let mut w = [0u8; 4];
        write_samples(SampleKind::I24In32, &[1.0], &mut w);
        assert_eq!(i32::from_le_bytes(w), 8_388_607 << 8);

        write_samples(SampleKind::I32, &[-1.0], &mut w);
        assert_eq!(i32::from_le_bytes(w), -2_147_483_647);
    }

    #[test]
    fn write_samples_stops_at_the_shorter_side() {
        let mut b = [0xAAu8; 4];
        write_samples(SampleKind::I16, &[0.0, 0.0, 0.0], &mut b);
        assert_eq!(b, [0, 0, 0, 0]);
        let mut c = [0xAAu8; 4];
        write_samples(SampleKind::I16, &[0.0], &mut c);
        assert_eq!(c, [0, 0, 0xAA, 0xAA]);
    }
}
