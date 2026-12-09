//! The PAM helper side (`tessel-keyring --login`, `--change-password`), run as the
//! user by pam_tessel_keyring.so with the password on stdin.
//!
//! `--login`: first sign-in creates the keyring (master key wrapped with the
//! login password); later ones unwrap the master key. Either way the key goes
//! into the kernel's user keyring, where the daemon picks it up.
//! `--change-password`: stdin is `old NUL new`; the master key is re-wrapped.
use crate::store::Keyring;
use std::io::Read;
use std::path::PathBuf;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Unlocked,
    WrongPassword,
    Changed,
}

pub fn read_stdin() -> Zeroizing<Vec<u8>> {
    let mut data = Zeroizing::new(Vec::new());
    let _ = std::io::stdin().take(64 * 1024).read_to_end(&mut data);
    data
}

/// Where the other desktops keep their keyrings.
pub struct Others {
    pub kwallet_dir: PathBuf,
    pub kwalletrc: PathBuf,
    pub gnome_dir: PathBuf,
}

/// `kernel`: also hand the master key to the kernel keyring (off in tests).
/// KDE wallets with the same password are decrypted for the daemon to import,
/// and browser keys are kept in step with KDE's and GNOME's keyrings
/// ([`crate::browser_sync`]).
pub fn login(dir: PathBuf, others: &Others, password: &[u8], kernel: bool) -> Result<Outcome, String> {
    if password.is_empty() {
        return Err("no password (passwordless or fingerprint login); the keyring stays locked".into());
    }
    let mut keyring = Keyring::open(dir);
    let (outcome, master) = if keyring.is_set_up() {
        match keyring.master_for(password)? {
            Some(master) => (Outcome::Unlocked, master),
            None => return Ok(Outcome::WrongPassword),
        }
    } else {
        keyring.set_up(password)?;
        (Outcome::Created, keyring.master().cloned().ok_or("set up without a key")?)
    };
    crate::imports::kwallets_at_login(&keyring.dir, &others.kwallet_dir, password, &master);
    let targets = crate::browser_sync::targets(&others.kwallet_dir, &others.kwalletrc, &others.gnome_dir);
    let synced = crate::browser_sync::sync(&keyring.dir, &targets, password, &master);
    for (name, reason) in &synced.skipped {
        eprintln!("tessel-keyring: browser keys not shared with {name}: {reason}");
    }
    if kernel {
        crate::kernel::store(&master)?;
    }
    Ok(outcome)
}

pub fn change_password(dir: PathBuf, input: &[u8]) -> Result<Outcome, String> {
    let split = input.iter().position(|b| *b == 0).ok_or("expected old NUL new on stdin")?;
    let (old, new) = (&input[..split], &input[split + 1..]);
    let mut keyring = Keyring::open(dir);
    if !keyring.is_set_up() {
        return Ok(Outcome::Changed);
    }
    if new.is_empty() {
        return Err("refusing an empty keyring password".into());
    }
    Ok(if keyring.change_password(old, new)? { Outcome::Changed } else { Outcome::WrongPassword })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_creates_then_unlocks_then_password_changes() {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-login-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kw = dir.join("kwalletd");
        std::fs::create_dir_all(&kw).unwrap();
        std::fs::write(kw.join("kdewallet.kwl"), crate::kwallet_import::tests::make_wallet_with(b"pw", &[1; 56], false,
            &[("Chrome Keys", "Chrome Safe Storage", "k")])).unwrap();
        std::fs::write(kw.join("kdewallet.salt"), [1u8; 56]).unwrap();
        std::fs::write(kw.join("other.kwl"), crate::kwallet_import::tests::make_wallet(b"different", &[1; 56], false)).unwrap();
        std::fs::write(kw.join("other.salt"), [1u8; 56]).unwrap();
        let others = Others { kwallet_dir: kw.clone(), kwalletrc: dir.join("kwalletrc"), gnome_dir: dir.join("keyrings") };
        assert!(login(dir.clone(), &others, b"", false).is_err());
        assert_eq!(login(dir.clone(), &others, b"pw", false).unwrap(), Outcome::Created);
        assert!(crate::imports::has_pending(&dir, "kwallet:kdewallet.kwl"), "same-password wallet decrypted at login");
        assert!(!crate::imports::has_pending(&dir, "kwallet:other.kwl"));
        let wallet_key = "browser-keys:kwallet:kdewallet.kwl";
        assert!(crate::imports::has_pending(&dir, wallet_key), "the wallet's browser key is used in Tessel");
        let gnome = others.gnome_dir.join("login.keyring");
        let in_gnome = crate::gnome_keyring_file::read(&gnome, b"pw").unwrap();
        assert!(in_gnome.iter().any(|i| i.attributes.get("application").map(String::as_str) == Some("chrome")
            && i.secret.as_slice() == b"k"), "and written to GNOME's login keyring");
        std::fs::remove_file(dir.join("pending/browser-keys_kwallet_kdewallet.kwl.json")).unwrap();
        assert_eq!(login(dir.clone(), &others, b"pw", false).unwrap(), Outcome::Unlocked);
        assert!(!crate::imports::has_pending(&dir, wallet_key), "a key Tessel already shared is not taken back");
        assert_eq!(login(dir.clone(), &others, b"nope", false).unwrap(), Outcome::WrongPassword);
        assert_eq!(change_password(dir.clone(), b"bad\0new").unwrap(), Outcome::WrongPassword);
        assert_eq!(change_password(dir.clone(), b"pw\0new").unwrap(), Outcome::Changed);
        assert_eq!(login(dir.clone(), &others, b"new", false).unwrap(), Outcome::Unlocked);
        let _ = std::fs::remove_dir_all(dir);
    }
}
