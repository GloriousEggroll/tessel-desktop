//! `tessel-keyring --auto-unlock-enable / --auto-unlock / --auto-unlock-disable`
//! against a keyring in a temporary directory (never the real one, never the
//! kernel keyring: `--no-kernel`).
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn keyring(dir: &Path, args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessel-keyring")).args(args).arg("--dir").arg(dir).arg("--no-kernel")
        .env("HOME", dir).env("XDG_DATA_HOME", dir.join("data")).env("XDG_CONFIG_HOME", dir.join("config"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

fn temp() -> PathBuf {
    let dir = std::env::current_exe().unwrap().parent().unwrap().join(format!("tessel-keyring-auto-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn enable_unlock_disable() {
    let root = temp();
    let dir = root.join("keyring");
    // No keyring yet: exit 3, nothing written.
    assert_eq!(keyring(&dir, &["--auto-unlock-enable"], b"pw").0, 3);
    assert!(!dir.join("auto-unlock.json").exists());
    assert_eq!(keyring(&dir, &["--login"], b"pw").0, 0, "the first password sign-in creates the keyring");
    // A wrong password: exit 2, nothing printed or written.
    let (code, out, _) = keyring(&dir, &["--auto-unlock-enable"], b"wrong");
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(!dir.join("auto-unlock.json").exists());
    let (code, secret, _) = keyring(&dir, &["--auto-unlock-enable"], b"pw");
    assert_eq!(code, 0);
    let secret = secret.trim().to_owned();
    assert_eq!(secret.len(), 44);
    assert!(dir.join("auto-unlock.json").is_file());
    // The automatic sign-in's helper: the secret opens it, anything else does not.
    assert_eq!(keyring(&dir, &["--auto-unlock"], format!("{secret}\n").as_bytes()).0, 0);
    let (code, _, err) = keyring(&dir, &["--auto-unlock"], b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    assert_eq!(code, 1);
    assert!(err.contains("automatic sign-in did not unlock the keyring"), "{err}");
    // A password change keeps it; the password keeps working.
    assert_eq!(keyring(&dir, &["--change-password"], b"pw\0new").0, 0);
    assert_eq!(keyring(&dir, &["--auto-unlock"], secret.as_bytes()).0, 0);
    assert_eq!(keyring(&dir, &["--login"], b"new").0, 0);
    // Disabled: gone, twice is fine.
    assert_eq!(keyring(&dir, &["--auto-unlock-disable"], b"").0, 0);
    assert!(!dir.join("auto-unlock.json").exists());
    assert_eq!(keyring(&dir, &["--auto-unlock-disable"], b"").0, 0);
    assert_eq!(keyring(&dir, &["--auto-unlock"], secret.as_bytes()).0, 1);
    let _ = std::fs::remove_dir_all(root);
}
