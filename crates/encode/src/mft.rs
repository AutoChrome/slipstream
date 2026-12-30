use std::mem::ManuallyDrop;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_win::{Device, Nv12Texture};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, IUnknownImpl, Interface, PWSTR, Ref, Result as WinResult, implement};

use crate::EncodeError;

/// Longest wait for the encoder before treating it as hung. Frames normally
/// take a few milliseconds.
const RESPONSE_LIMIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSettings {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    /// Nominal rate, used for rate control. Real frame times may vary.
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// One encoded frame, as Annex B.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub pts: Ticks,
    pub duration: Ticks,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    NeedInput,
    HaveOutput,
    Drained,
}

struct SharedGenerator(IMFMediaEventGenerator);

// SAFETY: Media Foundation requires event generators to be free-threaded, since
// it completes requests on its own work queue threads. This one is only used
// for `BeginGetEvent` and `EndGetEvent`.
unsafe impl Send for SharedGenerator {}
// SAFETY: as above.
unsafe impl Sync for SharedGenerator {}

/// Forwards the encoder's events to a channel, then wakes the owner. This runs
/// on a Media Foundation thread, so nothing here waits or touches frames.
#[implement(IMFAsyncCallback)]
struct EventForwarder {
    events: SharedGenerator,
    sender: Sender<WinResult<Event>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl EventForwarder {
    #[allow(non_upper_case_globals)] // The names Windows gives its events.
    fn receive(&self, result: Ref<IMFAsyncResult>) -> WinResult<Option<Event>> {
        // SAFETY: `result` is the one Media Foundation passed for this request,
        // and it is completed exactly once.
        let (kind, status) = unsafe {
            let event = self.events.0.EndGetEvent(result.ok()?)?;
            (event.GetType()?, event.GetStatus()?)
        };
        status.ok()?;
        Ok(match MF_EVENT_TYPE(kind as i32) {
            METransformNeedInput => Some(Event::NeedInput),
            METransformHaveOutput => Some(Event::HaveOutput),
            METransformDrainComplete => Some(Event::Drained),
            _ => None,
        })
    }
}

impl IMFAsyncCallback_Impl for EventForwarder_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> WinResult<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into()) // Use the defaults.
    }

    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> WinResult<()> {
        let event = self.receive(result);
        let failed = event.is_err();
        if let Some(message) = event.transpose() {
            // The receiver only goes away when the encoder is being dropped.
            let _ = self.sender.send(message);
            (self.wake)();
        }
        if !failed {
            let callback: IMFAsyncCallback = self.to_interface();
            // SAFETY: both interfaces are valid. Only one request is pending at
            // a time, because the previous one has just completed.
            if let Err(e) = unsafe { self.events.0.BeginGetEvent(&callback, None) } {
                let _ = self.sender.send(Err(e));
                (self.wake)();
            }
        }
        Ok(())
    }
}

/// A hardware encoder running on the same GPU as the frames it is given, so
/// no pixel data passes through the CPU.
pub struct VideoEncoder {
    transform: IMFTransform,
    events: Receiver<WinResult<Event>>,
    codec_api: ICodecAPI,
    activate: IMFActivate,
    // The transform uses this for as long as it exists.
    _manager: IMFDXGIDeviceManager,
    settings: VideoSettings,
    name: String,
    refused: Vec<&'static str>,
    /// Frames the encoder has asked for but not yet been given.
    wanted: u32,
    drained: bool,
}

fn step<T>(step: &'static str, r: WinResult<T>) -> Result<T, EncodeError> {
    r.map_err(|source| EncodeError::Rejected { step, source })
}

/// Media Foundation packs pairs of values into 64 bits.
fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

