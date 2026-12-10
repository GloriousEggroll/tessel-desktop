//! mouse_polling.py: device-reported mouse rates, independent of
//! tessel-wc/libinput preferences.
//!
//! Discovery asks the bus to start OpenRazer or ratbagd when the service is
//! D-Bus activatable but not running yet (ratbagd normally only runs after
//! something such as Piper has called it), with a bounded timeout and a retry
//! pause after a failed start. Reads run on a worker thread. Writes go to the
//! daemon instance that was read, after rechecking the physical device and
//! its state. USB endpoint intervals and libinput defaults are not current
//! mouse polling rates.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use gtk::{gio, glib};
use regex::Regex;
use tessel_tiling::xml::Node;

use crate::compat::{self, Error, Result};
use crate::input_devices::InputDevice;

pub const RAZER: &str = "org.razer";
pub const MISC: &str = "razer.device.misc";
pub const RATBAG: &str = "org.freedesktop.ratbag1";
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long a StartServiceByName call may take before the card gives up.
pub const ACTIVATION_TIMEOUT_MS: i32 = 10_000;
/// After a failed start, the 5-second refresh does not ask again for this long.
pub const ACTIVATION_RETRY: std::time::Duration = std::time::Duration::from_secs(60);
pub const RATBAG_START_FAILED: &str = "The libratbag service (ratbagd) is installed but could not be started.";
pub const RAZER_START_FAILED: &str = "OpenRazer is installed but could not be started. The current rate is read from the mouse driver.";

/// An unpacked D-Bus value (what PyGObject's `Variant.unpack()` returns).
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Str(String),
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}

impl Value {
    pub fn as_str(&self) -> &str { if let Value::Str(s) = self { s } else { "" } }
    pub fn as_list(&self) -> &[Value] { if let Value::List(l) = self { l } else { &[] } }
    /// Python truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Int(i) => *i != 0,
            Value::Bool(b) => *b,
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::Dict(d) => !d.is_empty(),
        }
    }
}

pub type Props = Vec<(String, Value)>;

pub fn prop<'a>(props: &'a Props, key: &str) -> Option<&'a Value> { props.iter().find(|(k, _)| k == key).map(|(_, v)| v) }

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PollingState {
    pub current: Option<i64>,
    pub rates: Vec<i64>,
    pub detail: String,
    pub backend: String,
    pub owner: String,
    pub target: String,
    pub physical: String,
    pub hardware: String,
    pub profile: String,
}

impl PollingState {
    pub fn detail(detail: &str) -> PollingState { PollingState { detail: detail.into(), ..Default::default() } }

    pub fn identity(&self) -> [&str; 6] {
        [&self.backend, &self.owner, &self.target, &self.physical, &self.hardware, &self.profile]
    }

    pub fn adjustable(&self) -> bool {
        !self.owner.is_empty() && !self.target.is_empty() && self.current.is_some_and(|c| c != 0) && self.rates.len() > 1
    }
}

pub fn rate(value: &Value) -> Option<i64> {
    let number = match value {
        Value::Int(i) => *i,
        Value::Bool(b) => *b as i64,
        Value::Str(s) => compat::py_int(s).ok()?,
        _ => return None,
    };
    (0 < number && number <= 65535).then_some(number)
}

pub fn rate_text(text: &str) -> Option<i64> { rate(&Value::Str(text.into())) }

pub fn rates(values: &[Value]) -> Vec<i64> { values.iter().filter_map(rate).collect::<BTreeSet<_>>().into_iter().collect() }

pub fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).map(|t| compat::strip(&t).to_owned()).unwrap_or_default()
}

static HID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^HID_ID=0005:([0-9a-f]+):([0-9a-f]+)$").unwrap());

/// A physical root and model; composite event nodes share one root.
pub fn physical_device(path: &Path) -> Option<(String, String)> {
    let path = compat::resolve(path);
    let parents: Vec<&Path> = path.ancestors().collect();
    for parent in &parents {
        let (vendor, product) = (read_text(&parent.join("idVendor")), read_text(&parent.join("idProduct")));
        if !vendor.is_empty() && !product.is_empty() {
            return Some((parent.to_string_lossy().into_owned(), format!("usb:{}:{}", vendor.to_lowercase(), product.to_lowercase())));
        }
    }
    for parent in &parents {
        if let Some(found) = HID.captures(&read_text(&parent.join("uevent"))) {
            let vendor = i64::from_str_radix(&found[1], 16).ok()?;
            let product = i64::from_str_radix(&found[2], 16).ok()?;
            return Some((parent.to_string_lossy().into_owned(), format!("bluetooth:{vendor:04x}:{product:04x}")));
        }
    }
    None
}

/// Older OpenRazer daemons omit getSupportedPollRates; Python consulted the
/// daemon's driver classes. Without the Python package there is no safe
/// answer, so the mouse stays read-only.
pub fn legacy_razer_rates(_path: &Path) -> Vec<i64> { Vec::new() }

/// The D-Bus operations PollingBackend uses (Python `Bus`).
pub trait PollingBus: Send + Sync {
    fn call(&self, owner: &str, path: &str, interface: &str, method: &str, signature: Option<&str>, values: &[Value]) -> Result<Vec<Value>>;
    fn owner(&self, name: &str) -> Result<String>;
    /// The owner of `name`, starting it first when it is activatable and not
    /// running. `""` when it is neither running nor activatable; a failed
    /// start is `Error::Runtime`.
    fn activate(&self, name: &str) -> Result<String>;
    fn properties(&self, owner: &str, path: &str, interface: &str) -> Result<Props>;
    fn methods(&self, owner: &str, path: &str, interface: &str) -> Result<BTreeSet<String>>;
    fn commit_rate(&self, state: &PollingState, value: i64) -> Result<()>;
}

