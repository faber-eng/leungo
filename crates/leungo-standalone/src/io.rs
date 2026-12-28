//! Device I/O: capture from a process tap (macOS) or a loopback device, play
//! to the real output. All processing is in `bridge`; this module only moves
//! samples between the devices and the bridge thread.
//!
//! cpal streams are not `Send`, so one dedicated thread builds both streams,
//! keeps them alive, and runs the bridge loop.

use crate::bridge::Bridge;
use crate::makeup::MakeupGain;
use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use leungo_core::{EqApplier, EqOutput, SampleSource, SourceEvent};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Longest the queues may grow, in frames at 48 kHz-ish rates (about 1 s).
const MAX_QUEUE_FRAMES: usize = 48_000;

/// Crossfade over the part a trim of the output queue leaves out (5 ms).
const TRIM_FADE_FRAMES: usize = 240;

/// Longest a stop waits for the audio thread to close its devices.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

const MAKEUP_RISE_DELAY_MS: usize = 150;

/// The `input_device` that means every other app's sound, captured with a
/// process tap instead of a loopback device.
pub const SYSTEM_AUDIO: &str = "System audio";

#[cfg(target_os = "macos")]
use crate::tap::{Flags, Tap};

pub struct Settings {
    /// Part of the loopback device's name, for example "BlackHole".
    pub input_device: String,
    /// Part of the output device's name; empty means the system default.
    pub output_device: String,
    pub latency_ms: u32,
    pub freqs: Vec<f64>,
    pub q: f64,
    pub glide_s: f64,
}

pub struct DeviceEntry {
    pub name: String,
    pub input: bool,
    pub output: bool,
}

/// Makes up for a loopback device whose own volume is below unity.
#[derive(Clone)]
pub struct Makeup {
    shared: Arc<Shared>,
}

impl Makeup {
    pub fn set_db(&self, db: f32) {
        let gain = 10f32.powf(db.clamp(0.0, 70.0) / 20.0);
        self.shared.makeup.store(gain.to_bits(), Ordering::Relaxed);
    }
}

pub struct Running {
    pub makeup: Makeup,
    pub source: StandaloneSource,
    pub applier: StandaloneApplier,
    pub input_rate: u32,
    pub output_rate: u32,
    pub input_name: String,
    pub output_name: String,
    #[cfg(target_os = "macos")]
    pub tap: Arc<Flags>,
    pub stop: Arc<AtomicBool>,
}

struct Shared {
    makeup: AtomicU32,
    input: Mutex<VecDeque<f32>>,
    output: Mutex<VecDeque<f32>>,
    primed: AtomicBool,
    /// Most frames a device moved in one call; the output queue has to hold
    /// more than that whatever the latency setting.
    burst: AtomicUsize,
    bypass: AtomicBool,
    target: Mutex<EqOutput>,
    #[cfg(target_os = "macos")]
    tap: Arc<Flags>,
    stop: Arc<AtomicBool>,
    /// The source is gone, so the audio thread has to end.
    closed: AtomicBool,
}

struct InitInfo {
    input_rate: u32,
    output_rate: u32,
    input_name: String,
    output_name: String,
}

pub struct StandaloneSource {
    rx: Receiver<Vec<f32>>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// Waits for the devices to close, so a quit or restart does not leave the
/// apps muted or the tap open.
impl Drop for StandaloneSource {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let Some(thread) = self.thread.take() else {
            return;
        };
        let started = Instant::now();
        while !thread.is_finished() {
            if started.elapsed() >= CLOSE_GRACE {
                tracing::warn!("the audio devices are slow to close; not waiting for them");
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = thread.join();
    }
}

impl SampleSource for StandaloneSource {
    fn next(&mut self) -> Result<SourceEvent> {
        match self.rx.recv_timeout(Duration::from_millis(200)) {
            Ok(chunk) => Ok(SourceEvent::Chunk(chunk)),
            Err(RecvTimeoutError::Timeout) => Ok(SourceEvent::Idle),
            Err(RecvTimeoutError::Disconnected) => Ok(SourceEvent::Ended),
        }
    }
}

pub struct StandaloneApplier {
    shared: Arc<Shared>,
}

impl EqApplier for StandaloneApplier {
    fn apply_eq(&mut self, eq: &EqOutput) -> Result<()> {
        if let Ok(mut t) = self.shared.target.lock() {
            t.clone_from(eq);
        }
        Ok(())
    }

