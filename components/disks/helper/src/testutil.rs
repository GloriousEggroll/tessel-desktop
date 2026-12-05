//! Test fixtures: fake /dev, /sys and /proc trees with image files standing in
//! for block devices, and a fake command runner. Everything lives under
//! target/disks-helper-test (never TMPDIR, never a real device).

use crate::run::{Cmd, CommandRunner, Input};
use crate::sysfs::Roots;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh empty directory for one test.
pub fn scratch(tag: &str) -> PathBuf {
    let base = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../target/disks-helper-test"));
    let dir = base.join(format!("{tag}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub struct Tree {
    pub base: PathBuf,
    pub roots: Roots,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl Tree {
    pub fn new(tag: &str) -> Tree {
        let base = scratch(tag);
        for dir in ["dev/mapper", "sys/class/block", "proc/self", "run"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        write(&base.join("proc/self/mountinfo"), "22 1 0:21 / / rw,relatime - btrfs /dev/vda1 rw\n");
        write(&base.join("proc/swaps"), "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n");
        let roots = Roots::fake(&base, true);
        Tree { base, roots }
    }

    pub fn node(&self, name: &str) -> String { self.base.join("dev").join(name).to_string_lossy().into_owned() }

    pub fn sys_only_disk(&self, name: &str, majmin: &str) {
        let sys = self.base.join("sys/class/block").join(name);
        write(&sys.join("dev"), &format!("{majmin}\n"));
        write(&sys.join("size"), "2048\n");
        write(&sys.join("queue/logical_block_size"), "512\n");
        std::fs::create_dir_all(sys.join("holders")).unwrap();
    }

    /// A whole disk: sysfs entry plus a sparse image file as its /dev node.
    pub fn disk(&self, name: &str, majmin: &str, size: u64, sector: u64) {
        self.sys_only_disk(name, majmin);
        let sys = self.base.join("sys/class/block").join(name);
        write(&sys.join("size"), &format!("{}\n", size / 512));
        write(&sys.join("queue/logical_block_size"), &format!("{sector}\n"));
        write(&sys.join("ro"), "0\n");
        let file = std::fs::File::create(self.base.join("dev").join(name)).unwrap();
        file.set_len(size).unwrap();
    }

    /// A partition in sysfs (bytes); `node`: also an image file in /dev.
    #[allow(clippy::too_many_arguments)]
    pub fn part(&self, disk: &str, name: &str, number: u32, majmin: &str, start: u64, size: u64, node: bool) {
        let dir = self.base.join("sys/class/block").join(disk).join(name);
        write(&dir.join("partition"), &format!("{number}\n"));
        write(&dir.join("start"), &format!("{}\n", start / 512));
        write(&dir.join("size"), &format!("{}\n", size / 512));
        write(&dir.join("dev"), &format!("{majmin}\n"));
        std::fs::create_dir_all(dir.join("holders")).unwrap();
        let link = self.base.join("sys/class/block").join(name);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(Path::new(disk).join(name), link).unwrap();
        if node {
            let file = std::fs::File::create(self.base.join("dev").join(name)).unwrap();
            file.set_len(size.min(4 << 20)).unwrap();
        }
    }

    pub fn remove_part(&self, disk: &str, name: &str) {
        std::fs::remove_dir_all(self.base.join("sys/class/block").join(disk).join(name)).unwrap();
        std::fs::remove_file(self.base.join("sys/class/block").join(name)).unwrap();
    }

    pub fn mount(&self, line: &str) {
        let path = self.base.join("proc/self/mountinfo");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(line);
        text.push('\n');
        std::fs::write(path, text).unwrap();
    }

    pub fn swap(&self, path: &str) {
        let file = self.base.join("proc/swaps");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(&format!("{path}                               partition\t8388604\t\t0\t\t-2\n"));
        std::fs::write(file, text).unwrap();
    }

    pub fn holder(&self, name: &str, holder: &str) {
        let dir = self.base.join("sys/class/block").join(name).join("holders");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(holder), "").unwrap();
    }

    /// Replaces the base path in displayed commands with "" so goldens read /dev/….
    pub fn strip(&self, text: &str) -> String { text.replace(&self.base.to_string_lossy().into_owned(), "") }
}

#[derive(Clone, Debug)]
pub struct Call {
    pub line: String,
    pub input: Input,
}

/// Records every command; replies come from `(command-line prefix, status, output)`.
#[derive(Default)]
pub struct FakeRunner {
    /// Removed from command lines before matching and recording.
    pub base: String,
    pub calls: Vec<Call>,
    pub replies: Vec<(String, i32, String)>,
}

impl FakeRunner {
    pub fn new(tree: &Tree) -> FakeRunner { FakeRunner { base: tree.base.to_string_lossy().into_owned(), ..Default::default() } }

    pub fn lines(&self) -> Vec<String> { self.calls.iter().map(|c| c.line.clone()).collect() }

    /// Later replies take precedence over earlier ones with a matching prefix.
    pub fn reply(&mut self, prefix: &str, status: i32, output: &str) { self.replies.insert(0, (prefix.to_string(), status, output.to_string())); }
}

impl CommandRunner for FakeRunner {
    fn run(&mut self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> Result<i32, String> {
        let mut shown = cmd.argv.join(" ");
        if !self.base.is_empty() {
            shown = shown.replace(&self.base, "");
        }
        self.calls.push(Call { line: shown.clone(), input: cmd.input.clone() });
        for (prefix, status, output) in &self.replies {
            if shown.starts_with(prefix.as_str()) {
                output.lines().for_each(&mut *line);
                return Ok(*status);
            }
        }
        Ok(0)
    }
}