pub fn unpack(variant: &glib::Variant) -> Value {
    use glib::VariantClass as C;
    match variant.classify() {
        C::Boolean => Value::Bool(variant.get::<bool>().unwrap_or(false)),
        C::Byte => Value::Int(variant.get::<u8>().unwrap_or(0) as i64),
        C::Int16 => Value::Int(variant.get::<i16>().unwrap_or(0) as i64),
        C::Uint16 => Value::Int(variant.get::<u16>().unwrap_or(0) as i64),
        C::Int32 => Value::Int(variant.get::<i32>().unwrap_or(0) as i64),
        C::Uint32 => Value::Int(variant.get::<u32>().unwrap_or(0) as i64),
        C::Int64 => Value::Int(variant.get::<i64>().unwrap_or(0)),
        C::Uint64 => Value::Int(variant.get::<u64>().unwrap_or(0) as i64),
        C::String | C::ObjectPath | C::Signature => Value::Str(variant.str().unwrap_or("").to_owned()),
        C::Variant => variant.as_variant().map(|v| unpack(&v)).unwrap_or(Value::List(vec![])),
        C::Array if variant.type_().element().is_dict_entry() => Value::Dict(variant.iter().map(|entry| {
            let key = entry.child_value(0);
            (key.str().map(str::to_owned).unwrap_or_else(|| format!("{key}")), unpack(&entry.child_value(1)))
        }).collect()),
        C::Array | C::Tuple => Value::List(variant.iter().map(|v| unpack(&v)).collect()),
        _ => Value::Str(variant.print(false).to_string()),
    }
}

/// The real system/session bus (`Bus(system)`).
pub struct GioBus {
    pub connection: gio::DBusConnection,
}

impl GioBus {
    pub fn new(system: bool) -> Result<GioBus> {
        let kind = if system { gio::BusType::System } else { gio::BusType::Session };
        Ok(GioBus { connection: gio::bus_get_sync(kind, gio::Cancellable::NONE)? })
    }

    /// A message bus at `address` (tests use a private dbus-daemon).
    pub fn for_address(address: &str) -> Result<GioBus> {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        Ok(GioBus { connection: gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE)? })
    }

    fn raw(&self, owner: &str, path: &str, interface: &str, method: &str, args: Option<&glib::Variant>) -> Result<glib::Variant> {
        Ok(self.connection.call_sync(Some(owner), path, interface, method, args, None, gio::DBusCallFlags::NO_AUTO_START,
                                     2000, gio::Cancellable::NONE)?)
    }
}

fn args(signature: Option<&str>, values: &[Value]) -> Result<Option<glib::Variant>> {
    use glib::prelude::ToVariant;
    Ok(match (signature, values) {
        (None, _) => None,
        (Some("(s)"), [Value::Str(s)]) => Some((s.as_str(),).to_variant()),
        (Some("(q)"), [Value::Int(i)]) => Some(((*i as u16),).to_variant()),
        (Some(other), _) => return Err(Error::Value(format!("Unsupported D-Bus arguments: {other}"))),
    })
}

impl PollingBus for GioBus {
    fn call(&self, owner: &str, path: &str, interface: &str, method: &str, signature: Option<&str>, values: &[Value]) -> Result<Vec<Value>> {
        let reply = self.raw(owner, path, interface, method, args(signature, values)?.as_ref())?;
        Ok(match unpack(&reply) { Value::List(items) => items, other => vec![other] })
    }

    fn owner(&self, name: &str) -> Result<String> {
        match self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some("(s)"),
                        &[Value::Str(name.into())]) {
            Ok(values) => Ok(values.first().map(|v| v.as_str().to_owned()).unwrap_or_default()),
            Err(Error::Glib(message)) if message.contains("org.freedesktop.DBus.Error.NameHasNoOwner") => Ok(String::new()),
            Err(error) => Err(error),
        }
    }

    fn activate(&self, name: &str) -> Result<String> {
        use glib::prelude::ToVariant;
        let owner = self.owner(name)?;
        if !owner.is_empty() {
            return Ok(owner);
        }
        let names = self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListActivatableNames", None, &[])?;
        if !names.first().is_some_and(|list| list.as_list().iter().any(|v| v.as_str() == name)) {
            return Ok(String::new());
        }
        self.connection.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "StartServiceByName",
                                  Some(&(name, 0u32).to_variant()), None, gio::DBusCallFlags::NO_AUTO_START, ACTIVATION_TIMEOUT_MS,
                                  gio::Cancellable::NONE)
            .map_err(|error| Error::Runtime(format!("Could not start {name}: {}", tessel_core::pyerr::python_error_text(&error))))?;
        match self.owner(name)? {
            owner if owner.is_empty() => compat::runtime(&format!("{name} exited after it was started.")),
            owner => Ok(owner),
        }
    }

    fn properties(&self, owner: &str, path: &str, interface: &str) -> Result<Props> {
        let values = self.call(owner, path, PROPERTIES, "GetAll", Some("(s)"), &[Value::Str(interface.into())])?;
        Ok(match values.into_iter().next() { Some(Value::Dict(d)) => d, _ => Vec::new() })
    }

    fn methods(&self, owner: &str, path: &str, interface: &str) -> Result<BTreeSet<String>> {
        let values = self.call(owner, path, "org.freedesktop.DBus.Introspectable", "Introspect", None, &[])?;
        introspected_methods(values.first().map(|v| v.as_str()).unwrap_or(""), interface)
    }

    #[allow(deprecated)]
    fn commit_rate(&self, state: &PollingState, value: i64) -> Result<()> {
        // ratbagd Commit queues a write: wait for IsDirty to clear and catch Resync
        // (hardware write failure) on a private worker-thread main context.
        let context = glib::MainContext::new();
        let guard = context.acquire().ok();
        let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = failed.clone();
        let result = context.with_thread_default(|| {
            let subscription = self.connection.signal_subscribe(Some(&state.owner), Some(&format!("{RATBAG}.Device")), Some("Resync"),
                Some(&state.target), None, gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, _| flag.store(true, std::sync::atomic::Ordering::SeqCst));
            let result = commit_flow(
                |method| {
                    use glib::prelude::ToVariant;
                    if method == "Set" {
                        let args = (format!("{RATBAG}.Profile"), "ReportRate", glib::Variant::from_variant(&(value as u32).to_variant())).to_variant();
                        self.raw(&state.owner, &state.profile, PROPERTIES, "Set", Some(&args)).map(|_| Vec::new())
                    } else {
                        self.call(&state.owner, &state.target, &format!("{RATBAG}.Device"), "Commit", None, &[])
                    }
                },
                || {
                    let props = self.properties(&state.owner, &state.profile, &format!("{RATBAG}.Profile"));
                    while context.pending() {
                        context.iteration(false);
                    }
                    props
                },
                || failed.load(std::sync::atomic::Ordering::SeqCst));
            self.connection.signal_unsubscribe(subscription);
            result
        });
        drop(guard);
        result.map_err(|_| Error::Runtime("Could not use a private main context.".into()))?
    }
}

