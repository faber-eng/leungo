//! System audio through a Core Audio process tap (macOS 14.2 and later): a
//! copy of what every other app plays, without a driver or a change of the
//! system output.
//!
//! The apps' own sound is muted only once the tap has delivered a signal.
//! Without permission macOS hands out silence rather than an error, and
//! muting then would leave the Mac without sound. A tap in use refuses to
//! change its muting, so a listening tap is swapped for a muting one.

use crate::route::{address, get_u32};
use anyhow::{Context, Result, bail};
use coreaudio_sys::*;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{ClassType, msg_send};
use objc2_foundation::{NSArray, NSMutableDictionary, NSNumber, NSString, NSUUID};
use std::ffi::{CStr, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::{mem, ptr};

/// Takes interleaved samples and their channel count.
pub type Sink = Box<dyn Fn(&[f32], usize) + Send + Sync>;
/// Forgets what the sink took but nobody processed yet.
pub type Discard = Box<dyn Fn() + Send>;

const UNMUTED: isize = 0;
/// Muted only while leungo reads the tap, so a crash gives the sound back.
const MUTED_WHEN_TAPPED: isize = 2;

const CHECK_EVERY: Duration = Duration::from_secs(1);
const STALLED_AFTER: Duration = Duration::from_secs(3);
const UNHEARD_AFTER: Duration = Duration::from_secs(5);
/// Once music has come through, silence is mostly a pause, so the permission
/// is suspected later.
const UNHEARD_AGAIN_AFTER: Duration = Duration::from_secs(30);
/// Silence after which a muting tap is swapped back for a listening one. If
/// the permission was taken away, the apps are heard again from then on.
const SILENT_AFTER: Duration = Duration::from_secs(10);

type CreateTap = unsafe extern "C" fn(*const AnyObject, *mut AudioObjectID) -> OSStatus;
type DestroyTap = unsafe extern "C" fn(AudioObjectID) -> OSStatus;

/// Looked up at run time: linking them would stop leungo from starting on
/// macOS versions without them.
fn symbol(name: &CStr) -> Option<*mut c_void> {
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    }
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    let p = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
    (!p.is_null()).then_some(p)
}

fn api() -> Option<(CreateTap, DestroyTap, &'static AnyClass)> {
    let create = symbol(c"AudioHardwareCreateProcessTap")?;
    let destroy = symbol(c"AudioHardwareDestroyProcessTap")?;
    let class = AnyClass::get(c"CATapDescription")?;
    // SAFETY: signatures from CoreAudio/AudioHardwareTapping.h
    unsafe {
        Some((
            mem::transmute::<*mut c_void, CreateTap>(create),
            mem::transmute::<*mut c_void, DestroyTap>(destroy),
            class,
        ))
    }
}

/// Whether this Mac can create a tap.
pub fn available() -> bool {
    match RawTap::create(&[], UNMUTED) {
        Ok(_) => true,
        Err(e) => {
            tracing::info!("no process tap: {e:#}");
            false
        }
    }
}

struct RawTap {
    id: AudioObjectID,
    uid: Retained<NSString>,
    destroy: DestroyTap,
}

impl RawTap {
    fn create(exclude: &[AudioObjectID], mute: isize) -> Result<Self> {
        let (create, destroy, class) = api().context("needs macOS 14.2 or later")?;
        let ids: Vec<Retained<NSNumber>> = exclude.iter().map(|&i| NSNumber::new_u32(i)).collect();
        let ids = NSArray::from_retained_slice(&ids);
        let uuid = NSUUID::new();
        let name = NSString::from_str("Leungo");
        // SAFETY: selectors and types from CoreAudio/CATapDescription.h
        let description: Retained<AnyObject> = unsafe {
            let new: Allocated<AnyObject> = msg_send![class, alloc];
            let d: Retained<AnyObject> =
                msg_send![new, initStereoGlobalTapButExcludeProcesses: &*ids];
            let _: () = msg_send![&*d, setUUID: &*uuid];
            let _: () = msg_send![&*d, setName: &*name];
            let _: () = msg_send![&*d, setPrivate: true];
            let _: () = msg_send![&*d, setMuteBehavior: mute];
            d
        };
        let mut id: AudioObjectID = 0;
        let status = unsafe { create(&*description, &mut id) };
        if status != 0 || id == 0 {
            bail!("macOS refused a process tap (status {status})");
        }
        Ok(RawTap {
            id,
            uid: uuid.UUIDString(),
            destroy,
        })
    }

