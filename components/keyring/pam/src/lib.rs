//! pam_tessel_keyring.so
//!
//! ```text
//! -auth     optional pam_tessel_keyring.so      # keep a copy of the password for the session
//! -session  optional pam_tessel_keyring.so      # run `tessel-keyring --login` as the user with it on stdin
//! -password optional pam_tessel_keyring.so      # run `tessel-keyring --change-password` (old NUL new)
//! ```
//!
//! Never fails a login: every entry point returns PAM_IGNORE (or PAM_SUCCESS
//! for setcred/close_session). The helper runs with the user's uid, gid and
//! groups, an empty environment (HOME, USER, LOGNAME, PATH) and the password
//! on a pipe. Option `helper=/path` overrides [`DEFAULT_HELPER`].
//!
//! Automatic sign-in ([`auto_unlock`]): a session of PAM service `tessel-login`
//! opened without any auth step (greetd's `[initial_session]`) unlocks the
//! keyring with the machine-sealed secret of that user, if Global Settings set
//! one up, at most once per boot. Test options: `auto_unlock_creds=`,
//! `auto_unlock_dir=`, `auto_unlock_marker=`, `auto_unlock_service=`.
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

#[path = "../../../../crates/locking/src/login_keyring_unlock.rs"]
#[allow(dead_code)]
mod login_keyring_unlock;
use login_keyring_unlock as sealed;

pub const DEFAULT_HELPER: &str = match option_env!("TESSEL_PACKAGED") {
    Some(_) => "/usr/lib/tessel/tessel-keyring",
    None => "/usr/local/lib/tessel/tessel-keyring",
};
const DATA_NAME: &[u8] = b"tessel_keyring_authtok\0";
/// Set by `pam_sm_authenticate` whether or not there was a password: a session
/// after any auth step is never an automatic sign-in.
const AUTH_RAN: &[u8] = b"tessel_keyring_auth_ran\0";
/// The only PAM service whose passwordless sessions are automatic sign-ins.
const AUTO_SERVICE: &str = "tessel-login";
/// Created when the automatic unlock is used: once per boot (greetd runs the
/// initial session once per boot, too).
const AUTO_MARKER: &str = "/run/tessel-keyring-auto-unlock";
const HELPER_TIMEOUT_SECONDS: u64 = 20;

const PAM_SUCCESS: c_int = 0;
const PAM_SERVICE: c_int = 1;
const PAM_IGNORE: c_int = 25;
const PAM_USER: c_int = 2;
const PAM_AUTHTOK: c_int = 6;
const PAM_OLDAUTHTOK: c_int = 7;
const PAM_UPDATE_AUTHTOK: c_int = 0x2000;

#[repr(C)]
pub struct PamHandle {
    _private: [u8; 0],
}

type Cleanup = extern "C" fn(*mut PamHandle, *mut c_void, c_int);

extern "C" {
    fn pam_get_item(pamh: *const PamHandle, item_type: c_int, item: *mut *const c_void) -> c_int;
    fn pam_set_data(pamh: *mut PamHandle, name: *const c_char, data: *mut c_void, cleanup: Option<Cleanup>) -> c_int;
    fn pam_get_data(pamh: *const PamHandle, name: *const c_char, data: *mut *const c_void) -> c_int;
}

/// Securely owned copy of the password stored as PAM data.
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        for byte in self.0.iter_mut() {
            // SAFETY: plain volatile write into owned memory so the wipe is not optimised away.
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}

extern "C" fn free_secret(_: *mut PamHandle, data: *mut c_void, _: c_int) {
    if !data.is_null() {
        // SAFETY: created by Box::into_raw in store_authtok.
        drop(unsafe { Box::from_raw(data as *mut Secret) });
    }
}

fn item(pamh: *const PamHandle, kind: c_int) -> Option<Vec<u8>> {
    let mut value: *const c_void = ptr::null();
    // SAFETY: pam_get_item writes a pointer owned by libpam.
    if unsafe { pam_get_item(pamh, kind, &mut value) } != PAM_SUCCESS || value.is_null() {
        return None;
    }
    // SAFETY: string items are NUL-terminated C strings.
    Some(unsafe { CStr::from_ptr(value as *const c_char) }.to_bytes().to_vec())
}