/// The ratbag commit protocol, separated from the bus for tests:
/// `call("Set")`, `call("Commit")`, then poll `properties()` until clean.
pub fn commit_flow(call: impl Fn(&str) -> Result<Vec<Value>>, properties: impl Fn() -> Result<Props>,
                   failed: impl Fn() -> bool) -> Result<()> {
    call("Set")?;
    let result = call("Commit")?;
    if result != [Value::Int(0)] {
        return compat::runtime("The mouse could not save its polling rate.");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let props = properties()?;
        if failed() {
            return compat::runtime("The mouse rejected the polling-rate change. Refresh to read its current rate.");
        }
        if !prop(&props, "IsDirty").map(Value::truthy).unwrap_or(true) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    compat::runtime("The mouse has not confirmed the polling-rate change. Refresh to check its current rate.")
}

/// `{method names}` of `interface` in introspection XML (ElementTree findall).
pub fn introspected_methods(xml: &str, interface: &str) -> Result<BTreeSet<String>> {
    let document = tessel_tiling::xml::parse(xml.as_bytes(), None).map_err(|e| Error::Value(e.to_string()))?;
    let mut found = BTreeSet::new();
    for item in document.root.elements().filter(|e| e.name == "interface" && e.attribute("name") == Some(interface)) {
        for node in item.children.iter() {
            if let Node::Element(method) = node {
                if method.name == "method" {
                    found.insert(method.attribute("name").ok_or_else(|| Error::Value("'name'".into()))?.to_owned());
                }
            }
        }
    }
    Ok(found)
}

pub type BusFactory = Arc<dyn Fn(bool) -> Result<Arc<dyn PollingBus>> + Send + Sync>;
pub type LegacyRates = Arc<dyn Fn(&Path) -> Vec<i64> + Send + Sync>;

/// A hardware daemon as discovery found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Service {
    Running(String),
    /// Neither running nor activatable.
    Absent,
    /// Activatable, but starting it failed (recently).
    Failed,
}

/// What PollingCard needs (the Python tests pass a fake with read/apply).
pub trait Polling: Send + Sync {
    fn read(&self, device: &InputDevice) -> Result<PollingState>;
    fn apply(&self, device: &InputDevice, expected: &PollingState, value: i64) -> Result<PollingState>;
}

#[derive(Clone)]
pub struct PollingBackend {
    pub sysfs: PathBuf,
    pub bus_factory: BusFactory,
    pub legacy_rates: LegacyRates,
    /// When starting each service last failed (see `ACTIVATION_RETRY`).
    pub activation_failures: Arc<std::sync::Mutex<BTreeMap<String, std::time::Instant>>>,
}

impl Default for PollingBackend {
    fn default() -> Self { Self::new(PathBuf::from("/sys"), None, None) }
}

impl PollingBackend {
    pub fn new(sysfs: PathBuf, bus_factory: Option<BusFactory>, legacy_rates: Option<LegacyRates>) -> PollingBackend {
        PollingBackend {
            sysfs,
            bus_factory: bus_factory.unwrap_or_else(|| Arc::new(|system| Ok(Arc::new(GioBus::new(system)?) as Arc<dyn PollingBus>))),
            legacy_rates: legacy_rates.unwrap_or_else(|| Arc::new(legacy_razer_rates)),
            activation_failures: Arc::default(),
        }
    }

    /// The running owner of `name`, starting the service when it is
    /// activatable. A failed start is not retried for `ACTIVATION_RETRY`
    /// (only an instance started elsewhere is picked up meanwhile).
    pub fn service(&self, bus: &dyn PollingBus, name: &str) -> Result<Service> {
        let failures = &self.activation_failures;
        let recent = failures.lock().unwrap().get(name).is_some_and(|at| at.elapsed() < ACTIVATION_RETRY);
        let owner = if recent {
            bus.owner(name)?
        } else {
            match bus.activate(name) {
                Ok(owner) => owner,
                Err(Error::Runtime(_)) => {
                    failures.lock().unwrap().insert(name.to_owned(), std::time::Instant::now());
                    return Ok(Service::Failed);
                }
                Err(error) => return Err(error),
            }
        };
        if !owner.is_empty() {
            failures.lock().unwrap().remove(name);
            return Ok(Service::Running(owner));
        }
        Ok(if recent { Service::Failed } else { Service::Absent })
    }

    fn physical(&self, device: &InputDevice) -> Option<(String, String)> {
        let found: BTreeSet<(String, String)> = device.paths.iter()
            .filter_map(|path| {
                let name = Path::new(path).file_name()?.to_owned();
                physical_device(&self.sysfs.join("class/input").join(name).join("device"))
            })
            .collect();
        if found.len() == 1 { found.into_iter().next() } else { None }
    }

