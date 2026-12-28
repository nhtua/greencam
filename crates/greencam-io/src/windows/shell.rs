//! Windows subprocess hygiene and fatal error dialog (M8 spec §7.2–§7.3; Task 13).

use std::os::windows::process::CommandExt;
use std::process::Command;

/// Win32 process creation flag suppressing console windows for subprocesses
/// spawned from the GUI binary (M8 spec §7.2).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn configure_background_command(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(feature = "desktop-shell")]
#[allow(unsafe_code)]
pub(crate) fn show_fatal_error(title: &str, message: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let wide_title = to_wide_null(title);
    let wide_message = to_wide_null(message);

    // SAFETY: `wide_title` and `wide_message` are valid NUL-terminated UTF-16
    // slices that outlive the synchronous `MessageBoxW` call. Passing `None`
    // for `hwnd` shows an unowned modal dialog before the Studio window exists.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR::from_raw(wide_message.as_ptr()),
            PCWSTR::from_raw(wide_title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(feature = "desktop-shell")]
fn to_wide_null(value: &str) -> Vec<u16> {
    value
        .encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(all(test, feature = "desktop-shell"))]
mod tests {
    use super::to_wide_null;

    #[test]
    fn to_wide_null_terminates_and_strips_interior_nuls() {
        assert_eq!(to_wide_null(""), vec![0]);
        assert_eq!(
            to_wide_null("A\0B"),
            vec![u16::from(b'A'), u16::from(b'B'), 0]
        );
    }
}
