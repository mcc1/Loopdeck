//! Thin WASAPI wrappers: per-application sessions on the default render endpoint, plus the
//! master output and default microphone endpoint volumes. No decision logic lives here and
//! nothing in this file is called from unit tests (they must not touch the audio stack).

/// Master output or default microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Output,
    Mic,
}

/// Volume (0.0..=1.0) and mute state of an endpoint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndpointState {
    pub volume: f32,
    pub muted: bool,
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr;

    use windows::core::{Interface, GUID, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, AudioSessionStateExpired, IAudioSessionControl2,
        IAudioSessionEnumerator, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
        ISimpleAudioVolume, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::{Endpoint, EndpointState};
    use crate::model::{display_name, sort_sessions, SessionInfo};

    /// Initialises COM for this thread once (multithreaded apartment).
    pub fn init_com() -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // S_OK / S_FALSE: initialised; RPC_E_CHANGED_MODE: already initialised differently (fine).
        if hr.is_ok() || hr.0 == 0x8001_0106u32 as i32 {
            Ok(())
        } else {
            Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
        }
    }

    fn device(endpoint: Endpoint) -> Result<IMMDevice, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        let flow = match endpoint {
            Endpoint::Output => eRender,
            Endpoint::Mic => eCapture,
        };
        unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
            .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))
    }

    fn endpoint_volume(endpoint: Endpoint) -> Result<IAudioEndpointVolume, String> {
        unsafe { device(endpoint)?.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioEndpointVolume): {e}"))
    }

    pub fn endpoint_state(endpoint: Endpoint) -> Option<EndpointState> {
        let ev = endpoint_volume(endpoint).ok()?;
        let volume = unsafe { ev.GetMasterVolumeLevelScalar() }.ok()?;
        let muted = unsafe { ev.GetMute() }.ok()?.as_bool();
        Some(EndpointState { volume, muted })
    }

    pub fn set_endpoint_volume(endpoint: Endpoint, scalar: f32) -> Result<(), String> {
        let ev = endpoint_volume(endpoint)?;
        unsafe { ev.SetMasterVolumeLevelScalar(scalar.clamp(0.0, 1.0), ptr::null::<GUID>()) }
            .map_err(|e| format!("SetMasterVolumeLevelScalar: {e}"))
    }

    pub fn set_endpoint_mute(endpoint: Endpoint, muted: bool) -> Result<(), String> {
        let ev = endpoint_volume(endpoint)?;
        unsafe { ev.SetMute(muted, ptr::null::<GUID>()) }.map_err(|e| format!("SetMute: {e}"))
    }

    fn process_basename(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let handle: HANDLE =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        };
        let _ = unsafe { CloseHandle(handle) };
        ok.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    fn take_pwstr(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
        s
    }

    fn enumerator() -> Result<IAudioSessionEnumerator, String> {
        let manager: IAudioSessionManager2 = unsafe { device(Endpoint::Output)?.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioSessionManager2): {e}"))?;
        unsafe { manager.GetSessionEnumerator() }.map_err(|e| format!("GetSessionEnumerator: {e}"))
    }

    /// Calls `f` for each live (non-expired) session with its info and volume control.
    fn for_each_session<F>(mut f: F) -> Result<(), String>
    where
        F: FnMut(SessionInfo, &ISimpleAudioVolume) -> bool,
    {
        let sessions = enumerator()?;
        let count = unsafe { sessions.GetCount() }.map_err(|e| format!("GetCount: {e}"))?;
        for i in 0..count {
            let Ok(ctrl) = (unsafe { sessions.GetSession(i) }) else {
                continue;
            };
            if unsafe { ctrl.GetState() }.is_ok_and(|s| s == AudioSessionStateExpired) {
                continue;
            }
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
            let is_system = unsafe { ctrl2.IsSystemSoundsSession() }.0 == 0;
            let name = if is_system {
                "System".to_owned()
            } else {
                match process_basename(pid) {
                    Some(n) => display_name(&n),
                    None => {
                        let shown = unsafe { ctrl.GetDisplayName() }.map(take_pwstr).unwrap_or_default();
                        if shown.is_empty() || shown.starts_with('@') {
                            format!("pid {pid}")
                        } else {
                            shown
                        }
                    }
                }
            };
            let key = unsafe { ctrl2.GetSessionInstanceIdentifier() }
                .map(take_pwstr)
                .unwrap_or_default();
            if key.is_empty() {
                continue;
            }
            let volume = unsafe { vol.GetMasterVolume() }.unwrap_or(0.0);
            let muted = unsafe { vol.GetMute() }.map(|b| b.as_bool()).unwrap_or(false);
            let info = SessionInfo { key, name, pid, volume, muted };
            if !f(info, &vol) {
                break;
            }
        }
        Ok(())
    }

    pub fn list_sessions() -> Vec<SessionInfo> {
        let mut out = Vec::new();
        let _ = for_each_session(|info, _| {
            out.push(info);
            true
        });
        sort_sessions(&mut out);
        out
    }

    pub fn set_session_volume(key: &str, scalar: f32) -> Result<(), String> {
        let mut result = Err(format!("session '{key}' not found"));
        for_each_session(|info, vol| {
            if info.key != key {
                return true;
            }
            result = unsafe { vol.SetMasterVolume(scalar.clamp(0.0, 1.0), ptr::null::<GUID>()) }
                .map_err(|e| format!("SetMasterVolume: {e}"));
            false
        })?;
        result
    }

    pub fn set_session_mute(key: &str, muted: bool) -> Result<(), String> {
        let mut result = Err(format!("session '{key}' not found"));
        for_each_session(|info, vol| {
            if info.key != key {
                return true;
            }
            result = unsafe { vol.SetMute(muted, ptr::null::<GUID>()) }.map_err(|e| format!("SetMute: {e}"));
            false
        })?;
        result
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Endpoint, EndpointState};
    use crate::model::SessionInfo;

    pub fn init_com() -> Result<(), String> {
        Err("windows only".to_owned())
    }
    pub fn endpoint_state(_: Endpoint) -> Option<EndpointState> {
        None
    }
    pub fn set_endpoint_volume(_: Endpoint, _: f32) -> Result<(), String> {
        Err("windows only".to_owned())
    }
    pub fn set_endpoint_mute(_: Endpoint, _: bool) -> Result<(), String> {
        Err("windows only".to_owned())
    }
    pub fn list_sessions() -> Vec<SessionInfo> {
        Vec::new()
    }
    pub fn set_session_volume(_: &str, _: f32) -> Result<(), String> {
        Err("windows only".to_owned())
    }
    pub fn set_session_mute(_: &str, _: bool) -> Result<(), String> {
        Err("windows only".to_owned())
    }
}

pub use imp::{
    endpoint_state, init_com, list_sessions, set_endpoint_mute, set_endpoint_volume,
    set_session_mute, set_session_volume,
};
