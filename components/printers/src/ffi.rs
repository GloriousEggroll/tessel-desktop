//! Hand-written libcups 2.4 declarations (only what `cups.rs` uses). Every
//! `unsafe` call of this crate goes through `cups.rs`; nothing else touches
//! these items.

#![allow(non_camel_case_types, dead_code)]

use std::os::raw::{c_char, c_int, c_void};

#[repr(C)]
pub struct http_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ipp_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct ipp_attribute_t {
    _private: [u8; 0],
}
#[repr(C)]
pub struct http_addrlist_t {
    _private: [u8; 0],
}

// C enums are `int` sized.
pub type ipp_tag_t = c_int;
pub type ipp_op_t = c_int;
pub type ipp_status_t = c_int;
pub type http_encryption_t = c_int;

pub type cups_password_cb2_t = Option<
    extern "C" fn(prompt: *const c_char, http: *mut http_t, method: *const c_char,
                         resource: *const c_char, user_data: *mut c_void) -> *const c_char,
>;

// ipp_tag_t
pub const IPP_TAG_ZERO: ipp_tag_t = 0x00;
pub const IPP_TAG_OPERATION: ipp_tag_t = 0x01;
pub const IPP_TAG_JOB: ipp_tag_t = 0x02;
pub const IPP_TAG_END: ipp_tag_t = 0x03;
pub const IPP_TAG_PRINTER: ipp_tag_t = 0x04;
pub const IPP_TAG_UNSUPPORTED_GROUP: ipp_tag_t = 0x05;
pub const IPP_TAG_NOVALUE: ipp_tag_t = 0x13;
pub const IPP_TAG_INTEGER: ipp_tag_t = 0x21;
pub const IPP_TAG_BOOLEAN: ipp_tag_t = 0x22;
pub const IPP_TAG_ENUM: ipp_tag_t = 0x23;
pub const IPP_TAG_STRING: ipp_tag_t = 0x30;
pub const IPP_TAG_RANGE: ipp_tag_t = 0x33;
pub const IPP_TAG_TEXTLANG: ipp_tag_t = 0x35;
pub const IPP_TAG_NAMELANG: ipp_tag_t = 0x36;
pub const IPP_TAG_TEXT: ipp_tag_t = 0x41;
pub const IPP_TAG_NAME: ipp_tag_t = 0x42;
pub const IPP_TAG_KEYWORD: ipp_tag_t = 0x44;
pub const IPP_TAG_URI: ipp_tag_t = 0x45;
pub const IPP_TAG_URISCHEME: ipp_tag_t = 0x46;
pub const IPP_TAG_CHARSET: ipp_tag_t = 0x47;
pub const IPP_TAG_LANGUAGE: ipp_tag_t = 0x48;
pub const IPP_TAG_MIMETYPE: ipp_tag_t = 0x49;

// ipp_op_t
pub const IPP_OP_PRINT_JOB: ipp_op_t = 0x0002;
pub const IPP_OP_CANCEL_JOB: ipp_op_t = 0x0008;
pub const IPP_OP_GET_JOBS: ipp_op_t = 0x000A;
pub const IPP_OP_GET_PRINTER_ATTRIBUTES: ipp_op_t = 0x000B;
pub const IPP_OP_HOLD_JOB: ipp_op_t = 0x000C;
pub const IPP_OP_RELEASE_JOB: ipp_op_t = 0x000D;
pub const IPP_OP_RESTART_JOB: ipp_op_t = 0x000E;
pub const IPP_OP_PAUSE_PRINTER: ipp_op_t = 0x0010;
pub const IPP_OP_RESUME_PRINTER: ipp_op_t = 0x0011;
pub const IPP_OP_PURGE_JOBS: ipp_op_t = 0x0012;
pub const IPP_OP_CUPS_GET_DEFAULT: ipp_op_t = 0x4001;
pub const IPP_OP_CUPS_GET_PRINTERS: ipp_op_t = 0x4002;
pub const IPP_OP_CUPS_ADD_MODIFY_PRINTER: ipp_op_t = 0x4003;
pub const IPP_OP_CUPS_DELETE_PRINTER: ipp_op_t = 0x4004;
pub const IPP_OP_CUPS_ACCEPT_JOBS: ipp_op_t = 0x4008;
pub const IPP_OP_CUPS_REJECT_JOBS: ipp_op_t = 0x4009;
pub const IPP_OP_CUPS_SET_DEFAULT: ipp_op_t = 0x400A;
pub const IPP_OP_CUPS_GET_DEVICES: ipp_op_t = 0x400B;
pub const IPP_OP_CUPS_GET_PPDS: ipp_op_t = 0x400C;
pub const IPP_OP_CUPS_MOVE_JOB: ipp_op_t = 0x400D;

