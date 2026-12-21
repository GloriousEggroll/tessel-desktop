//! Per-process GPU use: DRM fdinfo (kernel `drm-usage-stats`, what KDE and
//! nvtop read) and, for cards bound to NVIDIA's own `nvidia` kernel module,
//! `nvidia-smi pmon`.
//!
//! Definitions (contracts/tessel-system-monitor.md §4):
//! - A DRM client is identified by `(drm-pdev, drm-client-id)`; several fds of
//!   one process that share a client are counted once.
//! - Usage = for each GPU, the busiest engine's busy time delta over the wall
//!   time delta (`drm-engine-<e>` ns, divided by `drm-engine-capacity-<e>`), or
//!   for cycle-counting drivers (xe) `Δdrm-cycles-<e> / Δdrm-total-cycles-<e>`;
//!   engines of several clients of the same process on the same GPU are summed;
//!   the process value is its busiest GPU's. KDE uses only the `gfx` (amdgpu) or
//!   `render` (i915) engine; the busiest engine also covers compute and video.
//! - Memory = device-local memory: resident of the `vram*`/`local*` regions
//!   (`drm-resident-*`, else legacy `drm-memory-*`, else `drm-total-*`). A GPU
//!   without device-local regions (integrated Intel) uses its resident system
//!   regions instead, except amdgpu's `cpu` region. Summed over clients.

use std::collections::BTreeMap;
use std::path::Path;

/// One engine's counter in one fdinfo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EngineCounter {
    /// Busy nanoseconds and the engine's instance count (capacity).
    Busy { ns: u64, capacity: u64 },
    /// Busy cycles and total cycles (xe).
    Cycles { busy: u64, total: u64 },
}

/// One DRM client, parsed from a `/proc/<pid>/fdinfo/<fd>`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DrmClient {
    pub driver: String,
    pub pdev: String,
    /// `drm-client-id`, or `fd:<n>` when the driver gives none.
    pub client_id: String,
    pub engines: BTreeMap<String, EngineCounter>,
    /// Chosen memory in bytes (see the module comment); None without memory keys.
    pub memory: Option<u64>,
}

impl DrmClient {
    /// The NVIDIA kernel module's clients: measured with nvidia-smi instead.
    pub fn is_nvidia(&self) -> bool {
        self.driver == "nvidia" || self.driver == "nvidia-drm"
    }
}

/// `"12 KiB"`, `"2 MiB"`, `"4096"` (bytes) → bytes.
pub fn memory_value(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let number: u64 = parts.next()?.parse().ok()?;
    let scale = match parts.next() {
        None => 1,
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        Some(_) => return None,
    };
    number.checked_mul(scale)
}

fn device_local(region: &str) -> bool {
    region.starts_with("vram") || region.starts_with("local")
}

