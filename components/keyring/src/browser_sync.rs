//! Keeping the browsers' Safe Storage keys the same in Tessel's keyring, the
//! KDE wallet and GNOME's login keyring.
//!
//! Chromium-based browsers and Electron apps encrypt saved passwords and
//! cookies with one key that they keep in the desktop's keyring. If they start
//! on another desktop whose keyring lacks that key, they make a new one and
//! every saved sign-in is lost. So at every Tessel login (the PAM helper has
//! the login password) the keys are compared with the KDE wallet and GNOME's
//! login keyring, per application:
//!
//! * the other keyring lacks the key, or still has the one Tessel put there
//!   last time (`browser-key-sync` in `imported.json` keeps salted hashes):
//!   Tessel's key is written there;
//! * the other keyring has a key Tessel did not put there (a browser made it
//!   there, e.g. the first Tessel login after KDE): it is used in Tessel too,
//!   and Tessel's own key is kept as a "replaced" item, never thrown away.
//!
//! A keyring that does not open with the login password is left alone.
use crate::crypto::{attribute_hash, MasterKey};
use crate::gnome_import::Imported;
use crate::kwallet_import::BROWSER_KEY_SCHEMA;
use crate::store::{Keyring, LOGIN};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const RECORD_KIND: &str = "browser-key-sync";
/// Schema of the copies of keys that were replaced; browsers never look them up.
pub const REPLACED_SCHEMA: &str = "org.tessel.Keyring.ReplacedBrowserKey";

/// The other desktops' keyrings.
pub enum Target {
    KWallet(PathBuf),
    Gnome(PathBuf),
}

impl Target {
    fn name(&self) -> String {
        match self {
            Target::KWallet(p) => format!("kwallet:{}", file_name(p)),
            Target::Gnome(p) => format!("gnome:{}", file_name(p)),
        }
    }

    /// Browser keys in it: Ok(None) when the file does not exist, Err when it does not open.
    fn read(&self, password: &[u8]) -> Result<Option<Vec<Imported>>, String> {
        let path = match self {
            Target::KWallet(p) | Target::Gnome(p) => p,
        };
        if !path.exists() {
            return Ok(None);
        }
        match self {
            Target::KWallet(p) => crate::kwallet_import::browser_keys_file(p, password).map(Some).map_err(|e| e.to_string()),
            Target::Gnome(p) => crate::gnome_keyring_file::read(p, password).map_err(|e| format!("{e:?}"))
                .map(|items| Some(items.into_iter().filter(is_browser_key).collect())),
        }
    }

    fn write(&self, password: &[u8], keys: &[Imported]) -> Result<bool, String> {
        match self {
            Target::KWallet(p) => crate::kwallet_export::write_browser_keys(p, password, keys).map_err(|e| e.to_string()),
            Target::Gnome(p) => crate::gnome_keyring_file::write_browser_keys(p, password, keys).map_err(|e| format!("{e:?}")),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn is_browser_key(item: &Imported) -> bool {
    item.attributes.get("xdg:schema").map(String::as_str) == Some(BROWSER_KEY_SCHEMA)
        && item.attributes.contains_key("application")
}

/// The wallet KDE applications use for passwords: `Network Wallet` (or
/// `Default Wallet`) in kwalletrc, "kdewallet" when unset.
pub fn network_wallet(kwalletrc: &Path) -> String {
    let text = std::fs::read_to_string(kwalletrc).unwrap_or_default();
    let (mut section, mut default, mut network) = (String::new(), None, None);
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_owned();
        } else if section == "Wallet" {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim();
                let valid = !value.is_empty() && !value.contains(['/', '\0']) && !value.starts_with('.');
                match key.trim() {
                    "Default Wallet" if valid => default = Some(value.to_owned()),
                    "Network Wallet" if valid => network = Some(value.to_owned()),
                    _ => {}
                }
            }
        }
    }
    network.or(default).unwrap_or_else(|| "kdewallet".into())
}

