//! The machine-sealed keyring unlock of automatic sign-in: what
//! `tessel-login-helper` seals and pam_tessel_keyring unseals.
//!
//! * The user's own `tessel-keyring --auto-unlock-enable` (password checked
//!   there) makes a random 32-byte secret that wraps the keyring's master key
//!   in `~/.local/share/tessel/keyring/auto-unlock.json`, and prints it base64.
//! * Global Settings sends it as `keyring_unlock` with the `autologin` request;
//!   the root helper seals [`plaintext`] with `systemd-creds encrypt
//!   --name=`[`CREDENTIAL_NAME`] (TPM2 when present, else the host key) into
//!   [`DIR`]`/`[`file_name`] (root, 0600 in a 0700 directory).
//! * At the automatic sign-in pam_tessel_keyring (greetd, root, PAM service
//!   `tessel-login`, no auth step, once per boot) decrypts it, checks the user
//!   ([`parse`]) and gives only the secret to `tessel-keyring --auto-unlock`
//!   run as that user.
//!
//! The login password is never part of it. Plain std only: compiled into the
//! root helper and the PAM module with `#[path]`.

/// Root-only directory of the sealed secrets.
pub const DIR: &str = "/var/lib/tessel/login";
/// `systemd-creds` (systemd ≥ 250), by absolute path.
pub const SYSTEMD_CREDS: &str = "/usr/bin/systemd-creds";
/// The credential name sealed into the file (`--name=`): decrypting it under
/// another name fails.
pub const CREDENTIAL_NAME: &str = "tessel-keyring-unlock";
/// First line of the sealed plaintext.
const HEADER: &str = "tessel-keyring-unlock 1";
/// Prefix and suffix of the sealed files.
pub const FILE_PREFIX: &str = "keyring-unlock-";
pub const FILE_SUFFIX: &str = ".cred";
/// Largest sealed file read back.
pub const MAX_SEALED: u64 = 65536;

/// The same user-name rule as automatic sign-in's: 1–32 characters of
/// `A–Z a–z 0–9 _ . -`, not starting with `-` or `.` (so never a path).
pub fn valid_user(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && !name.starts_with(['-', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// The unlock secret as `tessel-keyring --auto-unlock-enable` prints it:
/// standard base64 of 32 bytes (44 characters ending in one `=`).
pub fn valid_secret(secret: &str) -> bool {
    secret.len() == 44 && secret.ends_with('=') && !secret[..43].contains('=')
        && secret[..43].chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
        // The last character before the padding of 32 bytes carries 4 bits: A, E, I, … w.
        && "AEIMQUYcgkosw048".contains(&secret[42..43])
}

/// `keyring-unlock-<user>.cred`, `None` for a user name that is not [`valid_user`].
pub fn file_name(user: &str) -> Option<String> {
    valid_user(user).then(|| format!("{FILE_PREFIX}{user}{FILE_SUFFIX}"))
}

/// The user a sealed file name belongs to.
pub fn file_user(name: &str) -> Option<&str> {
    name.strip_prefix(FILE_PREFIX)?.strip_suffix(FILE_SUFFIX).filter(|user| valid_user(user))
}

/// What is sealed: a header, the user it is for, the secret.
pub fn plaintext(user: &str, secret: &str) -> Option<String> {
    (valid_user(user) && valid_secret(secret)).then(|| format!("{HEADER}\n{user}\n{secret}\n"))
}

/// `(user, secret)` of an unsealed [`plaintext`].
pub fn parse(text: &str) -> Option<(&str, &str)> {
    let mut lines = text.strip_suffix('\n')?.split('\n');
    let (header, user, secret) = (lines.next()?, lines.next()?, lines.next()?);
    (header == HEADER && lines.next().is_none() && valid_user(user) && valid_secret(secret)).then_some((user, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "q83vEjRWeJC6zN7wESIzRFVmd4iZqrvM3e7/ABEiM0Q=";

    #[test]
    fn plaintext_round_trip_and_refusals() {
        let text = plaintext("anna", SECRET).unwrap();
        assert_eq!(text, format!("tessel-keyring-unlock 1\nanna\n{SECRET}\n"));
        assert_eq!(parse(&text), Some(("anna", SECRET)));
        for bad in ["", "tessel-keyring-unlock 1\nanna\n", &format!("tessel-keyring-unlock 2\nanna\n{SECRET}\n"),
                    &format!("tessel-keyring-unlock 1\nanna\n{SECRET}"), &format!("tessel-keyring-unlock 1\nanna\n{SECRET}\nmore\n"),
                    &format!("tessel-keyring-unlock 1\n../root\n{SECRET}\n"), "tessel-keyring-unlock 1\nanna\nshort=\n"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        assert_eq!(plaintext("anna\nroot", SECRET), None);
        assert_eq!(plaintext("anna", "x"), None);
    }

    #[test]
    fn secrets_are_32_byte_base64() {
        assert!(valid_secret(SECRET));
        assert!(valid_secret("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="));
        for bad in ["", "AAAA", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB=",
                    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\nA="] {
            assert!(!valid_secret(bad), "{bad:?}");
        }
    }

    #[test]
    fn file_names_are_never_paths() {
        assert_eq!(file_name("anna").as_deref(), Some("keyring-unlock-anna.cred"));
        assert_eq!(file_user("keyring-unlock-anna.cred"), Some("anna"));
        for user in ["", "../x", "a/b", ".x", "-x", "a b"] {
            assert_eq!(file_name(user), None, "{user}");
        }
        for name in ["keyring-unlock-.cred", "keyring-unlock-a/b.cred", "other.cred", "keyring-unlock-anna.cred.tmp"] {
            assert_eq!(file_user(name), None, "{name}");
        }
    }
}