fn module_args(argc: c_int, argv: *const *const c_char) -> Vec<String> {
    (0..argc.max(0) as usize)
        // SAFETY: libpam passes argc valid C strings.
        .map(|i| unsafe { CStr::from_ptr(*argv.add(i)) }.to_string_lossy().into_owned())
        .collect()
}

fn option(args: &[String], name: &str, default: &str) -> String {
    args.iter().rev().find_map(|arg| arg.strip_prefix(name)?.strip_prefix('=')).unwrap_or(default).to_owned()
}

fn helper_path(argc: c_int, argv: *const *const c_char) -> CString {
    let helper = option(&module_args(argc, argv), "helper", DEFAULT_HELPER);
    CString::new(helper).unwrap_or_else(|_| CString::new(DEFAULT_HELPER).unwrap())
}

/// Where the automatic unlock looks (production defaults; module options for tests).
pub struct AutoUnlock {
    pub helper: CString,
    pub creds: String,
    pub dir: String,
    pub marker: String,
    pub service: String,
}

impl AutoUnlock {
    fn from_args(argc: c_int, argv: *const *const c_char) -> Self {
        let args = module_args(argc, argv);
        AutoUnlock {
            helper: helper_path(argc, argv),
            creds: option(&args, "auto_unlock_creds", sealed::SYSTEMD_CREDS),
            dir: option(&args, "auto_unlock_dir", sealed::DIR),
            marker: option(&args, "auto_unlock_marker", AUTO_MARKER),
            service: option(&args, "auto_unlock_service", AUTO_SERVICE),
        }
    }
}

/// Why an automatic sign-in did not unlock (logged; never fails the login).
#[derive(Debug, PartialEq, Eq)]
pub enum Skipped {
    /// Another PAM service, or Global Settings set nothing up for this user: silent.
    NotSetUp,
    AlreadyUsed,
    Refused(&'static str),
    HelperFailed,
}

/// The sealed file of `user`: regular, not a symlink, owned by us (root), no
/// group/other access, at most [`sealed::MAX_SEALED`] bytes.
fn read_sealed(path: &str) -> Result<Option<Secret>, Skipped> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Skipped::Refused("the sealed keyring unlock cannot be read")),
    };
    let info = file.metadata().map_err(|_| Skipped::Refused("the sealed keyring unlock cannot be read"))?;
    // SAFETY: geteuid has no preconditions.
    if !info.is_file() || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
        return Err(Skipped::Refused("the sealed keyring unlock has unsafe permissions"));
    }
    let mut data = Secret(Vec::new());
    file.take(sealed::MAX_SEALED + 1).read_to_end(&mut data.0).map_err(|_| Skipped::Refused("the sealed keyring unlock cannot be read"))?;
    if data.0.len() as u64 > sealed::MAX_SEALED {
        return Err(Skipped::Refused("the sealed keyring unlock is too large"));
    }
    Ok(Some(data))
}

/// Create the once-per-boot marker; false when it exists already.
fn claim_marker(path: &str) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(path).is_ok()
}

/// `systemd-creds decrypt --name=… - -` with the sealed file on stdin, as root,
/// with an empty environment; the plaintext, or `None`.
fn decrypt(creds: &str, input: &[u8]) -> Option<Secret> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new(creds).arg("decrypt").arg(format!("--name={}", sealed::CREDENTIAL_NAME)).arg("-").arg("-")
        .env_clear().env("PATH", "/usr/bin:/bin").env("SYSTEMD_LOG_TARGET", "journal")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).current_dir("/").spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(HELPER_TIMEOUT_SECONDS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                log("systemd-creds timed out");
                return None;
            }
        }
    };
    let mut out = Secret(Vec::new());
    child.stdout.take()?.take(4096).read_to_end(&mut out.0).ok()?;
    status.success().then_some(out)
}

