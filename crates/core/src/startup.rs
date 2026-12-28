//! Process-local graphics compatibility needed around GTK display startup.
//!
//! GTK 4.24 creates an `ext_background_effect_surface_v1` for every new
//! Wayland surface when it binds `ext_background_effect_manager_v1`. Tessel's
//! blur client also creates an effect for the surfaces it manages, and the
//! protocol permits only one effect object per surface. A component using
//! Tessel's blur client can therefore temporarily disable GTK's competing
//! client while GTK opens its display.
//!
//! [`GraphicsOverride`] restores the exact original environment afterwards.
//! This is deliberately not a session-wide setting for unrelated GTK
//! applications.

use std::cell::Cell;
use std::env;
use std::ffi::{OsStr, OsString};

pub const GDK_WAYLAND_DISABLE: &str = "GDK_WAYLAND_DISABLE";
pub const GTK_BACKGROUND_EFFECT_PROTOCOL: &str = "ext_background_effect_manager_v1";

fn is_separator(byte: u8) -> bool {
    matches!(byte, b':' | b';' | b',' | b' ' | b'\t')
}

/// Return the new value, or `None` when the protocol is already disabled.
/// GTK accepts colons, semicolons, commas, spaces, and tabs as separators.
/// Existing bytes and formatting are preserved, including non-UTF-8 bytes.
fn wayland_disable_bytes(current: Option<&[u8]>) -> Option<Vec<u8>> {
    let protocol = GTK_BACKGROUND_EFFECT_PROTOCOL.as_bytes();
    let Some(current) = current else {
        return Some(protocol.to_vec());
    };
    if current
        .split(|byte| is_separator(*byte))
        .any(|entry| entry == protocol)
    {
        return None;
    }
    if current.is_empty() {
        return Some(protocol.to_vec());
    }
    let mut value = Vec::with_capacity(current.len() + 1 + protocol.len());
    value.extend_from_slice(current);
    if !current.last().is_some_and(|byte| is_separator(*byte)) {
        value.push(b':');
    }
    value.extend_from_slice(protocol);
    Some(value)
}

/// UTF-8 convenience wrapper around [`wayland_disable_bytes`].
pub fn wayland_disable_value(current: Option<&str>) -> Option<String> {
    wayland_disable_bytes(current.map(str::as_bytes))
        .map(|value| String::from_utf8(value).expect("appending an ASCII protocol preserves UTF-8"))
}

#[cfg(unix)]
fn wayland_disable_os_value(current: Option<&OsStr>) -> Option<OsString> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    wayland_disable_bytes(current.map(OsStrExt::as_bytes)).map(OsString::from_vec)
}

#[cfg(not(unix))]
fn wayland_disable_os_value(current: Option<&OsStr>) -> Option<OsString> {
    match current {
        None => Some(OsString::from(GTK_BACKGROUND_EFFECT_PROTOCOL)),
        Some(value) => value
            .to_str()
            .and_then(|value| wayland_disable_value(Some(value)))
            .map(OsString::from),
    }
}

struct OverrideInner {
    original: Option<OsString>,
    applied: Cell<bool>,
}

fn restore_inner(inner: &OverrideInner) {
    if !inner.applied.replace(false) {
        return;
    }
    match inner.original.as_deref() {
        Some(value) => env::set_var(GDK_WAYLAND_DISABLE, value),
        None => env::remove_var(GDK_WAYLAND_DISABLE),
    }
}

impl Drop for OverrideInner {
    fn drop(&mut self) {
        restore_inner(self);
    }
}

/// A scoped `GDK_WAYLAND_DISABLE` edit for one Tessel component's GTK startup.
///
/// Call [`new`](Self::new) before `gtk::init()` or `GtkApplication::run` opens
/// the display, then call [`restore`](Self::restore) immediately after GTK has
/// sampled the variable. Clones share the same restoration state, which lets a
/// startup callback restore the environment while the caller retains a
/// fallback guard for early returns. Restoration is idempotent and also happens
/// when the last clone is dropped.
///
/// Startup is expected to be single-threaded. Do not nest independent guards:
/// the inner guard would save the outer guard's temporary value.
#[derive(Clone)]
pub struct GraphicsOverride {
    inner: std::rc::Rc<OverrideInner>,
}

impl GraphicsOverride {
    /// Save the current value and append the background-effect protocol to the
    /// disable list. An existing entry is left untouched.
    pub fn new() -> Self {
        let original = env::var_os(GDK_WAYLAND_DISABLE);
        let applied = wayland_disable_os_value(original.as_deref())
            .map(|value| {
                // Startup is single-threaded and precedes GTK initialization.
                env::set_var(GDK_WAYLAND_DISABLE, value);
                true
            })
            .unwrap_or(false);
        Self {
            inner: std::rc::Rc::new(OverrideInner {
                original,
                applied: Cell::new(applied),
            }),
        }
    }

