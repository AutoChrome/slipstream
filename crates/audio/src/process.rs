//! Hearing single applications, or everything but one, instead of a device.

use std::mem::ManuallyDrop;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::{
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioClient, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
};
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, HRESULT, IUnknown, Interface, Ref, Result, implement};

/// Windows normally answers at once.
const PATIENCE: Duration = Duration::from_secs(3);

/// Tells the waiting thread that Windows has finished.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Finished(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Finished_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        // Nobody listens any more if it took too long.
        let _ = self.0.send(());
        Ok(())
    }
}

/// Hears a process and those it has started, on whichever device they play. Or,
/// with `is_only` unset, everything except those.
pub(crate) fn listen_to(process: u32, is_only: bool) -> Result<IAudioClient> {
    let mode = if is_only {
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
    } else {
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
    };
    let mut wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: process,
                ProcessLoopbackMode: mode,
            },
        },
    };
    let blob = BLOB {
        cbSize: size_of_val(&wanted) as u32,
        pBlobData: (&raw mut wanted).cast(),
    };
    // Never cleared, as the blob belongs to this function and not to COM.
    let wanted = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 { blob },
                ..Default::default()
            }),
        },
    });
    let (sender, finished) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Finished(sender).into();
    // SAFETY: Windows copies the parameters during the call, and holds its own
    // reference to the handler.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*wanted),
            &handler,
        )?
    };
    finished
        .recv_timeout(PATIENCE)
        .map_err(|_| Error::from(E_FAIL))?;
    let (mut result, mut client) = (HRESULT(0), None::<IUnknown>);
    // SAFETY: both outputs are writable.
    unsafe { operation.GetActivateResult(&mut result, &mut client)? };
    result.ok()?;
    client.ok_or_else(|| Error::from(E_FAIL))?.cast()
}
