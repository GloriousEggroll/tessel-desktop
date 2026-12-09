//! GNOME Keyring's encrypted keyring files (`~/.local/share/keyrings/*.keyring`,
//! "GnomeKeyring\n\r\0\n" format): reading items, and writing browser Safe
//! Storage keys into the login keyring so a browser that runs under GNOME
//! finds the same key it used under Tessel.
//!
//! The layout follows gnome-keyring's pkcs11/secret-store/gkm-secret-binary.c
//! (all integers big-endian, strings and byte arrays as a u32 length or
//! 0xffffffff for NULL):
//!
//! ```text
//! "GnomeKeyring\n\r\0\n"  major 0, minor 0, crypto 0 (AES-128-CBC), hash 0 (MD5)
//! name  time(hi,lo)  time(hi,lo)  flags  lock_timeout  hash_iterations  salt[8]  reserved u32 x4
//! n_items, then per item: id  type  hashed attributes
//! n_encrypted, then the encrypted block:
//!   MD5 of the rest of the block, then per item: label  secret  ctime  mtime
//!   reserved string + u32 x4  attributes  ACL; zero padding to 16 bytes
//! ```
//!
//! Attributes are a count and (name, type, value) with type 0 = string and
//! 1 = uint32. In the hashed table strings are the lower-case hex MD5 of the
//! value and uint32s are `0x18273645 ^ x ^ rotl(x, 16)`. Key and IV come from
//! egg_symkey_generate_simple: SHA-256(password + salt) hashed again
//! `hash_iterations - 1` times; the first 16 bytes are the key, the last 16
//! the IV.
//!
//! Writing keeps every item, attribute, ACL entry and reserved field it read
//! and only touches the browser keys it was given.
use crate::gnome_import::Imported;
use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    WrongPassword,
    Unsupported(String),
    Damaged(String),
    Io(String),
}

const HEADER: &[u8; 16] = b"GnomeKeyring\n\r\0\n";
const SCHEMA: &str = "xdg:schema";
const APPLICATION: &str = "application";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Str(Option<String>),
    U32(u32),
}

impl Value {
    fn as_string(&self) -> String {
        match self {
            Value::Str(s) => s.clone().unwrap_or_default(),
            Value::U32(n) => n.to_string(),
        }
    }

    fn hashed(&self) -> Value {
        match self {
            Value::Str(s) => Value::Str(s.as_ref().map(|s| crate::md5::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())),
            Value::U32(x) => Value::U32(0x18273645 ^ x ^ x.rotate_left(16)),
        }
    }
}

type Attributes = Vec<(String, Value)>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Access {
    types_allowed: u32,
    display_name: Option<String>,
    pathname: Option<String>,
    reserved_string: Option<String>,
    reserved: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    id: u32,
    kind: u32,
    label: Option<String>,
    secret: Option<Zeroizing<Vec<u8>>>,
    ctime: u64,
    mtime: u64,
    reserved_string: Option<String>,
    reserved: [u32; 4],
    attributes: Attributes,
    acl: Vec<Access>,
}