impl VideoEncoder {
    /// Opens the GPU's own encoder. The calling thread must hold a
    /// [`slipstream_win::MediaRuntime`] for the encoder's whole life.
    ///
    /// `wake` is called from another thread whenever [`Self::pump`] has work to
    /// do. It must return quickly.
    pub fn new(
        device: &Device,
        settings: VideoSettings,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, EncodeError> {
        let activate = find_encoder(device, settings.codec)?;
        let name = friendly_name(&activate);
        // SAFETY: `activate` is valid and creates an IMFTransform by definition.
        let transform: IMFTransform = step("activation", unsafe { activate.ActivateObject() })?;
        let manager = step("the Direct3D device", device.manager())?;

        // SAFETY: every call is made on valid interfaces with arguments that
        // outlive it. `manager` is stored in `Self`, so the pointer given to
        // SET_D3D_MANAGER stays valid (the transform also takes a reference).
        unsafe {
            let attributes = transform.GetAttributes()?;
            // Hardware encoders are asynchronous and locked until this is set.
            step(
                "async mode",
                attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1),
            )?;
            // Only a hint, so failure is harmless.
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            step(
                "the Direct3D device",
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize),
            )?;
        }

        let codec_api: ICodecAPI = transform.cast()?;
        let refused = configure(&codec_api, &settings);

