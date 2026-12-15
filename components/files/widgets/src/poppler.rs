//! Minimal poppler-glib binding loaded with `dlopen("libpoppler-glib.so.8")`
//! (Python: `gi.require_version('Poppler', '0.18')`). No build-time link, so a
//! system without poppler-glib still runs Files; PDF previews then report
//! "Preview unavailable" exactly like the Python `ImportError` path.
//!
//! Poppler never gets a remote file itself. `poppler_document_new_from_gfile`
//! reads those through its `CachedFile`, which asks the open stream for its
//! size and indexes an empty vector (an abort, not an error) when that fails.
//! gvfs cannot answer it for `mtp://`, and no backend answers once the preview is
//! cancelled (issue #95). Streams that cannot seek (`archive://`) it refuses.

use gio::prelude::*;
use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::sync::OnceLock;

type GError = glib::ffi::GError;

#[allow(clippy::type_complexity)]
struct Api {
    new_from_bytes: unsafe extern "C" fn(*mut glib::ffi::GBytes, *const c_char, *mut *mut GError) -> *mut c_void,
    new_from_file: unsafe extern "C" fn(*const c_char, *const c_char, *mut *mut GError) -> *mut c_void,
    n_pages: unsafe extern "C" fn(*mut c_void) -> c_int,
    get_page: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
    title: unsafe extern "C" fn(*mut c_void) -> *mut c_char,
    author: unsafe extern "C" fn(*mut c_void) -> *mut c_char,
    page_size: unsafe extern "C" fn(*mut c_void, *mut c_double, *mut c_double),
    render: unsafe extern "C" fn(*mut c_void, *mut cairo_sys::cairo_t),
    render_for_printing: unsafe extern "C" fn(*mut c_void, *mut cairo_sys::cairo_t),
}

use gtk::cairo::ffi as cairo_sys;

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let name = CString::new("libpoppler-glib.so.8").unwrap();
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if handle.is_null() {
            return None;
        }
        let symbol = |name: &str| -> Option<*mut c_void> {
            let name = CString::new(name).unwrap();
            let pointer = libc::dlsym(handle, name.as_ptr());
            (!pointer.is_null()).then_some(pointer)
        };
        Some(Api {
            new_from_bytes: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_new_from_bytes")?),
            new_from_file: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_new_from_file")?),
            n_pages: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_get_n_pages")?),
            get_page: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_get_page")?),
            title: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_get_title")?),
            author: std::mem::transmute::<*mut c_void, _>(symbol("poppler_document_get_author")?),
            page_size: std::mem::transmute::<*mut c_void, _>(symbol("poppler_page_get_size")?),
            render: std::mem::transmute::<*mut c_void, _>(symbol("poppler_page_render")?),
            render_for_printing: std::mem::transmute::<*mut c_void, _>(symbol("poppler_page_render_for_printing")?),
        })
    }).as_ref()
}

/// Whether poppler-glib could be loaded.
pub fn available() -> bool {
    api().is_some()
}

/// Why a document could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// poppler-glib is not installed (Python `ImportError`).
    Missing,
    /// A remote document above the caller's limit.
    TooLarge,
    Glib(glib::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Missing => f.write_str("Poppler is not installed"),
            OpenError::TooLarge => f.write_str("This document is too large to open from here."),
            OpenError::Glib(error) => f.write_str(error.message()),
        }
    }
}

/// An owned `PopplerDocument` (one thread at a time).
pub struct Document(*mut c_void);
// SAFETY: a PopplerDocument is used by a single thread at a time (moved into
// the worker that renders it, or kept on the main thread for printing).
unsafe impl Send for Document {}

/// An owned `PopplerPage`.
pub struct Page(*mut c_void);
unsafe impl Send for Page {}

fn take_error(error: *mut GError) -> OpenError {
    if error.is_null() {
        OpenError::Glib(glib::Error::new(gio::IOErrorEnum::Failed, "The document could not be opened"))
    } else {
        OpenError::Glib(unsafe { glib::translate::from_glib_full(error) })
    }
}

fn owned_text(pointer: *mut c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned();
    unsafe { glib::ffi::g_free(pointer.cast()) };
    Some(text)
}

/// The whole file, read front to back in small requests (MTP serves one request
/// at a time, so a copy running next to this gets its turn between two of them).
fn read_all(file: &gio::File, cancellable: Option<&gio::Cancellable>, limit: u64) -> Result<glib::Bytes, OpenError> {
    let stream = file.read(cancellable).map_err(OpenError::Glib)?;
    let mut data: Vec<u8> = Vec::new();
    let result = loop {
        // GIO leaves this check to the stream, and not every stream makes it.
        if let Some(Err(error)) = cancellable.map(|c| c.set_error_if_cancelled()) {
            break Err(OpenError::Glib(error));
        }
        match stream.read_bytes(128 * 1024, cancellable) {
            Ok(chunk) if chunk.is_empty() => break Ok(()),
            Ok(chunk) if (data.len() + chunk.len()) as u64 > limit => break Err(OpenError::TooLarge),
            Ok(chunk) => data.extend_from_slice(&chunk),
            Err(error) => break Err(OpenError::Glib(error)),
        }
    };
    let _ = stream.close(gio::Cancellable::NONE);
    result.map(|()| glib::Bytes::from_owned(data))
}

