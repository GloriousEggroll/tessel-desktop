//! Unlocking the keyring at automatic sign-in, where no password is typed.
//!
//! The user turns it on once, in their own session, with their keyring
//! password (`tessel-keyring --auto-unlock-enable`, password on stdin): the
//! password must open `master.json`; then a new random 32-byte unlock secret
//! wraps the same master key into `auto-unlock.json` (XChaCha20-Poly1305, the
//! secret is the key) and the secret is printed once on stdout, base64. Global
//! Settings hands it straight to `pkexec tessel-login-helper`, which seals it
//! with `systemd-creds` (TPM2 when there is one, else the host key) into a
//! root-only file. The login password itself is never stored.
//!
//! At the automatic sign-in, pam_tessel_keyring (in greetd, as root) unseals the
//! secret and runs `tessel-keyring --auto-unlock` as the user with it on stdin,
//! which unwraps the master key and hands it to the daemon through the kernel
//! keyring, exactly like the password sign-in.
//!
//! `master.json` is not changed: the password keeps working, and a password
//! change (which re-wraps `master.json` only) keeps the automatic unlock.
//! `--auto-unlock-disable` removes `auto-unlock.json`; a new keyring (set up
//! again) removes it too, and a stale one never counts (the login collection
//! must open with the key it gives).
use crate::crypto::{self, b64, unb64, MasterKey};
use crate::store::{write_private, Keyring, LOGIN};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The wrapped master key, in the keyring directory.
pub const FILE: &str = "auto-unlock.json";
/// Length of the unlock secret.
pub const SECRET_LEN: usize = 32;
const AAD: &[u8] = b"tessel-keyring v1 auto-unlock";

pub fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

pub fn is_enabled(dir: &Path) -> bool {
    path(dir).is_file()
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnableError {
    NotSetUp,
    WrongPassword,
    Failed(String),
}

impl std::fmt::Display for EnableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnableError::NotSetUp => f.write_str("the keyring is not set up yet (sign in with your password once)"),
            EnableError::WrongPassword => f.write_str("the password does not open the keyring"),
            EnableError::Failed(message) => f.write_str(message),
        }
    }
}

/// Check `password` against the keyring and write `auto-unlock.json` with a new
/// secret; returns the secret, base64. Any older automatic unlock stops working.
pub fn enable(dir: &Path, password: &[u8]) -> Result<Zeroizing<String>, EnableError> {
    let keyring = Keyring::open(dir.to_path_buf());
    if !keyring.is_set_up() {
        return Err(EnableError::NotSetUp);
    }
    let master = keyring.master_for(password).map_err(EnableError::Failed)?.ok_or(EnableError::WrongPassword)?;
    let secret = Zeroizing::new(crypto::random_vec(SECRET_LEN).map_err(EnableError::Failed)?);
    let (nonce, sealed) = crypto::seal(&secret, AAD, master.bytes()).map_err(EnableError::Failed)?;
    let value = serde_json::json!({"version": 1, "nonce": b64(&nonce), "wrapped": b64(&sealed)});
    write_private(&path(dir), value.to_string().as_bytes()).map_err(EnableError::Failed)?;
    Ok(Zeroizing::new(b64(&secret)))
}

/// Remove `auto-unlock.json`; true when there was one.
pub fn disable(dir: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path(dir)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{}: {error}", path(dir).display())),
    }
}

