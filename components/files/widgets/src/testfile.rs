//! Test only (also included by `tests/`): PDF fixtures, and a `GFile` as gvfs
//! presents one on a phone (mtp://). It is not native, and its stream can be read
//! and seeked but cannot be asked for its size (`g_file_input_stream_query_info`
//! fails with NOT_SUPPORTED).

use gio::prelude::*;
use gio::subclass::prelude::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Cancel the token from inside the given read (1 = the first).
pub type CancelAt = Option<(usize, gio::Cancellable)>;

#[derive(Clone, Default)]
struct Source {
    data: Arc<Vec<u8>>,
    reads: Arc<AtomicUsize>,
    cancel: CancelAt,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RemoteStream {
        pub(super) source: RefCell<Source>,
        pub(super) position: RefCell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RemoteStream {
        const NAME: &'static str = "TesselFilesTestRemoteStream";
        type Type = super::RemoteStream;
        type ParentType = gio::FileInputStream;
    }

    impl ObjectImpl for RemoteStream {}

    impl InputStreamImpl for RemoteStream {
        fn read(&self, buffer: &mut [u8], _cancellable: Option<&gio::Cancellable>) -> Result<usize, glib::Error> {
            let source = self.source.borrow();
            let number = source.reads.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((_, token)) = source.cancel.as_ref().filter(|(at, _)| *at == number) {
                token.cancel();
            }
            let mut position = self.position.borrow_mut();
            let count = buffer.len().min(source.data.len() - *position);
            buffer[..count].copy_from_slice(&source.data[*position..*position + count]);
            *position += count;
            Ok(count)
        }
    }

    #[derive(Default)]
    pub struct RemoteFile {
        pub(super) source: Mutex<Source>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RemoteFile {
        const NAME: &'static str = "TesselFilesTestRemoteFile";
        type Type = super::RemoteFile;
        type Interfaces = (gio::File,);
    }

    impl ObjectImpl for RemoteFile {}

    impl FileImpl for RemoteFile {
        const SUPPORT_THREAD_CONTEXT: bool = true;

        fn is_native(&self) -> bool {
            false
        }
        fn uri(&self) -> String {
            "mtp://phone/Download/Guide.pdf".into()
        }
        fn parse_name(&self) -> String {
            FileImpl::uri(self)
        }
        fn basename(&self) -> Option<std::path::PathBuf> {
            Some("Guide.pdf".into())
        }
        fn path(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn query_info(&self, _attributes: &str, _flags: gio::FileQueryInfoFlags, _cancellable: Option<&gio::Cancellable>)
                      -> Result<gio::FileInfo, glib::Error> {
            let info = gio::FileInfo::new();
            info.set_size(self.source.lock().unwrap().data.len() as i64);
            Ok(info)
        }
        fn read_fn(&self, _cancellable: Option<&gio::Cancellable>) -> Result<gio::FileInputStream, glib::Error> {
            let stream: super::RemoteStream = glib::Object::new();
            stream.imp().source.replace(self.source.lock().unwrap().clone());
            Ok(stream.upcast())
        }
    }
}

unsafe extern "C" fn can_seek(_stream: *mut gio::ffi::GFileInputStream) -> glib::ffi::gboolean {
    glib::ffi::GTRUE
}

unsafe extern "C" fn seek(stream: *mut gio::ffi::GFileInputStream, offset: i64, kind: glib::ffi::GSeekType,
                          _cancellable: *mut gio::ffi::GCancellable, _error: *mut *mut glib::ffi::GError) -> glib::ffi::gboolean {
    use glib::translate::from_glib_none;
    // SAFETY: only installed in the class of RemoteStream below.
    let stream: gio::FileInputStream = unsafe { from_glib_none(stream) };
    let stream = stream.downcast::<RemoteStream>().unwrap();
    let length = stream.imp().source.borrow().data.len();
    let base = match kind {
        glib::ffi::G_SEEK_CUR => *stream.imp().position.borrow(),
        glib::ffi::G_SEEK_END => length,
        _ => 0,
    };
    stream.imp().position.replace((base as i64 + offset).clamp(0, length as i64) as usize);
    glib::ffi::GTRUE
}

// SAFETY: GFileInputStream adds no state that needs initialisation, and leaving its
// query_info unset is the point. gio-rs has no trait for subclassing it.
unsafe impl glib::subclass::types::IsSubclassable<imp::RemoteStream> for gio::FileInputStream {
    fn class_init(class: &mut glib::Class<Self>) {
        Self::parent_class_init::<imp::RemoteStream>(class);
        let class = class.as_mut();
        class.can_seek = Some(can_seek);
        class.seek = Some(seek);
    }
}

glib::wrapper! {
    pub struct RemoteStream(ObjectSubclass<imp::RemoteStream>) @extends gio::FileInputStream, gio::InputStream, @implements gio::Seekable;
}

glib::wrapper! {
    pub struct RemoteFile(ObjectSubclass<imp::RemoteFile>) @implements gio::File;
}

/// The file and the number of read requests its streams have served.
pub fn remote(data: Vec<u8>, cancel: CancelAt) -> (gio::File, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let file: RemoteFile = glib::Object::new();
    *file.imp().source.lock().unwrap() = Source { data: Arc::new(data), reads: reads.clone(), cancel };
    (file.upcast(), reads)
}

/// A small valid PDF with `pages` A4 pages (cairo-rs is built without PDF support).
pub fn pdf(pages: usize) -> Vec<u8> {
    let mut objects: Vec<String> = Vec::new();
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i * 2)).collect();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    objects.push(format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" ")));
    for page in 0..pages {
        let content = format!("BT /F1 40 Tf 80 720 Td (Page {}) Tj ET", page + 1);
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {} 0 R \
                              /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>", 4 + page * 2));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let xref = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        out += &format!("{offset:010} 00000 n \n");
    }
    out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
    out.into_bytes()
}