        let output = media_type(&settings, true)?;
        let input = media_type(&settings, false)?;
        // SAFETY: stream 0 exists on every encoder, and both types are complete.
        // The output type must be set first.
        unsafe {
            step("the output format", transform.SetOutputType(0, &output, 0))?;
            step("the input format", transform.SetInputType(0, &input, 0))?;
            step(
                "streaming",
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0),
            )?;
            step(
                "streaming",
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0),
            )?;
        }

        let (sender, events) = mpsc::channel();
        let generator: IMFMediaEventGenerator = transform.cast()?;
        let forwarder: IMFAsyncCallback = EventForwarder {
            events: SharedGenerator(generator.clone()),
            sender,
            wake: Box::new(wake),
        }
        .into();
        // SAFETY: both interfaces are valid. The generator keeps a reference to
        // the callback until shutdown, which `drop` triggers.
        unsafe { generator.BeginGetEvent(&forwarder, None)? };

        Ok(Self {
            events,
            transform,
            codec_api,
            activate,
            _manager: manager,
            settings,
            name,
            refused,
            wanted: 0,
            drained: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Optional settings that this driver did not accept.
    pub fn refused_settings(&self) -> &[&'static str] {
        &self.refused
    }

    /// Whether [`Self::submit`] can take a frame now.
    pub fn is_ready(&self) -> bool {
        self.wanted > 0
    }

    /// Handles everything the encoder has signalled so far, without waiting.
    pub fn pump(&mut self, sink: &mut impl FnMut(EncodedFrame)) -> Result<(), EncodeError> {
        while let Ok(event) = self.events.try_recv() {
            self.handle(event?, sink)?;
        }
        Ok(())
    }

    /// Submits a frame. The texture must not be written to until its encoded
    /// frame has been delivered; frames come out in the order they went in.
    pub fn submit(
        &mut self,
        texture: &Nv12Texture,
        pts: Ticks,
        duration: Ticks,
        force_keyframe: bool,
    ) -> Result<(), EncodeError> {
        if texture.size() != (self.settings.width, self.settings.height) {
            return Err(EncodeError::WrongSize);
        }
        if !self.is_ready() {
            return Err(EncodeError::Busy);
        }
        if force_keyframe {
            // SAFETY: the key and value live through the call.
            let set = unsafe {
                self.codec_api
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))
            };
            step("a keyframe request", set)?;
        }
        // SAFETY: the buffer holds its own reference to the texture, index 0 is
        // its only subresource, and all interfaces are valid.
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture.raw(), 0, false)?;
            // Encoders treat a zero length as an empty frame.
            let length = buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
            buffer.SetCurrentLength(length)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts.0)?;
            sample.SetSampleDuration(duration.0)?;
            step("a frame", self.transform.ProcessInput(0, &sample, 0))?;
        }
        self.wanted -= 1;
        Ok(())
    }

    /// Waits until the encoder can take another frame.
    pub fn wait_until_ready(
        &mut self,
        sink: &mut impl FnMut(EncodedFrame),
    ) -> Result<(), EncodeError> {
        self.pump_until(sink, Self::is_ready)
    }

    /// Waits for every submitted frame to come out.
    pub fn finish(mut self, sink: &mut impl FnMut(EncodedFrame)) -> Result<(), EncodeError> {
        // SAFETY: these messages take no pointer.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        self.pump_until(sink, |s| s.drained)
    }

    fn pump_until(
        &mut self,
        sink: &mut impl FnMut(EncodedFrame),
        done: impl Fn(&Self) -> bool,
    ) -> Result<(), EncodeError> {
        while !done(self) {
            let event = self
                .events
                .recv_timeout(RESPONSE_LIMIT)
                .map_err(|_| EncodeError::Timeout)?;
            self.handle(event?, sink)?;
        }
        Ok(())
    }

    fn handle(
        &mut self,
        event: Event,
        sink: &mut impl FnMut(EncodedFrame),
    ) -> Result<(), EncodeError> {
        match event {
            Event::NeedInput => self.wanted += 1,
            Event::Drained => self.drained = true,
            Event::HaveOutput => {
                if let Some(frame) = self.take_output()? {
                    sink(frame);
                }
            }
        }
        Ok(())
    }

    fn take_output(&mut self) -> Result<Option<EncodedFrame>, EncodeError> {
        // SAFETY: stream 0 exists.
        let info = unsafe { self.transform.GetOutputStreamInfo(0)? };
        let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
        let ours = if provides_samples {
            None
        } else {
            // SAFETY: creates and joins two fresh objects.
            unsafe {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
                Some(sample)
            }
        };
        let mut output = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(ours),
            ..Default::default()
        }];
        let mut status = 0;
        // SAFETY: `output` and `status` are valid for writes during the call.
        let result = unsafe { self.transform.ProcessOutput(0, &mut output, &mut status) };
        let [output] = output;
        // Take back ownership of both fields, so nothing leaks on any path.
        let sample = ManuallyDrop::into_inner(output.pSample);
        drop(ManuallyDrop::into_inner(output.pEvents));

        match result {
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // SAFETY: type 0 is always the encoder's preferred format.
                unsafe {
                    let new_type = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &new_type, 0)?;
                }
                return Ok(None);
            }
            r => r?,
        }
        let Some(sample) = sample else {
            return Ok(None);
        };
        // SAFETY: `sample` was filled by the encoder and is valid.
        unsafe {
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            Ok(Some(EncodedFrame {
                pts: Ticks(sample.GetSampleTime()?),
                duration: Ticks(sample.GetSampleDuration().unwrap_or(0)),
                keyframe,
                data: read_buffer(&sample.ConvertToContiguousBuffer()?)?,
            }))
        }
    }

    /// The parameter sets, once the encoder has published them. Some drivers
    /// only include them in keyframes, in which case this is `None`.
    pub fn stream_header(&self) -> Option<Vec<u8>> {
        // SAFETY: the blob is read into a buffer of exactly the reported size.
        unsafe {
            let current = self.transform.GetOutputCurrentType(0).ok()?;
            let size = current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
            let mut header = vec![0; size as usize];
            current
                .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)
                .ok()?;
            Some(header)
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        // SAFETY: both objects are still valid. Hardware encoder sessions are
        // limited, so they are released now rather than at the last reference.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            // Also ends the pending event request, which frees the forwarder.
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

fn read_buffer(buffer: &IMFMediaBuffer) -> WinResult<Vec<u8>> {
    let mut start = std::ptr::null_mut();
    let mut len = 0;
    // SAFETY: after a successful `Lock`, `start` points to `len` initialised
    // bytes until `Unlock`. The copy finishes before then.
    unsafe {
        buffer.Lock(&mut start, None, Some(&mut len))?;
        let data = if start.is_null() {
            vec![]
        } else {
            std::slice::from_raw_parts(start, len as usize).to_vec()
        };
        buffer.Unlock()?;
        Ok(data)
    }
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    }
}

