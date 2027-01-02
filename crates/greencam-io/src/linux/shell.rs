//! Linux desktop-shell appearance and accessibility probes via
//! `org.freedesktop.portal.Settings` (`gdbus`, zero new crates, non-blocking).

#![forbid(unsafe_code)]

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::shell::{SystemAccessibility, SystemAppearance};

const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const MAX_PROBE_BYTES: u64 = 1024;

/// Query `org.freedesktop.portal.Settings` `ReadOne("org.freedesktop.appearance", "color-scheme")`.
///
/// Portal contract: `1` = prefer dark, `0` = no preference, `2` = prefer light.
/// Returns `SystemAppearance::Light` immediately when no D-Bus session is active
/// or on any error/timeout.
pub(crate) fn query_system_appearance() -> SystemAppearance {
    let Some(output) = read_portal_setting("org.freedesktop.appearance", "color-scheme") else {
        return SystemAppearance::Light;
    };
    parse_portal_color_scheme(&output)
}

/// Query `org.gnome.desktop.interface` `enable-animations` via the settings portal
/// (falling back to `gsettings` when available).
///
/// `false` maps to `reduce_motion = true`. Returns `SystemAccessibility::default()`
/// immediately when no D-Bus session is active or on any error/timeout.
pub(crate) fn query_system_accessibility() -> SystemAccessibility {
    let parsed = read_portal_setting("org.gnome.desktop.interface", "enable-animations")
        .and_then(|out| parse_portal_enable_animations(&out))
        .or_else(read_gsettings_enable_animations);
    accessibility_from_enable_animations(parsed)
}

/// Parse a `gdbus` / GVariant response for `org.freedesktop.appearance` `color-scheme`.
///
/// Per the XDG Desktop Portal spec: `1` is `Dark`; `0`, `2`, or any unrecognized
/// value falls back to `Light`.
pub(crate) fn parse_portal_color_scheme(raw: &str) -> SystemAppearance {
    match extract_variant_token(raw).parse::<u32>() {
        Ok(1) => SystemAppearance::Dark,
        _ => SystemAppearance::Light,
    }
}

/// Parse a `gdbus` / GVariant or `gsettings` response for `enable-animations`.
pub(crate) fn parse_portal_enable_animations(raw: &str) -> Option<bool> {
    match extract_variant_token(raw) {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub(crate) fn accessibility_from_enable_animations(
    enable_animations: Option<bool>,
) -> SystemAccessibility {
    SystemAccessibility {
        reduce_transparency: false,
        reduce_motion: enable_animations == Some(false),
    }
}

fn extract_variant_token(raw: &str) -> &str {
    let mut s = raw
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '<' | '>' | ',' | ' ' | '\t' | '\r' | '\n'));
    for _ in 0..4 {
        let trimmed = strip_type_prefix(s);
        if trimmed == s {
            break;
        }
        s = trimmed.trim();
    }
    s
}

fn strip_type_prefix(s: &str) -> &str {
    const PREFIXES: &[&str] = &[
        "variant ", "uint32 ", "int32 ", "uint16 ", "int16 ", "byte ", "boolean ", "@u ", "@i ",
        "@y ", "@b ", "@v ",
    ];
    for prefix in PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest;
        }
    }
    s
}

fn has_dbus_session() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| Path::new(&dir).join("bus").exists())
}

fn read_portal_setting(namespace: &str, key: &str) -> Option<String> {
    if !has_dbus_session() {
        return None;
    }
    let mut cmd = Command::new("gdbus");
    cmd.args([
        "call",
        "--session",
        "--timeout",
        "1",
        "--dest",
        "org.freedesktop.portal.Desktop",
        "--object-path",
        "/org/freedesktop/portal/desktop",
        "--method",
        "org.freedesktop.portal.Settings.ReadOne",
        namespace,
        key,
    ]);
    run_bounded_command(cmd, PROBE_TIMEOUT)
}

