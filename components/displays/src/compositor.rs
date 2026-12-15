//! tessel-wc's control socket, for what wlr-output-management has no request
//! for: showing one monitor's picture on another (`mirror-output`, see
//! components/wc/TESSEL.md).

use serde_json::Value;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One wish the compositor keeps: `output` shows the picture of `source`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mirror {
    pub output: String,
    pub source: String,
    /// It does so right now; not while the source is unplugged or off.
    pub active: bool,
}

/// What a reply says about mirroring.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// False with a tessel-wc from before mirroring.
    pub supported: bool,
    pub mirrors: Vec<Mirror>,
    /// Why the request was refused; empty when it was not.
    pub error: String,
}

pub fn parse_reply(reply: &Value) -> Reply {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Reply {
        supported: reply.get("mirror_supported") == Some(&Value::Bool(true)),
        mirrors: reply.get("mirrors").and_then(Value::as_array).map(|list| list.iter().map(|item| Mirror {
            output: text(item, "output"), source: text(item, "source"), active: item.get("active") == Some(&Value::Bool(true)),
        }).collect()).unwrap_or_default(),
        error: text(reply, "error"),
    }
}

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn new(parent: &Path) -> std::io::Result<Self> {
        let mut template = parent.join("td-XXXXXX").as_os_str().as_bytes().to_vec();
        template.push(0);
        // SAFETY: a writable, NUL-terminated template.
        if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        template.pop();
        Ok(Self(PathBuf::from(std::ffi::OsStr::from_bytes(&template))))
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// One request and its answer. `status` only asks.
pub fn request(command: &str) -> std::io::Result<Reply> {
    use std::io::{Error, ErrorKind};
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    if display.is_empty() || display.contains('/') {
        return Err(Error::new(ErrorKind::NotFound, "no tessel-wc session"));
    }
    let runtime = tessel_core::paths::runtime_dir();
    let target = runtime.join(format!("tessel-tiling-{display}.sock"));
    let metadata = std::fs::metadata(&target)?;
    // SAFETY: no arguments, cannot fail.
    if metadata.uid() != unsafe { libc::getuid() } || !metadata.file_type().is_socket() {
        return Err(Error::new(ErrorKind::PermissionDenied, "the control socket belongs to another user"));
    }
    let folder = TemporaryDirectory::new(&runtime)?;
    let channel = UnixDatagram::bind(folder.0.join("r"))?;
    channel.set_read_timeout(Some(Duration::from_millis(1500)))?;
    channel.set_write_timeout(Some(Duration::from_millis(1500)))?;
    channel.connect(&target)?;
    channel.send(command.as_bytes())?;
    let mut buffer = vec![0u8; 65536];
    let length = channel.recv(&mut buffer)?;
    let reply: Value = serde_json::from_slice(&buffer[..length])?;
    Ok(parse_reply(&reply))
}
