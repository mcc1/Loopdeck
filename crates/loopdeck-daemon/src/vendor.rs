//! Notices when Logitech's background service keeps the Live S serial port to itself.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

pub const SERVICE_EXE: &str = "LogiPluginService.exe";

pub fn is_running(exe_name: &str) -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more && !found {
            let len = entry.szExeFile.iter().position(|&c| c == 0);
            let name = &entry.szExeFile[..len.unwrap_or(entry.szExeFile.len())];
            found = String::from_utf16_lossy(name).eq_ignore_ascii_case(exe_name);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::is_running;

    #[test]
    fn finds_a_running_program_by_name_only() {
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_str().unwrap();
        assert!(is_running(&own.to_uppercase()));
        assert!(!is_running("loopdeck-no-such-program.exe"));
    }
}