    fn format(&self) -> Option<AudioStreamBasicDescription> {
        let addr = address(kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal);
        let mut f: AudioStreamBasicDescription = unsafe { mem::zeroed() };
        let mut size = mem::size_of_val(&f) as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(
                self.id,
                &addr,
                0,
                ptr::null(),
                &mut size,
                &mut f as *mut _ as *mut c_void,
            )
        };
        (status == 0 && f.mSampleRate > 0.0).then_some(f)
    }
}

/// `io_proc` reads interleaved 32-bit floats; anything else would come out
/// as loud noise.
fn readable(f: &AudioStreamBasicDescription) -> bool {
    f.mFormatID == kAudioFormatLinearPCM
        && f.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && f.mFormatFlags & (kAudioFormatFlagIsBigEndian | kAudioFormatFlagIsNonInterleaved) == 0
        && f.mBitsPerChannel == 32
        && f.mChannelsPerFrame > 0
        && f.mBytesPerFrame == 4 * f.mChannelsPerFrame
}

impl Drop for RawTap {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.id) };
    }
}

struct Callback {
    sink: Arc<Sink>,
    calls: AtomicU64,
}

unsafe extern "C" fn io_proc(
    _device: AudioObjectID,
    _now: *const AudioTimeStamp,
    input: *const AudioBufferList,
    _input_time: *const AudioTimeStamp,
    _output: *mut AudioBufferList,
    _output_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: `client` is the boxed Callback, freed only after the proc is
    // destroyed; CoreAudio owns the buffers for the length of this call.
    unsafe {
        let cb = &*(client as *const Callback);
        cb.calls.fetch_add(1, Ordering::Relaxed);
        if input.is_null() || (*input).mNumberBuffers == 0 {
            return 0;
        }
        // a stereo mixdown is one interleaved buffer
        let b = &(*input).mBuffers[0];
        if !b.mData.is_null() {
            let n = b.mDataByteSize as usize / mem::size_of::<f32>();
            let samples = std::slice::from_raw_parts(b.mData as *const f32, n);
            (cb.sink)(samples, b.mNumberChannels as usize);
        }
    }
    0
}

/// A running tap. Fields drop in order: reading stops before the tap goes.
struct Reader {
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    callback: *mut Callback,
    tap: RawTap,
}

impl Reader {
    fn start(sink: Arc<Sink>, own: AudioObjectID, mute: isize) -> Result<Self> {
        let tap = RawTap::create(&[own], mute)?;
        let device = aggregate(&tap.uid)?;
        let callback = Box::into_raw(Box::new(Callback {
            sink,
            calls: AtomicU64::new(0),
        }));
        let mut r = Reader {
            device,
            proc_id: None,
            callback,
            tap,
        };
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                device,
                Some(io_proc),
                callback as *mut c_void,
                &mut r.proc_id,
            )
        };
        if status != 0 {
            bail!("could not read the process tap (status {status})");
        }
        let status = unsafe { AudioDeviceStart(device, r.proc_id) };
        if status != 0 {
            bail!("could not start the process tap (status {status})");
        }
        Ok(r)
    }

    fn calls(&self) -> u64 {
        unsafe { (*self.callback).calls.load(Ordering::Relaxed) }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            let mut unused = true;
            if self.proc_id.is_some() {
                AudioDeviceStop(self.device, self.proc_id);
                unused = AudioDeviceDestroyIOProcID(self.device, self.proc_id) == 0;
            }
            AudioHardwareDestroyAggregateDevice(self.device);
            // leaked otherwise: io_proc could still be called with it
            if unused {
                drop(Box::from_raw(self.callback));
            }
        }
    }
}