    /// Restore the exact value saved by [`new`](Self::new), including an
    /// originally unset variable. Safe to call more than once and through
    /// clones; later calls have no effect.
    pub fn restore(&self) {
        restore_inner(&self.inner);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        wayland_disable_bytes, wayland_disable_value, GraphicsOverride, GDK_WAYLAND_DISABLE,
        GTK_BACKGROUND_EFFECT_PROTOCOL,
    };
    use std::env;
    use std::ffi::OsString;
    use std::process::Command;
    use std::sync::Mutex;

    static ENVIRONMENT: Mutex<()> = Mutex::new(());

    struct SaveEnvironment(Option<OsString>);

    impl Drop for SaveEnvironment {
        fn drop(&mut self) {
            match self.0.as_deref() {
                Some(value) => env::set_var(GDK_WAYLAND_DISABLE, value),
                None => env::remove_var(GDK_WAYLAND_DISABLE),
            }
        }
    }

    fn child_disable_value() -> String {
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(r#"printf '%s' "${GDK_WAYLAND_DISABLE-<unset>}""#)
            .output()
            .expect("spawn child environment check");
        assert!(output.status.success());
        String::from_utf8(output.stdout).expect("child environment is UTF-8 in these cases")
    }

    #[test]
    fn unset_and_empty_values_enable_the_protocol_disable() {
        assert_eq!(
            wayland_disable_value(None).as_deref(),
            Some(GTK_BACKGROUND_EFFECT_PROTOCOL)
        );
        assert_eq!(
            wayland_disable_value(Some("")).as_deref(),
            Some(GTK_BACKGROUND_EFFECT_PROTOCOL)
        );
    }

    #[test]
    fn existing_entries_and_formatting_are_preserved() {
        assert_eq!(
            wayland_disable_value(Some("wl_compositor")).as_deref(),
            Some("wl_compositor:ext_background_effect_manager_v1")
        );
        assert_eq!(
            wayland_disable_value(Some("wl_compositor:")).as_deref(),
            Some("wl_compositor:ext_background_effect_manager_v1")
        );
        assert_eq!(
            wayland_disable_value(Some("wl_compositor; ")).as_deref(),
            Some("wl_compositor; ext_background_effect_manager_v1")
        );
    }

    #[test]
    fn every_gtk_separator_recognizes_an_existing_entry() {
        for separator in [":", ";", ",", " ", "\t"] {
            let value = format!("wl_compositor{separator}{GTK_BACKGROUND_EFFECT_PROTOCOL}");
            assert_eq!(
                wayland_disable_value(Some(&value)),
                None,
                "separator {separator:?}"
            );
        }
    }

    #[test]
    fn applying_the_result_is_idempotent() {
        let once = wayland_disable_value(Some("wl_compositor;wlp")).unwrap();
        assert_eq!(wayland_disable_value(Some(&once)), None);
    }

    #[test]
    fn non_utf8_bytes_are_preserved() {
        let current = b"wl_compositor:\xff";
        let mut expected = current.to_vec();
        expected.extend_from_slice(b":ext_background_effect_manager_v1");
        assert_eq!(wayland_disable_bytes(Some(current)), Some(expected));
    }

    #[test]
    fn guard_restores_unset_unicode_and_non_unicode_values() {
        let _lock = ENVIRONMENT.lock().unwrap();
        let _saved = SaveEnvironment(env::var_os(GDK_WAYLAND_DISABLE));

        for original in [
            None,
            Some(OsString::from("wl_compositor")),
            Some(OsString::from("")),
        ] {
            match original.as_deref() {
                Some(value) => env::set_var(GDK_WAYLAND_DISABLE, value),
                None => env::remove_var(GDK_WAYLAND_DISABLE),
            }
            let expected = original
                .as_ref()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| "<unset>".into());
            let guard = GraphicsOverride::new();
            let clone = guard.clone();
            assert!(env::var_os(GDK_WAYLAND_DISABLE)
                .unwrap()
                .to_string_lossy()
                .contains(GTK_BACKGROUND_EFFECT_PROTOCOL));
            assert!(child_disable_value().contains(GTK_BACKGROUND_EFFECT_PROTOCOL));
            clone.restore();
            assert_eq!(
                env::var_os(GDK_WAYLAND_DISABLE).as_deref(),
                original.as_deref()
            );
            assert_eq!(child_disable_value(), expected);
            guard.restore();
            assert_eq!(
                env::var_os(GDK_WAYLAND_DISABLE).as_deref(),
                original.as_deref()
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let original = OsString::from_vec(b"wl_compositor:\xff".to_vec());
            env::set_var(GDK_WAYLAND_DISABLE, &original);
            {
                let guard = GraphicsOverride::new();
                let changed = env::var_os(GDK_WAYLAND_DISABLE).unwrap();
                assert!(changed.as_bytes().starts_with(b"wl_compositor:\xff:"));
                assert!(changed
                    .as_bytes()
                    .ends_with(GTK_BACKGROUND_EFFECT_PROTOCOL.as_bytes()));
            }
            assert_eq!(
                env::var_os(GDK_WAYLAND_DISABLE).unwrap().as_bytes(),
                original.as_bytes()
            );
        }
    }
}