/// The automatic-sign-in unlock for `user` in a session that had no auth step.
pub fn auto_unlock(user: &[u8], service: &[u8], options: &AutoUnlock) -> Result<(), Skipped> {
    if service != options.service.as_bytes() {
        return Err(Skipped::NotSetUp);
    }
    let user = std::str::from_utf8(user).map_err(|_| Skipped::NotSetUp)?;
    let Some(name) = sealed::file_name(user) else { return Err(Skipped::NotSetUp) };
    let Some(data) = read_sealed(&format!("{}/{name}", options.dir))? else { return Err(Skipped::NotSetUp) };
    if !claim_marker(&options.marker) {
        return Err(Skipped::AlreadyUsed);
    }
    let plain = decrypt(&options.creds, &data.0).ok_or(Skipped::Refused("systemd-creds could not decrypt the keyring unlock"))?;
    let text = std::str::from_utf8(&plain.0).map_err(|_| Skipped::Refused("the keyring unlock is damaged"))?;
    let (owner, secret) = sealed::parse(text).ok_or(Skipped::Refused("the keyring unlock is damaged"))?;
    if owner != user {
        return Err(Skipped::Refused("the keyring unlock belongs to another user"));
    }
    if !run_helper(&options.helper, "--auto-unlock", user.as_bytes(), secret.as_bytes()) {
        return Err(Skipped::HelperFailed);
    }
    Ok(())
}

fn log(message: &str) {
    if let Ok(text) = CString::new(format!("pam_tessel_keyring: {message}")) {
        // SAFETY: constant format string and a valid C string argument.
        unsafe { libc::syslog(libc::LOG_AUTHPRIV | libc::LOG_NOTICE, b"%s\0".as_ptr() as *const c_char, text.as_ptr()) };
    }
}

struct User {
    name: CString,
    uid: libc::uid_t,
    gid: libc::gid_t,
    home: CString,
}

fn lookup_user(name: &[u8]) -> Option<User> {
    let cname = CString::new(name).ok()?;
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as c_char; 16 * 1024];
    let mut result: *mut libc::passwd = ptr::null_mut();
    // SAFETY: getpwnam_r writes into the provided buffers.
    let rc = unsafe { libc::getpwnam_r(cname.as_ptr(), &mut pwd, buffer.as_mut_ptr(), buffer.len(), &mut result) };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: getpwnam_r filled pw_dir with a C string inside buffer.
    let home = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_owned();
    Some(User { name: cname, uid: pwd.pw_uid, gid: pwd.pw_gid, home })
}