    fn glob(&self, directory: &Path, file: Option<&str>, prefix: &str) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
        let mut found: Vec<PathBuf> = entries.flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .map(|e| match file { Some(f) => e.path().join(f), None => e.path() })
            .filter(|p| file.is_none() || p.exists())
            .collect();
        found.sort();
        found
    }

    fn razer(&self, physical: &str, path: &Path) -> PollingState {
        let current = rate_text(&read_text(&path.join("poll_rate")));
        let state = PollingState {
            current, backend: "OpenRazer".into(), physical: physical.into(), hardware: path.to_string_lossy().into_owned(),
            detail: "OpenRazer is not running. The current rate is read from the mouse driver.".into(), ..Default::default()
        };
        let attempt = || -> Result<PollingState> {
            let bus = (self.bus_factory)(false)?;
            let owner = match self.service(bus.as_ref(), RAZER)? {
                Service::Running(owner) => owner,
                Service::Absent => return Ok(state.clone()),
                Service::Failed => return Ok(PollingState { detail: RAZER_START_FAILED.into(), ..state.clone() }),
            };
            let serial = read_text(&path.join("device_serial"));
            let devices = bus.call(&owner, "/org/razer", "razer.devices", "getDevices", None, &[])?;
            let listed = devices.first().map(|d| d.as_list().iter().any(|v| v.as_str() == serial)).unwrap_or(false);
            let valid = !serial.is_empty() && serial.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if serial.is_empty() || !listed || !valid {
                return Ok(PollingState { detail: "OpenRazer has not registered this mouse. Refresh after it connects.".into(), ..state.clone() });
            }
            let target = format!("/org/razer/device/{serial}");
            let methods = bus.methods(&owner, &target, MISC)?;
            let mut current = current;
            if current.is_none() && methods.contains("getPollRate") {
                current = bus.call(&owner, &target, MISC, "getPollRate", None, &[])?.first().and_then(rate);
            }
            let mut supported = Vec::new();
            if methods.contains("setPollRate") {
                supported = if methods.contains("getSupportedPollRates") {
                    rates(bus.call(&owner, &target, MISC, "getSupportedPollRates", None, &[])?.first().map(Value::as_list).unwrap_or(&[]))
                } else {
                    (self.legacy_rates)(path)
                };
            }
            let detail = if supported.is_empty() {
                "OpenRazer does not expose supported polling-rate adjustments for this mouse."
            } else {
                "OpenRazer · Changes apply to the physical mouse, including all of its input interfaces."
            };
            Ok(PollingState { current, rates: supported, owner, target, detail: detail.into(), ..state.clone() })
        };
        match attempt() {
            Ok(result) => result,
            Err(error @ (Error::Glib(_) | Error::Value(_) | Error::Xml(_))) => {
                PollingState { detail: format!("Could not read OpenRazer capabilities: {error}"), ..state }
            }
            Err(error) => PollingState { detail: error.to_string(), ..state },
        }
    }

    fn ratbag(&self, physical: &(String, String)) -> Result<PollingState> {
        let bus = (self.bus_factory)(true)?;
        let unavailable = PollingState::detail("This mouse does not expose its current rate through an active OpenRazer or libratbag service.");
        let owner = match self.service(bus.as_ref(), RATBAG)? {
            Service::Running(owner) => owner,
            Service::Absent => return Ok(unavailable),
            Service::Failed => return Ok(PollingState::detail(RATBAG_START_FAILED)),
        };
        let manager = bus.properties(&owner, "/org/freedesktop/ratbag1", &format!("{RATBAG}.Manager"))?;
        if prop(&manager, "APIVersion") != Some(&Value::Int(2)) {
            return Ok(PollingState::detail("This version of libratbag is not supported for polling-rate controls."));
        }
        // The public API provides a model ID, not a physical device ID. Only match
        // when both the daemon and sysfs contain exactly one instance of it.
        let mut matches = Vec::new();
        for target in prop(&manager, "Devices").map(Value::as_list).unwrap_or(&[]) {
            let props = bus.properties(&owner, target.as_str(), &format!("{RATBAG}.Device"))?;
            let model = prop(&props, "Model").map(Value::as_str).unwrap_or("").to_lowercase();
            if model.split(':').take(3).collect::<Vec<_>>().join(":") == physical.1 {
                matches.push((target.as_str().to_owned(), props));
            }
        }
        if matches.is_empty() {
            return Ok(unavailable);
        }
        let roots: BTreeSet<Option<(String, String)>> = self.glob(&self.sysfs.join("class/input"), Some("device"), "event")
            .iter().map(|p| physical_device(p)).collect();
        let same = roots.iter().flatten().filter(|root| root.1 == physical.1).count();
        if matches.len() != 1 || same != 1 {
            return Ok(PollingState::detail("Identical mice cannot be distinguished by libratbag; polling controls are unavailable."));
        }
        let (target, device) = matches.remove(0);
        let mut profiles = Vec::new();
        for path in prop(&device, "Profiles").map(Value::as_list).unwrap_or(&[]) {
            profiles.push((path.as_str().to_owned(), bus.properties(&owner, path.as_str(), &format!("{RATBAG}.Profile"))?));
        }
        let active: Vec<&(String, Props)> = profiles.iter()
            .filter(|(_, p)| prop(p, "IsActive").is_some_and(Value::truthy) && !prop(p, "Disabled").is_some_and(Value::truthy))
            .collect();
        if active.len() != 1 {
            return Ok(PollingState::detail("The mouse has no readable active hardware profile."));
        }
        let (profile, props) = active[0];
        let dirty = profiles.iter().any(|(_, item)| prop(item, "IsDirty").map(Value::truthy).unwrap_or(true));
        Ok(PollingState {
            current: if dirty { None } else { prop(props, "ReportRate").and_then(rate) },
            rates: if dirty { Vec::new() } else { rates(prop(props, "ReportRates").map(Value::as_list).unwrap_or(&[])) },
            detail: if dirty {
                "Another mouse configuration has unsaved changes. Save or discard them there, then refresh.".into()
            } else {
                "libratbag · Changes apply to the active hardware profile.".into()
            },
            backend: "libratbag".into(), owner, target, physical: physical.0.clone(), profile: profile.clone(), hardware: String::new(),
        })
    }
}

impl Polling for PollingBackend {
    fn read(&self, device: &InputDevice) -> Result<PollingState> {
        if device.kind == "touchpad" {
            return Ok(PollingState::detail("Polling-rate controls apply to mice."));
        }
        let Some(physical) = self.physical(device) else {
            return Ok(PollingState::detail("A single connected physical mouse could not be identified for this profile."));
        };
        let razer: Vec<PathBuf> = self.glob(&self.sysfs.join("bus/hid/devices"), Some("poll_rate"), "")
            .into_iter().filter_map(|p| p.parent().map(Path::to_path_buf))
            .filter(|p| physical_device(p).as_ref() == Some(&physical)).collect();
        if razer.len() == 1 {
            return Ok(self.razer(&physical.0, &razer[0]));
        }
        if razer.len() > 1 {
            return Ok(PollingState::detail("More than one mouse is exposed by this receiver; polling controls are unavailable."));
        }
        match self.ratbag(&physical) {
            Ok(state) => Ok(state),
            Err(error @ (Error::Glib(_) | Error::Value(_))) => Ok(PollingState::detail(&format!("Could not read the mouse polling rate: {error}"))),
            Err(error) => Err(error),
        }
    }