/// The master key for the unlock secret (base64, surrounding whitespace ignored).
/// Refused when it does not open `auto-unlock.json`, or the key it gives does
/// not open the login collection (a keyring set up again since).
pub fn unlock(dir: &Path, secret: &[u8]) -> Result<MasterKey, String> {
    let text = std::str::from_utf8(secret).map_err(|_| "invalid unlock secret".to_string())?.trim();
    let secret = Zeroizing::new(unb64(text).filter(|s| s.len() == SECRET_LEN).ok_or("invalid unlock secret")?);
    let data = std::fs::read(path(dir)).map_err(|e| format!("automatic unlock is not set up ({e})"))?;
    let value: serde_json::Value = serde_json::from_slice(&data).map_err(|_| "damaged auto-unlock.json".to_string())?;
    let field = |key: &str| value.get(key).and_then(|v| v.as_str()).and_then(unb64);
    let (Some(nonce), Some(sealed)) = (field("nonce"), field("wrapped")) else {
        return Err("damaged auto-unlock.json".into());
    };
    if value.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err("damaged auto-unlock.json".into());
    }
    let plain = crypto::open(&secret, AAD, &nonce, &sealed).ok_or("the unlock secret does not open the keyring")?;
    let master = MasterKey::from_bytes(&plain).ok_or("damaged auto-unlock.json")?;
    let mut keyring = Keyring::open(dir.to_path_buf());
    if !keyring.is_set_up() {
        return Err("the keyring is not set up".into());
    }
    if !keyring.collection_mut(LOGIN).is_none_or(|c| c.unlock(&master)) {
        return Err("the automatic unlock belongs to an older keyring".into());
    }
    Ok(master)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Kdf;
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-auto-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn keyring_with_item(dir: &Path, password: &[u8]) -> MasterKey {
        let mut keyring = Keyring::open(dir.to_path_buf());
        keyring.set_up_with(password, Kdf::for_tests()).unwrap();
        let attributes: BTreeMap<String, String> = [("service".to_owned(), "github".to_owned())].into();
        keyring.collection_mut(LOGIN).unwrap()
            .store("GitHub", attributes, Zeroizing::new(b"token".to_vec()), "text/plain", false).unwrap();
        keyring.save(LOGIN).unwrap();
        keyring.master().unwrap().clone()
    }

    #[test]
    fn wrap_unwrap_and_the_password_still_works() {
        let dir = temp("wrap");
        assert_eq!(enable(&dir, b"pw").unwrap_err(), EnableError::NotSetUp);
        assert!(!dir.join(FILE).exists());
        let master = keyring_with_item(&dir, b"pw");
        let before = std::fs::read(dir.join("master.json")).unwrap();
        assert_eq!(enable(&dir, b"wrong").unwrap_err(), EnableError::WrongPassword);
        assert!(!is_enabled(&dir), "nothing written for a wrong password");
        let secret = enable(&dir, b"pw").unwrap();
        assert!(is_enabled(&dir));
        assert_eq!(std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(dir.join("master.json")).unwrap(), before, "the password wrap is not changed");
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!text.contains(secret.as_str()) && !text.contains(&b64(master.bytes())), "neither secret nor key in clear");
        assert_eq!(unlock(&dir, format!("{}\n", secret.as_str()).as_bytes()).unwrap().bytes(), master.bytes());
        let mut keyring = Keyring::open(dir.clone());
        keyring.unlock_with(unlock(&dir, secret.as_bytes()).unwrap());
        assert_eq!(keyring.collection(LOGIN).unwrap().items().unwrap()[0].secret.as_slice(), b"token");
        assert!(Keyring::open(dir.clone()).unlock_with_password(b"pw").unwrap(), "the password keeps working");
        // Another secret, a damaged one, or a damaged file is refused.
        let other = b64(&[9u8; SECRET_LEN]);
        assert!(unlock(&dir, other.as_bytes()).unwrap_err().contains("does not open"));
        for bad in [&b"not base64!"[..], b"", b"AAAA", &[0xff, 0xfe]] {
            assert_eq!(unlock(&dir, bad).unwrap_err(), "invalid unlock secret");
        }
        let mut damaged: serde_json::Value = serde_json::from_str(&text).unwrap();
        damaged["wrapped"] = serde_json::json!(b64(b"x"));
        std::fs::write(dir.join(FILE), damaged.to_string()).unwrap();
        assert!(unlock(&dir, secret.as_bytes()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enabling_again_replaces_the_secret_and_disable_removes_it() {
        let dir = temp("again");
        let master = keyring_with_item(&dir, b"pw");
        let first = enable(&dir, b"pw").unwrap();
        let second = enable(&dir, b"pw").unwrap();
        assert_ne!(first.as_str(), second.as_str());
        assert!(unlock(&dir, first.as_bytes()).is_err(), "the old secret no longer opens it");
        assert_eq!(unlock(&dir, second.as_bytes()).unwrap().bytes(), master.bytes());
        assert_eq!(disable(&dir), Ok(true));
        assert!(!is_enabled(&dir));
        assert_eq!(disable(&dir), Ok(false), "removing twice is fine");
        assert!(unlock(&dir, second.as_bytes()).unwrap_err().starts_with("automatic unlock is not set up"));
        assert!(Keyring::open(dir.clone()).unlock_with_password(b"pw").unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_password_change_keeps_the_automatic_unlock() {
        let dir = temp("passwd");
        let master = keyring_with_item(&dir, b"old");
        let secret = enable(&dir, b"old").unwrap();
        assert_eq!(crate::login::change_password(dir.clone(), b"old\0new").unwrap(), crate::login::Outcome::Changed);
        assert_eq!(unlock(&dir, secret.as_bytes()).unwrap().bytes(), master.bytes());
        assert!(Keyring::open(dir.clone()).unlock_with_password(b"new").unwrap());
        // Enabling again now needs the new password.
        assert_eq!(enable(&dir, b"old").unwrap_err(), EnableError::WrongPassword);
        assert!(enable(&dir, b"new").is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_keyring_set_up_again_drops_the_old_automatic_unlock() {
        let dir = temp("reset");
        keyring_with_item(&dir, b"pw");
        let secret = enable(&dir, b"pw").unwrap();
        let wrapped = std::fs::read(dir.join(FILE)).unwrap();
        // The keyring is made again (its files removed, auto-unlock.json left): set_up removes it.
        std::fs::remove_file(dir.join("master.json")).unwrap();
        std::fs::remove_dir_all(dir.join("collections")).unwrap();
        keyring_with_item(&dir, b"pw2");
        assert!(!is_enabled(&dir));
        // A stale copy put back never unlocks the new keyring.
        std::fs::write(dir.join(FILE), &wrapped).unwrap();
        assert_eq!(unlock(&dir, secret.as_bytes()).unwrap_err(), "the automatic unlock belongs to an older keyring");
        assert!(Keyring::open(dir.clone()).unlock_with_password(b"pw2").unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }
}
