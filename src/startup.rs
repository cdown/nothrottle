//! Task Manager leaves the Run entry in place when it disables a startup program.
//! It records the choice separately in `StartupApproved`.

#![expect(
    unsafe_code,
    reason = "read and write the current user's registry values"
)]

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APPROVED: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const NAME: PCWSTR = w!("nothrottle.exe");

pub fn is_enabled() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let expected = command(&exe);
    // A longer command can't match. Leave room for the terminating nul.
    let len = expected.encode_wide().count();
    let mut run = vec![0u16; len + 1];
    let mut size =
        u32::try_from(size_of_val(run.as_slice())).expect("BUG: Run buffer exceeds a DWORD");
    // SAFETY: size is the capacity of run in bytes. The key and value names are nul-terminated.
    let got = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(run.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    };
    if got.is_err() || !OsString::from_wide(&run[..len]).eq_ignore_ascii_case(&expected) {
        return false;
    }

    let mut approved = [0u8; 12];
    let mut size = u32::try_from(approved.len()).expect("BUG: approval buffer exceeds a DWORD");
    // SAFETY: approved holds size bytes and the key and value names are nul-terminated.
    let got = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED,
            NAME,
            RRF_RT_REG_BINARY,
            None,
            Some(approved.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    };
    got.is_err() || is_allowed(approved[0])
}

fn check_delete(status: WIN32_ERROR) -> Result<()> {
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        Ok(())
    } else {
        status.ok()
    }
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        let exe = std::env::current_exe()?;
        let command = HSTRING::from(command(&exe));
        let bytes = u32::try_from((command.len() + 1) * size_of::<u16>())
            .expect("BUG: executable path exceeds the Windows command line limit");
        // SAFETY: The names are static. command owns the UTF-16 buffer, including its
        // terminating nul, until RegSetKeyValueW copies all bytes.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                bytes,
            )
        }
        .ok()?;
    } else {
        // SAFETY: Both names are static nul-terminated strings.
        check_delete(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) })?;
    }
    // Don't clear Task Manager's disabled state if changing the Run entry failed.
    // SAFETY: Both names are static nul-terminated strings.
    check_delete(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME) })
}

fn command(exe: &Path) -> OsString {
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\" --tray");
    command
}

// Task Manager uses 2 for enabled and 3 for disabled. An empty value leaves
// the first byte zero and doesn't disable startup.
const fn is_allowed(state: u8) -> bool {
    state & 1 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_a_missing_entry_succeeds() {
        assert!(check_delete(ERROR_FILE_NOT_FOUND).is_ok());
        assert!(check_delete(ERROR_PATH_NOT_FOUND).is_ok());
        assert!(check_delete(windows::Win32::Foundation::ERROR_ACCESS_DENIED).is_err());
    }

    #[test]
    fn startup_quotes_paths_with_spaces_and_opens_in_the_tray() {
        assert_eq!(
            command(Path::new("C:\\Program Files\\nothrottle\\nothrottle.exe")),
            "\"C:\\Program Files\\nothrottle\\nothrottle.exe\" --tray"
        );
    }

    #[test]
    fn startup_preserves_unpaired_surrogates_in_the_path() {
        let path = OsString::from_wide(&[0xd800]);
        let cmd = command(Path::new(&path));
        assert_eq!(cmd.encode_wide().nth(1), Some(0xd800));
    }

    #[test]
    fn task_manager_can_disable_a_run_entry() {
        assert!(is_allowed(2));
        assert!(!is_allowed(3));
        assert!(is_allowed(0));
    }
}