/// The keyrings to keep in step: the network wallet and GNOME's login keyring.
pub fn targets(kwallet_dir: &Path, kwalletrc: &Path, gnome_dir: &Path) -> Vec<Target> {
    vec![
        Target::KWallet(kwallet_dir.join(format!("{}.kwl", network_wallet(kwalletrc)))),
        Target::Gnome(gnome_dir.join("login.keyring")),
    ]
}

fn hash(master: &MasterKey, browser: &str, secret: &[u8]) -> String {
    // Salted with the master key, so the record says nothing about the keys.
    attribute_hash(master.bytes(), browser, &crate::crypto::b64(secret))
}

/// The browser a key belongs to: the label's name, lower case ("Chrome Safe
/// Storage" → "chrome"). One key can be filed under several `application`
/// spellings (a KDE wallet's "Chrome" and the Secret Service's "chrome").
fn browser(item: &Imported) -> String {
    item.label.strip_suffix(" Safe Storage").unwrap_or(&item.label).to_lowercase()
}

fn copy(item: &Imported) -> Imported {
    Imported { label: item.label.clone(), attributes: item.attributes.clone(), secret: item.secret.clone() }
}

/// Keys by browser, the first being the spelling the browser itself looks up
/// on the Secret Service ("chrome", "brave", "my-app").
fn by_browser(items: impl IntoIterator<Item = Imported>) -> BTreeMap<String, Vec<Imported>> {
    let mut map: BTreeMap<String, Vec<Imported>> = BTreeMap::new();
    for item in items.into_iter().filter(is_browser_key) {
        map.entry(browser(&item)).or_default().push(item);
    }
    for (name, items) in &mut map {
        let own = |i: &Imported| { let a = &i.attributes["application"]; *a == *name || *a == name.replace(' ', "-") };
        items.sort_by_key(|i| !own(i));
    }
    map
}

/// Tessel's browser keys (from the keyring on disk).
fn tessel_keys(dir: &Path, master: &MasterKey) -> BTreeMap<String, Vec<Imported>> {
    let mut keyring = Keyring::open(dir.to_path_buf());
    keyring.unlock_with(master.clone());
    let items = keyring.collection(LOGIN).and_then(|c| c.items()).unwrap_or(&[]).iter()
        .map(|i| Imported { label: i.label.clone(), attributes: i.attributes.clone(), secret: i.secret.clone() }).collect::<Vec<_>>();
    by_browser(items)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Browsers whose key Tessel takes from another keyring.
    pub adopted: Vec<String>,
    /// Browsers whose other key was kept in Tessel before Tessel's replaced it there.
    pub kept: Vec<String>,
    /// Keyrings Tessel's keys were written to.
    pub written: Vec<String>,
    /// Keyrings that could not be opened or written, with the reason.
    pub skipped: Vec<(String, String)>,
}

