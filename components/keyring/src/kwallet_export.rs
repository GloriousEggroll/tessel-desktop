//! Writing browser Safe Storage keys into a KDE wallet (the counterpart of
//! [`crate::kwallet_import`]), so a Chromium-based browser or Electron app that
//! runs under KDE finds the same key it used under Tessel.
//!
//! The file is written the way KWallet's BlowfishPersistHandler::write does:
//! header "KWALLET\n\r\0\r\n", version (0, 1, 3 = Blowfish CBC, 2 = PBKDF2-SHA512),
//! the MD5 hashes of every folder and key, then Blowfish CBC (zero IV, key
//! PBKDF2-SHA512(password, salt, 50000), 56 bytes) of one random block, the
//! stream length (u32 BE), the QDataStream of folders and entries (in QMap
//! order), 1–8 random padding bytes and KWallet's SHA-1 of the stream (see
//! [`kwallet_sha1`]). Folders and entries the wallet already holds are copied
//! over as their raw encoded bytes.
use crate::gnome_import::Imported;
use crate::kwallet_import::Error;
use blowfish::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"KWALLET\n\r\0\r\n";
const VERSION: [u8; 4] = [0, 1, 3, 2];
const SALT_SIZE: usize = 56;
const SUFFIX: &str = " Safe Storage";

/// One entry: decoded key, its encoded QString, the type and the encoded QByteArray value.
struct Item {
    key: String,
    key_raw: Vec<u8>,
    kind: u32,
    value_raw: Zeroizing<Vec<u8>>,
}

struct Folder {
    name: String,
    name_raw: Vec<u8>,
    items: Vec<Item>,
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.data.len())
            .ok_or_else(|| Error::Damaged("truncated".into()))?;
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A length-prefixed QString/QByteArray, returned with its prefix.
    fn raw(&mut self) -> Result<&'a [u8], Error> {
        let start = self.at;
        let len = self.u32()?;
        if len != u32::MAX {
            self.take(len as usize)?;
        }
        Ok(&self.data[start..self.at])
    }
}

fn qstring(s: &str) -> Vec<u8> {
    let units: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
    let mut out = (units.len() as u32).to_be_bytes().to_vec();
    out.extend(units);
    out
}