/// Finds a hardware encoder that belongs to this GPU, not just any GPU.
fn find_encoder(device: &Device, codec: Codec) -> Result<IMFActivate, EncodeError> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let mut attributes = None;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0;
    let luid = device.luid();
    // The attribute holds the LUID exactly as it is laid out in memory.
    let mut luid_bytes = luid.LowPart.to_ne_bytes().to_vec();
    luid_bytes.extend(luid.HighPart.to_ne_bytes());
    // SAFETY: all pointers are to live locals. On success `list` is an array of
    // `count` owned interfaces allocated with CoTaskMemAlloc: each is moved out
    // exactly once, then the array itself is freed.
    let found: Vec<IMFActivate> = unsafe {
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes: IMFAttributes = attributes.ok_or(EncodeError::NoEncoder)?;
        attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid_bytes)?;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&output),
            &attributes,
            &mut list,
            &mut count,
        )?;
        if list.is_null() {
            return Err(EncodeError::NoEncoder);
        }
        let found = (0..count as usize)
            .filter_map(|i| list.add(i).read())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        found
    };
    found.into_iter().next().ok_or(EncodeError::NoEncoder)
}

fn friendly_name(activate: &IMFActivate) -> String {
    let mut text = PWSTR::null();
    let mut len = 0;
    // SAFETY: on success `text` is a terminated string we must free, and it is
    // copied before that.
    unsafe {
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len)
            .is_err()
        {
            return "unnamed encoder".into();
        }
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.as_ptr().cast()));
        name
    }
}

fn media_type(s: &VideoSettings, output: bool) -> WinResult<IMFMediaType> {
    // SAFETY: only sets values on a new object; the keys are constants.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(s.width, s.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(s.fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // What the scaler produces. Without these, players guess the colours.
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        if output {
            t.SetGUID(&MF_MT_SUBTYPE, &subtype(s.codec))?;
            t.SetUINT32(&MF_MT_AVG_BITRATE, s.bitrate_kbps * 1000)?;
            let profile = match s.codec {
                Codec::H264 => eAVEncH264VProfile_High.0,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0,
            };
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
        } else {
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        }
        Ok(t)
    }
}

/// Applies the settings the buffer depends on. Drivers differ in what they
/// accept, so refusals are reported, and the results are checked by testing.
fn configure(api: &ICodecAPI, s: &VideoSettings) -> Vec<&'static str> {
    // A constant bitrate makes RAM use predictable.
    let settings: [(&str, &GUID, VARIANT); 5] = [
        (
            "constant bitrate",
            &CODECAPI_AVEncCommonRateControlMode,
            VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
        ),
        (
            "mean bitrate",
            &CODECAPI_AVEncCommonMeanBitRate,
            VARIANT::from(s.bitrate_kbps * 1000),
        ),
        // Keyframes are requested by time, once a second. This is a backstop.
        (
            "GOP length",
            &CODECAPI_AVEncMPVGOPSize,
            VARIANT::from(s.fps * 10),
        ),
        // Without B-frames, frames are stored in the order they are shown.
        (
            "no B-frames",
            &CODECAPI_AVEncMPVDefaultBPictureCount,
            VARIANT::from(0u32),
        ),
        (
            "low latency",
            &CODECAPI_AVLowLatencyMode,
            VARIANT::from(true),
        ),
    ];
    settings
        .iter()
        // SAFETY: the key and value live through the call.
        .filter(|(_, key, value)| unsafe { api.SetValue(*key, value) }.is_err())
        .map(|(name, ..)| *name)
        .collect()
}