/// Compare and copy (see the module documentation). Keys to use in Tessel are
/// left pending for the daemon (`browser-keys:<target>`).
pub fn sync(dir: &Path, targets: &[Target], password: &[u8], master: &MasterKey) -> Outcome {
    let mut outcome = Outcome::default();
    let mut record = crate::imports::record(dir);
    let mut keys = tessel_keys(dir, master);
    // First what the other keyrings changed, then write the result to all of them.
    let mut opened = Vec::new();
    for target in targets {
        let target_name = target.name();
        let theirs = match target.read(password) {
            Ok(theirs) => theirs,
            Err(e) => {
                outcome.skipped.push((target_name, e));
                continue;
            }
        };
        let (mut adopted, mut kept) = (Vec::new(), Vec::new());
        for (name, items) in by_browser(theirs.unwrap_or_default()) {
            let secret = &items[0].secret;
            let last = record.get(RECORD_KIND).and_then(|r| r.get(&target_name)).and_then(|r| r.get(&name)).and_then(Value::as_str);
            let same = keys.get(&name).is_some_and(|k| k[0].secret == *secret);
            if same || last == Some(hash(master, &name, secret).as_str()) {
                continue;
            }
            if last.is_none() && keys.contains_key(&name) {
                // Never compared before, and both have a key: the browser last
                // ran here, so its data uses Tessel's. Theirs is kept aside.
                kept.extend(items.iter().take(1).map(|i| kept_copy(i, &target_name)));
                outcome.kept.push(name.clone());
                continue;
            }
            outcome.adopted.push(name.clone());
            adopted.extend(items.iter().map(copy));
            keys.insert(name, items);
        }
        if !adopted.is_empty() {
            let _ = crate::imports::write_pending(dir, master, &format!("{}:{target_name}", crate::imports::BROWSER_KEYS), &adopted);
        }
        if !kept.is_empty() {
            let _ = crate::imports::write_pending(dir, master, &format!("{KEPT}:{target_name}"), &kept);
        }
        opened.push(target);
    }
    if keys.is_empty() {
        return outcome;
    }
    // One key per browser, under the spelling the browser looks up.
    let list: Vec<Imported> = keys.values().map(|k| copy(&k[0])).collect();
    for target in opened {
        let target_name = target.name();
        match target.write(password, &list) {
            Ok(changed) => {
                if changed {
                    outcome.written.push(target_name.clone());
                }
                let hashes: serde_json::Map<String, Value> = keys.iter()
                    .map(|(name, k)| (name.clone(), json!(hash(master, name, &k[0].secret)))).collect();
                if !record.get(RECORD_KIND).is_some_and(Value::is_object) {
                    record[RECORD_KIND] = json!({});
                }
                record[RECORD_KIND][&target_name] = Value::Object(hashes);
            }
            Err(e) => outcome.skipped.push((target_name, e)),
        }
    }
    let _ = crate::store::write_private(&dir.join("imported.json"), record.to_string().as_bytes());
    outcome
}

/// Pending name prefix of keys kept aside ([`kept_copy`]); the daemon adds them to the login collection.
pub const KEPT: &str = "replaced-browser-keys";

/// Another keyring's key that Tessel's is about to replace there, kept out of browsers' sight.
pub fn kept_copy(item: &Imported, from: &str) -> Imported {
    let mut copy = replaced_copy(&item.label, item.attributes.get("application").map_or("", String::as_str), &item.secret);
    copy.label = format!("{} (from {from}, replaced {})", item.label, crate::store::now());
    copy.attributes.insert("from".into(), from.into());
    copy
}