impl Item {
    fn string(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(n, _)| n == name).and_then(|(_, v)| match v {
            Value::Str(Some(s)) => Some(s.as_str()),
            _ => None,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Keyring {
    name: Option<String>,
    /// Read by gnome-keyring as ctime, written by it as mtime.
    time_first: u64,
    time_second: u64,
    flags: u32,
    lock_timeout: u32,
    reserved: [u32; 4],
    items: Vec<Item>,
}

// ---------------------------------------------------------------- decoding

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.data.len() - self.at < n {
            return Err(Error::Damaged("the keyring file is truncated".into()));
        }
        let out = &self.data[self.at..self.at + n];
        self.at += n;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn time(&mut self) -> Result<u64, Error> {
        Ok((self.u32()? as u64) << 32 | self.u32()? as u64)
    }

    fn array(&mut self) -> Result<Option<&'a [u8]>, Error> {
        match self.u32()? {
            0xffffffff => Ok(None),
            n if n >= 0x7fffffff => Err(Error::Damaged("a field is too long".into())),
            n => self.bytes(n as usize).map(Some),
        }
    }

    fn string(&mut self) -> Result<Option<String>, Error> {
        match self.array()? {
            None => Ok(None),
            Some(b) if b.contains(&0) => Err(Error::Damaged("a string contains a NUL".into())),
            Some(b) => std::str::from_utf8(b).map(|s| Some(s.to_owned())).map_err(|_| Error::Damaged("a string is not UTF-8".into())),
        }
    }

    fn attributes(&mut self) -> Result<Attributes, Error> {
        let n = self.u32()?;
        let mut out = Vec::new();
        for _ in 0..n {
            let name = self.string()?.ok_or_else(|| Error::Damaged("an attribute has no name".into()))?;
            let value = match self.u32()? {
                0 => Value::Str(self.string()?),
                1 => Value::U32(self.u32()?),
                t => return Err(Error::Damaged(format!("unknown attribute type {t}"))),
            };
            out.push((name, value));
        }
        Ok(out)
    }
}

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

fn derive(password: &[u8], salt: &[u8; 8], iterations: u32) -> (Zeroizing<[u8; 16]>, Zeroizing<[u8; 16]>) {
    let mut digest = Zeroizing::new([0u8; 32]);
    let mut hasher = Sha256::new();
    hasher.update(password);
    hasher.update(salt);
    digest.copy_from_slice(&hasher.finalize());
    for _ in 1..iterations.max(1) {
        let next = Sha256::digest(&digest[..]);
        digest.copy_from_slice(&next);
    }
    let mut key = Zeroizing::new([0u8; 16]);
    let mut iv = Zeroizing::new([0u8; 16]);
    key.copy_from_slice(&digest[..16]);
    iv.copy_from_slice(&digest[16..]);
    (key, iv)
}

fn decode(data: &[u8], password: &[u8]) -> Result<Keyring, Error> {
    if data.len() < HEADER.len() || &data[..HEADER.len()] != HEADER {
        if data.starts_with(b"[keyring]") {
            return Err(Error::Unsupported("this is a plain-text keyring file".into()));
        }
        return Err(Error::Unsupported("not a GNOME keyring file".into()));
    }
    let mut r = Reader { data, at: HEADER.len() };
    let version = r.bytes(4)?;
    if version != [0, 0, 0, 0] {
        return Err(Error::Unsupported(format!("keyring format {}.{}, crypto {}, hash {}", version[0], version[1], version[2], version[3])));
    }
    let name = r.string()?;
    let time_first = r.time()?;
    let time_second = r.time()?;
    let flags = r.u32()?;
    let lock_timeout = r.u32()?;
    let iterations = r.u32()?;
    let mut salt = [0u8; 8];
    salt.copy_from_slice(r.bytes(8)?);
    let reserved = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
    let count = r.u32()?;
    let mut items = Vec::new();
    for _ in 0..count {
        let id = r.u32()?;
        let kind = r.u32()?;
        let _hashed = r.attributes()?;
        items.push(Item {
            id,
            kind,
            label: None,
            secret: None,
            ctime: 0,
            mtime: 0,
            reserved_string: None,
            reserved: [0; 4],
            attributes: Vec::new(),
            acl: Vec::new(),
        });
    }
    let size = r.u32()? as usize;
    if size % 16 != 0 || size < 16 {
        return Err(Error::Damaged("the encrypted part has a bad size".into()));
    }
    let mut plain = Zeroizing::new(r.bytes(size)?.to_vec());
    if iterations == 0 {
        return Err(Error::Damaged("hash iterations is 0".into()));
    }
    let (key, iv) = derive(password, &salt, iterations);
    Aes128CbcDec::new((&*key).into(), (&*iv).into())
        .decrypt_padded_mut::<NoPadding>(&mut plain)
        .map_err(|_| Error::Damaged("the encrypted part has a bad size".into()))?;
    if crate::md5::digest(&plain[16..]) != plain[..16] {
        return Err(Error::WrongPassword);
    }
    let mut p = Reader { data: &plain, at: 16 };
    for item in &mut items {
        item.label = p.string()?;
        item.secret = p.array()?.map(|s| Zeroizing::new(s.to_vec()));
        item.ctime = p.time()?;
        item.mtime = p.time()?;
        item.reserved_string = p.string()?;
        item.reserved = [p.u32()?, p.u32()?, p.u32()?, p.u32()?];
        item.attributes = p.attributes()?;
        let n = p.u32()?;
        for _ in 0..n {
            item.acl.push(Access {
                types_allowed: p.u32()?,
                display_name: p.string()?,
                pathname: p.string()?,
                reserved_string: p.string()?,
                reserved: p.u32()?,
            });
        }
    }
    Ok(Keyring { name, time_first, time_second, flags, lock_timeout, reserved, items })
}

// ---------------------------------------------------------------- encoding

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_time(out: &mut Vec<u8>, t: u64) {
    put_u32(out, (t >> 32) as u32);
    put_u32(out, t as u32);
}

fn put_array(out: &mut Vec<u8>, v: Option<&[u8]>) {
    match v {
        None => put_u32(out, 0xffffffff),
        Some(b) => {
            put_u32(out, b.len() as u32);
            out.extend_from_slice(b);
        }
    }
}

fn put_string(out: &mut Vec<u8>, s: &Option<String>) {
    put_array(out, s.as_deref().map(str::as_bytes));
}

fn put_attributes(out: &mut Vec<u8>, attributes: &Attributes, hashed: bool) {
    put_u32(out, attributes.len() as u32);
    for (name, value) in attributes {
        put_string(out, &Some(name.clone()));
        let value = if hashed { value.hashed() } else { value.clone() };
        match value {
            Value::Str(s) => {
                put_u32(out, 0);
                put_string(out, &s);
            }
            Value::U32(n) => {
                put_u32(out, 1);
                put_u32(out, n);
            }
        }
    }
}

fn check_lengths(keyring: &Keyring) -> Result<(), Error> {
    let too_long = |s: &[u8]| s.len() >= 0x7fffffff;
    let bad_string = |s: &Option<String>| s.as_ref().is_some_and(|s| too_long(s.as_bytes()) || s.contains('\0'));
    for item in &keyring.items {
        let attrs_bad = item.attributes.iter().any(|(n, v)| bad_string(&Some(n.clone())) || matches!(v, Value::Str(s) if bad_string(s)));
        if bad_string(&item.label) || item.secret.as_ref().is_some_and(|s| too_long(s)) || attrs_bad {
            return Err(Error::Unsupported("an item has a field gnome-keyring cannot store".into()));
        }
    }
    Ok(())
}

fn encode(keyring: &Keyring, password: &[u8], salt: [u8; 8], iterations: u32) -> Result<Vec<u8>, Error> {
    check_lengths(keyring)?;
    let mut out = HEADER.to_vec();
    out.extend_from_slice(&[0, 0, 0, 0]);
    put_string(&mut out, &keyring.name);
    put_time(&mut out, keyring.time_first);
    put_time(&mut out, keyring.time_second);
    put_u32(&mut out, keyring.flags);
    put_u32(&mut out, keyring.lock_timeout);
    put_u32(&mut out, iterations);
    out.extend_from_slice(&salt);
    for r in keyring.reserved {
        put_u32(&mut out, r);
    }
    put_u32(&mut out, keyring.items.len() as u32);
    for item in &keyring.items {
        put_u32(&mut out, item.id);
        put_u32(&mut out, item.kind);
        put_attributes(&mut out, &item.attributes, true);
    }

    let mut plain = Zeroizing::new(vec![0u8; 16]);
    for item in &keyring.items {
        put_string(&mut plain, &item.label);
        put_array(&mut plain, item.secret.as_ref().map(|s| s.as_slice()));
        put_time(&mut plain, item.ctime);
        put_time(&mut plain, item.mtime);
        put_string(&mut plain, &item.reserved_string);
        for r in item.reserved {
            put_u32(&mut plain, r);
        }
        put_attributes(&mut plain, &item.attributes, false);
        put_u32(&mut plain, item.acl.len() as u32);
        for a in &item.acl {
            put_u32(&mut plain, a.types_allowed);
            put_string(&mut plain, &a.display_name);
            put_string(&mut plain, &a.pathname);
            put_string(&mut plain, &a.reserved_string);
            put_u32(&mut plain, a.reserved);
        }
    }
    while plain.len() % 16 != 0 {
        plain.push(0);
    }
    let digest = crate::md5::digest(&plain[16..]);
    plain[..16].copy_from_slice(&digest);
    let (key, iv) = derive(password, &salt, iterations);
    let len = plain.len();
    Aes128CbcEnc::new((&*key).into(), (&*iv).into())
        .encrypt_padded_mut::<NoPadding>(&mut plain, len)
        .map_err(|_| Error::Damaged("cannot encrypt".into()))?;
    put_u32(&mut out, len as u32);
    out.extend_from_slice(&plain);
    Ok(out)
}

// ---------------------------------------------------------------- files

fn io(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::Io(format!("{what} {}: {e}", path.display()))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random_salt_and_iterations() -> Result<([u8; 8], u32), Error> {
    let mut salt = [0u8; 8];
    crate::crypto::random(&mut salt).map_err(Error::Io)?;
    let mut r = [0u8; 4];
    crate::crypto::random(&mut r).map_err(Error::Io)?;
    // gnome-keyring: g_random_int_range (1000, 4096)
    Ok((salt, 1000 + u32::from_le_bytes(r) % 3096))
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), Error> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = dir.join(format!(".{name}.tessel-{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&temp, path)?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        io("cannot write", path, e)
    })
}

/// Every item of the encrypted keyring at `path`, opened with `password`.
pub fn read(path: &Path, password: &[u8]) -> Result<Vec<Imported>, Error> {
    let data = std::fs::read(path).map_err(|e| io("cannot read", path, e))?;
    let keyring = decode(&data, password)?;
    Ok(keyring
        .items
        .into_iter()
        .map(|item| Imported {
            label: item.label.unwrap_or_default(),
            attributes: item.attributes.iter().map(|(n, v)| (n.clone(), v.as_string())).collect::<BTreeMap<_, _>>(),
            secret: item.secret.unwrap_or_default(),
        })
        .collect())
}

/// Put `keys` (browser Safe Storage items: `xdg:schema` =
/// [`crate::kwallet_import::BROWSER_KEY_SCHEMA`] and `application`) into the
/// keyring at `path` (normally `login.keyring`), opened with `password`:
/// an item with the same `xdg:schema` + `application` gets the new secret
/// (its label and other attributes are kept), others are added. Creates the keyring (named "Login") when it does not
/// exist. Returns whether the file changed.
pub fn write_browser_keys(path: &Path, password: &[u8], keys: &[Imported]) -> Result<bool, Error> {
    let existing = match std::fs::read(path) {
        Ok(data) => Some(data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io("cannot read", path, e)),
    };
    let t = now();
    let mut keyring = match &existing {
        Some(data) => decode(data, password)?,
        None => Keyring { name: Some("Login".into()), time_first: t, time_second: t, flags: 0, lock_timeout: 0, reserved: [0; 4], items: Vec::new() },
    };

    let mut changed = false;
    for key in keys {
        let (Some(schema), Some(application)) = (key.attributes.get(SCHEMA), key.attributes.get(APPLICATION)) else {
            continue;
        };
        let found = keyring.items.iter_mut().find(|i| i.string(SCHEMA) == Some(schema) && i.string(APPLICATION) == Some(application));
        match found {
            Some(item) => {
                // Only the secret is replaced: the item's label (whoever wrote it),
                // other attributes and ACL stay as they are.
                if item.secret.as_ref().map(|s| s.as_slice()) != Some(key.secret.as_slice()) {
                    item.secret = Some(key.secret.clone());
                    item.mtime = t;
                    changed = true;
                }
            }
            None => {
                let id = keyring.items.iter().map(|i| i.id).max().unwrap_or(0).checked_add(1).ok_or_else(|| Error::Unsupported("no free item id".into()))?;
                keyring.items.push(Item {
                    id,
                    kind: 0, // GNOME_KEYRING_ITEM_GENERIC_SECRET
                    label: Some(key.label.clone()),
                    secret: Some(key.secret.clone()),
                    ctime: t,
                    mtime: t,
                    reserved_string: None,
                    reserved: [0; 4],
                    attributes: key.attributes.iter().map(|(n, v)| (n.clone(), Value::Str(Some(v.clone())))).collect(),
                    acl: Vec::new(),
                });
                changed = true;
            }
        }
    }
    if existing.is_some() && !changed {
        return Ok(false);
    }
    // gnome-keyring writes the modification time first.
    keyring.time_first = t;

    let (salt, iterations) = random_salt_and_iterations()?;
    let data = encode(&keyring, password, salt, iterations)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    if existing.is_some() {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".tessel-backup");
        let backup = std::path::PathBuf::from(backup);
        if !backup.exists() {
            let original = existing.as_deref().unwrap_or_default();
            write_atomic(&backup, original)?;
        }
    } else {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| io("cannot create", dir, e))?;
    }
    write_atomic(path, &data)?;
    if existing.is_none() && path.file_name().is_some_and(|n| n == "login.keyring") {
        let default = dir.join("default");
        if !default.exists() {
            write_atomic(&default, b"login")?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kwallet_import::BROWSER_KEY_SCHEMA;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-gkfile-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn key(app: &str, secret: &str) -> Imported {
        Imported {
            label: format!("{app} Safe Storage"),
            attributes: [(APPLICATION.to_owned(), app.to_owned()), (SCHEMA.to_owned(), BROWSER_KEY_SCHEMA.to_owned())].into(),
            secret: Zeroizing::new(secret.as_bytes().to_vec()),
        }
    }

    fn found<'a>(items: &'a [Imported], app: &str) -> Option<&'a Imported> {
        items.iter().find(|i| i.attributes.get(APPLICATION).map(String::as_str) == Some(app))
    }

    /// A keyring with items the way older gnome-keyring code stored them:
    /// a uint32 attribute, an ACL, a NULL secret.
    fn other_items() -> Keyring {
        Keyring {
            name: Some("Login".into()),
            time_first: 1_700_000_000,
            time_second: 1_600_000_000,
            flags: 1, // lock on idle
            lock_timeout: 300,
            reserved: [0; 4],
            items: vec![
                Item {
                    id: 7,
                    kind: 1,
                    label: Some("Network password".into()),
                    secret: Some(Zeroizing::new(b"hunter2".to_vec())),
                    ctime: 1_500_000_000,
                    mtime: 1_500_000_001,
                    reserved_string: None,
                    reserved: [0; 4],
                    attributes: vec![
                        ("port".into(), Value::U32(993)),
                        ("server".into(), Value::Str(Some("imap.example.org".into()))),
                        ("user".into(), Value::Str(Some("me".into()))),
                    ],
                    acl: vec![Access { types_allowed: 7, display_name: Some("mail".into()), pathname: Some("/usr/bin/mail".into()), reserved_string: None, reserved: 0 }],
                },
                Item {
                    id: 9,
                    kind: 0,
                    label: None,
                    secret: None,
                    ctime: 1,
                    mtime: 2,
                    reserved_string: None,
                    reserved: [0; 4],
                    attributes: vec![],
                    acl: vec![],
                },
            ],
        }
    }

    #[test]
    fn kdf_matches_generate_simple() {
        // One iteration: key || iv is exactly SHA-256(password || salt).
        let (key, iv) = derive(b"pw", b"saltsalt", 1);
        let whole = Sha256::digest(b"pwsaltsalt");
        assert_eq!(&key[..], &whole[..16]);
        assert_eq!(&iv[..], &whole[16..]);
        let (key2, _) = derive(b"pw", b"saltsalt", 2);
        assert_eq!(&key2[..], &Sha256::digest(whole)[..16]);
    }

    #[test]
    fn hashed_values_match_old_keyring_code() {
        assert_eq!(Value::Str(Some("".into())).hashed(), Value::Str(Some("d41d8cd98f00b204e9800998ecf8427e".into())));
        assert_eq!(Value::U32(0).hashed(), Value::U32(0x18273645));
        assert_eq!(Value::U32(1).hashed(), Value::U32(0x18273645 ^ 1 ^ 0x10000));
        assert_eq!(Value::Str(None).hashed(), Value::Str(None));
    }

    #[test]
    fn encode_decode_keeps_everything() {
        let keyring = other_items();
        let data = encode(&keyring, b"pw", *b"12345678", 1234).unwrap();
        assert_eq!(&data[..16], HEADER);
        assert_eq!(decode(&data, b"pw").unwrap(), keyring);
        assert_eq!(decode(&data, b"wrong"), Err(Error::WrongPassword));
        assert!(matches!(decode(&data[..data.len() - 16], b"pw"), Err(Error::Damaged(_))));
        assert!(matches!(decode(b"[keyring]\ndisplay-name=x\n", b"pw"), Err(Error::Unsupported(_))));
    }

    #[test]
    fn create_round_trip_and_default_alias() {
        let dir = temp("create");
        let path = dir.join("login.keyring");
        assert!(write_browser_keys(&path, b"pw", &[key("chrome", "c1"), key("brave", "b1")]).unwrap());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::read(dir.join("default")).unwrap(), b"login");
        assert!(!dir.join("login.keyring.tessel-backup").exists());
        let items = read(&path, b"pw").unwrap();
        assert_eq!(items.len(), 2);
        let chrome = found(&items, "chrome").unwrap();
        assert_eq!(chrome.label, "chrome Safe Storage");
        assert_eq!(chrome.secret.as_slice(), b"c1");
        assert_eq!(chrome.attributes[SCHEMA], BROWSER_KEY_SCHEMA);
        assert_eq!(chrome.attributes.len(), 2);
        let keyring = decode(&std::fs::read(&path).unwrap(), b"pw").unwrap();
        assert_eq!(keyring.name.as_deref(), Some("Login"));
        assert!(keyring.items.iter().all(|i| i.kind == 0 && i.acl.is_empty()));
        assert_ne!(keyring.items[0].id, keyring.items[1].id);
        assert!(matches!(read(&path, b"nope"), Err(Error::WrongPassword)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_default_alias_is_kept_and_other_names_get_none() {
        let dir = temp("alias");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("default"), "work").unwrap();
        assert!(write_browser_keys(&dir.join("login.keyring"), b"pw", &[key("chrome", "c")]).unwrap());
        assert_eq!(std::fs::read(dir.join("default")).unwrap(), b"work");
        std::fs::remove_file(dir.join("default")).unwrap();
        assert!(write_browser_keys(&dir.join("other.keyring"), b"pw", &[key("chrome", "c")]).unwrap());
        assert!(!dir.join("default").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_items_survive_and_backup_is_made_once() {
        let dir = temp("survive");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("login.keyring");
        let original = encode(&other_items(), b"pw", *b"abcdefgh", 1500).unwrap();
        std::fs::write(&path, &original).unwrap();

        // A new item for brave; then brave's secret replaced and chrome added.
        assert!(write_browser_keys(&path, b"pw", &[key("brave", "b1")]).unwrap());
        let backup = dir.join("login.keyring.tessel-backup");
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        assert!(write_browser_keys(&path, b"pw", &[key("brave", "b2"), key("chrome", "c1")]).unwrap());
        assert_eq!(std::fs::read(&backup).unwrap(), original, "the backup is the first original");

        let keyring = decode(&std::fs::read(&path).unwrap(), b"pw").unwrap();
        let before = other_items();
        assert_eq!(keyring.items.len(), 4);
        assert_eq!(keyring.items[..2], before.items[..]);
        assert_eq!((keyring.name.clone(), keyring.flags, keyring.lock_timeout, keyring.time_second), (before.name, before.flags, before.lock_timeout, before.time_second));
        let items = read(&path, b"pw").unwrap();
        assert_eq!(found(&items, "brave").unwrap().secret.as_slice(), b"b2");
        assert_eq!(found(&items, "chrome").unwrap().secret.as_slice(), b"c1");
        assert_eq!(items[0].attributes["port"], "993");
        assert_eq!(items[0].attributes["server"], "imap.example.org");
        assert_eq!(items.iter().filter(|i| i.attributes.get(APPLICATION).is_some()).count(), 2);

        // The hashed table is rebuilt for every item.
        let data = std::fs::read(&path).unwrap();
        let mut r = Reader { data: &data, at: HEADER.len() + 4 };
        r.string().unwrap();
        r.bytes(8 + 8 + 4 + 4 + 4 + 8 + 16).unwrap();
        assert_eq!(r.u32().unwrap(), 4);
        for item in &keyring.items {
            assert_eq!(r.u32().unwrap(), item.id);
            assert_eq!(r.u32().unwrap(), item.kind);
            let hashed = r.attributes().unwrap();
            let expected: Attributes = item.attributes.iter().map(|(n, v)| (n.clone(), v.hashed())).collect();
            assert_eq!(hashed, expected);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unchanged_leaves_the_file_alone() {
        let dir = temp("unchanged");
        let path = dir.join("login.keyring");
        assert!(write_browser_keys(&path, b"pw", &[key("chrome", "c1")]).unwrap());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(write_browser_keys(&path, b"pw", &[key("chrome", "c1")]), Ok(false));
        assert_eq!(write_browser_keys(&path, b"pw", &[]), Ok(false));
        // Only the label differs (GNOME's item says "Chrome Safe Storage"): not a change.
        let mut relabelled = key("chrome", "c1");
        relabelled.label = "Chrome Safe Storage".into();
        assert_eq!(write_browser_keys(&path, b"pw", &[relabelled]), Ok(false));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!dir.join("login.keyring.tessel-backup").exists());
        // A changed secret is a change; the item keeps its label.
        let mut changed = key("chrome", "c2");
        changed.label = "Other label".into();
        assert_eq!(write_browser_keys(&path, b"pw", &[changed]), Ok(true));
        assert_eq!(std::fs::read(dir.join("login.keyring.tessel-backup")).unwrap(), bytes);
        let items = read(&path, b"pw").unwrap();
        assert_eq!((items[0].label.as_str(), items[0].secret.as_slice()), ("chrome Safe Storage", b"c2".as_slice()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_password_changes_nothing() {
        let dir = temp("wrongpw");
        let path = dir.join("login.keyring");
        assert!(write_browser_keys(&path, b"right", &[key("chrome", "c1")]).unwrap());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(write_browser_keys(&path, b"wrong", &[key("chrome", "c2")]), Err(Error::WrongPassword));
        assert!(matches!(read(&path, b"wrong"), Err(Error::WrongPassword)));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!dir.join("login.keyring.tessel-backup").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// login.keyring as the real gnome-keyring-daemon 50.0 wrote it (password
    /// "Tessel login pw 1", items stored with secret-tool), captured by
    /// target/gest/fork/gkeyring-verify.sh.
    const DAEMON_MADE: &[&str] = &[
        "476e6f6d654b657972696e670a0d000a00000000000000054c6f67696e000000006b18ce3d00000000000000000000000000000000000005212be8c4",
        "b2e0ee7e6e00000000000000000000000000000000000000020000000200000000000000020000000b6170706c69636174696f6e0000000000000020",
        "35353438333861383435316163333663623937376537313965396436363233630000000a7864673a736368656d610000000000000020623635336430",
        "313766653466643237306437363539393431633763323839646200000001000000000000000200000007736572766963650000000000000020623261",
        "346431303032353739373136653430323631646162613362653066633700000004757365720000000000000020616238366131653165663730646666",
        "393739353930363762373233633563323400000130587f1aa8184e95edb2df805fd86abba4fd990040384f8b1fede99c973fdf20decdd19032249ead",
        "ae126ec70c3da1f30eca3488b4d319f9e741a1733ce76bbead1728a6234567229f0373da58489ad9ba60d7aeda152055e46289c481058f02897397ea",
        "15e1ec601fcfc23690f6ebc84b4cee8bf91b571afceb6de71a7b19d57a0df5c2facc82aadf3383900a0b0108cbe322a0f0fe9cfa1b496d3e411923cf",
        "a2a977511dbe96d5abf9aa71a820ade88cc419386216d622e72828976473bb241c825a9f64b62307608f9339131956276741cb90844f1e21476a5737",
        "cb617d3d8b5d89a5775509817df8c8841170239e6480750504c490665cba6d0ea984bddef5d8145718f08533d271290e2eb4c4fac1d94c192ca289a5",
        "3daf0781b6078b0061c9df968e9181c96206e122c64f117096",
    ];

    #[test]
    fn reads_and_reproduces_a_file_the_real_daemon_wrote() {
        let hex: String = DAEMON_MADE.concat();
        let data: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let keyring = decode(&data, b"Tessel login pw 1").unwrap();
        assert_eq!(keyring.name.as_deref(), Some("Login"));
        assert_eq!(keyring.items.len(), 2);
        let mail = &keyring.items[1];
        assert_eq!((mail.label.as_deref(), mail.secret.as_ref().map(|s| s.as_slice())), (Some("Mail account"), Some(b"s3cret".as_slice())));
        assert_eq!(mail.attributes, vec![("service".to_owned(), Value::Str(Some("imap".into()))), ("user".to_owned(), Value::Str(Some("me".into())))]);
        assert_eq!(keyring.items[0].string(APPLICATION), Some("chrome"));
        assert_eq!(keyring.items[0].string(SCHEMA), Some(BROWSER_KEY_SCHEMA));
        assert_eq!(decode(&data, b"Tessel login pw 2"), Err(Error::WrongPassword));
        // With the daemon's salt and iteration count our encoder writes the same bytes,
        // hashed attribute table and padding included.
        let at = HEADER.len() + 4 + 4 + 5 + 8 + 8 + 4 + 4;
        let iterations = u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        let salt: [u8; 8] = data[at + 4..at + 12].try_into().unwrap();
        assert_eq!(encode(&keyring, b"Tessel login pw 1", salt, iterations).unwrap(), data);
    }

    #[test]
    fn missing_file_reads_as_io_error() {
        let dir = temp("missing");
        assert!(matches!(read(&dir.join("login.keyring"), b"pw"), Err(Error::Io(_))));
    }
}

#[cfg(test)]
mod tool {
    /// Driven by target/gest/fork/gkeyring-verify.sh to check files against the real
    /// gnome-keyring-daemon: `GKEYRING_TOOL=read|write GKEYRING_FILE=<path>
    /// GKEYRING_PASSWORD=<pw> [GKEYRING_KEYS="app=secret;app=secret"] cargo test
    /// -p tessel-keyring --lib gkeyring_tool -- --nocapture`. Prints lines starting "GK ".
    #[test]
    fn gkeyring_tool() {
        let Ok(mode) = std::env::var("GKEYRING_TOOL") else { return };
        let path = std::path::PathBuf::from(std::env::var("GKEYRING_FILE").unwrap());
        let password = std::env::var("GKEYRING_PASSWORD").unwrap();
        match mode.as_str() {
            "read" => match super::read(&path, password.as_bytes()) {
                Ok(items) => {
                    let mut lines: Vec<String> = items
                        .iter()
                        .map(|i| {
                            let attrs: Vec<String> = i.attributes.iter().map(|(k, v)| format!("{k}={v}")).collect();
                            format!("GK item label={:?} attrs={} secret={:?}", i.label, attrs.join(","), String::from_utf8_lossy(&i.secret))
                        })
                        .collect();
                    lines.sort();
                    println!("GK items={}", lines.len());
                    for l in lines {
                        println!("{l}");
                    }
                }
                Err(e) => println!("GK error {e:?}"),
            },
            "write" => {
                let keys: Vec<crate::gnome_import::Imported> = std::env::var("GKEYRING_KEYS")
                    .unwrap_or_default()
                    .split(';')
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(app, secret)| crate::gnome_import::Imported {
                        label: format!("{app} Safe Storage"),
                        attributes: [("application".to_owned(), app.to_owned()), ("xdg:schema".to_owned(), crate::kwallet_import::BROWSER_KEY_SCHEMA.to_owned())].into(),
                        secret: zeroize::Zeroizing::new(secret.as_bytes().to_vec()),
                    })
                    .collect();
                println!("GK write {:?}", super::write_browser_keys(&path, password.as_bytes(), &keys));
            }
            other => panic!("unknown GKEYRING_TOOL {other}"),
        }
    }
}
