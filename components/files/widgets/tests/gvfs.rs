//! PDF previews through the real gvfs (tests of `poppler::Document::from_gfile`).
//!
//! Like the MTP backend (issue #95), gvfs' archive backend cannot tell the size of
//! an open stream. It cannot seek either, so poppler refused these files where it
//! aborted for a phone's. Runs only inside
//! `components/files/ops/tests/run_gvfs.sh` (private bus with its own gvfsd,
//! private HOME and XDG directories); under plain `cargo test` it returns at once.

#[allow(dead_code)]
#[path = "../src/testfile.rs"]
mod testfile;

use gio::prelude::*;
use tessel_files_widgets::information::{decode_pdf, Payload};

fn quote(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) { (b as char).to_string() }
                     else { format!("%{b:02X}") }).collect()
}

/// A stored (uncompressed) tar with one member.
fn tar(name: &str, data: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..107].copy_from_slice(b"0000644");
    header[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    header[136..147].copy_from_slice(b"00000000000");
    header[156] = b'0';
    header[257..265].copy_from_slice(b"ustar\x0000");
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|b| *b as u32).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = header.to_vec();
    out.extend(data);
    out.resize(out.len().next_multiple_of(512) + 1024, 0);
    out
}

#[test]
fn test_pdf_inside_an_archive_is_previewed() {
    if std::env::var("TESSEL_FILES_GVFS_ISOLATED").as_deref() != Ok("1") {
        eprintln!("GVfs checks run only inside run_gvfs.sh; skipping");
        return;
    }
    let root = std::env::var("TESSEL_FILES_GVFS_TEST_ROOT").expect("test root");
    let home = std::env::var("HOME").expect("HOME");
    assert!(home.starts_with(&root));
    assert!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default().contains(&root));
    let archive = std::path::Path::new(&home).join("guide.tar");
    std::fs::write(&archive, tar("Guide.pdf", &testfile::pdf(2))).unwrap();
    let location = gio::File::for_uri(&format!("archive://{}/", quote(&quote(&gio::File::for_path(&archive).uri()))));
    let context = glib::MainContext::new();
    context.with_thread_default(|| {
        context.block_on(location.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&gio::MountOperation::new())))
    }).unwrap().expect("mount the archive");
    let file = location.child("Guide.pdf");
    assert!(!file.is_native());
    let stream = file.read(gio::Cancellable::NONE).unwrap();
    let error = stream.query_info("standard::size", gio::Cancellable::NONE).expect_err("the premise: no size from the stream");
    assert!(error.matches(gio::IOErrorEnum::NotSupported), "{error}");
    let (payload, details, error) = decode_pdf(&file, &gio::Cancellable::new());
    assert_eq!(error, "");
    assert!(matches!(payload, Some(Payload::Texture(_))));
    assert_eq!(details[0], ("Pages".to_string(), "2".to_string()));
    let _ = std::fs::remove_file(&archive);
}