fn decode_qstring(raw: &[u8]) -> String {
    if raw.len() < 4 || raw[..4] == [0xff; 4] {
        return String::new();
    }
    let units: Vec<u16> = raw[4..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

/// A Password entry's value: QByteArray holding the QDataStream of the QString.
fn password_value(secret: &str) -> Zeroizing<Vec<u8>> {
    let inner = Zeroizing::new(qstring(secret));
    let mut out = Zeroizing::new(Vec::with_capacity(inner.len() + 4));
    out.extend((inner.len() as u32).to_be_bytes());
    out.extend_from_slice(&inner);
    out
}

fn derive_key(password: &[u8], salt: &[u8]) -> Zeroizing<[u8; 56]> {
    let mut key = Zeroizing::new([0u8; 56]);
    pbkdf2::pbkdf2_hmac::<sha2::Sha512>(password, salt, 50_000, &mut key[..]);
    key
}

/// SHA-1 as KWallet's own sha1.cc computes it on little-endian machines: the
/// file hard-codes `Q_BYTE_ORDER` to big-endian, so it loads the message words
/// with memcpy (little-endian) and stores the state words in native order.
/// Every wallet real KWallet writes on x86/ARM carries this digest, not the
/// standard SHA-1 of the stream; KWallet rejects anything else (error -8).
pub fn kwallet_sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut message = Zeroizing::new(data.to_vec());
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_le_bytes(word.try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5a827999),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (s, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, v) in out.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn random(buffer: &mut [u8]) -> Result<(), Error> {
    getrandom::getrandom(buffer).map_err(|e| Error::Damaged(format!("no system randomness: {e}")))
}

/// Decrypt and parse a wallet, keeping every folder (empty ones included) and
/// entry (any type) as raw bytes.
fn decrypt(wallet: &[u8], salt: &[u8], password: &[u8]) -> Result<Vec<Folder>, Error> {
    if wallet.len() < 16 || &wallet[..12] != MAGIC {
        return Err(Error::Damaged("not a KWallet file".into()));
    }
    let (major, minor, cipher, hash) = (wallet[12], wallet[13], wallet[14], wallet[15]);
    if major != 0 || minor != 1 {
        return Err(Error::Unsupported(format!("version {major}.{minor}")));
    }
    let ecb = match cipher {
        0 => true,
        3 => false,
        2 => return Err(Error::Unsupported("GPG-encrypted wallet".into())),
        other => return Err(Error::Unsupported(format!("cipher {other}"))),
    };
    if hash != 2 {
        return Err(Error::Unsupported("wallet from before KDE 4.13 (SHA-1 password hash); open it once in KWallet".into()));
    }
    let mut cursor = Cursor { data: &wallet[16..], at: 0 };
    let folders = cursor.u32()?;
    if folders > 0xffff {
        return Err(Error::Damaged("bad hash table".into()));
    }
    for _ in 0..folders {
        cursor.take(16)?;
        let entries = cursor.u32()?;
        cursor.take(16usize.checked_mul(entries as usize).ok_or_else(|| Error::Damaged("bad hash table".into()))?)?;
    }
    let encrypted = &cursor.data[cursor.at..];
    if encrypted.is_empty() || encrypted.len() % 8 != 0 || encrypted.len() < 8 + 4 + 20 {
        return Err(Error::Damaged("bad encrypted size".into()));
    }
    let key = derive_key(password, salt);
    let bf = <blowfish::Blowfish>::new_from_slice(&key[..]).map_err(|_| Error::Damaged("bad key".into()))?;
    let mut plain = Zeroizing::new(encrypted.to_vec());
    let mut previous = [0u8; 8];
    for block in plain.chunks_exact_mut(8) {
        let saved: [u8; 8] = block.try_into().unwrap();
        bf.decrypt_block(block.into());
        if !ecb {
            for (b, p) in block.iter_mut().zip(previous) {
                *b ^= p;
            }
            previous = saved;
        }
    }
    let size = u32::from_be_bytes(plain[8..12].try_into().unwrap()) as usize;
    if size > plain.len() - 8 - 4 - 20 {
        return Err(Error::WrongPassword);
    }
    let stream = &plain[12..12 + size];
    if kwallet_sha1(stream) != plain[plain.len() - 20..] {
        return Err(Error::WrongPassword);
    }
    let mut data = Cursor { data: stream, at: 0 };
    let mut out: Vec<Folder> = Vec::new();
    while data.at < data.data.len() {
        let name_raw = data.raw()?.to_vec();
        let name = decode_qstring(&name_raw);
        let count = data.u32()?;
        let mut items = Vec::new();
        for _ in 0..count {
            let key_raw = data.raw()?.to_vec();
            let kind = data.u32()?;
            let value_raw = Zeroizing::new(data.raw()?.to_vec());
            items.push(Item { key: decode_qstring(&key_raw), key_raw, kind, value_raw });
        }
        // KWallet merges a folder that appears twice (it never writes one twice).
        match out.iter_mut().find(|f| f.name == name) {
            Some(folder) => {
                for item in items {
                    folder.items.retain(|i| i.key != item.key);
                    folder.items.push(item);
                }
            }
            None => out.push(Folder { name, name_raw, items }),
        }
    }
    Ok(out)
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The whole wallet file for `folders` (sorted here into QMap order).
fn encrypt(folders: &mut [Folder], salt: &[u8], password: &[u8]) -> Result<Vec<u8>, Error> {
    seal(folders, salt, password, false)
}

/// [`encrypt`]; `ecb` writes the pre-2014 layout (only for tests).
fn seal(folders: &mut [Folder], salt: &[u8], password: &[u8], ecb: bool) -> Result<Vec<u8>, Error> {
    folders.sort_by_key(|f| utf16(&f.name));
    for folder in folders.iter_mut() {
        folder.items.sort_by_key(|i| utf16(&i.key));
    }
    let mut file = MAGIC.to_vec();
    file.extend(if ecb { [0, 1, 0, 2] } else { VERSION });
    file.extend((folders.len() as u32).to_be_bytes());
    let mut stream = Zeroizing::new(Vec::new());
    for folder in folders.iter() {
        stream.extend_from_slice(&folder.name_raw);
        stream.extend((folder.items.len() as u32).to_be_bytes());
        file.extend(crate::md5::digest(folder.name.as_bytes()));
        file.extend((folder.items.len() as u32).to_be_bytes());
        for item in &folder.items {
            stream.extend_from_slice(&item.key_raw);
            stream.extend(item.kind.to_be_bytes());
            stream.extend_from_slice(&item.value_raw);
            file.extend(crate::md5::digest(item.key.as_bytes()));
        }
    }
    let size = u32::try_from(stream.len()).map_err(|_| Error::Damaged("wallet too large".into()))?;
    let unpadded = 8 + 4 + stream.len() + 20;
    let delta = 8 - unpadded % 8; // 1..=8, as KWallet pads
    let mut random_bytes = [0u8; 16];
    random(&mut random_bytes)?;
    let mut plain = Zeroizing::new(Vec::with_capacity(unpadded + delta));
    plain.extend_from_slice(&random_bytes[..8]);
    plain.extend(size.to_be_bytes());
    plain.extend_from_slice(&stream);
    plain.extend_from_slice(&random_bytes[8..8 + delta]);
    plain.extend(kwallet_sha1(&stream));
    debug_assert_eq!(plain.len() % 8, 0);
    let key = derive_key(password, salt);
    let bf = <blowfish::Blowfish>::new_from_slice(&key[..]).map_err(|_| Error::Damaged("bad key".into()))?;
    let mut previous = [0u8; 8];
    for block in plain.chunks_exact_mut(8) {
        if !ecb {
            for (b, p) in block.iter_mut().zip(previous) {
                *b ^= p;
            }
        }
        bf.encrypt_block(block.into());
        previous = block.try_into().unwrap();
    }
    file.extend_from_slice(&plain);
    Ok(file)
}

fn io(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::Damaged(format!("{what} {}: {e}", path.display()))
}

/// Write `data` to `path` through a 0600 temp file in the same directory and a rename.
fn write_atomic(path: &Path, data: &[u8]) -> Result<(), Error> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("wallet");
    let temp = dir.join(format!(".{name}.tessel-{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    result.map_err(|e: std::io::Error| {
        let _ = std::fs::remove_file(&temp);
        io("cannot write", path, e)
    })
}

/// Put `keys` (items with `xdg:schema` = [`crate::kwallet_import::BROWSER_KEY_SCHEMA`],
/// an `application` attribute and the label "<Name> Safe Storage") into the
/// wallet at `wallet` (`…/kwalletd/kdewallet.kwl`, salt beside it), opened with
/// `password`. Creates the wallet (and its salt) when it does not exist.
/// Returns whether the file changed.
pub fn write_browser_keys(wallet: &Path, password: &[u8], keys: &[Imported]) -> Result<bool, Error> {
    // (folder, key, Password value) per browser, the last item of a label winning.
    let mut wanted: Vec<(String, String, Zeroizing<Vec<u8>>)> = Vec::new();
    for item in keys {
        let Some(name) = item.label.strip_suffix(SUFFIX).filter(|n| !n.trim().is_empty()) else { continue };
        let Ok(secret) = std::str::from_utf8(&item.secret) else { continue };
        if secret.is_empty() {
            continue;
        }
        let value = password_value(secret);
        wanted.retain(|(_, key, _)| *key != item.label);
        wanted.push((format!("{name} Keys"), item.label.clone(), value));
    }

    let dir = wallet.parent().unwrap_or(Path::new("."));
    let stem = wallet.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
    let salt_path = dir.join(format!("{stem}.salt"));
    let existing = match std::fs::read(wallet) {
        Ok(data) => Some(data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io("cannot read", wallet, e)),
    };

    let (mut folders, salt) = match &existing {
        Some(data) => {
            let salt = std::fs::read(&salt_path).ok().filter(|s| !s.is_empty())
                .ok_or_else(|| Error::Damaged("the .salt file is missing".into()))?;
            (decrypt(data, &salt, password)?, salt)
        }
        None => (Vec::new(), Vec::new()),
    };

    let mut changed = false;
    for (folder_name, key, value) in &wanted {
        let index = match folders.iter().position(|f| f.name == *folder_name) {
            Some(i) => i,
            None => {
                folders.push(Folder { name: folder_name.clone(), name_raw: qstring(folder_name), items: Vec::new() });
                changed = true;
                folders.len() - 1
            }
        };
        let folder = &mut folders[index];
        match folder.items.iter_mut().find(|i| i.key == *key) {
            Some(item) if item.kind == 1 && item.value_raw[..] == value[..] => {}
            Some(item) => {
                item.kind = 1;
                item.value_raw = value.clone();
                changed = true;
            }
            None => {
                folder.items.push(Item { key: key.clone(), key_raw: qstring(key), kind: 1, value_raw: value.clone() });
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(false);
    }

    let salt = match existing {
        Some(_) => {
            let backup = PathBuf::from(format!("{}.tessel-backup", wallet.display()));
            if !backup.exists() {
                let data = std::fs::read(wallet).map_err(|e| io("cannot read", wallet, e))?;
                write_atomic(&backup, &data)?;
            }
            salt
        }
        None => {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
                .map_err(|e| io("cannot create", dir, e))?;
            match std::fs::read(&salt_path).ok().filter(|s| !s.is_empty()) {
                // KWallet (and pam_kwallet) reuse a salt file that is already there.
                Some(salt) => salt,
                None => {
                    let mut salt = vec![0u8; SALT_SIZE];
                    random(&mut salt)?;
                    write_atomic(&salt_path, &salt)?;
                    salt
                }
            }
        }
    };
    let data = encrypt(&mut folders, &salt, password)?;
    write_atomic(wallet, &data)?;
    let _ = std::fs::set_permissions(wallet, std::fs::Permissions::from_mode(0o600));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kwallet_import::{self, BROWSER_KEY_SCHEMA};

    fn temp(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/keyring-kwallet-export-tests/{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn key(name: &str, application: &str, secret: &str) -> Imported {
        Imported {
            label: format!("{name} Safe Storage"),
            attributes: [("application".to_owned(), application.to_owned()), ("xdg:schema".to_owned(), BROWSER_KEY_SCHEMA.to_owned())].into(),
            secret: Zeroizing::new(secret.as_bytes().to_vec()),
        }
    }

    fn qbytes(b: &[u8]) -> Vec<u8> {
        let mut out = (b.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b);
        out
    }

    fn item(key: &str, kind: u32, value_raw: Vec<u8>) -> Item {
        Item { key: key.into(), key_raw: qstring(key), kind, value_raw: Zeroizing::new(value_raw) }
    }

    fn folder(name: &str, items: Vec<Item>) -> Folder {
        Folder { name: name.into(), name_raw: qstring(name), items }
    }

    /// What a KDE user's wallet holds: an empty folder, a Password, a Map, a
    /// Stream, an entry of unknown type and Chrome's key.
    fn kde_folders() -> Vec<Folder> {
        let mut map = 1u32.to_be_bytes().to_vec();
        map.extend(qstring("user"));
        map.extend(qstring("me"));
        vec![
            folder("Passwords", vec![item("github", 1, qbytes(&qstring("tøken"))), item("form", 3, qbytes(&map))]),
            folder("xdg-desktop-portal", vec![item("org.kde.Imported", 2, qbytes(&[1, 2, 3])), item("odd", 0, vec![0xff; 4])]),
            folder("Form Data", Vec::new()),
            folder("Chrome Keys", vec![item("Chrome Safe Storage", 1, qbytes(&qstring("old")))]),
        ]
    }

    fn existing(dir: &Path, ecb: bool) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("kdewallet.kwl");
        std::fs::write(&path, seal(&mut kde_folders(), &[7u8; 56], b"pw", ecb).unwrap()).unwrap();
        std::fs::write(dir.join("kdewallet.salt"), [7u8; 56]).unwrap();
        path
    }

    /// (folder, key, kind, encoded value) of every entry, plus ("<folder>", "", u32::MAX, []) per folder.
    fn contents(path: &Path, password: &[u8]) -> Vec<(String, String, u32, Vec<u8>)> {
        let data = std::fs::read(path).unwrap();
        let salt = std::fs::read(path.with_extension("salt")).unwrap();
        let mut out = Vec::new();
        for f in decrypt(&data, &salt, password).unwrap() {
            out.push((f.name.clone(), String::new(), u32::MAX, Vec::new()));
            for i in f.items {
                out.push((f.name.clone(), i.key, i.kind, i.value_raw.to_vec()));
            }
        }
        out
    }

    /// The entries as [`kwallet_import::Entry`], for its browser-key mapping.
    fn as_import_entries(path: &Path, password: &[u8]) -> Vec<kwallet_import::Entry> {
        contents(path, password).into_iter().filter(|e| (1..=3).contains(&e.2))
            .map(|(folder, key, kind, value)| kwallet_import::Entry { folder, key, kind: kind as i32, value: Zeroizing::new(value[4..].to_vec()) })
            .collect()
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// A wallet saved by real ksecretd (kf6-kwallet 6.32, x86-64), password "pw", holding
    /// Passwords/github = "hello1" written with kwallet-query.
    const REAL_WALLET: &str = "4b57414c4c45540a0d000d0a0001030200000001e18ee67232545172093ce053ae9d2c7300000001bf215181b5140522137b3d4f6b73544adcbdd4a1de8eb25be14e41e19007ae2a93b0044ff7483ee687b22e15397a7b0bb35b613ecc02968a728b9e89d6e56fadab4ca167f19c27b94b3c1add539e5f5d337e6b511c14f66a3f3a2ff4fb713d766d5aa3deb6901e27bed34fba899571ae380d18f10838ba38";
    const REAL_SALT: &str = "39876ea19ebc82cbef03f032ecb50f94091175a138d00ede498c246cf8a8426ce548824d31a38ad3698cdf8c7f3f8e308bab82c41576e7eb";

    #[test]
    fn reads_a_wallet_written_by_real_ksecretd() {
        let wallet = hex(REAL_WALLET);
        let folders = decrypt(&wallet, &hex(REAL_SALT), b"pw").unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "Passwords");
        assert_eq!(folders[0].items[0].key, "github");
        assert_eq!(folders[0].items[0].kind, 1);
        assert_eq!(folders[0].items[0].value_raw[..], qbytes(&qstring("hello1")));
        assert_eq!(decrypt(&wallet, &hex(REAL_SALT), b"pW").err(), Some(Error::WrongPassword));
        // Its hash table is what encrypt writes for the same contents.
        let mut again = folders;
        let ours = encrypt(&mut again, &hex(REAL_SALT), b"pw").unwrap();
        assert_eq!(ours[..56], wallet[..56]);
        assert_eq!(ours.len(), wallet.len());
    }

    #[test]
    fn kwallet_sha1_is_sha1_with_little_endian_words() {
        // Standard SHA-1 of the stream in REAL_WALLET is 4b97338b…; KWallet stores this one.
        let mut stream = qstring("Passwords");
        stream.extend(1u32.to_be_bytes());
        stream.extend(qstring("github"));
        stream.extend(1u32.to_be_bytes());
        stream.extend(qbytes(&qstring("hello1")));
        assert_eq!(kwallet_sha1(&stream).to_vec(), hex("1844587985e9c0be90ebfd74373a90a604254e3a"));
        // Several blocks and the padding edge cases stay deterministic and distinct.
        let digests: Vec<[u8; 20]> = [0usize, 55, 56, 64, 200].iter().map(|n| kwallet_sha1(&vec![b'a'; *n])).collect();
        for (i, a) in digests.iter().enumerate() {
            assert!(digests[i + 1..].iter().all(|b| a != b));
        }
    }

    #[test]
    fn creates_a_new_wallet() {
        let dir = temp("new").join("kwalletd");
        let path = dir.join("kdewallet.kwl");
        assert!(write_browser_keys(&path, b"pw", &[key("Chromium", "chromium", "k1=="), key("Chromium", "Chromium", "k1=="),
                                                  key("discord", "discord", "dk"), key("", "x", "no")]).unwrap());
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        for f in ["kdewallet.kwl", "kdewallet.salt"] {
            assert_eq!(std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(std::fs::read(dir.join("kdewallet.salt")).unwrap().len(), 56);
        assert!(!dir.join("kdewallet_attributes.json").exists());
        assert!(!dir.join("kdewallet.kwl.tessel-backup").exists());
        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data[12..16], &VERSION);
        let items = kwallet_import::browser_keys(&as_import_entries(&path, b"pw"));
        let found: Vec<(&str, &[u8])> = items.iter().map(|i| (i.attributes["application"].as_str(), i.secret.as_slice())).collect();
        assert_eq!(found, [("Chromium", b"k1==".as_slice()), ("chromium", b"k1=="), ("discord", b"dk")]);
        // Hash table: 2 folders, each with the MD5 of its name and of its key, in QMap order.
        assert_eq!(&data[16..20], &2u32.to_be_bytes());
        assert_eq!(&data[20..36], &crate::md5::digest(b"Chromium Keys"));
        assert_eq!(&data[36..40], &1u32.to_be_bytes());
        assert_eq!(&data[40..56], &crate::md5::digest(b"Chromium Safe Storage"));
        assert_eq!(&data[56..72], &crate::md5::digest(b"discord Keys"));
        let salt = std::fs::read(dir.join("kdewallet.salt")).unwrap();
        assert_eq!(decrypt(&data, &salt, b"bad").err(), Some(Error::WrongPassword));
        // Nothing to write: no file appears.
        let other = dir.join("empty.kwl");
        assert!(!write_browser_keys(&other, b"pw", &[key("x", "x", "")]).unwrap());
        assert!(!other.exists());
    }

    #[test]
    fn other_entries_survive_and_keys_are_replaced() {
        let dir = temp("keep");
        let path = existing(&dir, false);
        let before = contents(&path, b"pw");
        assert!(write_browser_keys(&path, b"pw", &[key("Chrome", "chrome", "new=="), key("Brave", "brave", "b")]).unwrap());
        let after = contents(&path, b"pw");
        for entry in before.iter().filter(|e| e.1 != "Chrome Safe Storage") {
            assert!(after.contains(entry), "{entry:?} lost");
        }
        assert!(after.contains(&("Chrome Keys".into(), "Chrome Safe Storage".into(), 1, qbytes(&qstring("new==")))));
        assert!(after.contains(&("Brave Keys".into(), "Brave Safe Storage".into(), 1, qbytes(&qstring("b")))));
        assert_eq!(after.len(), before.len() + 2); // Brave's folder and entry
        let folders: Vec<&str> = after.iter().filter(|e| e.2 == u32::MAX).map(|e| e.0.as_str()).collect();
        assert_eq!(folders, ["Brave Keys", "Chrome Keys", "Form Data", "Passwords", "xdg-desktop-portal"]);
        assert_eq!(&std::fs::read(&path).unwrap()[12..16], &VERSION);
        // The importer maps the written key back to the items browsers look up.
        let items = kwallet_import::browser_keys(&as_import_entries(&path, b"pw"));
        assert!(items.iter().any(|i| i.attributes["application"] == "chrome" && i.secret.as_slice() == b"new=="));
    }

    #[test]
    fn unchanged_wallet_is_not_rewritten_and_backup_is_made_once() {
        let dir = temp("same");
        let path = existing(&dir, false);
        let original = std::fs::read(&path).unwrap();
        let backup = dir.join("kdewallet.kwl.tessel-backup");
        assert!(!write_browser_keys(&path, b"pw", &[key("Chrome", "chrome", "old"), key("Chrome", "Chrome", "old")]).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!backup.exists());

        assert!(write_browser_keys(&path, b"pw", &[key("Chrome", "chrome", "k2")]).unwrap());
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        assert_eq!(std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
        let second = std::fs::read(&path).unwrap();
        assert!(!write_browser_keys(&path, b"pw", &[key("Chrome", "chrome", "k2")]).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), second);

        assert!(write_browser_keys(&path, b"pw", &[key("Chrome", "chrome", "k3")]).unwrap());
        assert_eq!(std::fs::read(&backup).unwrap(), original, "backup is only made before the first change");
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn wrong_password_leaves_the_file_alone() {
        let dir = temp("wrong");
        let path = existing(&dir, false);
        let original = std::fs::read(&path).unwrap();
        assert_eq!(write_browser_keys(&path, b"nope", &[key("Chrome", "chrome", "x")]).err(), Some(Error::WrongPassword));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!dir.join("kdewallet.kwl.tessel-backup").exists());
    }

    #[test]
    fn legacy_ecb_wallet_is_rewritten_as_cbc() {
        let dir = temp("ecb");
        let path = existing(&dir, true);
        assert_eq!(&std::fs::read(&path).unwrap()[12..16], &[0, 1, 0, 2]);
        let before = contents(&path, b"pw");
        assert!(write_browser_keys(&path, b"pw", &[key("Opera", "opera", "o")]).unwrap());
        assert_eq!(&std::fs::read(&path).unwrap()[12..16], &VERSION);
        let after = contents(&path, b"pw");
        assert!(before.iter().all(|e| after.contains(e)));
        assert_eq!(after.len(), before.len() + 2);
    }

    /// `TESSEL_KWALLET_EXPORT=<dir> TESSEL_KWALLET_EXPORT_KEYS="Name=secret,…"
    /// cargo test -p tessel-keyring --lib export_wallet_for_kwalletd -- --ignored`:
    /// writes the keys into <dir>/kdewallet.kwl (password from TESSEL_KWALLET_EXPORT_PASSWORD,
    /// default "pw"), creating it when missing; for target/gest/fork/kwallet-verify.sh.
    #[test]
    #[ignore]
    fn export_wallet_for_kwalletd() {
        let dir = PathBuf::from(std::env::var("TESSEL_KWALLET_EXPORT").expect("TESSEL_KWALLET_EXPORT"));
        let password = std::env::var("TESSEL_KWALLET_EXPORT_PASSWORD").unwrap_or_else(|_| "pw".into());
        let keys: Vec<Imported> = std::env::var("TESSEL_KWALLET_EXPORT_KEYS").unwrap_or_default().split(',')
            .filter_map(|p| p.split_once('=')).map(|(n, s)| key(n, &n.to_lowercase(), s)).collect();
        let changed = write_browser_keys(&dir.join("kdewallet.kwl"), password.as_bytes(), &keys).unwrap();
        println!("changed={changed}");
    }
}
