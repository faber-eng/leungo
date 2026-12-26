//! System audio through a Core Audio process tap (macOS 14.2 and later).
//!
//! The tap mixes every process except this one to stereo and mutes the
//! original sound while it is read. A tap can only be read through an
//! aggregate device, so a private one is created around it.

use anyhow::{Result, bail, ensure};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::*;
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsNonInterleaved, kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::ffi::{CStr, c_void};
use std::ptr::{self, NonNull};

/// Receives interleaved samples and their channel count on the audio thread.
type Sink = Box<dyn FnMut(&[f32], usize) + Send>;

pub struct SystemTap {
    tap: AudioObjectID,
    device: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    sink: *mut Sink,
    pub rate: u32,
}

fn check(status: i32, what: &str) -> Result<()> {
    ensure!(status == 0, "could not {what} (CoreAudio status {status})");
    Ok(())
}

fn property<T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    qualifier: Option<&i32>,
    mut value: T,
    what: &str,
) -> Result<T> {
    let mut address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = size_of::<T>() as u32;
    let (q_size, q_data) = match qualifier {
        Some(q) => (size_of::<i32>() as u32, ptr::from_ref(q).cast::<c_void>()),
        None => (0, ptr::null()),
    };
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut address),
            q_size,
            q_data,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    check(status, what)?;
    ensure!(
        size as usize == size_of::<T>(),
        "could not {what}: bad size"
    );
    Ok(value)
}

/// CoreAudio only knows a process once it uses audio, so the output stream
/// is open before this runs.
fn own_process() -> Result<AudioObjectID> {
    let pid = std::process::id() as i32;
    let id = property(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyTranslatePIDToProcessObject,
        Some(&pid),
        kAudioObjectUnknown,
        "find Leungo's own audio process",
    )?;
    ensure!(
        id != kAudioObjectUnknown,
        "CoreAudio does not list Leungo's own process, so capturing would feed back"
    );
    Ok(id)
}

fn key(name: &CStr) -> Retained<NSString> {
    NSString::from_str(&name.to_string_lossy())
}

fn dictionary(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = entries.iter().map(|(k, _)| key(k)).collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, v)| *v).collect();
    NSDictionary::from_slices(&keys, &values)
}

fn create_aggregate(tap_uid: &NSString) -> Result<AudioObjectID> {
    let yes = NSNumber::new_bool(true);
    let no = NSNumber::new_bool(false);
    let sub_tap = dictionary(&[
        (kAudioSubTapUIDKey, tap_uid),
        (kAudioSubTapDriftCompensationKey, &yes),
    ]);
    let taps = NSArray::from_slice(&[&*sub_tap]);
    let name = NSString::from_str("Leungo");
    let uid = NSString::from_str(&format!("dev.leungo.tap.{tap_uid}"));
    let description = dictionary(&[
        (kAudioAggregateDeviceNameKey, &name),
        (kAudioAggregateDeviceUIDKey, &uid),
        (kAudioAggregateDeviceIsPrivateKey, &yes),
        (kAudioAggregateDeviceIsStackedKey, &no),
        (kAudioAggregateDeviceTapListKey, &taps),
    ]);
    // NSDictionary and CFDictionary are toll-free bridged.
    let description: &CFDictionary = unsafe { &*Retained::as_ptr(&description).cast() };
    let mut device = kAudioObjectUnknown;
    let status =
        unsafe { AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut device)) };
    check(status, "create the capture device")?;
    Ok(device)
}

unsafe extern "C-unwind" fn on_input(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let list = unsafe { input.as_ref() };
    let buffer = &list.mBuffers[0];
    if list.mNumberBuffers == 0 || buffer.mData.is_null() || client.is_null() {
        return 0;
    }
    let samples = unsafe {
        std::slice::from_raw_parts(
            buffer.mData.cast::<f32>(),
            buffer.mDataByteSize as usize / size_of::<f32>(),
        )
    };
    let sink = unsafe { &mut *client.cast::<Sink>() };
    sink(samples, buffer.mNumberChannels as usize);
    0
}

impl SystemTap {
    pub fn start(sink: impl FnMut(&[f32], usize) + Send + 'static) -> Result<Self> {
        let own = NSNumber::new_u32(own_process()?);
        let description = unsafe {
            CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &NSArray::from_slice(&[&*own]),
            )
        };
        unsafe {
            description.setName(&NSString::from_str("Leungo"));
            description.setPrivate(true);
            description.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
        }

        // Dropping `this` on an early return undoes the steps done so far.
        let mut this = SystemTap {
            tap: kAudioObjectUnknown,
            device: kAudioObjectUnknown,
            io_proc: None,
            sink: Box::into_raw(Box::new(Box::new(sink) as Sink)),
            rate: 0,
        };
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut this.tap) };
        check(status, "capture the system audio")?;

        let format = property(
            this.tap,
            kAudioTapPropertyFormat,
            None,
            AudioStreamBasicDescription {
                mSampleRate: 0.0,
                mFormatID: 0,
                mFormatFlags: 0,
                mBytesPerPacket: 0,
                mFramesPerPacket: 0,
                mBytesPerFrame: 0,
                mChannelsPerFrame: 0,
                mBitsPerChannel: 0,
                mReserved: 0,
            },
            "read the capture format",
        )?;
        if format.mFormatID != kAudioFormatLinearPCM
            || format.mFormatFlags & kAudioFormatFlagIsFloat == 0
            || format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
            || format.mBitsPerChannel != 32
            || format.mSampleRate < 8_000.0
        {
            bail!("unsupported capture format: {format:?}");
        }
        this.rate = format.mSampleRate.round() as u32;

        this.device = create_aggregate(&unsafe { description.UUID() }.UUIDString())?;
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                this.device,
                Some(on_input),
                this.sink.cast(),
                NonNull::from(&mut this.io_proc),
            )
        };
        check(status, "read the capture device")?;
        check(
            unsafe { AudioDeviceStart(this.device, this.io_proc) },
            "start the capture",
        )?;
        Ok(this)
    }
}

impl Drop for SystemTap {
    fn drop(&mut self) {
        unsafe {
            if self.io_proc.is_some() {
                AudioDeviceStop(self.device, self.io_proc);
                AudioDeviceDestroyIOProcID(self.device, self.io_proc);
            }
            if self.device != kAudioObjectUnknown {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if self.tap != kAudioObjectUnknown {
                AudioHardwareDestroyProcessTap(self.tap);
            }
            drop(Box::from_raw(self.sink));
        }
    }
}
