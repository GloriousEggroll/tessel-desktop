//! In-process block copy for MoveData/CopyData: pread/pwrite with a 4 MiB
//! buffer, copying backwards when the destination is after the source so
//! overlapping ranges inside one device are safe; synced periodically and at
//! the end.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

pub const BUFFER: usize = 4 << 20;
const SYNC_EVERY: u64 = 256 << 20;
pub const PROGRESS_EVERY: Duration = Duration::from_millis(250);

fn sync(file: &File) -> std::io::Result<()> {
    // SAFETY: fdatasync on an open descriptor.
    if unsafe { libc::fdatasync(file.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Copies `length` bytes from `source` at `from` to `target` at `to` (`source`
/// and `target` may be the same open device). `progress` receives the done
/// fraction at most every 250 ms, and 1.0 at the end.
pub fn copy(source: &File, target: &File, from: u64, to: u64, length: u64, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let start = Instant::now();
    copy_with(source, target, from, to, length, BUFFER, &mut || start.elapsed(), progress)
}

/// `clock`: time since the copy started (injected by tests).
#[allow(clippy::too_many_arguments)]
pub fn copy_with(source: &File, target: &File, from: u64, to: u64, length: u64, buffer_size: usize,
                 clock: &mut dyn FnMut() -> Duration, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    from.checked_add(length).ok_or("source range overflows")?;
    to.checked_add(length).ok_or("target range overflows")?;
    let mut buffer = vec![0u8; buffer_size.min(length.max(1) as usize).max(1)];
    let backwards = to > from;
    let mut done = 0u64;
    let mut since_sync = 0u64;
    let mut last = clock();
    while done < length {
        let n = (length - done).min(buffer.len() as u64);
        // Offset of this chunk inside the range.
        let offset = if backwards { length - done - n } else { done };
        let chunk = &mut buffer[..n as usize];
        source.read_exact_at(chunk, from + offset).map_err(|e| format!("read error at byte {}: {e}", from + offset))?;
        target.write_all_at(chunk, to + offset).map_err(|e| format!("write error at byte {}: {e}", to + offset))?;
        done += n;
        since_sync += n;
        if since_sync >= SYNC_EVERY {
            sync(target).map_err(|e| format!("sync failed: {e}"))?;
            since_sync = 0;
        }
        let now = clock();
        if now.saturating_sub(last) >= PROGRESS_EVERY && done < length {
            progress(done as f64 / length as f64);
            last = now;
        }
    }
    sync(target).map_err(|e| format!("sync failed: {e}"))?;
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::scratch;
    use std::os::unix::fs::OpenOptionsExt;

    fn pattern(len: usize) -> Vec<u8> {
        let mut x: u32 = 0x1234_5678;
        (0..len).map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        }).collect()
    }

    fn image(name: &str, data: &[u8]) -> (std::path::PathBuf, File) {
        let path = scratch("copy").join(name);
        std::fs::write(&path, data).unwrap();
        let file = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_CLOEXEC).open(&path).unwrap();
        (path, file)
    }

    /// What a correct overlapping move gives: memmove semantics.
    fn expected(data: &[u8], from: usize, to: usize, len: usize) -> Vec<u8> {
        let mut out = data.to_vec();
        out.copy_within(from..from + len, to);
        out
    }

    #[test]
    fn overlapping_moves_both_directions_odd_lengths() {
        let data = pattern(1_000_003);
        // (from, to, length, buffer): forward and backward overlaps, lengths not
        // multiples of the buffer, tiny buffers so many chunks overlap.
        let cases = [(1000, 7777, 900_001, 4096), (7777, 1000, 900_001, 4096), (0, 1, 999_999, 333), (1, 0, 999_999, 333),
                     (10, 500_000, 400_000, 65_536), (500_000, 10, 400_000, 65_536), (3, 3, 12345, 1000), (0, 999_000, 1003, 7),
                     (17, 21, 1, 4096), (5, 6, 0, 4096)];
        for (i, (from, to, len, buf)) in cases.into_iter().enumerate() {
            let (path, file) = image(&format!("move{i}"), &data);
            let mut seen = Vec::new();
            copy_with(&file, &file, from as u64, to as u64, len as u64, buf, &mut || Duration::ZERO, &mut |f| seen.push(f)).unwrap();
            drop(file);
            assert!(std::fs::read(&path).unwrap() == expected(&data, from, to, len), "case {i}");
            assert_eq!(seen.last(), Some(&1.0));
        }
    }

    #[test]
    fn copy_between_files_default_buffer() {
        let data = pattern(9 * 1024 * 1024 + 511);
        let (_, source) = image("src", &data);
        let (target_path, target) = image("dst", &vec![0u8; 12 * 1024 * 1024]);
        copy(&source, &target, 0, 1024 * 1024, data.len() as u64, &mut |_| {}).unwrap();
        let out = std::fs::read(target_path).unwrap();
        assert!(out[1024 * 1024..1024 * 1024 + data.len()] == data[..]);
        assert!(out[..1024 * 1024].iter().all(|b| *b == 0));
        assert!(out[1024 * 1024 + data.len()..].iter().all(|b| *b == 0));
    }

    #[test]
    fn reading_past_the_end_fails() {
        let (_, file) = image("short", &pattern(1000));
        assert!(copy_with(&file, &file, 500, 0, 600, 4096, &mut || Duration::ZERO, &mut |_| {}).unwrap_err().contains("read error"));
        assert!(copy_with(&file, &file, u64::MAX - 1, 0, 600, 4096, &mut || Duration::ZERO, &mut |_| {}).is_err());
    }

    #[test]
    fn progress_is_throttled() {
        // A fake clock advancing 100 ms per chunk: ten chunks give progress at
        // 300, 600 and 900 ms, then 1.0 at the end.
        let data = pattern(10 * 1000);
        let (_, file) = image("progress", &data);
        let mut now = Duration::ZERO;
        let mut clock = || {
            let t = now;
            now += Duration::from_millis(100);
            t
        };
        let mut seen = Vec::new();
        copy_with(&file, &file, 0, 0, 10_000, 1000, &mut clock, &mut |f| seen.push(f)).unwrap();
        assert_eq!(seen, vec![0.3, 0.6, 0.9, 1.0]);
    }
}