/// A tap is read through a private aggregate device. It holds nothing but
/// the tap: adding a Bluetooth headset would open its microphone too, which
/// drops the headset to call quality.
fn aggregate(tap_uid: &NSString) -> Result<AudioObjectID> {
    fn set(d: &NSMutableDictionary<NSString, AnyObject>, key: &str, value: &AnyObject) {
        // SAFETY: NSString keys, property-list values
        unsafe {
            let _: () = msg_send![d, setObject: value, forKey: &*NSString::from_str(key)];
        }
    }
    let on = NSNumber::new_bool(true);
    let sub = NSMutableDictionary::<NSString, AnyObject>::new();
    set(&sub, "uid", tap_uid);
    set(&sub, "drift", &on);
    let taps = NSArray::from_retained_slice(&[sub]);
    let d = NSMutableDictionary::<NSString, AnyObject>::new();
    set(&d, "uid", &NSUUID::new().UUIDString());
    set(&d, "name", &NSString::from_str("Leungo tap"));
    set(&d, "private", &on);
    set(&d, "taps", taps.as_super());

    let mut id: AudioObjectID = 0;
    // SAFETY: NSDictionary and CFDictionary are toll-free bridged
    let status = unsafe {
        let dict: *const NSMutableDictionary<NSString, AnyObject> = &*d;
        AudioHardwareCreateAggregateDevice(dict as CFDictionaryRef, &mut id)
    };
    if status != 0 || id == 0 {
        bail!("could not open the process tap (status {status})");
    }
    Ok(id)
}

/// The audio system's object for this process, once it has opened a device.
fn own_process() -> Option<AudioObjectID> {
    let addr = address(
        kAudioHardwarePropertyTranslatePIDToProcessObject,
        kAudioObjectPropertyScopeGlobal,
    );
    let pid = std::process::id() as i32;
    let mut id: AudioObjectID = 0;
    let mut size = mem::size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            mem::size_of::<i32>() as u32,
            &pid as *const i32 as *const c_void,
            &mut size,
            &mut id as *mut AudioObjectID as *mut c_void,
        )
    };
    (status == 0 && id != 0).then_some(id)
}

fn another_app_plays(own: AudioObjectID) -> bool {
    let running = address(
        kAudioProcessPropertyIsRunningOutput,
        kAudioObjectPropertyScopeGlobal,
    );
    crate::route::object_ids(kAudioHardwarePropertyProcessObjectList)
        .into_iter()
        .any(|id| id != own && get_u32(id, &running) == Some(1))
}

#[derive(Default)]
pub struct Flags {
    /// Apps are playing and the tap is silent: permission is most likely
    /// missing.
    pub blocked: AtomicBool,
    /// The tap's sample rate changed, so the engine has to be reopened.
    pub stale: AtomicBool,
}

pub struct Tap {
    reader: Option<Reader>,
    sink: Arc<Sink>,
    discard: Discard,
    own: AudioObjectID,
    rate: f64,
    live: bool,
    /// A signal has come through since the start.
    heard: bool,
    /// The last signal while live.
    signal: Instant,
    flags: Arc<Flags>,
    checked: Instant,
    calls: u64,
    called: Instant,
    unheard: Option<Instant>,
}