/// Parse an fdinfo; None when it is not a DRM client (no `drm-driver`).
pub fn parse_fdinfo(text: &str, fd: i32) -> Option<DrmClient> {
    let mut client = DrmClient::default();
    let mut ns: BTreeMap<String, u64> = BTreeMap::new();
    let mut capacity: BTreeMap<String, u64> = BTreeMap::new();
    let mut cycles: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_cycles: BTreeMap<String, u64> = BTreeMap::new();
    // region → (resident, legacy memory, total)
    let mut regions: BTreeMap<String, (Option<u64>, Option<u64>, Option<u64>)> = BTreeMap::new();
    let mut driver = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim(), value.trim());
        let Some(key) = key.strip_prefix("drm-") else { continue };
        if key == "driver" {
            driver = Some(value.to_owned());
        } else if key == "pdev" {
            client.pdev = value.to_owned();
        } else if key == "client-id" {
            client.client_id = value.to_owned();
        } else if let Some(engine) = key.strip_prefix("engine-capacity-") {
            if let Ok(v) = value.parse() { capacity.insert(engine.to_owned(), v); }
        } else if let Some(engine) = key.strip_prefix("engine-") {
            if let Some(v) = value.strip_suffix("ns").and_then(|v| v.trim().parse().ok()) { ns.insert(engine.to_owned(), v); }
        } else if let Some(engine) = key.strip_prefix("total-cycles-") {
            if let Ok(v) = value.parse() { total_cycles.insert(engine.to_owned(), v); }
        } else if let Some(engine) = key.strip_prefix("cycles-") {
            if let Ok(v) = value.parse() { cycles.insert(engine.to_owned(), v); }
        } else if let Some(region) = key.strip_prefix("resident-") {
            if let Some(v) = memory_value(value) { regions.entry(region.to_owned()).or_default().0 = Some(v); }
        } else if let Some(region) = key.strip_prefix("memory-") {
            if let Some(v) = memory_value(value) { regions.entry(region.to_owned()).or_default().1 = Some(v); }
        } else if let Some(region) = key.strip_prefix("total-") {
            if let Some(v) = memory_value(value) { regions.entry(region.to_owned()).or_default().2 = Some(v); }
        }
    }
    client.driver = driver?;
    if client.client_id.is_empty() {
        client.client_id = format!("fd:{fd}");
    }
    for (engine, value) in ns {
        let capacity = capacity.get(&engine).copied().filter(|c| *c > 0).unwrap_or(1);
        client.engines.insert(engine, EngineCounter::Busy { ns: value, capacity });
    }
    for (engine, busy) in cycles {
        // Cycles without a total (msm's drm-maxfreq style) are not a utilisation by themselves.
        if let Some(total) = total_cycles.get(&engine) {
            client.engines.entry(engine).or_insert(EngineCounter::Cycles { busy, total: *total });
        }
    }
    let value = |(resident, legacy, total): &(Option<u64>, Option<u64>, Option<u64>)| resident.or(*legacy).or(*total);
    let local: Vec<u64> = regions.iter().filter(|(r, _)| device_local(r)).filter_map(|(_, v)| value(v)).collect();
    client.memory = if !local.is_empty() {
        Some(local.iter().sum())
    } else {
        let system: Vec<u64> = regions.iter().filter(|(r, _)| r.as_str() != "cpu").filter_map(|(_, v)| value(v)).collect();
        (!system.is_empty()).then(|| system.iter().sum())
    };
    Some(client)
}

/// `/dev/dri/card0`, `/dev/dri/renderD128`, … (what a DRM fd links to).
pub fn is_drm_node(target: &str) -> bool {
    target.strip_prefix("/dev/dri/").is_some_and(|n| n.starts_with("card") || n.starts_with("render"))
}

/// Baseline counters of one process: `(pdev, client id, engine)` → counter.
pub type EngineBaseline = BTreeMap<(String, String, String), EngineCounter>;

/// Busiest-GPU usage percent (0–100, unrounded) of a process's clients since
/// `old`, over `elapsed` seconds. Clients/engines without a baseline count 0.
/// None when no client has engine counters.
pub fn usage_percent(clients: &[DrmClient], old: Option<&EngineBaseline>, elapsed: f64) -> Option<f64> {
    if !clients.iter().any(|c| !c.engines.is_empty()) {
        return None;
    }
    let mut per_gpu: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    for client in clients {
        for (engine, counter) in &client.engines {
            let previous = old.and_then(|o| o.get(&(client.pdev.clone(), client.client_id.clone(), engine.clone())));
            let fraction = match (counter, previous) {
                (EngineCounter::Busy { ns, capacity }, Some(EngineCounter::Busy { ns: before, .. })) if elapsed > 0.0 && ns >= before =>
                    (ns - before) as f64 / (elapsed * 1e9) / *capacity as f64,
                (EngineCounter::Cycles { busy, total }, Some(EngineCounter::Cycles { busy: b0, total: t0 }))
                    if total > t0 && busy >= b0 => (busy - b0) as f64 / (total - t0) as f64,
                _ => 0.0,
            };
            *per_gpu.entry((client.pdev.as_str(), engine.as_str())).or_default() += fraction;
        }
    }
    Some(per_gpu.values().fold(0.0f64, |a, b| a.max(*b)) * 100.0)
}