    fn apply(&self, device: &InputDevice, expected: &PollingState, value: i64) -> Result<PollingState> {
        let fresh = self.read(device)?;
        if fresh.identity() != expected.identity() || fresh.current != expected.current {
            return compat::runtime("The mouse or its current rate changed. Refresh before applying.");
        }
        if !fresh.adjustable() || !fresh.rates.contains(&value) {
            return compat::value("This polling rate is not supported by the connected mouse.");
        }
        if Some(value) == fresh.current {
            return Ok(fresh);
        }
        let bus = (self.bus_factory)(fresh.backend == "libratbag")?;
        match fresh.backend.as_str() {
            "OpenRazer" => {
                bus.call(&fresh.owner, &fresh.target, MISC, "setPollRate", Some("(q)"), &[Value::Int(value)])?;
            }
            "libratbag" => bus.commit_rate(&fresh, value)?,
            _ => return compat::value("No polling-rate control is available for this mouse."),
        }
        let updated = self.read(device)?;
        if updated.identity() != fresh.identity() || updated.current != Some(value) {
            return compat::runtime("The mouse did not confirm the requested polling rate. Refresh to read its current rate.");
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::scratch;
    use std::sync::Mutex;

    type Call = (String, String, String, String, Option<String>, Vec<Value>);

    #[derive(Default)]
    struct Inner {
        service_owner: String,
        methods_available: BTreeSet<String>,
        allowed: Vec<i64>,
        cached_rate: i64,
        calls: Vec<Call>,
        commits: Vec<(String, i64)>,
        props: Vec<(String, Props)>,
        rate_file: Option<PathBuf>,
        activations: Vec<String>,
        /// What `activate` does: Some(owner) starts the service, Some("") means
        /// not activatable, None means the start fails.
        start: Option<String>,
        fail_write: bool,
        ignore_write: bool,
    }

    struct FakeBus(Mutex<Inner>);

    impl FakeBus {
        fn new() -> Arc<FakeBus> {
            Arc::new(FakeBus(Mutex::new(Inner {
                service_owner: ":1.22".into(),
                methods_available: ["getPollRate", "setPollRate", "getSupportedPollRates"].iter().map(|s| s.to_string()).collect(),
                allowed: vec![125, 500, 1000], cached_rate: 500, ..Default::default()
            })))
        }
        fn set_prop(&self, path: &str, key: &str, value: Value) {
            let mut inner = self.0.lock().unwrap();
            let props = &mut inner.props.iter_mut().find(|(p, _)| p == path).unwrap().1;
            if let Some(slot) = props.iter_mut().find(|(k, _)| k == key) { slot.1 = value } else { props.push((key.into(), value)) }
        }
    }

    impl PollingBus for FakeBus {
        fn call(&self, owner: &str, path: &str, interface: &str, method: &str, signature: Option<&str>, values: &[Value]) -> Result<Vec<Value>> {
            let mut inner = self.0.lock().unwrap();
            inner.calls.push((owner.into(), path.into(), interface.into(), method.into(), signature.map(str::to_owned), values.to_vec()));
            match method {
                "getDevices" => Ok(vec![Value::List(vec![Value::Str("TEST_MOUSE".into())])]),
                "getPollRate" => Ok(vec![Value::Int(inner.cached_rate)]),
                "getSupportedPollRates" => Ok(vec![Value::List(inner.allowed.iter().map(|v| Value::Int(*v)).collect())]),
                "setPollRate" => {
                    if inner.fail_write {
                        return compat::runtime("USB write failed");
                    }
                    if !inner.ignore_write {
                        let Value::Int(v) = values[0] else { panic!() };
                        std::fs::write(inner.rate_file.as_ref().unwrap(), v.to_string()).unwrap();
                    }
                    Ok(vec![])
                }
                other => panic!("{other}"),
            }
        }
        fn owner(&self, _name: &str) -> Result<String> { Ok(self.0.lock().unwrap().service_owner.clone()) }
        fn activate(&self, name: &str) -> Result<String> {
            let mut inner = self.0.lock().unwrap();
            inner.activations.push(name.into());
            if inner.service_owner.is_empty() {
                match inner.start.clone() {
                    Some(owner) => inner.service_owner = owner,
                    None => return compat::runtime("Could not start: spawn failed"),
                }
            }
            Ok(inner.service_owner.clone())
        }
        fn properties(&self, _owner: &str, path: &str, _interface: &str) -> Result<Props> {
            Ok(self.0.lock().unwrap().props.iter().find(|(p, _)| p == path).map(|(_, v)| v.clone()).unwrap_or_default())
        }
        fn methods(&self, _o: &str, _p: &str, _i: &str) -> Result<BTreeSet<String>> { Ok(self.0.lock().unwrap().methods_available.clone()) }
        fn commit_rate(&self, state: &PollingState, value: i64) -> Result<()> {
            self.0.lock().unwrap().commits.push((state.profile.clone(), value));
            self.set_prop(&state.profile, "ReportRate", Value::Int(value));
            Ok(())
        }
    }

    struct Fixture {
        root: PathBuf,
        bus: Arc<FakeBus>,
        legacy: Arc<Mutex<Vec<PathBuf>>>,
        backend: PollingBackend,
        hid: PathBuf,
        device: InputDevice,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let root = scratch(name);
            let bus = FakeBus::new();
            let legacy = Arc::new(Mutex::new(Vec::new()));
            let (b, l) = (bus.clone(), legacy.clone());
            let backend = PollingBackend::new(root.clone(), Some(Arc::new(move |_| Ok(b.clone() as Arc<dyn PollingBus>))),
                Some(Arc::new(move |path: &Path| {
                    l.lock().unwrap().push(path.to_path_buf());
                    vec![125, 500, 1000]
                })));
            let mut fixture = Fixture { root, bus, legacy, backend, hid: PathBuf::new(),
                                        device: InputDevice { paths: vec!["/dev/input/event1".into()], ..InputDevice::new("Mouse", "non-touch") } };
            fixture.hid = fixture.mouse("port1", "event1", true);
            fixture
        }

        fn mouse(&self, port: &str, event: &str, razer: bool) -> PathBuf {
            let usb = self.root.join("devices").join(port);
            std::fs::create_dir_all(&usb).unwrap();
            std::fs::write(usb.join("idVendor"), "1532").unwrap();
            std::fs::write(usb.join("idProduct"), "00cf").unwrap();
            let hid = usb.join("0003:1532:00CF.0001");
            std::fs::create_dir_all(&hid).unwrap();
            if razer {
                std::fs::write(hid.join("poll_rate"), "1000").unwrap();
                std::fs::write(hid.join("device_serial"), "TEST_MOUSE").unwrap();
                let link = self.root.join("bus/hid/devices").join(hid.file_name().unwrap());
                std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                if !link.exists() {
                    std::os::unix::fs::symlink(&hid, &link).unwrap();
                }
                self.bus.0.lock().unwrap().rate_file = Some(hid.join("poll_rate"));
            }
            let node = self.root.join("class/input").join(event);
            std::fs::create_dir_all(&node).unwrap();
            std::os::unix::fs::symlink(&hid, node.join("device")).unwrap();
            hid
        }

        fn writes(&self) -> Vec<Call> { self.bus.0.lock().unwrap().calls.iter().filter(|c| c.3 == "setPollRate").cloned().collect() }

        fn read(&self) -> PollingState { self.backend.read(&self.device).unwrap() }

        fn ratbag(&self) {
            std::fs::remove_file(self.hid.join("poll_rate")).unwrap();
            let int = Value::Int;
            self.bus.0.lock().unwrap().props = vec![
                ("/org/freedesktop/ratbag1".into(), vec![("APIVersion".into(), int(2)), ("Devices".into(), Value::List(vec![Value::Str("/mouse".into())]))]),
                ("/mouse".into(), vec![("Model".into(), Value::Str("usb:1532:00cf:0".into())),
                                       ("Profiles".into(), Value::List(vec![Value::Str("/profile".into()), Value::Str("/other".into())]))]),
                ("/profile".into(), vec![("IsActive".into(), Value::Bool(true)), ("IsDirty".into(), Value::Bool(false)),
                                         ("ReportRate".into(), int(1000)), ("ReportRates".into(), Value::List(vec![int(500), int(1000)]))]),
                ("/other".into(), vec![("IsActive".into(), Value::Bool(false)), ("IsDirty".into(), Value::Bool(false)),
                                       ("ReportRate".into(), int(125)), ("ReportRates".into(), Value::List(vec![int(125)]))]),
            ];
        }
    }

    #[test]
    fn current_is_hardware_value_not_daemon_cached_or_factory_value() {
        let f = Fixture::new("poll-current");
        let state = f.read();
        assert_eq!(state.current, Some(1000)); // daemon cache deliberately says 500
        assert_eq!(state.rates, [125, 500, 1000]);
        assert!(state.adjustable());
        assert!(f.writes().is_empty());
    }

    #[test]
    fn legacy_capabilities_are_only_used_if_query_is_missing() {
        let f = Fixture::new("poll-legacy");
        f.read();
        assert!(f.legacy.lock().unwrap().is_empty());
        f.bus.0.lock().unwrap().methods_available.remove("getSupportedPollRates");
        assert_eq!(f.read().rates, [125, 500, 1000]);
        assert_eq!(f.legacy.lock().unwrap().len(), 1);
        f.bus.0.lock().unwrap().methods_available.remove("setPollRate");
        assert!(!f.read().adjustable());
    }

    #[test]
    fn valid_rate_uses_daemon_and_is_read_back() {
        let f = Fixture::new("poll-valid");
        let state = f.backend.apply(&f.device, &f.read(), 500).unwrap();
        assert_eq!(state.current, Some(500));
        assert_eq!(f.writes(), vec![(":1.22".into(), "/org/razer/device/TEST_MOUSE".into(), MISC.into(), "setPollRate".into(),
                                     Some("(q)".into()), vec![Value::Int(500)])]);
    }

    #[test]
    fn unsupported_rate_and_external_change_never_write() {
        let f = Fixture::new("poll-unsupported");
        let initial = f.read();
        assert!(f.backend.apply(&f.device, &initial, 250).unwrap_err().is_value());
        std::fs::write(f.hid.join("poll_rate"), "500").unwrap();
        assert!(f.backend.apply(&f.device, &initial, 125).unwrap_err().message().contains("changed"));
        assert!(f.writes().is_empty());
    }

    #[test]
    fn daemon_restart_and_disconnection_never_write() {
        let f = Fixture::new("poll-restart");
        let initial = f.read();
        f.bus.0.lock().unwrap().service_owner = ":1.23".into();
        assert!(f.backend.apply(&f.device, &initial, 125).unwrap_err().message().contains("changed"));
        f.bus.0.lock().unwrap().service_owner = ":1.22".into();
        std::fs::remove_file(f.root.join("class/input/event1/device")).unwrap();
        assert!(f.backend.apply(&f.device, &initial, 125).unwrap_err().message().contains("changed"));
        assert!(!f.read().adjustable());
        assert!(f.writes().is_empty());
    }

    #[test]
    fn write_failure_and_unconfirmed_write_are_not_success() {
        let f = Fixture::new("poll-failure");
        let initial = f.read();
        f.bus.0.lock().unwrap().fail_write = true;
        let error = f.backend.apply(&f.device, &initial, 500).unwrap_err();
        assert!(error.is_runtime() && error.message().contains("USB write failed"));
        f.bus.0.lock().unwrap().fail_write = false;
        f.bus.0.lock().unwrap().ignore_write = true;
        assert!(f.backend.apply(&f.device, &initial, 500).unwrap_err().message().contains("did not confirm"));
        assert_eq!(f.read().current, Some(1000));
    }

    #[test]
    fn without_daemon_driver_value_is_read_only() {
        let f = Fixture::new("poll-nodaemon");
        f.bus.0.lock().unwrap().service_owner = String::new();
        f.bus.0.lock().unwrap().start = Some(String::new());
        let state = f.read();
        assert_eq!(state.current, Some(1000));
        assert!(!state.adjustable());
        assert!(f.bus.0.lock().unwrap().calls.is_empty());
        assert_eq!(f.bus.0.lock().unwrap().activations, [RAZER]);
    }

    #[test]
    fn activatable_services_are_started_by_discovery() {
        // Issue #55: ratbagd only ran after Piper had bus-activated it.
        let f = Fixture::new("poll-activate");
        f.ratbag();
        f.bus.0.lock().unwrap().service_owner = String::new();
        f.bus.0.lock().unwrap().start = Some(":1.40".into());
        let state = f.read();
        assert_eq!((state.current, state.owner.as_str()), (Some(1000), ":1.40"));
        assert!(state.adjustable());
        assert_eq!(f.bus.0.lock().unwrap().activations, [RATBAG]);
        let razer = Fixture::new("poll-activate-razer");
        razer.bus.0.lock().unwrap().service_owner = String::new();
        razer.bus.0.lock().unwrap().start = Some(":1.41".into());
        assert!(razer.read().adjustable());
        assert_eq!(razer.bus.0.lock().unwrap().activations, [RAZER]);
    }

    #[test]
    fn failed_start_is_reported_and_not_retried_every_refresh() {
        let f = Fixture::new("poll-activate-fail");
        f.ratbag();
        f.bus.0.lock().unwrap().service_owner = String::new();
        f.bus.0.lock().unwrap().start = None;
        let state = f.read();
        assert_eq!((state.current, state.detail.as_str()), (None, RATBAG_START_FAILED));
        assert_eq!(f.read().detail, RATBAG_START_FAILED);
        assert_eq!(f.bus.0.lock().unwrap().activations.len(), 1);
        // A daemon started elsewhere (e.g. by Piper) is still picked up.
        f.bus.0.lock().unwrap().service_owner = ":1.50".into();
        assert_eq!(f.read().current, Some(1000));
        assert!(f.backend.activation_failures.lock().unwrap().is_empty());
        let razer = Fixture::new("poll-activate-fail-razer");
        razer.bus.0.lock().unwrap().service_owner = String::new();
        razer.bus.0.lock().unwrap().start = None;
        let state = razer.read();
        assert_eq!((state.current, state.detail.as_str()), (Some(1000), RAZER_START_FAILED));
        assert!(!state.adjustable());
    }

    // A private dbus-daemon whose service directory holds `services`
    // (name, Exec line). Dropped: the daemon is killed.
    struct PrivateBus {
        child: std::process::Child,
        address: String,
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    const DBUS_DAEMON: &str = "/usr/bin/dbus-daemon";

    fn private_bus(root: &Path, services: &[(&str, String)], marker: &Path) -> PrivateBus {
        let dir = root.join("services");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, exec) in services {
            std::fs::write(dir.join(format!("{name}.service")), format!("[D-BUS Service]\nName={name}\nExec={exec}\n")).unwrap();
        }
        let socket = root.join("bus");
        std::fs::write(root.join("bus.conf"), format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig><type>session</type>\
             <listen>unix:path={}</listen><servicedir>{}</servicedir><policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>\n", socket.display(), dir.display())).unwrap();
        let child = std::process::Command::new(DBUS_DAEMON).arg("--nofork").arg(format!("--config-file={}", root.join("bus.conf").display()))
            .env("TESSEL_FAKE_RATBAGD", marker).stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !socket.exists() {
            assert!(std::time::Instant::now() < deadline, "private dbus-daemon did not start");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        PrivateBus { child, address: format!("unix:path={}", socket.display()) }
    }

    /// A Logitech G502 (046d:c08b) without OpenRazer, as in issue #55.
    fn g502(root: &Path) -> InputDevice {
        let usb = root.join("devices/port1");
        let hid = usb.join("0003:046D:C08B.0001");
        std::fs::create_dir_all(&hid).unwrap();
        std::fs::write(usb.join("idVendor"), "046d").unwrap();
        std::fs::write(usb.join("idProduct"), "c08b").unwrap();
        let node = root.join("class/input/event1");
        std::fs::create_dir_all(&node).unwrap();
        std::os::unix::fs::symlink(&hid, node.join("device")).unwrap();
        InputDevice { paths: vec!["/dev/input/event1".into()], ..InputDevice::new("G502", "non-touch") }
    }

    fn gio_backend(root: &Path, address: &str) -> PollingBackend {
        let address = address.to_owned();
        PollingBackend::new(root.to_path_buf(), Some(Arc::new(move |_| Ok(Arc::new(GioBus::for_address(&address)?) as Arc<dyn PollingBus>))), None)
    }

    #[test]
    fn real_bus_activates_ratbagd_that_is_not_running() {
        if !Path::new(DBUS_DAEMON).exists() {
            eprintln!("skipped: {DBUS_DAEMON} is not installed");
            return;
        }
        let root = scratch("poll-gio-activate");
        let marker = root.join("started");
        let exe = std::env::current_exe().unwrap();
        let exec = format!("{} --ignored --exact mouse_polling::tests::fake_ratbagd --test-threads=1", exe.display());
        let bus = private_bus(&root, &[(RATBAG, exec)], &marker);
        let device = g502(&root);
        let backend = gio_backend(&root, &bus.address);
        let direct = GioBus::for_address(&bus.address).unwrap();
        assert_eq!(direct.owner(RATBAG).unwrap(), "", "ratbagd must not be running before the card reads");
        let started = std::time::Instant::now();
        let state = backend.read(&device).unwrap();
        assert!(marker.exists(), "discovery did not activate ratbagd: {state:?}");
        assert_eq!(state.current, Some(1000), "{state:?}");
        assert_eq!(state.rates, [125, 250, 500, 1000]);
        assert_eq!(state.backend, "libratbag");
        assert!(state.adjustable());
        assert!(started.elapsed() < std::time::Duration::from_millis(ACTIVATION_TIMEOUT_MS as u64 + 2000));
        assert_eq!(direct.owner(RATBAG).unwrap(), state.owner);
    }

    #[test]
    fn real_bus_reports_failed_start_and_unsupported_mice() {
        if !Path::new(DBUS_DAEMON).exists() {
            eprintln!("skipped: {DBUS_DAEMON} is not installed");
            return;
        }
        // No activatable ratbagd: the existing "Not reported" text, no error.
        let root = scratch("poll-gio-absent");
        let bus = private_bus(&root, &[], &root.join("unused"));
        let state = gio_backend(&root, &bus.address).read(&g502(&root)).unwrap();
        assert_eq!(state.current, None);
        assert!(state.detail.contains("does not expose its current rate"), "{state:?}");
        // An activatable ratbagd that fails without claiming its name. (One
        // that exits 0 instead is only given up on after ACTIVATION_TIMEOUT_MS.)
        let root = scratch("poll-gio-broken");
        let count = root.join("count");
        let bus = private_bus(&root, &[(RATBAG, format!("/bin/sh -c 'echo x >> {}; exit 1'", count.display()))], &root.join("unused"));
        let backend = gio_backend(&root, &bus.address);
        let device = g502(&root);
        let started = std::time::Instant::now();
        assert_eq!(backend.read(&device).unwrap().detail, RATBAG_START_FAILED);
        assert!(started.elapsed() < std::time::Duration::from_millis(ACTIVATION_TIMEOUT_MS as u64 + 2000));
        assert_eq!(backend.read(&device).unwrap().detail, RATBAG_START_FAILED);
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1, "a failed start is not retried every refresh");
    }

    /// The fake ratbagd the private bus activates (not a test on its own).
    #[test]
    #[ignore]
    fn fake_ratbagd() {
        let (Ok(address), Some(marker)) = (std::env::var("DBUS_STARTER_ADDRESS"), std::env::var_os("TESSEL_FAKE_RATBAGD")) else { return };
        use glib::prelude::ToVariant;
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        let connection = gio::DBusConnection::for_address_sync(&address, flags, None, gio::Cancellable::NONE).unwrap();
        let info = gio::DBusNodeInfo::for_xml(&format!("<node>\
            <interface name='{RATBAG}.Manager'><property name='APIVersion' type='i' access='read'/><property name='Devices' type='ao' access='read'/></interface>\
            <interface name='{RATBAG}.Device'><property name='Model' type='s' access='read'/><property name='Profiles' type='ao' access='read'/></interface>\
            <interface name='{RATBAG}.Profile'><property name='IsActive' type='b' access='read'/><property name='IsDirty' type='b' access='read'/>\
            <property name='Disabled' type='b' access='read'/><property name='ReportRate' type='u' access='read'/><property name='ReportRates' type='au' access='read'/></interface></node>")).unwrap();
        let path = |p: &str| glib::variant::ObjectPath::try_from(p.to_owned()).unwrap();
        let objects = [("/org/freedesktop/ratbag1", "Manager"), ("/org/freedesktop/ratbag1/device/g502", "Device"),
                       ("/org/freedesktop/ratbag1/profile/0", "Profile")];
        let mut ids = Vec::new();
        for (object, kind) in objects {
            let interface = info.lookup_interface(&format!("{RATBAG}.{kind}")).unwrap();
            ids.push(connection.register_object(object, &interface).property(move |_, _, _, _, name| match name {
                "APIVersion" => 2i32.to_variant(),
                "Devices" => vec![path("/org/freedesktop/ratbag1/device/g502")].to_variant(),
                "Model" => "usb:046d:c08b:0".to_variant(),
                "Profiles" => vec![path("/org/freedesktop/ratbag1/profile/0")].to_variant(),
                "IsActive" => true.to_variant(),
                "IsDirty" | "Disabled" => false.to_variant(),
                "ReportRate" => 1000u32.to_variant(),
                "ReportRates" => vec![125u32, 250, 500, 1000].to_variant(),
                _ => ().to_variant(),
            }).build().unwrap());
        }
        connection.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                             Some(&(RATBAG, 4u32).to_variant()), None, gio::DBusCallFlags::NONE, 2000, gio::Cancellable::NONE).unwrap();
        std::fs::write(marker, "started").unwrap();
        let context = glib::MainContext::default();
        let _wake = glib::timeout_add(std::time::Duration::from_millis(100), || glib::ControlFlow::Continue);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !connection.is_closed() && std::time::Instant::now() < deadline {
            context.iteration(true);
        }
    }

    #[test]
    fn composite_interfaces_share_rate_but_identical_devices_are_not_merged() {
        let mut f = Fixture::new("poll-composite");
        f.mouse("port1", "event2", true);
        f.device.paths.push("/dev/input/event2".into());
        assert_eq!(f.read().current, Some(1000));
        f.mouse("port2", "event3", true);
        f.device.paths.push("/dev/input/event3".into());
        assert!(!f.read().adjustable());
    }

    #[test]
    fn ratbag_reads_active_profile_and_does_not_commit_other_edits() {
        let f = Fixture::new("poll-ratbag-read");
        f.ratbag();
        let state = f.read();
        assert_eq!(state.current, Some(1000));
        assert!(state.adjustable());
        f.bus.set_prop("/other", "IsDirty", Value::Bool(true));
        assert_eq!(f.read().current, None);
        assert!(f.backend.apply(&f.device, &state, 500).unwrap_err().is_runtime());
        assert!(f.bus.0.lock().unwrap().calls.is_empty());
        assert!(f.bus.0.lock().unwrap().commits.is_empty());
    }

    #[test]
    fn ratbag_change_commits_and_requeries() {
        let f = Fixture::new("poll-ratbag-commit");
        f.ratbag();
        let state = f.backend.apply(&f.device, &f.read(), 500).unwrap();
        assert_eq!(state.current, Some(500));
        assert_eq!(f.bus.0.lock().unwrap().commits, vec![("/profile".to_string(), 500)]);
    }

    #[test]
    fn ratbag_refuses_unknown_api_duplicate_models_and_active_profile_change() {
        let f = Fixture::new("poll-ratbag-refuse");
        f.ratbag();
        let original = f.read();
        f.bus.set_prop("/profile", "IsActive", Value::Bool(false));
        f.bus.set_prop("/other", "IsActive", Value::Bool(true));
        assert!(f.backend.apply(&f.device, &original, 500).unwrap_err().is_runtime());
        f.bus.set_prop("/org/freedesktop/ratbag1", "APIVersion", Value::Int(3));
        assert!(!f.read().adjustable());
        f.bus.set_prop("/org/freedesktop/ratbag1", "APIVersion", Value::Int(2));
        f.mouse("port2", "event2", false);
        assert!(f.read().detail.contains("Identical"));
    }

    #[test]
    fn ratbag_unknown_rate_is_not_filled_in_from_supported_rates() {
        let f = Fixture::new("poll-ratbag-zero");
        f.ratbag();
        f.bus.set_prop("/profile", "ReportRate", Value::Int(0));
        let state = f.read();
        assert_eq!(state.current, None);
        assert!(!state.adjustable());
    }

    fn exercise(fail: bool) -> Result<Vec<String>> {
        let calls = Mutex::new(Vec::new());
        let failed = std::cell::Cell::new(false);
        let result = commit_flow(|method| {
            calls.lock().unwrap().push(method.to_owned());
            if method == "Commit" {
                if fail {
                    failed.set(true);
                }
                return Ok(vec![Value::Int(0)]);
            }
            Ok(vec![])
        }, || Ok(vec![("IsDirty".into(), Value::Bool(false))]), || failed.get());
        result.map(|_| calls.into_inner().unwrap())
    }

    #[test]
    fn commit_success_sets_then_commits() { assert_eq!(exercise(false).unwrap(), ["Set", "Commit"]); }

    #[test]
    fn resync_signal_reports_failed_hardware_write() {
        assert!(exercise(true).unwrap_err().message().contains("rejected"));
    }

    #[test]
    fn introspection_methods_and_physical_bluetooth() {
        let xml = "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \"x\">\n<node><interface name=\"razer.device.misc\"><method name=\"getPollRate\"/><method name=\"setPollRate\"><arg type=\"q\"/></method></interface><interface name=\"other\"><method name=\"x\"/></interface></node>";
        assert_eq!(introspected_methods(xml, MISC).unwrap().into_iter().collect::<Vec<_>>(), ["getPollRate", "setPollRate"]);
        let root = scratch("poll-bt");
        let dev = root.join("bt/hid/input5");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(root.join("bt/hid/uevent"), "DRIVER=x\nHID_ID=0005:0000046D:0000B023\n").unwrap();
        let found = physical_device(&dev).unwrap();
        assert_eq!(found.1, "bluetooth:046d:b023");
        assert!(found.0.ends_with("bt/hid"));
    }
}