// ipp_status_t
pub const IPP_STATUS_OK: ipp_status_t = 0x0000;
pub const IPP_STATUS_ERROR_BAD_REQUEST: ipp_status_t = 0x0400;
pub const IPP_STATUS_ERROR_FORBIDDEN: ipp_status_t = 0x0401;
pub const IPP_STATUS_ERROR_NOT_AUTHENTICATED: ipp_status_t = 0x0402;
pub const IPP_STATUS_ERROR_NOT_AUTHORIZED: ipp_status_t = 0x0403;
pub const IPP_STATUS_ERROR_NOT_POSSIBLE: ipp_status_t = 0x0404;
pub const IPP_STATUS_ERROR_TIMEOUT: ipp_status_t = 0x0405;
pub const IPP_STATUS_ERROR_NOT_FOUND: ipp_status_t = 0x0406;
pub const IPP_STATUS_ERROR_GONE: ipp_status_t = 0x0407;
pub const IPP_STATUS_ERROR_DOCUMENT_FORMAT_NOT_SUPPORTED: ipp_status_t = 0x040A;
pub const IPP_STATUS_ERROR_INTERNAL: ipp_status_t = 0x0500;
pub const IPP_STATUS_ERROR_OPERATION_NOT_SUPPORTED: ipp_status_t = 0x0501;
pub const IPP_STATUS_ERROR_SERVICE_UNAVAILABLE: ipp_status_t = 0x0502;
pub const IPP_STATUS_ERROR_NOT_ACCEPTING_JOBS: ipp_status_t = 0x0506;
pub const IPP_STATUS_ERROR_BUSY: ipp_status_t = 0x0507;
pub const IPP_STATUS_ERROR_CUPS_AUTHENTICATION_CANCELED: ipp_status_t = 0x1000;
pub const IPP_STATUS_ERROR_CUPS_PKI: ipp_status_t = 0x1001;

pub const HTTP_ENCRYPTION_IF_REQUESTED: http_encryption_t = 0;
pub const AF_UNSPEC: c_int = 0;

// Linked by build.rs (`cargo:rustc-link-lib=cups`).
extern "C" {
    pub fn httpConnect2(host: *const c_char, port: c_int, addrlist: *mut http_addrlist_t, family: c_int,
                        encryption: http_encryption_t, blocking: c_int, msec: c_int, cancel: *mut c_int) -> *mut http_t;
    pub fn httpClose(http: *mut http_t);

    pub fn cupsServer() -> *const c_char;
    pub fn ippPort() -> c_int;
    pub fn cupsEncryption() -> http_encryption_t;
    pub fn cupsUser() -> *const c_char;
    pub fn cupsSetUser(user: *const c_char);
    pub fn cupsSetPasswordCB2(cb: cups_password_cb2_t, user_data: *mut c_void);
    pub fn cupsLastError() -> ipp_status_t;
    pub fn cupsLastErrorString() -> *const c_char;

    pub fn cupsDoRequest(http: *mut http_t, request: *mut ipp_t, resource: *const c_char) -> *mut ipp_t;
    pub fn cupsDoFileRequest(http: *mut http_t, request: *mut ipp_t, resource: *const c_char,
                             filename: *const c_char) -> *mut ipp_t;

    pub fn ippNewRequest(op: ipp_op_t) -> *mut ipp_t;
    pub fn ippDelete(ipp: *mut ipp_t);
    pub fn ippAddString(ipp: *mut ipp_t, group: ipp_tag_t, value_tag: ipp_tag_t, name: *const c_char,
                        language: *const c_char, value: *const c_char) -> *mut ipp_attribute_t;
    pub fn ippAddStrings(ipp: *mut ipp_t, group: ipp_tag_t, value_tag: ipp_tag_t, name: *const c_char,
                         num_values: c_int, language: *const c_char, values: *const *const c_char)
                         -> *mut ipp_attribute_t;
    pub fn ippAddInteger(ipp: *mut ipp_t, group: ipp_tag_t, value_tag: ipp_tag_t, name: *const c_char,
                         value: c_int) -> *mut ipp_attribute_t;
    pub fn ippAddBoolean(ipp: *mut ipp_t, group: ipp_tag_t, name: *const c_char, value: c_char)
                         -> *mut ipp_attribute_t;

    pub fn ippGetStatusCode(ipp: *mut ipp_t) -> ipp_status_t;
    pub fn ippFirstAttribute(ipp: *mut ipp_t) -> *mut ipp_attribute_t;
    pub fn ippNextAttribute(ipp: *mut ipp_t) -> *mut ipp_attribute_t;
    pub fn ippGetName(attr: *mut ipp_attribute_t) -> *const c_char;
    pub fn ippGetGroupTag(attr: *mut ipp_attribute_t) -> ipp_tag_t;
    pub fn ippGetValueTag(attr: *mut ipp_attribute_t) -> ipp_tag_t;
    pub fn ippGetCount(attr: *mut ipp_attribute_t) -> c_int;
    pub fn ippGetString(attr: *mut ipp_attribute_t, element: c_int, language: *mut *const c_char) -> *const c_char;
    pub fn ippGetInteger(attr: *mut ipp_attribute_t, element: c_int) -> c_int;
    pub fn ippGetBoolean(attr: *mut ipp_attribute_t, element: c_int) -> c_int;
    pub fn ippGetRange(attr: *mut ipp_attribute_t, element: c_int, upper: *mut c_int) -> c_int;
    pub fn ippAttributeString(attr: *mut ipp_attribute_t, buffer: *mut c_char, bufsize: usize) -> usize;
}