/// A copy of a key that is being replaced, kept out of browsers' sight.
pub fn replaced_copy(label: &str, application: &str, secret: &[u8]) -> Imported {
    let now = crate::store::now();
    Imported {
        label: format!("{label} (replaced {now})"),
        attributes: [("xdg:schema".to_owned(), REPLACED_SCHEMA.to_owned()), ("application".to_owned(), application.to_owned()),
                     ("replaced".to_owned(), now.to_string())].into(),
        secret: Zeroizing::new(secret.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Kdf;

    fn key(app: &str, name: &str, secret: &str) -> Imported {
        Imported {
            label: format!("{name} Safe Storage"),
            attributes: [("xdg:schema".to_owned(), BROWSER_KEY_SCHEMA.to_owned()), ("application".to_owned(), app.to_owned())].into(),
            secret: Zeroizing::new(secret.as_bytes().to_vec()),
        }
    }

    /// Tessel's key for `app` becomes `secret` (what the daemon does with pending keys).
    fn set_tessel_key(dir: &Path, master: &MasterKey, item: Imported) {
        let mut keyring = Keyring::open(dir.to_path_buf());
        keyring.unlock_with(master.clone());
        crate::imports::replace_browser_keys(keyring.collection_mut(LOGIN).unwrap(), vec![item]);
        keyring.save(LOGIN).unwrap();
    }

    fn secrets(items: Vec<Imported>) -> BTreeMap<String, String> {
        items.into_iter().filter(is_browser_key)
            .map(|i| (browser(&i), String::from_utf8(i.secret.to_vec()).unwrap())).collect()
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn the_network_wallet_comes_from_kwalletrc() {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-kwalletrc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rc = dir.join("kwalletrc");
        assert_eq!(network_wallet(&rc), "kdewallet", "no file");
        std::fs::write(&rc, "[Wallet]\nDefault Wallet=mine\n").unwrap();
        assert_eq!(network_wallet(&rc), "mine");
        std::fs::write(&rc, "[Other]\nNetwork Wallet=no\n[Wallet]\nDefault Wallet=mine\nNetwork Wallet=net\n").unwrap();
        assert_eq!(network_wallet(&rc), "net");
        std::fs::write(&rc, "[Wallet]\nNetwork Wallet=../evil\n").unwrap();
        assert_eq!(network_wallet(&rc), "kdewallet", "names with paths are ignored");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keys_go_both_ways_and_none_is_lost() {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-browser-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (kw, gk) = (dir.join("kwalletd"), dir.join("keyrings"));
        std::fs::create_dir_all(&kw).unwrap();
        let tessel = dir.join("tessel");
        let mut keyring = Keyring::open(tessel.clone());
        keyring.set_up_with(b"pw", Kdf::for_tests()).unwrap();
        let master = keyring.master().unwrap().clone();
        // Coming from KDE: the wallet has the browser's key, Tessel none yet.
        std::fs::write(kw.join("kdewallet.kwl"), crate::kwallet_import::tests::make_wallet_with(b"pw", &[1; 56], false,
            &[("Chrome Keys", "Chrome Safe Storage", "kde-chrome"), ("Passwords", "site", "keep me")])).unwrap();
        std::fs::write(kw.join("kdewallet.salt"), [1u8; 56]).unwrap();
        let targets = targets(&kw, &dir.join("kwalletrc"), &gk);
        let wallet = || secrets(crate::kwallet_import::browser_keys_file(&kw.join("kdewallet.kwl"), b"pw").unwrap());
        let gnome = || secrets(crate::gnome_keyring_file::read(&gk.join("login.keyring"), b"pw").unwrap());

        let first = sync(&tessel, &targets, b"pw", &master);
        assert_eq!(first.adopted, ["chrome"]);
        assert_eq!(first.written, ["gnome:login.keyring"], "the wallet already has it; GNOME's keyring is made");
        assert!(first.skipped.is_empty(), "{:?}", first.skipped);
        assert_eq!(gnome(), map(&[("chrome", "kde-chrome")]));
        let pending = crate::imports::take_pending(&tessel, &master);
        assert_eq!(pending.len(), 1);
        for item in pending.into_iter().flat_map(|(_, items)| items) {
            set_tessel_key(&tessel, &master, item);
        }

        let wallet_bytes = std::fs::read(kw.join("kdewallet.kwl")).unwrap();
        assert_eq!(sync(&tessel, &targets, b"pw", &master), Outcome::default(), "in step: nothing to do");
        assert_eq!(std::fs::read(kw.join("kdewallet.kwl")).unwrap(), wallet_bytes);

        // A new browser under Tessel, and a new Chrome key in Tessel: both go out.
        set_tessel_key(&tessel, &master, key("brave", "Brave", "tessel-brave"));
        set_tessel_key(&tessel, &master, key("chrome", "Chrome", "tessel-chrome-2"));
        let out = sync(&tessel, &targets, b"pw", &master);
        assert!(out.adopted.is_empty(), "the others still had what Tessel put there: {out:?}");
        assert_eq!(out.written, ["kwallet:kdewallet.kwl", "gnome:login.keyring"]);
        let expected = map(&[("brave", "tessel-brave"), ("chrome", "tessel-chrome-2")]);
        assert_eq!(wallet(), expected);
        assert_eq!(gnome(), expected);
        let entries = crate::kwallet_import::read(&std::fs::read(kw.join("kdewallet.kwl")).unwrap(), Some(&[1u8; 56]), b"pw").unwrap();
        assert!(entries.iter().any(|e| e.key == "site"), "the wallet's other entries stay");

        // An app that made its key under GNOME.
        crate::gnome_keyring_file::write_browser_keys(&gk.join("login.keyring"), b"pw", &[key("discord", "discord", "gnome-discord")]).unwrap();
        let out = sync(&tessel, &targets, b"pw", &master);
        assert_eq!(out.adopted, ["discord"]);
        assert_eq!(out.written, ["kwallet:kdewallet.kwl"]);
        assert_eq!(wallet()["discord"], "gnome-discord");

        // A browser changed its key under KDE after Tessel shared it: Tessel takes it, keeping its own.
        let rewritten = crate::kwallet_import::tests::make_wallet_with(b"pw", &[1; 56], false,
            &[("Chrome Keys", "Chrome Safe Storage", "kde-chrome-2")]);
        std::fs::write(kw.join("kdewallet.kwl"), rewritten).unwrap();
        let out = sync(&tessel, &targets, b"pw", &master);
        assert_eq!(out.adopted, ["chrome"]);
        for item in crate::imports::take_pending(&tessel, &master).into_iter().flat_map(|(_, items)| items) {
            set_tessel_key(&tessel, &master, item);
        }
        let mut keyring = Keyring::open(tessel.clone());
        keyring.unlock_with(master.clone());
        let login = keyring.collection(LOGIN).unwrap();
        let replaced: Vec<Vec<u8>> = login.search(&[("xdg:schema".to_owned(), REPLACED_SCHEMA.to_owned())].into())
            .into_iter().map(|id| login.item(id).unwrap().secret.to_vec()).collect();
        assert!(replaced.contains(&b"tessel-chrome-2".to_vec()), "Tessel's own key is kept");
        assert_eq!(gnome()["chrome"], "kde-chrome-2");

        // A keyring with another password is left alone.
        let other = targets_with_password_mismatch(&dir);
        let out = sync(&tessel, &other, b"pw", &master);
        assert_eq!(out.skipped.len(), 1, "{out:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn on_first_contact_tessels_key_wins_and_the_other_is_kept() {
        let dir = std::env::temp_dir().join(format!("tessel-keyring-browser-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kw = dir.join("kwalletd");
        std::fs::create_dir_all(&kw).unwrap();
        let tessel = dir.join("tessel");
        let mut keyring = Keyring::open(tessel.clone());
        keyring.set_up_with(b"pw", Kdf::for_tests()).unwrap();
        let master = keyring.master().unwrap().clone();
        set_tessel_key(&tessel, &master, key("chrome", "Chrome", "tessel-chrome"));
        // KDE made its own key while the browser ran there once (Tessel was not sharing yet).
        std::fs::write(kw.join("kdewallet.kwl"), crate::kwallet_import::tests::make_wallet_with(b"pw", &[1; 56], false,
            &[("Chrome Keys", "Chrome Safe Storage", "kde-chrome")])).unwrap();
        std::fs::write(kw.join("kdewallet.salt"), [1u8; 56]).unwrap();
        let targets = targets(&kw, &dir.join("kwalletrc"), &dir.join("keyrings"));
        let out = sync(&tessel, &targets, b"pw", &master);
        assert!(out.adopted.is_empty(), "{out:?}");
        assert_eq!(out.kept, ["chrome"]);
        assert_eq!(out.written, ["kwallet:kdewallet.kwl", "gnome:login.keyring"]);
        let wallet = secrets(crate::kwallet_import::browser_keys_file(&kw.join("kdewallet.kwl"), b"pw").unwrap());
        assert_eq!(wallet["chrome"], "tessel-chrome");
        assert!(kw.join("kdewallet.kwl.tessel-backup").exists());
        let pending = crate::imports::take_pending(&tessel, &master);
        assert_eq!(pending.len(), 1);
        assert!(pending[0].0.starts_with(KEPT));
        assert_eq!(pending[0].1.len(), 1);
        assert_eq!(pending[0].1[0].secret.as_slice(), b"kde-chrome");
        assert_eq!(pending[0].1[0].attributes["xdg:schema"], REPLACED_SCHEMA);
        assert_eq!(sync(&tessel, &targets, b"pw", &master), Outcome::default(), "in step afterwards");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn targets_with_password_mismatch(dir: &Path) -> Vec<Target> {
        let kw = dir.join("kwalletd-other");
        std::fs::create_dir_all(&kw).unwrap();
        std::fs::write(kw.join("kdewallet.kwl"), crate::kwallet_import::tests::make_wallet(b"different", &[1; 56], false)).unwrap();
        std::fs::write(kw.join("kdewallet.salt"), [1u8; 56]).unwrap();
        vec![Target::KWallet(kw.join("kdewallet.kwl"))]
    }
}