pub fn engine_baseline(clients: &[DrmClient]) -> EngineBaseline {
    let mut baseline = EngineBaseline::new();
    for client in clients {
        for (engine, counter) in &client.engines {
            baseline.insert((client.pdev.clone(), client.client_id.clone(), engine.clone()), *counter);
        }
    }
    baseline
}

/// Deduplicate a process's clients by `(pdev, client id)` (first fd wins).
pub fn dedupe(clients: Vec<DrmClient>) -> Vec<DrmClient> {
    let mut seen = std::collections::BTreeSet::new();
    clients.into_iter().filter(|c| seen.insert((c.pdev.clone(), c.client_id.clone()))).collect()
}

/// Kernel driver bound to `/sys/class/drm/<card>/device` (the `driver` link's name).
pub fn card_driver(card: &Path) -> Option<String> {
    std::fs::read_link(card.join("device/driver")).ok()?.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// `cardN` entries (connectors such as `card1-DP-1` excluded), sorted.
pub fn cards(root: &Path) -> Vec<std::path::PathBuf> {
    let mut cards: Vec<std::path::PathBuf> = std::fs::read_dir(root).map(|d| d.flatten().map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("card"))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
        .collect()).unwrap_or_default();
    cards.sort();
    cards
}

/// Is any card bound to NVIDIA's `nvidia` kernel module (not nouveau or nova)?
/// nvidia-smi is only run when this holds.
pub fn has_nvidia_module_card(root: &Path) -> bool {
    cards(root).iter().any(|card| card_driver(card).as_deref() == Some("nvidia"))
}

/// One `nvidia-smi pmon` process row: SM % (None = `-`) and framebuffer bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmonProcess {
    pub sm_percent: Option<f64>,
    pub fb_bytes: Option<u64>,
}

/// Parse `nvidia-smi pmon -c 1 -s um` by its header names (`pid`, `sm`, `fb`), so
/// newer drivers' extra columns (jpg, ofa, ccpm) do not matter; the command name
/// is the last column and may contain spaces. Per pid: highest SM over GPUs,
/// framebuffer summed. `-` SM while the process holds framebuffer memory means
/// the driver had no sample (an idle GPU), so it is 0 %; `-` everywhere is no
/// data. Err when no header is found.
pub fn parse_pmon(text: &str) -> Result<BTreeMap<i64, PmonProcess>, String> {
    let mut columns: Option<Vec<String>> = None;
    let mut result: BTreeMap<i64, PmonProcess> = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(header) = trimmed.strip_prefix('#') {
            if columns.is_none() {
                let names: Vec<String> = header.split_whitespace().map(str::to_lowercase).collect();
                if names.iter().any(|n| n == "pid") {
                    columns = Some(names);
                }
            }
            continue;
        }
        let Some(names) = &columns else { continue };
        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        let at = |name: &str| names.iter().position(|n| n == name).and_then(|i| fields.get(i).copied());
        let Some(pid) = at("pid").and_then(|p| p.parse::<i64>().ok()) else { continue };
        let number = |name: &str| at(name).filter(|v| *v != "-").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0);
        let fb = number("fb").map(|mb| (mb * 1024.0 * 1024.0) as u64);
        let sm = number("sm").or(fb.map(|_| 0.0));
        let entry = result.entry(pid).or_insert(PmonProcess { sm_percent: None, fb_bytes: None });
        entry.sm_percent = match (entry.sm_percent, sm) { (Some(a), Some(b)) => Some(a.max(b)), (a, b) => a.or(b) };
        entry.fb_bytes = match (entry.fb_bytes, fb) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
    }
    if columns.is_none() {
        return Err("nvidia-smi pmon gave no header".into());
    }
    Ok(result)
}