    fn set_bypass(&mut self, on: bool) -> Result<()> {
        self.shared.bypass.store(on, Ordering::Relaxed);
        Ok(())
    }
}

fn name_of(d: &cpal::Device) -> String {
    d.name().unwrap_or_else(|_| "(unnamed)".into())
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .map(|d| name_of(&d))
}

pub fn list_devices() -> Result<Vec<DeviceEntry>> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    for d in host.devices().context("list audio devices")? {
        let input = d
            .supported_input_configs()
            .map(|mut c| c.next().is_some())
            .unwrap_or(false);
        let output = d
            .supported_output_configs()
            .map(|mut c| c.next().is_some())
            .unwrap_or(false);
        out.push(DeviceEntry {
            name: name_of(&d),
            input,
            output,
        });
    }
    Ok(out)
}

fn device_help() -> String {
    match list_devices() {
        Ok(list) => list
            .iter()
            .map(|d| {
                let kind = match (d.input, d.output) {
                    (true, true) => "in/out",
                    (true, false) => "in",
                    (false, true) => "out",
                    _ => "-",
                };
                format!("  [{kind}] {}", d.name)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(e) => format!("  (could not list devices: {e})"),
    }
}

fn pick_input(host: &cpal::Host, needle: &str) -> Result<cpal::Device> {
    for d in host.input_devices().context("list input devices")? {
        if contains_ci(&name_of(&d), needle) {
            return Ok(d);
        }
    }
    bail!(
        "no input device matching {needle:?}. Install BlackHole (brew install blackhole-2ch) or \
         set standalone.input_device. Devices:\n{}",
        device_help()
    )
}

fn pick_output(host: &cpal::Host, wanted: &str, loopback: &str) -> Result<cpal::Device> {
    if !wanted.is_empty() {
        for d in host.devices().context("list devices")? {
            if contains_ci(&name_of(&d), wanted) && d.default_output_config().is_ok() {
                return Ok(d);
            }
        }
        bail!(
            "no output device matching {wanted:?}. Devices:\n{}",
            device_help()
        );
    }
    let d = host
        .default_output_device()
        .context("no default output device")?;
    // left as the output by an older version or an unclean exit
    let loopback = if loopback == SYSTEM_AUDIO {
        "BlackHole"
    } else {
        loopback
    };
    if contains_ci(&name_of(&d), loopback) {
        bail!(
            "the system output is the loopback device ({}), so playing to it would feed back. \
             Set standalone.output_device to your speakers or headphones. Devices:\n{}",
            name_of(&d),
            device_help()
        );
    }
    Ok(d)
}

fn push_stereo(sh: &Shared, data: &[f32], channels: usize) {
    let Ok(mut q) = sh.input.lock() else { return };
    let channels = channels.max(1);
    sh.burst.fetch_max(data.len() / channels, Ordering::Relaxed);
    for frame in data.chunks_exact(channels) {
        let l = frame[0];
        let r = if channels > 1 { frame[1] } else { l };
        q.push_back(l);
        q.push_back(r);
    }
    let excess = q.len().saturating_sub(MAX_QUEUE_FRAMES * 2);
    if excess > 0 {
        q.drain(..excess);
    }
}

/// Drops the oldest frames beyond `keep`, fading from what was about to play
/// into what is left. Drift correction alone needs minutes to work off what
/// piles up while the bridge thread is held up.
fn trim_queue(q: &mut VecDeque<f32>, keep: usize) {
    let excess = (q.len() / 2).saturating_sub(keep);
    if excess == 0 {
        return;
    }
    let fade = TRIM_FADE_FRAMES.min(keep).min(excess);
    let old: Vec<f32> = q.iter().take(fade * 2).copied().collect();
    q.drain(..excess * 2);
    for (i, (new, old)) in q.iter_mut().zip(old).enumerate() {
        let t = (i / 2 + 1) as f32 / (fade + 1) as f32;
        *new = old + (*new - old) * t;
    }
}

/// How many frames to cut the output queue down to, if it is too long. A
/// queue that ran dry has a gap already, so it restarts right on target.
fn trim_to(queued: usize, target: usize, burst: usize, primed: bool) -> Option<usize> {
    let keep = target.max(burst * 2);
    let limit = if primed { keep * 2 } else { keep };
    (queued > limit).then_some(keep)
}

fn fill_output(sh: &Shared, data: &mut [f32], channels: usize, target_frames: usize) {
    let channels = channels.max(1);
    sh.burst.fetch_max(data.len() / channels, Ordering::Relaxed);
    let Ok(mut q) = sh.output.lock() else {
        data.fill(0.0);
        return;
    };
    if !sh.primed.load(Ordering::Relaxed) {
        if q.len() / 2 >= target_frames {
            sh.primed.store(true, Ordering::Relaxed);
        } else {
            data.fill(0.0);
            return;
        }
    }
    for frame in data.chunks_exact_mut(channels) {
        if q.len() >= 2 {
            let l = q.pop_front().unwrap_or(0.0);
            let r = q.pop_front().unwrap_or(0.0);
            if channels == 1 {
                frame[0] = 0.5 * (l + r);
            } else {
                frame[0] = l;
                frame[1] = r;
                for s in frame[2..].iter_mut() {
                    *s = 0.0;
                }
            }
        } else {
            frame.fill(0.0);
            // ran dry: refill to the target before playing again
            sh.primed.store(false, Ordering::Relaxed);
        }
    }
}

/// Held only to keep the capture running.
enum Input {
    Device(#[allow(dead_code)] cpal::Stream),
    #[cfg(target_os = "macos")]
    Tap(Tap),
}

fn open_device_input(
    host: &cpal::Host,
    s: &Settings,
    sh: &Arc<Shared>,
) -> Result<(Input, u32, String)> {
    let input = pick_input(host, &s.input_device)?;
    let cfg = input.default_input_config().context("input config")?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
        bail!(
            "unsupported input sample format {:?}; only 32-bit float devices are supported",
            cfg.sample_format()
        );
    }
    let channels = cfg.channels() as usize;
    let sh = sh.clone();
    let stream = input
        .build_input_stream(
            &cfg.config(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| push_stereo(&sh, data, channels),
            |e| tracing::error!("input stream: {e}"),
            None,
        )
        .context("open input stream")?;
    stream.play().context("start input")?;
    Ok((Input::Device(stream), cfg.sample_rate().0, name_of(&input)))
}

fn open_input(host: &cpal::Host, s: &Settings, sh: &Arc<Shared>) -> Result<(Input, u32, String)> {
    #[cfg(target_os = "macos")]
    if s.input_device == SYSTEM_AUDIO {
        let sink = sh.clone();
        let heard = sh.clone();
        let tap = Tap::start(
            Box::new(move |data, channels| push_stereo(&sink, data, channels)),
            Box::new(move || {
                if let Ok(mut q) = heard.input.lock() {
                    q.clear();
                }
            }),
            sh.tap.clone(),
        )?;
        let rate = tap.rate() as u32;
        return Ok((Input::Tap(tap), rate, SYSTEM_AUDIO.into()));
    }
    open_device_input(host, s, sh)
}

fn build_streams(
    s: &Settings,
    sh: &Arc<Shared>,
) -> Result<((Input, cpal::Stream), InitInfo, usize)> {
    let host = cpal::default_host();
    let output = pick_output(&host, &s.output_device, &s.input_device)?;
    let out_cfg = output.default_output_config().context("output config")?;
    if out_cfg.sample_format() != cpal::SampleFormat::F32 {
        bail!(
            "unsupported output sample format {:?}; only 32-bit float devices are supported",
            out_cfg.sample_format()
        );
    }
    let out_ch = out_cfg.channels() as usize;
    let out_rate = out_cfg.sample_rate().0;
    let target_frames = (out_rate as u64 * s.latency_ms as u64 / 1000) as usize;

    let sh_out = sh.clone();
    let out_stream = output
        .build_output_stream(
            &out_cfg.config(),
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                fill_output(&sh_out, data, out_ch, target_frames)
            },
            |e| tracing::error!("output stream: {e}"),
            None,
        )
        .context("open output stream")?;
    out_stream.play().context("start output")?;
    // after the output: the tap has to recognise leungo to leave it out
    let (input, in_rate, input_name) = open_input(&host, s, sh)?;
    Ok((
        (input, out_stream),
        InitInfo {
            input_rate: in_rate,
            output_rate: out_rate,
            input_name,
            output_name: name_of(&output),
        },
        target_frames,
    ))
}

fn bridge_loop(
    sh: &Shared,
    input: &mut Input,
    mut bridge: Bridge,
    mut makeup: MakeupGain,
    target_frames: usize,
    tx: Sender<Vec<f32>>,
) {
    let mut block: Vec<f32> = Vec::new();
    let mut produced: Vec<f32> = Vec::new();
    while !sh.stop.load(Ordering::Relaxed) && !sh.closed.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(4));
        #[cfg(target_os = "macos")]
        if let Input::Tap(tap) = input {
            tap.tend();
        }
        block.clear();
        if let Ok(mut q) = sh.input.lock() {
            block.extend(q.drain(..));
        }
        if block.is_empty() {
            continue;
        }
        makeup.process(
            f32::from_bits(sh.makeup.load(Ordering::Relaxed)),
            &mut block,
        );
        // pre-EQ copy for the analysis
        if tx.send(block.clone()).is_err() {
            break;
        }
        #[cfg(target_os = "macos")]
        if let Input::Tap(tap) = input
            && !tap.take_over(&block)
        {
            continue;
        }
        let eq = if sh.bypass.load(Ordering::Relaxed) {
            EqOutput {
                gains: vec![0.0; 8],
                ..EqOutput::default()
            }
        } else {
            sh.target.lock().map(|t| t.clone()).unwrap_or_default()
        };
        bridge.chain.set_target(&eq.gains);
        bridge.chain.set_device(&eq.device);
        bridge.chain.set_preamp(eq.preamp_db);
        let fill = sh.output.lock().map(|q| q.len() / 2).unwrap_or(0);
        produced.clear();
        bridge.process(&block, fill, &mut produced);
        if let Ok(mut q) = sh.output.lock() {
            q.extend(produced.iter().copied());
            let queued = q.len() / 2;
            let burst = sh.burst.load(Ordering::Relaxed);
            let primed = sh.primed.load(Ordering::Relaxed);
            if let Some(keep) = trim_to(queued, target_frames, burst, primed) {
                trim_queue(&mut q, keep);
                tracing::debug!("output queue cut from {queued} to {keep} frames");
            }
        }
    }
}

/// macOS holds the audio thread until the user answers the permission prompt,
/// so there is no time limit, only a way out when leungo is quit.
fn wait_for_start(
    init: &Receiver<std::result::Result<InitInfo, String>>,
    stop: &AtomicBool,
) -> Result<InitInfo> {
    let started = Instant::now();
    let mut told = false;
    loop {
        match init.recv_timeout(Duration::from_millis(200)) {
            Ok(result) => return result.map_err(|e| anyhow::anyhow!(e)),
            Err(RecvTimeoutError::Disconnected) => bail!("the audio thread stopped"),
            Err(RecvTimeoutError::Timeout) if stop.load(Ordering::Relaxed) => {
                bail!("stopped before the audio capture started")
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if !told && started.elapsed() > Duration::from_secs(3) {
            told = true;
            tracing::info!("waiting for macOS: allow Leungo to record the system audio");
        }
    }
}

/// Opens both devices and starts processing. Returns once audio is flowing
/// or the devices could not be opened.
pub fn start(settings: Settings, stop: Arc<AtomicBool>) -> Result<Running> {
    let shared = Arc::new(Shared {
        makeup: AtomicU32::new(1.0f32.to_bits()),
        input: Mutex::new(VecDeque::new()),
        output: Mutex::new(VecDeque::new()),
        primed: AtomicBool::new(false),
        burst: AtomicUsize::new(0),
        bypass: AtomicBool::new(false),
        target: Mutex::new(EqOutput {
            gains: vec![0.0; settings.freqs.len()],
            ..EqOutput::default()
        }),
        #[cfg(target_os = "macos")]
        tap: Arc::default(),
        stop: stop.clone(),
        closed: AtomicBool::new(false),
    });
    let (init_tx, init_rx) = channel::<std::result::Result<InitInfo, String>>();
    let (chunk_tx, chunk_rx) = channel::<Vec<f32>>();
    let sh = shared.clone();
    let thread = std::thread::Builder::new()
        .name("leungo-audio".into())
        .spawn(move || match build_streams(&settings, &sh) {
            Ok(((mut input, output), info, target_frames)) => {
                let mut bridge = Bridge::new(
                    &settings.freqs,
                    settings.q,
                    info.input_rate as f64,
                    info.output_rate as f64,
                    target_frames,
                );
                bridge.chain.set_glide(settings.glide_s);
                let makeup =
                    MakeupGain::new(info.input_rate as usize * MAKEUP_RISE_DELAY_MS / 1000);
                let _ = init_tx.send(Ok(info));
                bridge_loop(&sh, &mut input, bridge, makeup, target_frames, chunk_tx);
                // the apps' own sound comes back first
                drop(input);
                drop(output);
            }
            Err(e) => {
                let _ = init_tx.send(Err(format!("{e:#}")));
            }
        })
        .context("spawn audio thread")?;

    let info = wait_for_start(&init_rx, &stop)?;
    Ok(Running {
        #[cfg(target_os = "macos")]
        tap: shared.tap.clone(),
        makeup: Makeup {
            shared: shared.clone(),
        },
        source: StandaloneSource {
            rx: chunk_rx,
            shared: shared.clone(),
            thread: Some(thread),
        },
        applier: StandaloneApplier { shared },
        input_rate: info.input_rate,
        output_rate: info.output_rate,
        input_name: info.input_name,
        output_name: info.output_name,
        stop,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_for_the_permission_prompt_ends_when_leungo_is_quit() {
        let (_tx, rx) = channel();
        assert!(wait_for_start(&rx, &AtomicBool::new(true)).is_err());
    }

    #[test]
    fn a_failed_start_keeps_its_reason() {
        let (tx, rx) = channel();
        tx.send(Err("no tap".to_string())).unwrap();
        let err = wait_for_start(&rx, &AtomicBool::new(false)).err().unwrap();
        assert_eq!(err.to_string(), "no tap");
    }

    #[test]
    fn only_a_queue_far_over_its_target_is_cut() {
        assert_eq!(trim_to(5760, 2880, 512, true), None);
        assert_eq!(trim_to(5761, 2880, 512, true), Some(2880));
        // ran dry: nothing is playing that a cut could disturb
        assert_eq!(trim_to(4800, 2880, 512, false), Some(2880));
        assert_eq!(trim_to(2880, 2880, 512, false), None);
    }

    #[test]
    fn a_device_with_large_buffers_keeps_enough_to_fill_them() {
        assert_eq!(trim_to(8192, 480, 4096, false), None);
        assert_eq!(trim_to(20_000, 480, 4096, true), Some(8192));
    }

    #[test]
    fn a_cut_keeps_the_newest_sound_and_does_not_jump() {
        let frames = 9600usize;
        let wave = |i: usize| (i as f32 * 0.02).sin() * 0.5;
        let mut q: VecDeque<f32> = (0..frames).flat_map(|i| [wave(i), -wave(i)]).collect();
        trim_queue(&mut q, 2880);
        assert_eq!(q.len(), 2 * 2880);
        assert_eq!(q.back().copied(), Some(-wave(frames - 1)));
        let left: Vec<f32> = q.iter().step_by(2).copied().collect();
        // the first frame follows what the device played last
        assert!((left[0] - wave(0)).abs() < 0.02);
        for w in left.windows(2) {
            assert!((w[1] - w[0]).abs() < 0.02, "jump from {} to {}", w[0], w[1]);
        }
    }

    #[test]
    fn a_short_queue_is_left_alone() {
        let mut q: VecDeque<f32> = vec![0.1; 200].into();
        trim_queue(&mut q, 100);
        assert_eq!(q.len(), 200);
    }
}