/// Run `helper mode` as `user` with `input` on stdin; true when it exited 0.
pub fn run_helper(helper: &CStr, mode: &str, user_name: &[u8], input: &[u8]) -> bool {
    let Some(user) = lookup_user(user_name) else {
        log("unknown user");
        return false;
    };
    if user.uid == 0 {
        return false;
    }
    let mode = CString::new(mode).unwrap();
    let argv = [helper.as_ptr(), mode.as_ptr(), ptr::null()];
    let env_strings: Vec<CString> = [
        format!("HOME={}", user.home.to_string_lossy()),
        format!("USER={}", user.name.to_string_lossy()),
        format!("LOGNAME={}", user.name.to_string_lossy()),
        "PATH=/usr/local/bin:/usr/bin:/bin".to_owned(),
    ].into_iter().filter_map(|s| CString::new(s).ok()).collect();
    let mut envp: Vec<*const c_char> = env_strings.iter().map(|s| s.as_ptr()).collect();
    envp.push(ptr::null());
    let mut fds = [0 as c_int; 2];
    // SAFETY: fds is a two-element array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return false;
    }
    let (read_end, write_end) = (fds[0], fds[1]);
    // SAFETY: fork; the child only calls exec-preparation functions and _exit.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        unsafe {
            libc::close(read_end);
            libc::close(write_end);
        }
        return false;
    }
    if pid == 0 {
        // Child: become the user; stdin = the pipe, stdout = /dev/null, stderr kept for the journal.
        unsafe {
            libc::dup2(read_end, 0);
            let null = libc::open(b"/dev/null\0".as_ptr() as *const c_char, libc::O_WRONLY);
            if null >= 0 {
                libc::dup2(null, 1);
            }
            // As root (greetd, passwd): drop to the user. Otherwise we already are the user.
            let dropped = if libc::geteuid() == 0 {
                libc::initgroups(user.name.as_ptr(), user.gid) == 0 && libc::setgid(user.gid) == 0
                    && libc::setuid(user.uid) == 0
            } else {
                libc::getuid() == user.uid
            };
            if !dropped
                || libc::getuid() != user.uid
                || libc::geteuid() != user.uid
                || libc::setuid(0) == 0
            {
                libc::_exit(126);
            }
            libc::chdir(user.home.as_ptr());
            libc::execve(helper.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(127);
        }
    }
    unsafe { libc::close(read_end) };
    let mut written = 0;
    while written < input.len() {
        // SAFETY: writing from a valid buffer.
        let n = unsafe { libc::write(write_end, input[written..].as_ptr() as *const c_void, input.len() - written) };
        if n <= 0 {
            break;
        }
        written += n as usize;
    }
    unsafe { libc::close(write_end) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(HELPER_TIMEOUT_SECONDS);
    loop {
        let mut status = 0;
        // SAFETY: waiting for our own child.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid {
            return libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
        }
        if rc < 0 {
            return false;
        }
        if std::time::Instant::now() > deadline {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
            log("helper timed out");
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[no_mangle]
pub extern "C" fn pam_sm_authenticate(pamh: *mut PamHandle, _flags: c_int, _argc: c_int,
                                      _argv: *const *const c_char) -> c_int {
    let marker = Box::into_raw(Box::new(Secret(Vec::new()))) as *mut c_void;
    // SAFETY: libpam owns the marker from now on and frees it with free_secret.
    if unsafe { pam_set_data(pamh, AUTH_RAN.as_ptr() as *const c_char, marker, Some(free_secret)) } != PAM_SUCCESS {
        free_secret(pamh, marker, 0);
    }
    if let Some(password) = item(pamh, PAM_AUTHTOK).filter(|p| !p.is_empty()) {
        let data = Box::into_raw(Box::new(Secret(password))) as *mut c_void;
        // SAFETY: libpam owns the data from now on and frees it with free_secret.
        if unsafe { pam_set_data(pamh, DATA_NAME.as_ptr() as *const c_char, data, Some(free_secret)) } != PAM_SUCCESS {
            free_secret(pamh, data, 0);
        }
    }
    PAM_IGNORE
}

#[no_mangle]
pub extern "C" fn pam_sm_setcred(_: *mut PamHandle, _: c_int, _: c_int, _: *const *const c_char) -> c_int {
    PAM_SUCCESS
}

#[no_mangle]
pub extern "C" fn pam_sm_open_session(pamh: *mut PamHandle, _flags: c_int, argc: c_int,
                                      argv: *const *const c_char) -> c_int {
    let mut data: *const c_void = ptr::null();
    // SAFETY: reads back the pointer stored by pam_sm_authenticate.
    if unsafe { pam_get_data(pamh, DATA_NAME.as_ptr() as *const c_char, &mut data) } != PAM_SUCCESS || data.is_null() {
        let mut ran: *const c_void = ptr::null();
        // SAFETY: as above, for the auth marker.
        let authenticated = unsafe { pam_get_data(pamh, AUTH_RAN.as_ptr() as *const c_char, &mut ran) } == PAM_SUCCESS
            && !ran.is_null();
        if !authenticated {
            if let (Some(user), Some(service)) = (item(pamh, PAM_USER), item(pamh, PAM_SERVICE)) {
                match auto_unlock(&user, &service, &AutoUnlock::from_args(argc, argv)) {
                    Ok(()) | Err(Skipped::NotSetUp) => {}
                    Err(Skipped::AlreadyUsed) => log("automatic sign-in unlock already used this boot; the keyring stays locked"),
                    Err(Skipped::Refused(why)) => log(why),
                    Err(Skipped::HelperFailed) => log("automatic sign-in did not unlock the keyring"),
                }
            }
        }
        return PAM_IGNORE;
    }
    let Some(user) = item(pamh, PAM_USER) else { return PAM_IGNORE };
    // SAFETY: data is the Secret stored by pam_sm_authenticate and lives until pam_end.
    let secret = unsafe { &*(data as *const Secret) };
    if !run_helper(&helper_path(argc, argv), "--login", &user, &secret.0) {
        log("the keyring was not unlocked for this session");
    }
    // The copy is no longer needed: replacing the data frees (and wipes) it.
    // SAFETY: a null replacement; libpam calls free_secret on the old data.
    unsafe { pam_set_data(pamh, DATA_NAME.as_ptr() as *const c_char, ptr::null_mut(), None) };
    PAM_IGNORE
}

#[no_mangle]
pub extern "C" fn pam_sm_close_session(_: *mut PamHandle, _: c_int, _: c_int, _: *const *const c_char) -> c_int {
    PAM_SUCCESS
}

#[no_mangle]
pub extern "C" fn pam_sm_chauthtok(pamh: *mut PamHandle, flags: c_int, argc: c_int,
                                   argv: *const *const c_char) -> c_int {
    if flags & PAM_UPDATE_AUTHTOK == 0 {
        return PAM_IGNORE;
    }
    let (Some(user), Some(old), Some(new)) = (item(pamh, PAM_USER), item(pamh, PAM_OLDAUTHTOK), item(pamh, PAM_AUTHTOK))
    else {
        return PAM_IGNORE;
    };
    let mut input = Secret(Vec::with_capacity(old.len() + new.len() + 1));
    input.0.extend_from_slice(&old);
    input.0.push(0);
    input.0.extend_from_slice(&new);
    drop((Secret(old), Secret(new)));
    if !run_helper(&helper_path(argc, argv), "--change-password", &user, &input.0) {
        log("the keyring password was not changed");
    }
    PAM_IGNORE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_receives_stdin_as_the_same_user() {
        // As a normal user, the setuid to ourselves succeeds and setuid(0) fails: the same path as under root.
        let dir = std::env::temp_dir().join(format!("pam-tessel-keyring-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("got");
        let script = dir.join("helper.sh");
        std::fs::write(&script, format!("#!/bin/sh\n[ \"$1\" = --login ] || exit 3\ncat > '{}'\n[ -n \"$HOME\" ]\n",
                                        out.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let user = std::env::var("USER").unwrap();
        let helper = CString::new(script.to_str().unwrap()).unwrap();
        assert!(run_helper(&helper, "--login", user.as_bytes(), b"pass word"));
        assert_eq!(std::fs::read(&out).unwrap(), b"pass word");
        assert!(!run_helper(&helper, "--other", user.as_bytes(), b"x"));
        assert!(!run_helper(&helper, "--login", b"no-such-user-xyz", b"x"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn automatic_sign_in_hands_only_the_unsealed_secret_to_the_users_helper() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pam-tessel-keyring-auto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sealed_dir = dir.join("sealed");
        std::fs::create_dir_all(&sealed_dir).unwrap();
        let script = |name: &str, body: String| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        // A fake systemd-creds: "sealed" files are "SEALED\n" + plaintext; it records its arguments.
        let creds = script("creds", format!("#!/bin/sh\necho \"$*\" > '{0}/creds-args'\n[ -e '{0}/creds-fail' ] && exit 1\n\
read -r first; [ \"$first\" = SEALED ] || exit 1\ncat\n", dir.display()));
        let got = dir.join("got");
        let helper = script("helper", format!("#!/bin/sh\necho \"$*\" > '{0}/helper-args'\ncat > '{1}'\n[ ! -e '{0}/helper-fail' ]\n",
                                              dir.display(), got.display()));
        let user = std::env::var("USER").unwrap();
        let secret = "q83vEjRWeJC6zN7wESIzRFVmd4iZqrvM3e7/ABEiM0Q=";
        let file = sealed_dir.join(sealed::file_name(&user).unwrap());
        let write_sealed = |owner: &str, mode: u32| {
            std::fs::write(&file, format!("SEALED\n{}", sealed::plaintext(owner, secret).unwrap())).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let marker = dir.join("marker");
        let options = AutoUnlock {
            helper: CString::new(helper.to_str().unwrap()).unwrap(), creds: creds.to_string_lossy().into_owned(),
            dir: sealed_dir.to_string_lossy().into_owned(), marker: marker.to_string_lossy().into_owned(),
            service: AUTO_SERVICE.into(),
        };
        let run = || auto_unlock(user.as_bytes(), b"tessel-login", &options);
        // Nothing set up: silent, and the once-per-boot marker is not used up.
        assert_eq!(run(), Err(Skipped::NotSetUp));
        assert!(!marker.exists());
        write_sealed(&user, 0o600);
        // Other PAM services (the lock screen, su, sudo, the greeter user) never use it.
        for service in [&b"tessel-lock"[..], b"su", b"sudo", b"greetd-greeter", b"tessel-login-x", b""] {
            assert_eq!(auto_unlock(user.as_bytes(), service, &options), Err(Skipped::NotSetUp));
        }
        assert_eq!(auto_unlock(b"../etc/x", b"tessel-login", &options), Err(Skipped::NotSetUp));
        // A sealed file others can read is refused, before anything is decrypted.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(run(), Err(Skipped::Refused("the sealed keyring unlock has unsafe permissions")));
        assert!(!marker.exists() && !dir.join("creds-args").exists());
        // A symbolic link is never followed.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let real = dir.join("real.cred");
        std::fs::rename(&file, &real).unwrap();
        std::os::unix::fs::symlink(&real, &file).unwrap();
        assert_eq!(run(), Err(Skipped::Refused("the sealed keyring unlock cannot be read")));
        std::fs::remove_file(&file).unwrap();
        std::fs::rename(&real, &file).unwrap();
        // The automatic sign-in: decrypted under the fixed name, only the secret reaches the user's helper.
        assert_eq!(run(), Ok(()));
        assert_eq!(std::fs::read_to_string(dir.join("creds-args")).unwrap().trim(), "decrypt --name=tessel-keyring-unlock - -");
        assert_eq!(std::fs::read_to_string(dir.join("helper-args")).unwrap().trim(), "--auto-unlock");
        assert_eq!(std::fs::read_to_string(&got).unwrap(), secret);
        assert!(marker.exists());
        // Once per boot: a later passwordless session (signed out, greetd restarted) does not unlock.
        std::fs::remove_file(&got).unwrap();
        assert_eq!(run(), Err(Skipped::AlreadyUsed));
        assert!(!got.exists());
        // A file sealed for another user, a damaged one, or a decrypt failure: nothing is handed over.
        for (setup, expected) in [
            (Box::new(|| write_sealed("someone-else", 0o600)) as Box<dyn Fn()>, Skipped::Refused("the keyring unlock belongs to another user")),
            (Box::new(|| std::fs::write(&file, "SEALED\nnonsense\n").unwrap()), Skipped::Refused("the keyring unlock is damaged")),
            (Box::new(|| std::fs::write(&file, "not sealed\n").unwrap()), Skipped::Refused("systemd-creds could not decrypt the keyring unlock")),
            (Box::new(|| { write_sealed(&user, 0o600); std::fs::write(dir.join("creds-fail"), "").unwrap(); }),
             Skipped::Refused("systemd-creds could not decrypt the keyring unlock")),
        ] {
            let _ = std::fs::remove_file(&marker);
            let _ = std::fs::remove_file(dir.join("creds-fail"));
            setup();
            assert_eq!(run(), Err(expected));
            assert!(!got.exists());
        }
        let _ = std::fs::remove_file(dir.join("creds-fail"));
        let _ = std::fs::remove_file(&marker);
        write_sealed(&user, 0o600);
        std::fs::write(dir.join("helper-fail"), "").unwrap();
        assert_eq!(run(), Err(Skipped::HelperFailed));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_unlock_options() {
        let args: Vec<CString> = ["helper=/opt/h", "auto_unlock_dir=/x", "auto_unlock_marker=/m", "auto_unlock_creds=/c",
                                  "auto_unlock_service=s"].iter().map(|a| CString::new(*a).unwrap()).collect();
        let argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
        let options = AutoUnlock::from_args(argv.len() as c_int, argv.as_ptr());
        assert_eq!((options.helper.to_str().unwrap(), options.dir.as_str(), options.marker.as_str(), options.creds.as_str(),
                    options.service.as_str()), ("/opt/h", "/x", "/m", "/c", "s"));
        let defaults = AutoUnlock::from_args(0, ptr::null());
        assert_eq!((defaults.dir.as_str(), defaults.marker.as_str(), defaults.creds.as_str(), defaults.service.as_str()),
                   ("/var/lib/tessel/login", "/run/tessel-keyring-auto-unlock", "/usr/bin/systemd-creds", "tessel-login"));
    }

    #[test]
    fn helper_option_overrides_the_default() {
        let arg = CString::new("helper=/opt/x").unwrap();
        let argv = [arg.as_ptr()];
        assert_eq!(helper_path(1, argv.as_ptr()).to_str().unwrap(), "/opt/x");
        assert_eq!(helper_path(0, ptr::null()).to_str().unwrap(), DEFAULT_HELPER);
    }
}