impl Tap {
    /// Call after the output stream has started: leungo has to be left out
    /// of the tap, or it would hear itself and feed back.
    pub fn start(sink: Sink, discard: Discard, flags: Arc<Flags>) -> Result<Self> {
        let sink = Arc::new(sink);
        let own = (0..40)
            .find_map(|i| {
                if i > 0 {
                    std::thread::sleep(Duration::from_millis(50));
                }
                own_process()
            })
            .context("macOS does not list leungo as an audio process")?;
        let reader = Reader::start(sink.clone(), own, UNMUTED)?;
        let format = reader.tap.format().context("process tap has no format")?;
        if !readable(&format) {
            bail!("the process tap has an unsupported format: {format:?}");
        }
        let now = Instant::now();
        Ok(Tap {
            reader: Some(reader),
            sink,
            discard,
            own,
            rate: format.mSampleRate,
            live: false,
            heard: false,
            signal: now,
            flags,
            checked: now,
            calls: 0,
            called: now,
            unheard: None,
        })
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Takes over from the apps' own sound at the first real signal. False
    /// while they are still heard directly and leungo must stay silent.
    pub fn take_over(&mut self, block: &[f32]) -> bool {
        let silent = block.iter().all(|s| *s == 0.0);
        if !silent {
            self.signal = Instant::now();
        }
        if self.live || silent {
            return self.live;
        }
        self.heard = true;
        self.flags.blocked.store(false, Ordering::Relaxed);
        self.unheard = None;
        self.live = self.open(MUTED_WHEN_TAPPED);
        if self.live {
            tracing::info!("process tap is live");
        }
        // this block was still heard directly
        false
    }

    /// Regular upkeep: reopens a tap that stopped (sleep) or stays silent
    /// (permission given after the start, or taken away). This runs on the
    /// audio thread, so the apps are only looked up when something is off.
    pub fn tend(&mut self) {
        if self.checked.elapsed() < CHECK_EVERY {
            return;
        }
        self.checked = Instant::now();
        let calls = self.reader.as_ref().map_or(0, Reader::calls);
        let advancing = calls != self.calls;
        if advancing {
            self.calls = calls;
            self.called = Instant::now();
        }
        if let Some(format) = self.reader.as_ref().and_then(|r| r.tap.format())
            && (format.mSampleRate != self.rate || !readable(&format))
        {
            self.flags.stale.store(true, Ordering::Relaxed);
        }
        let quiet = self.live && self.signal.elapsed() >= SILENT_AFTER;
        if self.live && advancing && !quiet {
            return;
        }
        let playing = another_app_plays(self.own);
        if !playing {
            self.called = Instant::now();
            self.unheard = None;
            return;
        }
        let stalled = self.called.elapsed() >= STALLED_AFTER;
        let patience = if self.heard {
            UNHEARD_AGAIN_AFTER
        } else {
            UNHEARD_AFTER
        };
        let unheard =
            !self.live && self.unheard.get_or_insert_with(Instant::now).elapsed() >= patience;
        if unheard {
            self.flags.blocked.store(true, Ordering::Relaxed);
        }
        if stalled || unheard || quiet {
            tracing::debug!(
                "reopening the process tap (stalled {stalled}, silent {})",
                unheard || quiet
            );
            self.reopen();
        }
    }

    fn reopen(&mut self) {
        self.live = false;
        self.unheard = None;
        self.open(UNMUTED);
    }

    fn open(&mut self, mute: isize) -> bool {
        self.reader = None;
        // the apps played this themselves while the old tap listened
        (self.discard)();
        self.calls = 0;
        self.called = Instant::now();
        match Reader::start(self.sink.clone(), self.own, mute) {
            Ok(r) => self.reader = Some(r),
            Err(e) => tracing::warn!("{e:#}"),
        }
        self.reader.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_interleaved_floats_are_read() {
        let mut f: AudioStreamBasicDescription = unsafe { mem::zeroed() };
        f.mSampleRate = 48_000.0;
        f.mFormatID = kAudioFormatLinearPCM;
        f.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
        f.mBitsPerChannel = 32;
        f.mChannelsPerFrame = 2;
        f.mBytesPerFrame = 8;
        assert!(readable(&f));
        let with = |change: fn(&mut AudioStreamBasicDescription)| {
            let mut g = f;
            change(&mut g);
            readable(&g)
        };
        assert!(!with(|g| g.mFormatFlags = kAudioFormatFlagIsSignedInteger));
        assert!(!with(|g| g.mFormatFlags |= kAudioFormatFlagIsNonInterleaved));
        assert!(!with(|g| g.mBitsPerChannel = 64));
        assert!(!with(|g| g.mBytesPerFrame = 4));
    }
}
