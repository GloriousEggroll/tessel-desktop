//! Running programs: a `Cmd` is an argv built from the fixed tables in `argv`,
//! run without a shell, with a cleared environment and the program looked up
//! in a fixed PATH. Tests replace the `CommandRunner`.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

/// What the program gets on stdin.
#[derive(Clone, PartialEq, Eq)]
pub enum Input {
    Null,
    /// A script built by the helper (sfdisk input); shown with the command.
    Text(String),
    /// A passphrase: never shown, never logged.
    Secret(Vec<u8>),
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Input::Null => write!(f, "Null"),
            Input::Text(text) => write!(f, "Text({text:?})"),
            Input::Secret(_) => write!(f, "Secret(..)"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    /// `argv[0]` is a bare program name from the tables; the runner resolves it.
    pub argv: Vec<String>,
    pub input: Input,
    /// Exit statuses that mean success; empty: any status.
    pub ok: &'static [i32],
}

pub const OK0: &[i32] = &[0];

impl Cmd {
    pub fn new(argv: &[&str]) -> Cmd { Cmd { argv: argv.iter().map(|s| s.to_string()).collect(), input: Input::Null, ok: OK0 } }

    pub fn text(mut self, text: String) -> Cmd {
        self.input = Input::Text(text);
        self
    }

    pub fn secret(mut self, secret: &[u8]) -> Cmd {
        self.input = Input::Secret(secret.to_vec());
        self
    }

    pub fn ok(mut self, ok: &'static [i32]) -> Cmd {
        self.ok = ok;
        self
    }

    pub fn succeeded(&self, status: i32) -> bool { self.ok.is_empty() || self.ok.contains(&status) }

    /// The command line as shown in progress events: shell-style quoting for
    /// reading only (nothing is ever run through a shell). Scripts are shown as
    /// `<<< '…'`; secrets are never shown.
    pub fn display(&self) -> String {
        let mut text = self.argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
        if let Input::Text(script) = &self.input {
            text.push_str(" <<< ");
            text.push_str(&quote(script.trim_end()));
        }
        text
    }
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=,+@%".contains(c)) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

pub trait CommandRunner {
    /// Runs `cmd`, calling `line` for each line of its combined stdout and
    /// stderr, and returns the exit status (a signal counts as 128 + signal).
    /// `Err` only when the program could not be started.
    fn run(&mut self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> Result<i32, String>;
}

/// Looks `name` up in the fixed PATH; returns the absolute path of the first
/// regular, executable file.
pub fn resolve(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.contains('/') {
        return Err(format!("invalid program name {name:?}"));
    }
    for dir in PATH.split(':') {
        let path = PathBuf::from(dir).join(name);
        if let Ok(meta) = std::fs::metadata(&path) {
            use std::os::unix::fs::PermissionsExt;
            if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                return Ok(path);
            }
        }
    }
    Err(format!("{name} is not installed"))
}

/// Runs real programs.
pub struct RealRunner;

impl CommandRunner for RealRunner {
    fn run(&mut self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> Result<i32, String> {
        let program = resolve(&cmd.argv[0])?;
        let mut fds = [0; 2];
        // SAFETY: pipe2 fills two descriptors on success.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(format!("cannot create a pipe: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: both descriptors were just created and are owned here only.
        let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let write_copy = write_end.try_clone().map_err(|e| e.to_string())?;
        let mut command = Command::new(&program);
        command.args(&cmd.argv[1..]).env_clear().env("PATH", PATH).env("LC_ALL", "C").current_dir("/")
               .stdout(Stdio::from(write_end)).stderr(Stdio::from(write_copy))
               .stdin(if matches!(cmd.input, Input::Null) { Stdio::null() } else { Stdio::piped() });
        let spawned = command.spawn();
        // The Command holds the write ends; drop it so EOF arrives when the child exits.
        drop(command);
        let mut child = spawned.map_err(|e| format!("cannot run {}: {e}", program.display()))?;
        if let Some(mut stdin) = child.stdin.take() {
            let bytes: &[u8] = match &cmd.input {
                Input::Text(text) => text.as_bytes(),
                Input::Secret(secret) => secret,
                Input::Null => &[],
            };
            // A child that exits without reading gives EPIPE (SIGPIPE is ignored by Rust).
            let _ = stdin.write_all(bytes);
            drop(stdin);
        }
        let mut reader = BufReader::new(std::fs::File::from(read_end));
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buffer);
                    for part in text.trim_end_matches(['\n', '\r']).split('\r') {
                        line(part);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        use std::os::unix::process::ExitStatusExt;
        Ok(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }
}

/// Random bytes from the kernel.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    let mut filled = 0;
    while filled < N {
        // SAFETY: writes at most N - filled bytes into the local buffer.
        let n = unsafe { libc::getrandom(bytes[filled..].as_mut_ptr().cast(), N - filled, 0) };
        if n > 0 {
            filled += n as usize;
        } else if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            panic!("getrandom failed");
        }
    }
    bytes
}

pub fn random_hex<const N: usize>() -> String { random_bytes::<N>().iter().map(|b| format!("{b:02x}")).collect() }

/// A random version-4 UUID.
pub fn random_uuid() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", h[0..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..16].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_quotes_and_hides_secrets() {
        let cmd = Cmd::new(&["mkfs.ext4", "-F", "-L", "My data", "/dev/sda2"]);
        assert_eq!(cmd.display(), "mkfs.ext4 -F -L 'My data' /dev/sda2");
        let cmd = Cmd::new(&["e2label", "/dev/sda2", "it's"]);
        assert_eq!(cmd.display(), "e2label /dev/sda2 'it'\\''s'");
        let cmd = Cmd::new(&["cryptsetup", "luksFormat", "--key-file=-", "/dev/sda2"]).secret(b"hunter2");
        assert!(!cmd.display().contains("hunter2"));
        assert!(!format!("{cmd:?}").contains("hunter2"));
        let cmd = Cmd::new(&["sfdisk", "/dev/sda"]).text("label: gpt\n".into());
        assert_eq!(cmd.display(), "sfdisk /dev/sda <<< 'label: gpt'");
    }

    #[test]
    fn resolve_refuses_paths() {
        assert!(resolve("../bin/sh").is_err());
        assert!(resolve("/bin/sh").is_err());
        assert!(resolve("").is_err());
        assert!(resolve("tessel-no-such-program").is_err());
        assert!(resolve("sh").unwrap().is_absolute());
    }

    #[test]
    fn real_runner_clears_environment_and_reads_output() {
        let mut lines = Vec::new();
        let status = RealRunner.run(&Cmd::new(&["env"]), &mut |l| lines.push(l.to_string())).unwrap();
        assert_eq!(status, 0);
        let mut sorted = lines.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["LC_ALL=C".to_string(), format!("PATH={PATH}")]);
        let mut lines = Vec::new();
        let status = RealRunner.run(&Cmd::new(&["cat"]).secret(b"abc\ndef"), &mut |l| lines.push(l.to_string())).unwrap();
        assert_eq!((status, lines.clone()), (0, vec!["abc".to_string(), "def".to_string()]));
        let status = RealRunner.run(&Cmd::new(&["sh", "-c", "echo err >&2; exit 3"]), &mut |l| lines.push(l.to_string())).unwrap();
        assert_eq!(status, 3);
        assert_eq!(lines.last().unwrap(), "err");
    }

    #[test]
    fn uuids() {
        let u = random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert_ne!(u, random_uuid());
    }
}