impl Document {
    /// Open a local file in place, or a remote one from a copy in memory of at
    /// most `limit` bytes. Blocking: remote files belong on a worker thread.
    pub fn from_gfile(file: &gio::File, cancellable: Option<&gio::Cancellable>, limit: u64) -> Result<Self, OpenError> {
        if file.is_native() {
            return Self::from_uri(&file.uri());
        }
        // Without poppler there is no reason to download anything.
        api().ok_or(OpenError::Missing)?;
        Self::from_bytes(&read_all(file, cancellable, limit)?)
    }

    /// `Poppler.Document.new_from_bytes(bytes, None)`; the document keeps `bytes`.
    pub fn from_bytes(bytes: &glib::Bytes) -> Result<Self, OpenError> {
        use glib::translate::ToGlibPtr;
        let api = api().ok_or(OpenError::Missing)?;
        if bytes.is_empty() {
            return Err(take_error(std::ptr::null_mut()));
        }
        let mut error = std::ptr::null_mut();
        let pointer: *mut glib::ffi::GBytes = bytes.to_glib_none().0;
        let document = unsafe { (api.new_from_bytes)(pointer, std::ptr::null(), &mut error) };
        if document.is_null() { Err(take_error(error)) } else { Ok(Self(document)) }
    }

    /// `Poppler.Document.new_from_file(uri, None)`.
    pub fn from_uri(uri: &str) -> Result<Self, OpenError> {
        let api = api().ok_or(OpenError::Missing)?;
        let uri = CString::new(uri).map_err(|_| OpenError::Glib(glib::Error::new(gio::IOErrorEnum::InvalidArgument, "Invalid URI")))?;
        let mut error = std::ptr::null_mut();
        let document = unsafe { (api.new_from_file)(uri.as_ptr(), std::ptr::null(), &mut error) };
        if document.is_null() { Err(take_error(error)) } else { Ok(Self(document)) }
    }

    pub fn n_pages(&self) -> i32 {
        unsafe { (api().unwrap().n_pages)(self.0) }
    }

    pub fn page(&self, index: i32) -> Option<Page> {
        let page = unsafe { (api().unwrap().get_page)(self.0, index) };
        (!page.is_null()).then_some(Page(page))
    }

    pub fn title(&self) -> Option<String> {
        owned_text(unsafe { (api().unwrap().title)(self.0) })
    }

    pub fn author(&self) -> Option<String> {
        owned_text(unsafe { (api().unwrap().author)(self.0) })
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) };
    }
}

impl Page {
    /// Size in PostScript points.
    pub fn size(&self) -> (f64, f64) {
        let (mut width, mut height) = (0.0, 0.0);
        unsafe { (api().unwrap().page_size)(self.0, &mut width, &mut height) };
        (width, height)
    }

    pub fn render(&self, cr: &gtk::cairo::Context) {
        unsafe { (api().unwrap().render)(self.0, cr.to_raw_none()) };
    }

    pub fn render_for_printing(&self, cr: &gtk::cairo::Context) {
        unsafe { (api().unwrap().render_for_printing)(self.0, cr.to_raw_none()) };
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::information::{decode_pdf, Payload};
    use crate::testfile;
    use std::sync::atomic::Ordering;

    /// Like mtp://: the open stream can seek but cannot tell its size (an abort in poppler).
    #[test]
    fn remote_pdf_without_a_stream_size_is_previewed() {
        assert!(available(), "poppler-glib is not loadable");
        let (file, reads) = testfile::remote(testfile::pdf(2), None);
        assert!(!file.is_native());
        let (payload, details, error) = decode_pdf(&file, &gio::Cancellable::new());
        assert_eq!(error, "");
        assert!(matches!(payload, Some(Payload::Texture(_))));
        assert_eq!(details[0], ("Pages".to_string(), "2".to_string()));
        assert!(reads.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn damaged_and_empty_remote_pdfs_are_errors() {
        let whole = testfile::pdf(2);
        for data in [Vec::new(), b"%PDF-1.7".to_vec(), whole[..whole.len() / 3].to_vec(), vec![0; 8192], vec![b'x'; 8193]] {
            let (file, _) = testfile::remote(data, None);
            // A truncated document may be repaired by poppler; it must only not abort.
            let _ = decode_pdf(&file, &gio::Cancellable::new());
        }
        let (file, _) = testfile::remote(Vec::new(), None);
        assert_eq!(decode_pdf(&file, &gio::Cancellable::new()).2, "Preview unavailable");
    }

    #[test]
    fn remote_pdf_stops_at_the_limit_and_when_cancelled() {
        let (file, reads) = testfile::remote(vec![b'x'; 4 * 1024 * 1024], None);
        assert!(matches!(Document::from_gfile(&file, None, 1024 * 1024), Err(OpenError::TooLarge)));
        let used = reads.load(Ordering::SeqCst);
        assert_eq!(used, 9, "128 KiB requests up to the first byte past 1 MiB");
        // Cancelled from inside the third read: no further request reaches the device.
        let token = gio::Cancellable::new();
        let (file, reads) = testfile::remote(vec![b'x'; 4 * 1024 * 1024], Some((3, token.clone())));
        let error = Document::from_gfile(&file, Some(&token), u64::MAX).err();
        assert!(matches!(error, Some(OpenError::Glib(ref e)) if e.matches(gio::IOErrorEnum::Cancelled)), "{error:?}");
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        // Cancelled before it starts.
        let (file, reads) = testfile::remote(testfile::pdf(2), None);
        assert!(Document::from_gfile(&file, Some(&token), u64::MAX).is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }
}
