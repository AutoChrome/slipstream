//! Finding the speakers and microphones of this PC.

use slipstream_core::config::AudioDevice;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
    eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{Error, HRESULT, HSTRING, PWSTR, Result};

use crate::AudioSource;

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: only constants are passed. Without COM on this thread it fails.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn flow(source: AudioSource) -> EDataFlow {
    match source {
        AudioSource::System | AudioSource::VoiceChat => eRender,
        AudioSource::Microphone => eCapture,
    }
}

pub(crate) fn default_device(source: AudioSource) -> Result<IMMDevice> {
    // Not `eCommunications`, which would make Windows lower other sounds.
    // SAFETY: only constants are passed.
    unsafe { enumerator()?.GetDefaultAudioEndpoint(flow(source), eConsole) }
}

/// The devices that are connected and turned on. COM must run on this thread.
pub fn devices(source: AudioSource) -> Result<Vec<AudioDevice>> {
    let mut found = vec![];
    // SAFETY: only constants and valid indices are passed.
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(flow(source), DEVICE_STATE_ACTIVE)?;
        for n in 0..all.GetCount()? {
            // One can go at any moment, which should not hide the others.
            let device = all.Item(n);
            if let Ok(device) = device.and_then(|d| describe(&d))
                && device.is_valid()
            {
                found.push(device);
            }
        }
    }
    Ok(found)
}

/// The one of `devices` that the user meant. A USB device gets another ID when
/// it is plugged in elsewhere, so then its name will do, if only one has it.
pub fn pick<'a>(devices: &'a [AudioDevice], wanted: &AudioDevice) -> Option<&'a AudioDevice> {
    let by_id = devices.iter().find(|d| d.id == wanted.id);
    by_id.or_else(|| {
        let mut named = devices.iter().filter(|d| d.name == wanted.name);
        named.next().filter(|_| named.next().is_none())
    })
}

/// Fails with `ERROR_NOT_FOUND` if it is not connected.
pub(crate) fn chosen_device(source: AudioSource, wanted: &AudioDevice) -> Result<IMMDevice> {
    let all = devices(source)?;
    let not_found = || Error::from(HRESULT::from(ERROR_NOT_FOUND));
    let id = HSTRING::from(&pick(&all, wanted).ok_or_else(not_found)?.id);
    // SAFETY: the string lives through the call.
    unsafe { enumerator()?.GetDevice(&id) }
}

fn describe(device: &IMMDevice) -> Result<AudioDevice> {
    // SAFETY: the value is cleared after its text has been copied. Clearing it
    // again when it is dropped does nothing.
    let name = unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName)?;
        let name = PropVariantToStringAlloc(&value).and_then(|raw| take_text(raw));
        let _ = PropVariantClear(&mut value);
        name?
    };
    Ok(AudioDevice {
        id: id_of(device)?,
        name,
    })
}

pub(crate) fn id_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: Windows returns a string that the caller must free.
    unsafe { take_text(device.GetId()?) }
}

/// # Safety
/// `raw` must be a string from Windows that the caller has to free, and must
/// not be used again.
unsafe fn take_text(raw: PWSTR) -> Result<String> {
    // SAFETY: promised by the caller. It is copied first, and freed once.
    unsafe {
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(text?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn a_device_is_known_by_its_id_and_then_by_its_name() {
        let all = [
            device("1", "Desk"),
            device("2", "Head"),
            device("3", "Head"),
        ];
        assert_eq!(pick(&all, &device("3", "Old name")), Some(&all[2]));
        assert_eq!(pick(&all, &device("9", "Desk")), Some(&all[0]));
        // Better none than the wrong one.
        assert_eq!(pick(&all, &device("9", "Head")), None);
        assert_eq!(pick(&all, &device("9", "Gone")), None);
    }

    #[test]
    #[ignore = "needs a sound device"]
    fn connected_devices_are_listed_and_can_be_opened() {
        let _runtime = slipstream_win::MediaRuntime::new().unwrap();
        for source in [AudioSource::System, AudioSource::Microphone] {
            let all = devices(source).unwrap();
            println!("{source:?}: {}", all.len());
            for found in &all {
                assert!(!found.id.is_empty() && !found.name.is_empty());
                let opened = chosen_device(source, found).unwrap();
                assert_eq!(id_of(&opened).unwrap(), found.id);
            }
            if let Ok(default) = default_device(source) {
                let id = id_of(&default).unwrap();
                assert!(all.iter().any(|d| d.id == id));
            }
            let gone = chosen_device(source, &device("gone", "gone")).unwrap_err();
            assert_eq!(gone.code(), HRESULT::from(ERROR_NOT_FOUND));
        }
    }
}
