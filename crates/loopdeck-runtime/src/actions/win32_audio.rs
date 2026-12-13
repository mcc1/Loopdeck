//! WASAPI COM helpers for master volume/mute (output or input endpoint), per-process audio
//! session volume/mute, and `.wav` playback.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr;

    use windows::core::{Interface, GUID, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, EDataFlow, IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2,
        IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // S_OK (0) or S_FALSE (1) means we initialized COM on this thread.
            // RPC_E_CHANGED_MODE (0x80010106) means COM is already initialized with STA, which still works.
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr.0 == 0x80010106u32 as i32 {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn default_device(flow: EDataFlow) -> Result<IMMDevice, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator): {e}"))?;
        unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
            .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))
    }

    fn default_render_device() -> Result<IMMDevice, String> {
        default_device(eRender)
    }

    fn step_endpoint_volume(flow: EDataFlow, delta: f32) -> Result<(), String> {
        let _com = ComGuard::init()?;
        let device = default_device(flow)?;
        let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioEndpointVolume): {e}"))?;

        let current = unsafe { endpoint.GetMasterVolumeLevelScalar() }
            .map_err(|e| format!("GetMasterVolumeLevelScalar: {e}"))?;
        let next = (current + delta).clamp(0.0, 1.0);
        unsafe { endpoint.SetMasterVolumeLevelScalar(next, ptr::null::<GUID>() as *const GUID) }
            .map_err(|e| format!("SetMasterVolumeLevelScalar: {e}"))?;
        Ok(())
    }

    fn toggle_endpoint_mute(flow: EDataFlow) -> Result<(), String> {
        let _com = ComGuard::init()?;
        let device = default_device(flow)?;
        let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioEndpointVolume): {e}"))?;

        let muted = unsafe { endpoint.GetMute() }.map_err(|e| format!("GetMute: {e}"))?;
        unsafe { endpoint.SetMute(!muted.as_bool(), ptr::null::<GUID>() as *const GUID) }
            .map_err(|e| format!("SetMute: {e}"))?;
        Ok(())
    }

    pub fn step_master_volume(delta: f32) -> Result<(), String> {
        step_endpoint_volume(eRender, delta)
    }

    pub fn toggle_master_mute() -> Result<(), String> {
        toggle_endpoint_mute(eRender)
    }

    pub fn step_input_volume(delta: f32) -> Result<(), String> {
        step_endpoint_volume(eCapture, delta)
    }

    pub fn toggle_input_mute() -> Result<(), String> {
        toggle_endpoint_mute(eCapture)
    }

    /// Plays a `.wav` file asynchronously (returns immediately; a later sound replaces it).
    pub fn play_sound(path: &str) -> Result<(), String> {
        use windows::core::HSTRING;
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};

        if !Path::new(path).is_file() {
            return Err(format!("sound file not found: {path}"));
        }
        let file = HSTRING::from(path);
        let ok = unsafe { PlaySoundW(&file, None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT) };
        if ok.as_bool() {
            Ok(())
        } else {
            Err(format!("PlaySoundW failed for '{path}'"))
        }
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
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        let _ = unsafe { CloseHandle(handle) };
        ok.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    fn with_matching_app_sessions<F>(target_process: &str, mut f: F) -> Result<usize, String>
    where
        F: FnMut(&ISimpleAudioVolume) -> Result<(), String>,
    {
        let _com = ComGuard::init()?;
        let device = default_render_device()?;
        let manager: IAudioSessionManager2 = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioSessionManager2): {e}"))?;
        let enumerator: IAudioSessionEnumerator = unsafe { manager.GetSessionEnumerator() }
            .map_err(|e| format!("GetSessionEnumerator: {e}"))?;
        let count = unsafe { enumerator.GetCount() }.map_err(|e| format!("GetCount: {e}"))?;

        let target_norm = target_process.trim().to_ascii_lowercase();
        let target_stem = target_norm.strip_suffix(".exe").unwrap_or(&target_norm);
        let mut matched = 0usize;

        for idx in 0..count {
            let Ok(ctrl) = (unsafe { enumerator.GetSession(idx) }) else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = (unsafe { ctrl2.GetProcessId() }) else {
                continue;
            };
            let Some(name) = process_basename(pid) else {
                continue;
            };
            let name_norm = name.to_ascii_lowercase();
            let name_stem = name_norm.strip_suffix(".exe").unwrap_or(&name_norm);
            if name_norm == target_norm || name_stem == target_stem {
                if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                    f(&vol)?;
                    matched += 1;
                }
            }
        }
        Ok(matched)
    }

    pub fn step_app_volume(target_process: &str, delta: f32) -> Result<(), String> {
        let _ = with_matching_app_sessions(target_process, |vol| {
            let current =
                unsafe { vol.GetMasterVolume() }.map_err(|e| format!("GetMasterVolume: {e}"))?;
            let next = (current + delta).clamp(0.0, 1.0);
            unsafe { vol.SetMasterVolume(next, ptr::null::<GUID>() as *const GUID) }
                .map_err(|e| format!("SetMasterVolume: {e}"))?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn toggle_app_mute(target_process: &str) -> Result<(), String> {
        let mut desired_mute: Option<bool> = None;
        let _ = with_matching_app_sessions(target_process, |vol| {
            let next = match desired_mute {
                Some(v) => v,
                None => {
                    let cur = unsafe { vol.GetMute() }.map_err(|e| format!("GetMute: {e}"))?;
                    let toggled = !cur.as_bool();
                    desired_mute = Some(toggled);
                    toggled
                }
            };
            unsafe { vol.SetMute(next, ptr::null::<GUID>() as *const GUID) }
                .map_err(|e| format!("SetMute: {e}"))?;
            Ok(())
        })?;
        Ok(())
    }

    // Keep unused import warning silent if `c_void` is not directly referenced.
    const _: usize = size_of_ptr_helper();
    const fn size_of_ptr_helper() -> usize {
        std::mem::size_of::<*const c_void>()
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn step_master_volume(_delta: f32) -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }

    pub fn toggle_master_mute() -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }

    pub fn step_input_volume(_delta: f32) -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }

    pub fn toggle_input_mute() -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }

    pub fn play_sound(_path: &str) -> Result<(), String> {
        Err("sound playback is only available on Windows".to_owned())
    }

    pub fn step_app_volume(_target_process: &str, _delta: f32) -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }

    pub fn toggle_app_mute(_target_process: &str) -> Result<(), String> {
        Err("WASAPI audio control is only available on Windows".to_owned())
    }
}

pub use imp::{
    play_sound, step_app_volume, step_input_volume, step_master_volume, toggle_app_mute,
    toggle_input_mute, toggle_master_mute,
};

/// True when `path` ends in `.wav` (case-insensitive); the only format `play_sound` accepts.
pub fn is_wav_path(path: &str) -> bool {
    std::path::Path::new(path.trim())
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_extension_check() {
        assert!(is_wav_path("C:\\sounds\\ding.wav"));
        assert!(is_wav_path("x.WAV"));
        assert!(!is_wav_path("x.mp3"));
        assert!(!is_wav_path("wav"));
        assert!(!is_wav_path(""));
    }
}