fn read_gsettings_enable_animations() -> Option<bool> {
    if !has_dbus_session() {
        return None;
    }
    let mut cmd = Command::new("gsettings");
    cmd.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
    let out = run_bounded_command(cmd, PROBE_TIMEOUT)?;
    parse_portal_enable_animations(&out)
}

fn run_bounded_command(mut cmd: Command, timeout: Duration) -> Option<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let stdout = child.stdout.take()?;
                let mut buf = String::new();
                stdout.take(MAX_PROBE_BYTES).read_to_string(&mut buf).ok()?;
                return Some(buf);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_portal_color_scheme_handles_portal_values_and_errors() {
        assert_eq!(
            parse_portal_color_scheme("(<uint32 0>,)\n"),
            SystemAppearance::Light
        );
        assert_eq!(
            parse_portal_color_scheme("(<uint32 1>,)\n"),
            SystemAppearance::Dark
        );
        assert_eq!(
            parse_portal_color_scheme("(<uint32 2>,)\n"),
            SystemAppearance::Light
        );
        assert_eq!(
            parse_portal_color_scheme("(<<uint32 1>>,)\n"),
            SystemAppearance::Dark
        );
        assert_eq!(
            parse_portal_color_scheme("(<@u 1>,)"),
            SystemAppearance::Dark
        );
        assert_eq!(parse_portal_color_scheme("(<1>,)"), SystemAppearance::Dark);
        assert_eq!(parse_portal_color_scheme("1"), SystemAppearance::Dark);
        assert_eq!(parse_portal_color_scheme("0"), SystemAppearance::Light);
        assert_eq!(parse_portal_color_scheme("2"), SystemAppearance::Light);

        // Invalid or out-of-range responses safely fall back to Light.
        assert_eq!(
            parse_portal_color_scheme("(<uint32 99>,)"),
            SystemAppearance::Light
        );
        assert_eq!(
            parse_portal_color_scheme("(<int32 -1>,)"),
            SystemAppearance::Light
        );
        assert_eq!(
            parse_portal_color_scheme("(<'dark'>,)"),
            SystemAppearance::Light
        );
        assert_eq!(
            parse_portal_color_scheme("Error: GDBus.Error"),
            SystemAppearance::Light
        );
        assert_eq!(parse_portal_color_scheme(""), SystemAppearance::Light);
    }

    #[test]
    fn parse_portal_enable_animations_handles_bools_and_invalid() {
        assert_eq!(parse_portal_enable_animations("(<true>,)\n"), Some(true));
        assert_eq!(parse_portal_enable_animations("(<false>,)\n"), Some(false));
        assert_eq!(
            parse_portal_enable_animations("(<<false>>,)\n"),
            Some(false)
        );
        assert_eq!(
            parse_portal_enable_animations("(<boolean true>,)"),
            Some(true)
        );
        assert_eq!(parse_portal_enable_animations("(<@b false>,)"), Some(false));
        assert_eq!(parse_portal_enable_animations("true\n"), Some(true));
        assert_eq!(parse_portal_enable_animations("false\n"), Some(false));

        assert_eq!(parse_portal_enable_animations("(<uint32 1>,)"), None);
        assert_eq!(parse_portal_enable_animations(""), None);
        assert_eq!(parse_portal_enable_animations("error"), None);
    }

    #[test]
    fn accessibility_from_enable_animations_maps_false_to_reduce_motion() {
        assert_eq!(
            accessibility_from_enable_animations(Some(false)),
            SystemAccessibility {
                reduce_transparency: false,
                reduce_motion: true,
            }
        );
        assert_eq!(
            accessibility_from_enable_animations(Some(true)),
            SystemAccessibility::default()
        );
        assert_eq!(
            accessibility_from_enable_animations(None),
            SystemAccessibility::default()
        );
    }

    #[test]
    fn queries_never_panic_headless() {
        let _ = query_system_appearance();
        let _ = query_system_accessibility();
    }
}
