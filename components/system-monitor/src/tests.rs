//! test_monitor_backend.py: deterministic sampling with a fake psutil, and
//! process control limited to a child this test spawned (recorded by PID).
//! Plus parser checks of the real /proc reader against a fake /proc tree.

use crate::backend::*;
use crate::netcapture::NetCapture;
use crate::procfs::ProcFs;
use crate::source::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct FakeProcessState {
    pid: i64,
    created: f64,
    cpu: f64,
    read: u64,
    write: u64,
    rss: u64,
    denied: BTreeSet<&'static str>,
    vanished: Option<&'static str>,
    actions: Vec<(String, Option<i32>)>,
    private_reads: Vec<&'static str>,
    alive: bool,
    action_error: Option<PsError>,
    /// `fd_links()`; None = permission denied.
    fds: Option<Vec<(i32, String)>>,
    fdinfo: BTreeMap<i32, String>,
}

impl FakeProcessState {
    fn new(pid: i64, created: f64) -> Self {
        Self { pid, created, cpu: 4.0, read: 100, write: 200, rss: 100, denied: BTreeSet::new(), vanished: None,
               actions: Vec::new(), private_reads: Vec::new(), alive: true, action_error: None,
               fds: Some(Vec::new()), fdinfo: BTreeMap::new() }
    }
}

struct FakeState {
    processes: BTreeMap<i64, Arc<Mutex<FakeProcessState>>>,
    cpu_values: Vec<CpuTimes>,
    disks: Vec<(String, DiskCounters)>,
    aggregate: Option<DiskCounters>,
    network: Vec<(String, NetCounters)>,
    stats: Vec<(String, NetStats)>,
    partitions: Vec<Partition>,
    capacity_reads: Vec<String>,
    address_reads: usize,
    fresh_reads: Vec<i64>,
    deny_cpu_times: bool,
    deny_disk_io: bool,
    sockets: Option<Vec<crate::netpacket::InetSocket>>,
}

#[derive(Clone)]
struct FakePsutil(Arc<Mutex<FakeState>>);

impl FakePsutil {
    fn new() -> Self {
        let core = CpuTimes { user: 100.0, idle: 100.0, guest: 50.0, ..Default::default() };
        Self(Arc::new(Mutex::new(FakeState {
            processes: BTreeMap::from([(500, Arc::new(Mutex::new(FakeProcessState::new(500, 10.0))))]),
            cpu_values: vec![core; 4],
            disks: vec![("sda".into(), DiskCounters { read_bytes: Some(1000), write_bytes: Some(500) })],
            aggregate: Some(DiskCounters { read_bytes: Some(1000), write_bytes: Some(500) }),
            network: vec![("eth0".into(), NetCounters { bytes_recv: Some(1000), bytes_sent: Some(2000) })],
            stats: vec![("eth0".into(), NetStats { isup: Some(true), speed: Some(1000), mtu: Some(1500) })],
            partitions: vec![Partition { device: "/dev/sda1".into(), mountpoint: "/".into(), fstype: "ext4".into() }],
            capacity_reads: Vec::new(), address_reads: 0, fresh_reads: Vec::new(), deny_cpu_times: false, deny_disk_io: false,
            sockets: None,
        })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().unwrap()
    }

    fn process(&self, pid: i64) -> Arc<Mutex<FakeProcessState>> {
        self.state().processes[&pid].clone()
    }

    fn set_process(&self, state: FakeProcessState) {
        self.state().processes.insert(state.pid, Arc::new(Mutex::new(state)));
    }
}

struct FakeProcess(Arc<Mutex<FakeProcessState>>);

impl FakeProcess {
    fn read<T>(&self, key: &'static str, value: T) -> PsResult<T> {
        let state = self.0.lock().unwrap();
        if state.vanished == Some(key) {
            return Err(PsError::NoSuchProcess(state.pid));
        }
        if state.denied.contains(key) {
            return Err(PsError::AccessDenied(Some(state.pid)));
        }
        Ok(value)
    }

    fn action(&self, method: &str, value: Option<i32>) -> PsResult<()> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.action_error.clone() {
            return Err(error);
        }
        state.actions.push((method.into(), value));
        Ok(())
    }

    fn get(&self) -> FakeProcessState {
        self.0.lock().unwrap().clone()
    }
}

impl Process for FakeProcess {
    fn pid(&self) -> i64 { self.get().pid }
    fn create_time(&self) -> PsResult<f64> { let c = self.get().created; self.read("create_time", c) }
    fn name(&self) -> PsResult<String> { self.read("name", "test-app".into()) }
    fn username(&self) -> PsResult<String> { self.read("username", "test-user".into()) }
    fn status(&self) -> PsResult<String> { self.read("status", "running".into()) }
    fn cpu_times(&self) -> PsResult<ProcCpuTimes> { let c = self.get().cpu; self.read("cpu_times", ProcCpuTimes { user: c, system: 0.0 }) }
    fn rss(&self) -> PsResult<u64> { let r = self.get().rss; self.read("memory_info", r) }
    fn io_counters(&self) -> PsResult<ProcIo> {
        let s = self.get();
        self.read("io_counters", ProcIo { read_bytes: Some(s.read), write_bytes: Some(s.write) })
    }
    fn num_threads(&self) -> PsResult<i64> { self.read("num_threads", 2) }
    fn exe(&self) -> PsResult<String> { self.read("exe", "/usr/bin/test-app".into()) }
    fn cmdline(&self) -> PsResult<Vec<String>> {
        self.0.lock().unwrap().private_reads.push("cmdline");
        self.read("cmdline", vec!["test-app".into(), "--explicit-details".into()])
    }
    fn cwd(&self) -> PsResult<String> { self.read("cwd", "/tmp".into()) }
    fn ppid(&self) -> PsResult<i64> { Ok(2) }
    fn nice(&self) -> PsResult<i64> { Ok(0) }
    fn is_running(&self) -> bool { self.get().alive }
    fn terminate(&self) -> PsResult<()> { self.action("terminate", None) }
    fn kill(&self) -> PsResult<()> { self.action("kill", None) }
    fn suspend(&self) -> PsResult<()> { self.action("suspend", None) }
    fn resume(&self) -> PsResult<()> { self.action("resume", None) }
    fn set_nice(&self, value: i32) -> PsResult<()> { self.action("nice", Some(value)) }
    fn fd_links(&self) -> PsResult<Vec<(i32, String)>> {
        let s = self.get();
        s.fds.ok_or(PsError::AccessDenied(Some(s.pid)))
    }
    fn fdinfo(&self, fd: i32) -> PsResult<String> {
        let s = self.get();
        s.fdinfo.get(&fd).cloned().ok_or(PsError::AccessDenied(Some(s.pid)))
    }
}

impl Source for FakePsutil {
    fn cpu_count(&self, logical: bool) -> Option<usize> { Some(if logical { 4 } else { 2 }) }
    fn cpu_times_percpu(&self) -> PsResult<Vec<CpuTimes>> {
        let state = self.state();
        if state.deny_cpu_times { Err(PsError::AccessDenied(None)) } else { Ok(state.cpu_values.clone()) }
    }
    fn cpu_freq(&self) -> PsResult<Option<CpuFreq>> { Ok(Some(CpuFreq { current: Some(3000.0), min: Some(800.0), max: Some(4500.0) })) }
    fn virtual_memory(&self) -> PsResult<VirtualMemory> {
        Ok(VirtualMemory { total: 1000, used: 600, available: 400, free: 100, percent: 60.0, cached: 200, buffers: 100 })
    }
    fn swap_memory(&self) -> PsResult<SwapMemory> { Ok(SwapMemory { total: 100, used: 20, free: 80, percent: 20.0 }) }
    fn pids(&self) -> PsResult<Vec<i64>> { Ok(self.state().processes.keys().copied().collect()) }
    fn process(&self, pid: i64) -> PsResult<Box<dyn Process>> {
        let mut state = self.state();
        state.fresh_reads.push(pid);
        state.processes.get(&pid).map(|p| Box::new(FakeProcess(p.clone())) as Box<dyn Process>).ok_or(PsError::NoSuchProcess(pid))
    }
    fn disk_io_counters(&self) -> PsResult<(Vec<(String, DiskCounters)>, Option<DiskCounters>)> {
        let state = self.state();
        if state.deny_disk_io { Err(PsError::AccessDenied(None)) } else { Ok((state.disks.clone(), state.aggregate)) }
    }
    fn disk_partitions(&self) -> PsResult<Vec<Partition>> { Ok(self.state().partitions.clone()) }
    fn disk_usage(&self, mountpoint: &str) -> PsResult<DiskUsage> {
        self.state().capacity_reads.push(mountpoint.into());
        Ok(DiskUsage { total: 10000, used: 4000, free: 6000, percent: 40.0 })
    }
    fn net_io_counters(&self) -> PsResult<Vec<(String, NetCounters)>> { Ok(self.state().network.clone()) }
    fn net_if_stats(&self) -> PsResult<Vec<(String, NetStats)>> { Ok(self.state().stats.clone()) }
    fn net_if_addrs(&self) -> PsResult<Vec<(String, Vec<NetAddress>)>> {
        self.state().address_reads += 1;
        Ok(vec![("eth0".into(), vec![NetAddress { family: "2".into(), address: "192.0.2.1".into(),
                                                  netmask: Some("255.255.255.0".into()), broadcast: None }])])
    }
    fn boot_time(&self) -> PsResult<f64> { Ok(10.0) }
    fn inet_sockets(&self) -> PsResult<Vec<crate::netpacket::InetSocket>> {
        self.state().sockets.clone().ok_or(PsError::AccessDenied(None))
    }
}

struct Fixture {
    ps: FakePsutil,
    clock: Arc<Mutex<f64>>,
}

impl Fixture {
    fn new() -> Self {
        Self { ps: FakePsutil::new(), clock: Arc::new(Mutex::new(100.0)) }
    }

    fn sampler_with(&self, gpu_runner: Option<GpuRunner>, gpu_command: Option<PathBuf>, drm_root: Option<PathBuf>,
                    include_addresses: bool) -> Sampler {
        self.sampler_full(gpu_runner, gpu_command, drm_root, include_addresses, None)
    }

    fn sampler_full(&self, gpu_runner: Option<GpuRunner>, gpu_command: Option<PathBuf>, drm_root: Option<PathBuf>,
                    include_addresses: bool, net_capture: Option<Arc<NetCapture>>) -> Sampler {
        let clock = self.clock.clone();
        Sampler::new(Options {
            source: Box::new(self.ps.clone()), clock: Box::new(move || *clock.lock().unwrap()), wall_clock: Box::new(|| 1010.0),
            gpu_runner: gpu_runner.unwrap_or_else(|| Arc::new(run_command)), gpu_command, drm_root, include_addresses,
            system_info: Some(serde_json::Map::new()), net_capture,
        })
    }

    fn sampler(&self) -> Sampler {
        self.sampler_with(None, None, None, false)
    }

    fn advance(&self, seconds: f64) {
        *self.clock.lock().unwrap() += seconds;
    }
}

fn serializable(value: &Value) {
    // json.dumps(result, allow_nan=False): serde_json cannot hold NaN; this checks the shape serializes.
    serde_json::to_string(value).unwrap();
}

#[test]
fn first_sample_has_zero_rates_and_no_private_arguments() {
    let f = Fixture::new();
    let result = f.sampler().sample();
    assert_eq!(result["interval"], json!(0.0));
    assert_eq!(result["cpu"]["percent"], json!(0.0));
    assert_eq!(result["cpu"]["per_core"], json!([0.0, 0.0, 0.0, 0.0]));
    assert_eq!(result["cpu"]["frequency"], json!({"current": 3000.0, "min": 800.0, "max": 4500.0}));
    assert_eq!(result["processes"][0]["cpu_percent"], json!(0.0));
    assert_eq!(result["processes"][0]["memory_percent"], json!(10.0));
    assert_eq!(result["disks"]["read_bytes_per_sec"], json!(0.0));
    assert_eq!(result["network"]["recv_bytes_per_sec"], json!(0.0));
    assert_eq!(result["system"]["uptime"], json!(1000.0));
    assert_eq!(result["gpus"], json!([]));
    assert!(f.ps.process(500).lock().unwrap().private_reads.is_empty());
    assert_eq!(f.ps.state().address_reads, 0);
    assert!(result["processes"][0].get("command_line").is_none());
    serializable(&result);
}

#[test]
fn cpu_normalization_guest_accounting_and_io_rates() {
    let f = Fixture::new();
    let mut sampler = f.sampler();
    sampler.sample();
    f.advance(2.0);
    {
        let process = f.ps.process(500);
        let mut p = process.lock().unwrap();
        p.cpu += 2.0; // One core fully occupied, 25% of a four-core machine.
        p.read += 400;
        p.write += 100;
    }
    {
        let mut s = f.ps.state();
        s.cpu_values[0].user += 10.0;
        s.cpu_values[0].guest += 5.0;
        s.cpu_values[0].idle += 10.0;
        for core in &mut s.cpu_values[1..] {
            core.idle += 20.0;
        }
        s.disks[0].1.read_bytes = Some(2000);
        s.aggregate.as_mut().unwrap().read_bytes = Some(2000);
        s.network[0].1.bytes_recv = Some(1600);
    }
    let result = sampler.sample();
    assert_eq!(result["cpu"]["percent"], json!(12.5));
    assert_eq!(result["cpu"]["per_core"], json!([50.0, 0.0, 0.0, 0.0]));
    assert_eq!(result["processes"][0]["cpu_percent"], json!(25.0));
    assert_eq!(result["processes"][0]["read_bytes_per_sec"], json!(200.0));
    assert_eq!(result["processes"][0]["write_bytes_per_sec"], json!(50.0));
    assert_eq!(result["disks"]["read_bytes_per_sec"], json!(500.0));
    assert_eq!(result["network"]["recv_bytes_per_sec"], json!(300.0));
    assert_eq!(f.ps.state().capacity_reads, vec!["/".to_owned()]);
}

#[test]
fn pid_reuse_death_and_new_processes_have_clean_baselines() {
    let f = Fixture::new();
    let mut sampler = f.sampler();
    sampler.sample();
    let mut replacement = FakeProcessState::new(500, 20.0);
    replacement.cpu = 1000.0;
    replacement.read = 999999;
    f.ps.state().processes.clear();
    f.ps.set_process(replacement);
    f.ps.set_process(FakeProcessState::new(501, 10.0));
    f.advance(2.0);
    let result = sampler.sample();
    let rows = result["processes"].as_array().unwrap();
    assert!(rows.iter().all(|r| r["cpu_percent"] == json!(0.0)));
    assert!(rows.iter().all(|r| r["read_bytes_per_sec"] == json!(0.0)));
    assert_eq!(rows[0]["create_time"], json!(20.0));
    f.ps.state().processes.clear();
    f.advance(2.0);
    assert_eq!(sampler.sample()["processes"], json!([]));
    assert_eq!(sampler.tracked_processes(), 0);
}

#[test]
fn vanishing_process_and_permission_denied_fields() {
    let f = Fixture::new();
    f.ps.process(500).lock().unwrap().vanished = Some("memory_info");
    let mut denied = FakeProcessState::new(501, 10.0);
    denied.denied = ["username", "cpu_times", "memory_info", "io_counters", "exe"].into_iter().collect();
    f.ps.set_process(denied);
    let result = f.sampler().sample();
    let rows = result["processes"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["pid"], json!(501));
    for key in ["user", "cpu_percent", "rss", "memory_percent", "read_bytes_per_sec", "executable"] {
        assert!(rows[0][key].is_null(), "{key}");
    }
}

#[test]
fn hotplug_counter_resets_and_nonpositive_elapsed() {
    let f = Fixture::new();
    let mut sampler = f.sampler();
    sampler.sample();
    f.advance(2.0);
    {
        let mut s = f.ps.state();
        s.disks = vec![("new".into(), DiskCounters { read_bytes: Some(9999999), write_bytes: Some(9999999) })];
        s.aggregate = Some(DiskCounters { read_bytes: Some(9999999), write_bytes: Some(9999999) });
        s.network[0].1.bytes_recv = Some(1);
        s.network.push(("new".into(), NetCounters { bytes_recv: Some(9999999), bytes_sent: Some(9999999) }));
    }
    f.ps.process(500).lock().unwrap().cpu = 1.0;
    let result = sampler.sample();
    assert_eq!(result["disks"]["read_bytes_per_sec"], json!(0.0));
    assert_eq!(result["disks"]["devices"][0]["read_bytes_per_sec"], json!(0.0));
    assert_eq!(result["network"]["recv_bytes_per_sec"], json!(0.0));
    assert_eq!(result["processes"][0]["cpu_percent"], json!(0.0));
    f.ps.process(500).lock().unwrap().cpu += 5.0;
    assert_eq!(sampler.sample()["processes"][0]["cpu_percent"], json!(0.0));
}

#[test]
fn network_addresses_are_only_explicitly_requested() {
    let f = Fixture::new();
    let result = f.sampler_with(None, None, None, true).sample();
    assert_eq!(f.ps.state().address_reads, 1);
    assert_eq!(result["network"]["interfaces"][0]["addresses"][0]["address"], json!("192.0.2.1"));
    serializable(&result);
}

#[test]
fn remote_mount_usage_is_not_queried() {
    let f = Fixture::new();
    f.ps.state().partitions.push(Partition { device: "server:/home".into(), mountpoint: "/network".into(), fstype: "nfs4".into() });
    let result = f.sampler().sample();
    assert_eq!(f.ps.state().capacity_reads, vec!["/".to_owned()]);
    assert!(result["disks"]["partitions"][1]["total"].is_null());
    assert!(result["disks"]["partitions"][1]["error"].as_str().unwrap().contains("Network filesystem"));
}

#[test]
fn no_disk_counters_is_unavailable_not_faked_zero() {
    let f = Fixture::new();
    f.ps.state().disks.clear();
    f.ps.state().aggregate = None;
    let result = f.sampler().sample();
    assert!(result["disks"]["read_bytes_per_sec"].is_null());
    assert_eq!(result["disks"]["devices"], json!([]));
}

#[test]
fn global_metric_failure_does_not_remove_other_metrics() {
    let f = Fixture::new();
    f.ps.state().deny_cpu_times = true;
    f.ps.state().deny_disk_io = true;
    let result = f.sampler().sample();
    assert!(result["cpu"]["percent"].is_null());
    assert!(result["disks"]["read_bytes_per_sec"].is_null());
    assert_eq!(result["processes"].as_array().unwrap().len(), 1);
    assert_eq!(result["warnings"].as_array().unwrap().len(), 2);
}

#[test]
fn process_that_exits_after_read_is_not_published() {
    let f = Fixture::new();
    f.ps.process(500).lock().unwrap().alive = false;
    assert_eq!(f.sampler().sample()["processes"], json!([]));
}

// ---------------------------------------------------------------- GPU tests

#[test]
fn nvidia_query_is_bounded_cached_and_preserves_unsupported_values() {
    let f = Fixture::new();
    let calls: Arc<Mutex<Vec<(Vec<String>, Duration)>>> = Arc::default();
    let record = calls.clone();
    let runner: GpuRunner = Arc::new(move |argv, timeout| {
        record.lock().unwrap().push((argv.to_vec(), timeout));
        Ok(RunOutput { returncode: 0, stderr: String::new(),
                       stdout: "GPU-123, NVIDIA Test, 43, 8192, 1024, 65\nGPU-456, Second GPU, N/A, N/A, N/A, N/A\n".into() })
    });
    let root = fake_drm("nvidia-query", &[("card1", "0x10de", "nvidia")]);
    // Not wanted: pmon stays off, so only the GPU-page query is called.
    let off = NetCapture::new(None);
    let mut sampler = f.sampler_full(Some(runner), Some("/test/nvidia-smi".into()), Some(root.clone()), false, Some(off));
    let result = sampler.sample();
    assert_eq!(calls.lock().unwrap()[0].1, GPU_TIMEOUT);
    assert_eq!(calls.lock().unwrap()[0].0, ["/test/nvidia-smi", "--query-gpu=uuid,name,utilization.gpu,memory.total,memory.used,temperature.gpu", "--format=csv,noheader,nounits"]);
    assert_eq!(result["gpus"][0]["memory_total"], json!(8192i64 * 1024 * 1024));
    assert_eq!(result["gpus"][0]["temp_c"], json!(65.0));
    assert!(result["gpus"][1]["utilization_percent"].is_null());
    assert!(result["gpus"][1]["memory_used"].is_null());
    f.advance(1.0);
    sampler.sample();
    assert_eq!(calls.lock().unwrap().len(), 1);
    f.advance(3.0);
    sampler.sample();
    assert_eq!(calls.lock().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn nvidia_timeout_becomes_warning_without_aborting_sample() {
    let f = Fixture::new();
    let runner: GpuRunner = Arc::new(|argv, timeout| Err(format!("Command '{argv:?}' timed out after {} seconds", timeout.as_secs_f64())));
    let root = fake_drm("nvidia-timeout", &[("card0", "0x10de", "nvidia")]);
    let result = f.sampler_with(Some(runner), Some("/test/nvidia-smi".into()), Some(root.clone()), false).sample();
    assert_eq!(result["gpus"], json!([]));
    assert!(result["warnings"][0].as_str().unwrap().contains("NVIDIA"));
    assert_eq!(result["processes"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("system-monitor-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn real_timeout_only_runs_our_private_helper() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let temp = scratch("gpu");
    let helper = temp.join("test-gpu-query");
    std::fs::write(&helper, "#!/bin/sh\nexec sleep 10\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let root = fake_drm("nvidia-real-timeout", &[("card0", "0x10de", "nvidia")]);
    let started = Instant::now();
    // A capture handle that is not wanted: pmon does not run, only the bounded query.
    let off = NetCapture::new(None);
    let result = f.sampler_full(None, Some(helper), Some(root.clone()), false, Some(off)).sample();
    assert!(started.elapsed() < Duration::from_secs(3));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(result["gpus"], json!([]));
    assert!(result["warnings"].as_array().unwrap().iter().any(|m| m.as_str().unwrap().contains("timed out")));
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn drm_supported_values_and_connector_filtering() {
    let f = Fixture::new();
    let temp = scratch("drm");
    let device = temp.join("card1/device");
    std::fs::create_dir_all(device.join("hwmon/hwmon0")).unwrap();
    for (name, value) in [("vendor", "0x1002"), ("gpu_busy_percent", "25"), ("mem_info_vram_total", "8192"), ("mem_info_vram_used", "1024")] {
        std::fs::write(device.join(name), value).unwrap();
    }
    std::fs::write(device.join("hwmon/hwmon0/temp1_input"), "65000").unwrap();
    std::os::unix::fs::symlink(temp.join("card1"), temp.join("card1-DP-1")).unwrap();
    std::fs::create_dir_all(temp.join("card2/device")).unwrap();
    let result = f.sampler_with(None, None, Some(temp.clone()), false).sample();
    let gpus = result["gpus"].as_array().unwrap();
    assert_eq!(gpus.len(), 1);
    assert_eq!(gpus[0]["name"], json!("AMD GPU (card1)"));
    assert_eq!(gpus[0]["utilization_percent"], json!(25.0));
    assert_eq!(gpus[0]["temp_c"], json!(65.0));
    assert_eq!(gpus[0]["memory_used"], json!(1024));
    let _ = std::fs::remove_dir_all(&temp);
}

// --------------------------------------------------------- process controls

#[test]
fn pid_reuse_rejects_every_control_before_mutation() {
    let ps = FakePsutil::new();
    for result in [end_process(500, Some(9.0), false, &ps), suspend_process(500, Some(9.0), &ps), resume_process(500, Some(9.0), &ps),
                   set_process_priority(500, Some(9.0), 10, &ps)] {
        assert!(result.unwrap_err().0.contains("reused"));
    }
    assert!(ps.process(500).lock().unwrap().actions.is_empty());
}

#[test]
fn protected_invalid_and_missing_identity_targets() {
    let ps = FakePsutil::new();
    let own = std::process::id() as i64;
    for (pid, created) in [(0, Some(10.0)), (1, Some(10.0)), (-1, Some(10.0)), (own, Some(10.0)), (500, None), (500, Some(f64::NAN))] {
        assert!(end_process(pid, created, false, &ps).is_err());
    }
    assert!(ps.process(500).lock().unwrap().actions.is_empty());
    assert!(ps.state().fresh_reads.is_empty());
}

#[test]
fn only_explicit_actions_are_sent() {
    let ps = FakePsutil::new();
    assert!(end_process(500, Some(10.0), false, &ps).unwrap());
    assert!(end_process(500, Some(10.0), true, &ps).unwrap());
    suspend_process(500, Some(10.0), &ps).unwrap();
    resume_process(500, Some(10.0), &ps).unwrap();
    set_process_priority(500, Some(10.0), 5, &ps).unwrap();
    let actions = ps.process(500).lock().unwrap().actions.clone();
    assert_eq!(actions, vec![("terminate".into(), None), ("kill".into(), None), ("suspend".into(), None),
                             ("resume".into(), None), ("nice".into(), Some(5))]);
}

#[test]
fn permissions_and_exit_race_are_informative() {
    let ps = FakePsutil::new();
    ps.process(500).lock().unwrap().action_error = Some(PsError::AccessDenied(Some(500)));
    assert!(end_process(500, Some(10.0), false, &ps).unwrap_err().0.contains("permission"));
    ps.process(500).lock().unwrap().action_error = Some(PsError::NoSuchProcess(500));
    assert!(end_process(500, Some(10.0), false, &ps).unwrap_err().0.contains("already exited"));
    assert!(ps.process(500).lock().unwrap().actions.is_empty());
}

#[test]
fn priority_validation_is_before_mutation() {
    // Python also rejects True, "5" and 1.5; the i64 parameter makes those unrepresentable here.
    let ps = FakePsutil::new();
    for nice in [-21, 20] {
        assert!(set_process_priority(500, Some(10.0), nice, &ps).is_err());
    }
    assert!(ps.process(500).lock().unwrap().actions.is_empty());
}

#[test]
fn details_explicitly_reads_command_line_but_never_environment() {
    let ps = FakePsutil::new();
    let result = process_details(500, Some(10.0), &ps).unwrap();
    assert_eq!(result["command_line"], json!(["test-app", "--explicit-details"]));
    assert_eq!(ps.process(500).lock().unwrap().private_reads, vec!["cmdline"]);
    assert!(ps.process(500).lock().unwrap().actions.is_empty());
    let keys: Vec<&str> = result.keys().map(String::as_str).collect();
    assert_eq!(keys, ["pid", "create_time", "name", "user", "status", "executable", "command_line", "working_directory",
                      "parent_pid", "nice", "threads"]);
    ps.process(500).lock().unwrap().denied = ["cmdline", "exe"].into_iter().collect();
    assert!(process_details(500, Some(10.0), &ps).unwrap()["command_line"].is_null());
}

#[test]
fn details_rechecks_identity_after_reads() {
    let ps = FakePsutil::new();
    ps.process(500).lock().unwrap().alive = false;
    assert!(process_details(500, Some(10.0), &ps).unwrap_err().0.contains("already exited"));
}

/// Spawns its own `sleep 30` child, records its PID, and acts only on that PID.
#[test]
fn real_control_only_terminates_our_private_child() {
    let mut child = std::process::Command::new("sleep").arg("30").stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let pid = child.id() as i64;
    let live = ProcFs::new("/");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let created = live.process(pid).unwrap().create_time().unwrap();
        // A wrong identity never signals.
        assert!(end_process(pid, Some(created + 1.0), false, &live).unwrap_err().0.contains("reused"));
        assert!(child.try_wait().unwrap().is_none());
        suspend_process(pid, Some(created), &live).unwrap();
        let stopped = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            live.process(pid).unwrap().status().unwrap() == "stopped"
        });
        assert!(stopped);
        resume_process(pid, Some(created), &live).unwrap();
        set_process_priority(pid, Some(created), 5, &live).unwrap();
        assert_eq!(live.process(pid).unwrap().nice().unwrap(), 5);
        let details = process_details(pid, Some(created), &live).unwrap();
        assert_eq!(details["command_line"], json!(["sleep", "30"]));
        assert!(end_process(pid, Some(created), false, &live).unwrap());
        let status = child.wait().unwrap();
        assert!(status.code().is_none());
    }));
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

// ------------------------------------------------- real reader on a fake /proc

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn fake_proc(name: &str) -> PathBuf {
    let root = scratch(name);
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    write(&root, "proc/stat", "cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 100 5 50 800 20 1 2 3 40 0\ncpu1 100 0 50 800 0 0 0 0 0 0\nintr 1\nbtime 1000\n");
    write(&root, "proc/meminfo", "MemTotal:       1000 kB\nMemFree:         100 kB\nMemAvailable:    400 kB\nBuffers:          50 kB\nCached:          150 kB\nSReclaimable:     10 kB\nSwapTotal:       200 kB\nSwapFree:        150 kB\n");
    write(&root, "proc/42/stat", &format!("42 (my app) S 7 42 42 0 -1 0 0 0 0 0 {} {} 0 0 20 3 4 0 {} 0 0\n",
                                         (2.0 * ticks) as i64, ticks as i64, (5.0 * ticks) as i64));
    write(&root, "proc/42/statm", "100 10 5 1 0 50 0\n");
    write(&root, "proc/42/status", "Name:\tmy app\nUid:\t4242\t4242\t4242\t4242\n");
    write(&root, "proc/42/io", "rchar: 1\nwchar: 2\nread_bytes: 4096\nwrite_bytes: 8192\n");
    write(&root, "proc/42/cmdline", "/usr/bin/my app\0--flag\0");
    write(&root, "etc/passwd", "tester:x:4242:4242::/home/tester:/bin/sh\n");
    write(&root, "proc/diskstats", "   8       0 sda 10 0 100 0 20 0 200 0 0 0 0 0 0 0 0 0 0\n   8       1 sda1 5 0 50 0 10 0 100 0 0 0 0 0 0 0 0 0 0\n");
    std::fs::create_dir_all(root.join("sys/block/sda")).unwrap();
    write(&root, "proc/filesystems", "nodev\tsysfs\n\text4\nnodev\tzfs\n");
    write(&root, "proc/self/mounts", "/dev/sda1 /mnt/my\\040disk ext4 rw 0 0\nsysfs /sys sysfs rw 0 0\nnone /x ext4 rw 0 0\npool /tank zfs rw 0 0\n");
    write(&root, "proc/net/dev", "Inter-|   Receive\n face |bytes    packets\n    lo: 100 1 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n  eth0: 300 3 0 0 0 0 0 0 400 4 0 0 0 0 0 0\n");
    write(&root, "sys/class/net/eth0/flags", "0x1003\n");
    write(&root, "sys/class/net/eth0/operstate", "up\n");
    write(&root, "sys/class/net/eth0/speed", "1000\n");
    write(&root, "sys/class/net/eth0/mtu", "1500\n");
    write(&root, "sys/class/net/lo/flags", "0x9\n");
    write(&root, "sys/class/net/lo/operstate", "unknown\n");
    write(&root, "sys/class/net/lo/speed", "-1\n");
    write(&root, "sys/class/net/lo/mtu", "65536\n");
    write(&root, "sys/devices/system/cpu/cpu0/topology/core_cpus_list", "0-1\n");
    write(&root, "sys/devices/system/cpu/cpu1/topology/core_cpus_list", "0-1\n");
    for (policy, current) in [("policy0", "1000000"), ("policy1", "3000000")] {
        write(&root, &format!("sys/devices/system/cpu/cpufreq/{policy}/scaling_cur_freq"), current);
        write(&root, &format!("sys/devices/system/cpu/cpufreq/{policy}/scaling_min_freq"), "800000");
        write(&root, &format!("sys/devices/system/cpu/cpufreq/{policy}/scaling_max_freq"), "4000000");
    }
    root
}

#[test]
fn proc_reader_parses_a_fake_proc_tree() {
    let root = fake_proc("procfs");
    let ps = ProcFs::new(&root);
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    assert_eq!(ps.cpu_count(true), Some(2));
    assert_eq!(ps.cpu_count(false), Some(1));
    let cpus = ps.cpu_times_percpu().unwrap();
    assert_eq!(cpus.len(), 2);
    assert_eq!(cpus[0].user, 100.0 / ticks);
    assert_eq!(cpus[0].guest, 40.0 / ticks);
    let frequency = ps.cpu_freq().unwrap().unwrap();
    assert_eq!((frequency.current, frequency.min, frequency.max), (Some(2000.0), Some(800.0), Some(4000.0)));
    let memory = ps.virtual_memory().unwrap();
    assert_eq!((memory.total, memory.available, memory.used, memory.free, memory.cached, memory.buffers),
               (1024000, 409600, 614400, 102400, 163840, 51200));
    assert_eq!(memory.percent, 60.0);
    let swap = ps.swap_memory().unwrap();
    assert_eq!((swap.total, swap.used, swap.percent), (204800, 51200, 25.0));
    assert_eq!(ps.boot_time().unwrap(), 1000.0);
    assert_eq!(ps.pids().unwrap(), vec![42]);
    let process = ps.process(42).unwrap();
    assert_eq!(process.create_time().unwrap(), 1005.0);
    assert_eq!(process.name().unwrap(), "my app");
    assert_eq!(process.username().unwrap(), "tester");
    assert_eq!(process.status().unwrap(), "sleeping");
    assert_eq!(process.cpu_times().unwrap(), ProcCpuTimes { user: 2.0, system: 1.0 });
    assert_eq!(process.rss().unwrap(), 10 * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64);
    assert_eq!(process.io_counters().unwrap(), ProcIo { read_bytes: Some(4096), write_bytes: Some(8192) });
    assert_eq!(process.num_threads().unwrap(), 4);
    assert_eq!(process.ppid().unwrap(), 7);
    assert_eq!(process.nice().unwrap(), 3);
    assert_eq!(process.cmdline().unwrap(), ["/usr/bin/my app", "--flag"]);
    assert_eq!(process.exe().unwrap(), ""); // No link in the fake tree: kernel-thread rule.
    assert!(process.is_running());
    // Signals never leave a fake root.
    assert!(process.terminate().is_err());
    assert_eq!(ps.process(43).err(), Some(PsError::NoSuchProcess(43)));
    let (disks, aggregate) = ps.disk_io_counters().unwrap();
    assert_eq!(disks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["sda", "sda1"]);
    assert_eq!(aggregate, Some(DiskCounters { read_bytes: Some(51200), write_bytes: Some(102400) }));
    let partitions = ps.disk_partitions().unwrap();
    assert_eq!(partitions, vec![Partition { device: "/dev/sda1".into(), mountpoint: "/mnt/my disk".into(), fstype: "ext4".into() },
                                Partition { device: "pool".into(), mountpoint: "/tank".into(), fstype: "zfs".into() }]);
    let net = ps.net_io_counters().unwrap();
    assert_eq!(net, vec![("lo".into(), NetCounters { bytes_recv: Some(100), bytes_sent: Some(200) }),
                         ("eth0".into(), NetCounters { bytes_recv: Some(300), bytes_sent: Some(400) })]);
    let stats = ps.net_if_stats().unwrap();
    assert_eq!(stats, vec![("lo".into(), NetStats { isup: Some(true), speed: Some(0), mtu: Some(65536) }),
                           ("eth0".into(), NetStats { isup: Some(true), speed: Some(1000), mtu: Some(1500) })]);
    // A whole sample over the fake tree.
    let mut sampler = Sampler::new(Options { source: Box::new(ProcFs::new(&root)), clock: Box::new(|| 5.0), wall_clock: Box::new(|| 2000.0),
                                             gpu_runner: Arc::new(run_command), gpu_command: None, drm_root: None,
                                             include_addresses: false, system_info: Some(serde_json::Map::new()), net_capture: None });
    let result = sampler.sample();
    assert_eq!(result["system"]["uptime"], json!(1000.0));
    assert_eq!(result["processes"][0]["user"], json!("tester"));
    assert_eq!(result["processes"][0]["executable"], json!(""));
    assert_eq!(result["memory"]["total"], json!(1024000));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rounding_and_rates_follow_python() {
    assert_eq!(percent(12.345), 12.35);
    assert_eq!(percent(150.0), 100.0);
    assert_eq!(percent(-3.0), 0.0);
    assert_eq!(rate(Some(10.0), Some(20.0), 1.0), 0.0);
    assert_eq!(rate(Some(10.0), None, 1.0), 0.0);
    assert_eq!(rate(Some(30.0), Some(10.0), 0.0), 0.0);
    assert_eq!(rate(Some(30.0), Some(10.0), 2.0), 10.0);
    assert_eq!(number_text(" 43 "), Some(43.0));
    assert_eq!(number_text("N/A"), None);
    assert_eq!(number_text("inf"), None);
    assert_eq!(csv_rows("a, b,\"c, d\"\n\n").unwrap(), vec![vec!["a".to_owned(), "b".into(), "c, d".into()]]);
}

/// Live read-only smoke check against the real /proc (never signals).
#[test]
fn live_sample_is_well_formed() {
    let mut sampler = Sampler::new(Options { gpu_command: None, net_capture: None, ..Options::default() });
    let first = sampler.sample();
    assert!(first["processes"].as_array().unwrap().iter().any(|p| p["pid"] == json!(std::process::id())));
    assert!(first["memory"]["total"].as_u64().unwrap() > 0);
    let second = sampler.sample();
    assert!(second["interval"].as_f64().unwrap() >= 0.0);
}

/// Manual parity aid: `SYSTEM_MONITOR_DUMP=<file> cargo test -p tessel-system-monitor -- --ignored dump`
/// writes one live sample (read-only) for comparison with the Python Sampler.
#[test]
#[ignore]
fn dump_live_sample() {
    let Some(path) = std::env::var_os("SYSTEM_MONITOR_DUMP") else { return };
    let mut sampler = Sampler::new(Options { net_capture: None, ..Options::default() });
    sampler.sample();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(path, serde_json::to_string_pretty(&sampler.sample()).unwrap()).unwrap();
}

// ------------------------------------------------------ per-process GPU use

/// A fake /sys/class/drm: `(card, vendor, bound kernel driver)`.
fn fake_drm(name: &str, cards: &[(&str, &str, &str)]) -> PathBuf {
    let root = scratch(name);
    for (card, vendor, driver) in cards {
        let device = root.join(card).join("device");
        std::fs::create_dir_all(&device).unwrap();
        std::fs::write(device.join("vendor"), vendor).unwrap();
        std::os::unix::fs::symlink(format!("../../../bus/pci/drivers/{driver}"), device.join("driver")).unwrap();
        if *vendor == "0x1002" {
            std::fs::write(device.join("gpu_busy_percent"), "10").unwrap();
        }
    }
    root
}

const AMD_FDINFO: &str = "pos:\t0\nflags:\t02104002\ndrm-driver:\tamdgpu\ndrm-client-id:\t{id}\ndrm-pdev:\t0000:03:00.0\npasid:\t25\n\
drm-total-cpu:\t0\ndrm-resident-cpu:\t0\ndrm-total-gtt:\t2 MiB\ndrm-resident-gtt:\t2 MiB\ndrm-total-vram:\t{vram} KiB\n\
drm-resident-vram:\t{vram} KiB\ndrm-memory-vram:\t{vram} KiB\ndrm-memory-gtt: \t2048 KiB\ndrm-memory-cpu: \t0 KiB\n\
drm-engine-gfx:\t{gfx} ns\ndrm-engine-compute:\t{compute} ns\n";

fn amd_fdinfo(id: u32, vram: u64, gfx: u64, compute: u64) -> String {
    AMD_FDINFO.replace("{id}", &id.to_string()).replace("{vram}", &vram.to_string())
        .replace("{gfx}", &gfx.to_string()).replace("{compute}", &compute.to_string())
}

#[test]
fn fdinfo_parsing_units_regions_and_engines() {
    use crate::drm::*;
    assert_eq!(memory_value("12 KiB"), Some(12 * 1024));
    assert_eq!(memory_value("2 MiB"), Some(2 << 20));
    assert_eq!(memory_value("1 GiB"), Some(1 << 30));
    assert_eq!(memory_value("4096"), Some(4096));
    assert_eq!(memory_value("4 parsecs"), None);
    // amdgpu (recorded on this machine): resident VRAM, gfx + compute engines.
    let amd = parse_fdinfo(&amd_fdinfo(27, 12, 11088804460195, 0), 15).unwrap();
    assert_eq!((amd.driver.as_str(), amd.pdev.as_str(), amd.client_id.as_str()), ("amdgpu", "0000:03:00.0", "27"));
    assert_eq!(amd.memory, Some(12 * 1024));
    assert_eq!(amd.engines["gfx"], EngineCounter::Busy { ns: 11088804460195, capacity: 1 });
    // Older amdgpu: only the legacy drm-memory-vram key.
    let legacy = parse_fdinfo("drm-driver: amdgpu\ndrm-pdev: 0000:03:00.0\ndrm-client-id: 3\ndrm-memory-vram: 3 MiB\ndrm-memory-gtt: 9 MiB\n", 3).unwrap();
    assert_eq!(legacy.memory, Some(3 << 20));
    // i915 integrated: no device-local region → resident system memory; engine capacity divides.
    let i915 = parse_fdinfo("drm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t7\ndrm-engine-render:\t500 ns\n\
drm-engine-video:\t100 ns\ndrm-engine-capacity-video:\t2\ndrm-total-system0:\t1 MiB\ndrm-resident-system0:\t512 KiB\n\
drm-total-stolen-system0:\t0\ndrm-resident-stolen-system0:\t0\n", 4).unwrap();
    assert_eq!(i915.memory, Some(512 * 1024));
    assert_eq!(i915.engines["video"], EngineCounter::Busy { ns: 100, capacity: 2 });
    // xe discrete: cycles with totals; vram0 is device-local; gtt is not.
    let xe = parse_fdinfo("drm-driver:\txe\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t9\ndrm-cycles-rcs:\t100\n\
drm-total-cycles-rcs:\t1000\ndrm-cycles-bcs:\t5\ndrm-resident-vram0:\t4 MiB\ndrm-resident-gtt:\t1 MiB\ndrm-total-system:\t8 MiB\n", 5).unwrap();
    assert_eq!(xe.memory, Some(4 << 20));
    assert_eq!(xe.engines.len(), 1, "cycles without total-cycles are not a utilisation");
    // nouveau/nova style: a DRM client without engine or memory keys.
    let bare = parse_fdinfo("drm-driver:\tnouveau\ndrm-pdev:\t0000:01:00.0\ndrm-client-id:\t4\n", 6).unwrap();
    assert!(bare.engines.is_empty());
    assert_eq!(bare.memory, None);
    assert_eq!(usage_percent(&[bare], None, 1.0), None);
    // A driver without client ids is keyed by fd.
    assert_eq!(parse_fdinfo("drm-driver: virtio_gpu\n", 11).unwrap().client_id, "fd:11");
    assert!(parse_fdinfo("pos: 0\nflags: 0\n", 1).is_none());
    // xe cycles usage = Δbusy / Δtotal; busiest engine, per GPU.
    let before = engine_baseline(&[xe.clone()]);
    let mut later = xe.clone();
    later.engines.insert("rcs".into(), EngineCounter::Cycles { busy: 400, total: 2000 });
    assert_eq!(usage_percent(&[later], Some(&before), 1.0), Some(30.0));
    assert!(is_drm_node("/dev/dri/renderD128") && is_drm_node("/dev/dri/card1") && !is_drm_node("/dev/null"));
}

#[test]
fn process_gpu_use_from_fdinfo_on_a_fake_proc_tree() {
    let root = fake_proc("procfs-gpu");
    let fd = root.join("proc/42/fd");
    std::fs::create_dir_all(&fd).unwrap();
    for (n, target) in [(5, "/dev/dri/renderD128"), (6, "/dev/dri/renderD128"), (7, "/dev/dri/card1"),
                        (8, "socket:[777]"), (9, "/home/tester/file")] {
        std::os::unix::fs::symlink(target, fd.join(n.to_string())).unwrap();
    }
    let info = |a: u64, b: u64| {
        // fds 5 and 6 are one client (27), deduplicated; fd 7 is client 28 on the same GPU.
        write(&root, "proc/42/fdinfo/5", &amd_fdinfo(27, 1024, a, 0));
        write(&root, "proc/42/fdinfo/6", &amd_fdinfo(27, 1024, a, 0));
        write(&root, "proc/42/fdinfo/7", &amd_fdinfo(28, 1024, b, 0));
    };
    info(1_000_000_000, 0);
    let ps = ProcFs::new(&root);
    let links = ps.process(42).unwrap().fd_links().unwrap();
    assert_eq!(links.len(), 5);
    let clock = Arc::new(Mutex::new(5.0));
    let c = clock.clone();
    let mut sampler = Sampler::new(Options { source: Box::new(ProcFs::new(&root)), clock: Box::new(move || *c.lock().unwrap()),
        wall_clock: Box::new(|| 2000.0), gpu_runner: Arc::new(run_command), gpu_command: None, drm_root: None,
        include_addresses: false, system_info: Some(serde_json::Map::new()), net_capture: None });
    let first = sampler.sample();
    assert_eq!(first["processes"][0]["gpu_percent"], json!(0.0), "first observation has no rate");
    assert_eq!(first["processes"][0]["gpu_memory"], json!(2 * 1024 * 1024));
    assert!(first["processes"][0]["net_recv_bytes_per_sec"].is_null(), "no capture → unavailable");
    info(1_500_000_000, 250_000_000);
    *clock.lock().unwrap() = 6.0;
    let second = sampler.sample();
    // gfx: 0.5 s (client 27) + 0.25 s (client 28) busy in 1 s on one GPU.
    assert_eq!(second["processes"][0]["gpu_percent"], json!(75.0));
    // A counter that went backwards (client restarted) is 0, never negative.
    info(10, 250_000_000);
    *clock.lock().unwrap() = 7.0;
    assert_eq!(sampler.sample()["processes"][0]["gpu_percent"], json!(0.0));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn gpu_and_network_are_null_when_the_fd_list_is_denied() {
    let f = Fixture::new();
    f.ps.process(500).lock().unwrap().fds = None;
    let mut other = FakeProcessState::new(501, 10.0);
    other.fds = Some(vec![(3, "/dev/null".into())]);
    f.ps.set_process(other);
    let capture = NetCapture::new(Some("/test/helper".into()));
    capture.simulate(None);
    let result = f.sampler_full(None, None, None, false, Some(capture)).sample();
    let rows = result["processes"].as_array().unwrap();
    let row = |pid: i64| rows.iter().find(|r| r["pid"] == json!(pid)).unwrap().clone();
    for key in ["gpu_percent", "gpu_memory", "net_recv_bytes_per_sec", "net_sent_bytes_per_sec"] {
        assert!(row(500)[key].is_null(), "{key}");
    }
    // Readable and no GPU or sockets: known zero.
    assert_eq!(row(501)["gpu_percent"], json!(0.0));
    assert_eq!(row(501)["gpu_memory"], json!(0));
    assert_eq!(row(501)["net_recv_bytes_per_sec"], json!(0.0));
}

fn nvidia_runner(calls: Arc<Mutex<Vec<Vec<String>>>>, pmon: &'static str) -> GpuRunner {
    Arc::new(move |argv, _| {
        calls.lock().unwrap().push(argv.to_vec());
        let stdout = if argv.get(1).map(String::as_str) == Some("pmon") { pmon.to_owned() }
                     else { "GPU-1, NVIDIA GeForce RTX 4060, 3, 8188, 529, 41\n".to_owned() };
        Ok(RunOutput { returncode: 0, stdout, stderr: String::new() })
    })
}

/// Recorded on an RTX 4060 with driver 620.85.02 (idle KDE desktop), verbatim.
const PMON_620: &str = "# gpu         pid   type     sm    mem    enc    dec    jpg    ofa     fb   ccpm    command \n\
# Idx           #    C/G      %      %      %      %      %      %     MB     MB    name \n\
    0       1863   C+G      -      -      -      -      -      -     20      0    kwin_wayland   \n\
    0       1887     G      -      -      -      -      -      -    171      0    plasmashell    \n\
    0       2030     G      -      -      -      -      -      -     49      0    plasma-keyboard\n\
    0       2062     G      -      -      -      -      -      -      2      0    Xwayland       \n\
    0       3758     G      -      -      -      -      -      -      3      0    steam          \n\
    0       3780     G      -      -      -      -      -      -     28      0    steamwebhelper \n\
    0       3808     G      -      -      -      -      -      -    171      0    steamwebhelper \n";

#[test]
fn pmon_is_parsed_by_header_names() {
    let parsed = crate::drm::parse_pmon(PMON_620).unwrap();
    assert_eq!(parsed.len(), 7);
    assert_eq!(parsed[&1887], crate::drm::PmonProcess { sm_percent: Some(0.0), fb_bytes: Some(171 << 20) });
    // Older drivers: fewer columns; a command with spaces; two GPUs (SM max, fb summed); the "-" placeholder row.
    let old = "# gpu        pid  type    sm   mem   enc   dec    fb   command\n# Idx          #   C/G     %     %     %     %    MB   name\n\
    0       1234     C    45    10     -     -   300   my app with spaces\n    1       1234     C    60     5     -     -   100   my app with spaces\n\
    0       4321     G     7     1     -     -     -   other\n    0          -     -     -     -     -     -     -   -\n";
    let parsed = crate::drm::parse_pmon(old).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[&1234], crate::drm::PmonProcess { sm_percent: Some(60.0), fb_bytes: Some(400 << 20) });
    assert_eq!(parsed[&4321], crate::drm::PmonProcess { sm_percent: Some(7.0), fb_bytes: None });
    assert!(crate::drm::parse_pmon("NVIDIA-SMI has failed\n").is_err());
}

#[test]
fn nvidia_module_card_uses_nvidia_smi_for_processes() {
    let f = Fixture::new();
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let root = fake_drm("drm-nvidia", &[("card1", "0x10de", "nvidia")]);
    let mut kwin = FakeProcessState::new(1863, 10.0);
    kwin.fds = Some(vec![(9, "/dev/dri/card1".into())]);
    kwin.fdinfo.insert(9, "pos: 0\nflags: 02\n".into()); // The nvidia driver gives no drm- keys.
    f.ps.set_process(kwin);
    let mut sampler = f.sampler_with(Some(nvidia_runner(calls.clone(), PMON_620)), Some("/test/nvidia-smi".into()), Some(root.clone()), false);
    let first = sampler.sample();
    sampler.wait_gpu_processes(Duration::from_secs(5));
    let argvs = calls.lock().unwrap().clone();
    assert!(argvs.iter().any(|a| a[1].starts_with("--query-gpu")));
    assert!(argvs.contains(&["/test/nvidia-smi", "pmon", "-c", "1", "-s", "um"].map(String::from).to_vec()));
    assert_eq!(first["gpus"][0]["source"], json!("nvidia-smi"));
    assert_eq!(first["gpus"].as_array().unwrap().len(), 1, "the nvidia card is not listed twice");
    f.advance(1.0);
    let second = sampler.sample();
    let rows = second["processes"].as_array().unwrap();
    let row = |pid: i64| rows.iter().find(|r| r["pid"] == json!(pid)).unwrap().clone();
    assert_eq!(row(1863)["gpu_percent"], json!(0.0), "'-' SM with framebuffer memory = idle");
    assert_eq!(row(1863)["gpu_memory"], json!(20 << 20));
    assert_eq!(row(500)["gpu_memory"], json!(0), "not listed by pmon: none");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn nouveau_nova_or_no_nvidia_never_run_nvidia_smi() {
    for (name, cards) in [("drm-nouveau", vec![("card0", "0x10de", "nouveau")]), ("drm-nova", vec![("card0", "0x10de", "nova-core")]),
                          ("drm-amd-only", vec![("card1", "0x1002", "amdgpu")])] {
        let f = Fixture::new();
        let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let root = fake_drm(name, &cards);
        let driver = cards[0].2;
        let mut process = FakeProcessState::new(600, 10.0);
        process.fds = Some(vec![(4, "/dev/dri/renderD128".into())]);
        let info = if driver == "amdgpu" { amd_fdinfo(3, 64, 0, 0) }
                   else { format!("drm-driver:\t{driver}\ndrm-pdev:\t0000:01:00.0\ndrm-client-id:\t4\n") };
        process.fdinfo.insert(4, info);
        f.ps.set_process(process);
        let mut sampler = f.sampler_with(Some(nvidia_runner(calls.clone(), PMON_620)), Some("/test/nvidia-smi".into()), Some(root.clone()), false);
        let result = sampler.sample();
        sampler.wait_gpu_processes(Duration::from_secs(5));
        assert!(calls.lock().unwrap().is_empty(), "{name}: nvidia-smi must not run");
        let rows = result["processes"].as_array().unwrap();
        let row = rows.iter().find(|r| r["pid"] == json!(600)).unwrap();
        if driver == "amdgpu" {
            assert_eq!(row["gpu_memory"], json!(64 * 1024));
            assert_eq!(row["gpu_percent"], json!(0.0));
        } else {
            // The kernel driver's fdinfo has no engine or memory keys: unknown, not 0.
            assert!(row["gpu_percent"].is_null() && row["gpu_memory"].is_null(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn mixed_amd_and_nvidia_use_both_sources() {
    let f = Fixture::new();
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let root = fake_drm("drm-mixed", &[("card0", "0x1002", "amdgpu"), ("card1", "0x10de", "nvidia")]);
    let pmon = "# gpu pid type sm mem enc dec fb command\n# Idx # C/G % % % % MB name\n    0   700   G   30   2   -   -   50   game\n";
    let mut game = FakeProcessState::new(700, 10.0);
    game.fds = Some(vec![(4, "/dev/dri/renderD128".into()), (5, "/dev/dri/renderD129".into())]);
    game.fdinfo.insert(4, amd_fdinfo(3, 1024, 0, 0));
    game.fdinfo.insert(5, "drm-driver:\tnvidia-drm\ndrm-pdev:\t0000:01:00.0\ndrm-client-id:\t9\n".into());
    f.ps.set_process(game);
    let mut sampler = f.sampler_with(Some(nvidia_runner(calls.clone(), Box::leak(pmon.to_owned().into_boxed_str()))),
                                     Some("/test/nvidia-smi".into()), Some(root.clone()), false);
    let first = sampler.sample();
    sampler.wait_gpu_processes(Duration::from_secs(5));
    let sources: Vec<&str> = first["gpus"].as_array().unwrap().iter().map(|g| g["source"].as_str().unwrap()).collect();
    assert_eq!(sources, ["nvidia-smi", "drm"]);
    f.advance(1.0);
    let second = sampler.sample();
    let row = second["processes"].as_array().unwrap().iter().find(|r| r["pid"] == json!(700)).unwrap().clone();
    assert_eq!(row["gpu_percent"], json!(30.0));
    assert_eq!(row["gpu_memory"], json!((1024 * 1024) + (50 << 20)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pmon_failure_is_one_warning_and_unknown_values() {
    let f = Fixture::new();
    let root = fake_drm("drm-pmon-fail", &[("card1", "0x10de", "nvidia")]);
    let runner: GpuRunner = Arc::new(|argv, _| if argv[1] == "pmon" {
        Ok(RunOutput { returncode: 9, stdout: String::new(), stderr: "Failed to initialize NVML".into() })
    } else {
        Ok(RunOutput { returncode: 0, stdout: "GPU-1, Test, 1, 2, 1, 30\n".into(), stderr: String::new() })
    });
    let mut process = FakeProcessState::new(800, 10.0);
    process.fds = Some(vec![(4, "/dev/dri/card1".into())]);
    process.fdinfo.insert(4, "drm-driver:\tnvidia-drm\ndrm-pdev:\t0000:01:00.0\ndrm-client-id:\t1\n".into());
    f.ps.set_process(process);
    let mut sampler = f.sampler_with(Some(runner), Some("/test/nvidia-smi".into()), Some(root.clone()), false);
    sampler.sample();
    sampler.wait_gpu_processes(Duration::from_secs(5));
    let result = sampler.sample();
    let warnings: Vec<&str> = result["warnings"].as_array().unwrap().iter().filter_map(Value::as_str)
        .filter(|w| w.contains("per-process GPU")).collect();
    assert_eq!(warnings, ["NVIDIA per-process GPU information is unavailable: Failed to initialize NVML"]);
    let row = result["processes"].as_array().unwrap().iter().find(|r| r["pid"] == json!(800)).unwrap().clone();
    assert!(row["gpu_percent"].is_null() && row["gpu_memory"].is_null());
    let _ = std::fs::remove_dir_all(&root);
}

// --------------------------------------------------- per-process network use

fn ipv4_packet(proto: u8, src: [u8; 4], dst: [u8; 4], sport: u16, dport: u16, total: u16) -> Vec<u8> {
    let mut p = vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, proto, 0, 0];
    p[2..4].copy_from_slice(&total.to_be_bytes());
    p.extend_from_slice(&src);
    p.extend_from_slice(&dst);
    p.extend_from_slice(&sport.to_be_bytes());
    p.extend_from_slice(&dport.to_be_bytes());
    p.extend_from_slice(&[0; 16]);
    p
}

#[test]
fn packet_headers_are_parsed_for_the_local_side() {
    use crate::netpacket::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let tcp = ipv4_packet(6, [10, 0, 0, 2], [93, 184, 216, 34], 51000, 443, 1500);
    let sent = parse_packet(&tcp, true, 1500).unwrap();
    assert_eq!(sent.local, Endpoint { proto: Proto::Tcp, addr: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), port: 51000 });
    assert_eq!(sent.bytes, 1500);
    let received = parse_packet(&tcp, false, 1500).unwrap();
    assert_eq!((received.local.port, received.local.addr), (443, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
    // UDP; IP length 0 (GSO) falls back to the wire length.
    let udp = ipv4_packet(17, [10, 0, 0, 2], [10, 0, 0, 1], 5353, 5353, 0);
    assert_eq!(parse_packet(&udp, false, 9000).unwrap().bytes, 9000);
    // Non-first fragments, ICMP, truncation before the ports, garbage.
    let mut fragment = tcp.clone();
    fragment[6..8].copy_from_slice(&0x0010u16.to_be_bytes());
    assert!(parse_packet(&fragment, true, 1500).is_none());
    assert!(parse_packet(&ipv4_packet(1, [1; 4], [2; 4], 0, 0, 84), true, 84).is_none());
    assert!(parse_packet(&tcp[..22], true, 1500).is_none());
    assert!(parse_packet(&[0x60, 1, 2], true, 3).is_none());
    // IPv6 UDP behind hop-by-hop and a first fragment header.
    let (src, dst): (Ipv6Addr, Ipv6Addr) = ("2001:db8::2".parse().unwrap(), "2001:db8::1".parse().unwrap());
    let mut v6 = vec![0x60, 0, 0, 0, 0, 0, 0, 64];
    v6[4..6].copy_from_slice(&1216u16.to_be_bytes());
    v6.extend_from_slice(&src.octets());
    v6.extend_from_slice(&dst.octets());
    v6.extend_from_slice(&[44, 0, 0, 0, 0, 0, 0, 0]); // hop-by-hop → fragment, 8 bytes
    v6.extend_from_slice(&[17, 0, 0, 1, 0, 0, 0, 7]); // fragment offset 0, M flag → UDP
    v6.extend_from_slice(&40000u16.to_be_bytes());
    v6.extend_from_slice(&53u16.to_be_bytes());
    v6.extend_from_slice(&[0; 4]);
    let info = parse_packet(&v6, true, 1256).unwrap();
    assert_eq!(info.local, Endpoint { proto: Proto::Udp, addr: IpAddr::V6(src), port: 40000 });
    assert_eq!(info.bytes, 1256);
    let mut later = v6.clone();
    later[50..52].copy_from_slice(&(185u16 << 3).to_be_bytes());
    assert!(parse_packet(&later, true, 1256).is_none(), "a non-first IPv6 fragment has no ports");
    v6[6] = 50; // ESP: no ports
    assert!(parse_packet(&v6, true, 1256).is_none());
}

#[test]
fn proc_net_tables_matching_and_protocol_lines() {
    use crate::netpacket::*;
    use std::net::IpAddr;
    let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0000000000000000 100 0 0 10 0\n\
   1: 0200000A:C738 22D8B85D:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 20 4 30 10 -1\n\
   2: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 99 1 0000000000000000 100 0 0 10 0\n";
    let sockets = parse_proc_net(tcp, Proto::Tcp);
    assert_eq!(sockets.len(), 3);
    assert_eq!(sockets[0].local, Endpoint { proto: Proto::Tcp, addr: "127.0.0.1".parse().unwrap(), port: 8080 });
    assert_eq!((sockets[1].local.addr, sockets[1].local.port, sockets[1].uid, sockets[1].inode),
               ("10.0.0.2".parse::<IpAddr>().unwrap(), 51000, 1000, 777));
    let udp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n\
  0: 00000000000000000000000000000000:14E9 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 888 2 0000000000000000 0\n\
  1: B80D0120000000000000000002000000:9C40 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 889 2 0000000000000000 0\n";
    let v6 = parse_proc_net(udp6, Proto::Udp);
    assert_eq!(v6[0].local.addr, "::".parse::<IpAddr>().unwrap());
    assert_eq!(v6[0].local.port, 5353);
    assert_eq!(v6[1].local.addr, "2001:db8::2".parse::<IpAddr>().unwrap());
    // Exact address beats a wildcard; `::` is dual-stack; v4-mapped equals IPv4.
    let packet = |addr: &str, port| Endpoint { proto: Proto::Udp, addr: addr.parse().unwrap(), port };
    assert_eq!(best_socket(&v6, &packet("10.0.0.2", 5353)).unwrap().inode, 888);
    assert_eq!(best_socket(&v6, &packet("2001:db8::2", 40000)).unwrap().inode, 889);
    assert!(best_socket(&v6, &packet("2001:db8::2", 1)).is_none());
    assert_eq!(match_rank(&packet("::ffff:10.0.0.2", 7), &packet("10.0.0.2", 7)), 2);
    assert_eq!(match_rank(&sockets[2].local, &Endpoint { proto: Proto::Tcp, addr: "10.0.0.9".parse().unwrap(), port: 22 }), 1);
    assert_eq!(match_rank(&sockets[2].local, &Endpoint { proto: Proto::Udp, addr: "10.0.0.9".parse().unwrap(), port: 22 }), 0);
    // Line protocol round trip; no remote addresses exist in it.
    let mut totals = BTreeMap::new();
    totals.insert(sockets[1].local, (10u64, 20u64));
    totals.insert(v6[1].local, (3, 0));
    let line = format_totals(totals.iter());
    assert_eq!(line, "S t,10.0.0.2,51000,10,20 u,2001:db8::2,40000,3,0");
    let parsed = parse_totals(&line[1..]).unwrap();
    assert_eq!(parsed[0], (sockets[1].local, 10, 20));
    assert!(parse_totals(" t,10.0.0.2,1").is_none());
    assert_eq!(parse_totals("").unwrap(), vec![]);
}

#[test]
fn network_totals_are_attributed_to_socket_owners() {
    use crate::netpacket::*;
    let f = Fixture::new();
    let endpoint = |proto, addr: &str, port| Endpoint { proto, addr: addr.parse().unwrap(), port };
    f.ps.process(500).lock().unwrap().fds = Some(vec![(7, "socket:[777]".into()), (8, "pipe:[1]".into())]);
    let mut second = FakeProcessState::new(501, 10.0);
    second.fds = Some(vec![(3, "socket:[888]".into())]);
    f.ps.set_process(second);
    let mut hidden = FakeProcessState::new(502, 10.0);
    hidden.fds = None;
    f.ps.set_process(hidden);
    f.ps.state().sockets = Some(vec![
        InetSocket { local: endpoint(Proto::Tcp, "10.0.0.2", 51000), uid: 1000, inode: 777 },
        InetSocket { local: endpoint(Proto::Udp, "0.0.0.0", 5353), uid: 1000, inode: 888 },
        InetSocket { local: endpoint(Proto::Tcp, "10.0.0.2", 51001), uid: 1000, inode: 0 }, // TIME_WAIT
    ]);
    let capture = NetCapture::new(Some("/test/helper".into()));
    let totals = |a: u64, b: u64, c: u64| Some(std::collections::HashMap::from([
        (endpoint(Proto::Tcp, "10.0.0.2", 51000), (a, b)), (endpoint(Proto::Udp, "10.0.0.2", 5353), (c, 0)),
        (endpoint(Proto::Tcp, "10.0.0.2", 51001), (999, 999))]));
    capture.simulate(totals(1000, 500, 300));
    let mut sampler = f.sampler_full(None, None, None, false, Some(capture.clone()));
    let first = sampler.sample();
    let rows = |v: &Value| v["processes"].as_array().unwrap().clone();
    for row in rows(&first).iter().filter(|r| r["pid"] != json!(502)) {
        assert_eq!(row["net_recv_bytes_per_sec"], json!(0.0), "first observation");
    }
    capture.simulate(totals(3000, 1500, 900));
    f.advance(2.0);
    let second = sampler.sample();
    let get = |pid: i64, key: &str| rows(&second).iter().find(|r| r["pid"] == json!(pid)).unwrap()[key].clone();
    assert_eq!(get(500, "net_recv_bytes_per_sec"), json!(1000.0));
    assert_eq!(get(500, "net_sent_bytes_per_sec"), json!(500.0));
    assert_eq!(get(501, "net_recv_bytes_per_sec"), json!(300.0), "UDP to a wildcard-bound socket");
    assert_eq!(get(501, "net_sent_bytes_per_sec"), json!(0.0));
    assert!(get(502, "net_recv_bytes_per_sec").is_null(), "another user's process");
    assert!(second["warnings"].as_array().unwrap().is_empty());
    // Not wanted (another page): unavailable, no warning.
    capture.set_wanted(false);
    f.advance(1.0);
    let off = sampler.sample();
    assert!(off["processes"][0]["net_recv_bytes_per_sec"].is_null());
    assert!(off["warnings"].as_array().unwrap().is_empty());
}

fn wait_for(capture: &NetCapture, done: impl Fn(&crate::netcapture::Status) -> bool) -> crate::netcapture::Status {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let status = capture.status();
        if done(&status) || Instant::now() > end {
            return status;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn missing_or_unprivileged_helper_is_one_quiet_warning() {
    use crate::netcapture::Status;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let temp = scratch("net-helper");
    let missing = NetCapture::new(Some(temp.join("not-there")));
    missing.set_wanted(true);
    let result = f.sampler_full(None, None, None, false, Some(missing.clone())).sample();
    let warnings: Vec<&str> = result["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(warnings, ["Per-process network use is unavailable: the network helper is not installed"]);
    assert!(result["processes"][0]["net_recv_bytes_per_sec"].is_null());
    // A helper without its capability says so on stdout and exits (what the real one prints).
    let helper = temp.join("fake-net-helper");
    std::fs::write(&helper, "#!/bin/sh\necho 'E the helper lacks the cap_net_raw capability (Operation not permitted (os error 1))'\nexit 1\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let capture = NetCapture::new(Some(helper.clone()));
    capture.set_wanted(true);
    let status = wait_for(&capture, |s| matches!(s, Status::Failed(_)));
    assert!(matches!(&status, Status::Failed(text) if text.contains("cap_net_raw")), "{status:?}");
    let result = f.sampler_full(None, None, None, false, Some(capture.clone())).sample();
    let warnings: Vec<&Value> = result["warnings"].as_array().unwrap().iter().collect();
    assert_eq!(warnings.len(), 1);
    // A helper that stays up is stopped (stdin closed, killed, reaped) when no longer wanted.
    std::fs::write(&helper, "#!/bin/sh\necho 'V 1'\necho 'S t,10.0.0.2,1,5,6'\ncat >/dev/null\n").unwrap();
    let running = NetCapture::new(Some(helper));
    running.set_wanted(true);
    let status = wait_for(&running, |s| matches!(s, Status::Running { totals: Some(_), .. }));
    assert!(matches!(status, Status::Running { totals: Some(ref t), .. } if t.len() == 1), "{status:?}");
    let pid = running.helper_pid().unwrap();
    running.set_wanted(false);
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "helper reaped");
    assert!(matches!(running.status(), Status::Off));
    let _ = std::fs::remove_dir_all(&temp);
}

// ------------------------------------- real capture in a user+network namespace

/// Real packet capture without setcap: re-runs itself inside unprivileged
/// `unshare` namespaces, where only `lo` exists and the helper gets CAP_NET_RAW
/// from the namespace. Touches nothing outside them. Needs `unshare` and the
/// built helper (`TESSEL_SYSTEM_MONITOR_NET_HELPER` or next to this test binary):
/// `cargo test -p tessel-system-monitor --lib -- --ignored net_helper_counts`.
#[test]
#[ignore]
fn net_helper_counts_traffic_in_a_private_namespace() {
    if std::env::var_os("TESSEL_NET_NS_INNER").is_some() {
        return namespace_inner();
    }
    let exe = std::env::current_exe().unwrap();
    // As our own uid (the uid filter applies) and as namespace root (all sockets).
    for args in [&["--user", "--map-current-user", "--keep-caps", "--net"][..], &["--map-root-user", "--net"][..]] {
        let output = std::process::Command::new("unshare").args(args).arg("--").arg(&exe)
            .args(["--exact", "tests::net_helper_counts_traffic_in_a_private_namespace", "--ignored", "--nocapture", "--test-threads=1"])
            .env("TESSEL_NET_NS_INNER", "1").output().expect("unshare");
        let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
        println!("--- unshare {args:?}\n{text}");
        assert!(output.status.success() && text.contains("namespace capture ok"), "{args:?}: {text}");
    }
}

fn set_loopback_up() {
    #[repr(C)]
    struct IfReq { name: [u8; 16], flags: i16, pad: [u8; 22] }
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    assert!(fd >= 0);
    let mut request = IfReq { name: [0; 16], flags: 0, pad: [0; 22] };
    request.name[..2].copy_from_slice(b"lo");
    unsafe {
        assert_eq!(libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &mut request), 0);
        request.flags |= libc::IFF_UP as i16;
        assert_eq!(libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &mut request), 0, "{}", std::io::Error::last_os_error());
        libc::close(fd);
    }
}

fn namespace_inner() {
    use crate::netcapture::Status;
    use crate::netpacket::{Endpoint, Proto};
    use std::io::{Read, Write};
    set_loopback_up();
    let helper = crate::netcapture::default_helper().unwrap();
    assert!(helper.is_file(), "helper not built: {}", helper.display());
    let capture = NetCapture::with_args(Some(helper), vec!["--include-interface".into(), "lo".into()]);
    capture.set_wanted(true);
    let status = wait_for(&capture, |s| matches!(s, Status::Running { totals: Some(_), .. } | Status::Failed(_)));
    assert!(matches!(status, Status::Running { .. }), "{status:?}");
    // The helper kept no capability and cannot regain one.
    let pid = capture.helper_pid().unwrap();
    let proc_status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    for key in ["CapEff:", "CapPrm:", "CapInh:", "CapAmb:"] {
        let line = proc_status.lines().find(|l| l.starts_with(key)).unwrap();
        assert!(line.ends_with("0000000000000000"), "{line}");
    }
    assert!(proc_status.lines().any(|l| l == "NoNewPrivs:\t1"));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server_port = listener.local_addr().unwrap().port();
    let mut client = std::net::TcpStream::connect(("127.0.0.1", server_port)).unwrap();
    let client_port = client.local_addr().unwrap().port();
    let (mut server, _) = listener.accept().unwrap();
    client.write_all(&vec![7u8; 100_000]).unwrap();
    let mut received = vec![0u8; 100_000];
    server.read_exact(&mut received).unwrap();
    server.write_all(&vec![1u8; 20_000]).unwrap();
    client.read_exact(&mut received[..20_000]).unwrap();
    let a = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let b = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for _ in 0..10 {
        a.send_to(&[3u8; 1000], b.local_addr().unwrap()).unwrap();
    }
    let mut buffer = [0u8; 2000];
    for _ in 0..10 {
        b.recv_from(&mut buffer).unwrap();
    }
    std::thread::sleep(Duration::from_millis(2300));
    let Status::Running { totals: Some(totals), .. } = capture.status() else { panic!("helper stopped") };
    let local = "127.0.0.1".parse().unwrap();
    let get = |proto, port| totals.get(&Endpoint { proto, addr: local, port }).copied().unwrap_or_default();
    let (udp_a, udp_b) = (get(Proto::Udp, a.local_addr().unwrap().port()), get(Proto::Udp, b.local_addr().unwrap().port()));
    println!("tcp client {:?} server {:?} udp a {udp_a:?} b {udp_b:?} ({} endpoints)", get(Proto::Tcp, client_port), get(Proto::Tcp, server_port), totals.len());
    // UDP is exact: 10 × (1000 payload + 8 UDP + 20 IPv4).
    assert_eq!(udp_a, (0, 10_280));
    assert_eq!(udp_b, (10_280, 0));
    // TCP: payload plus headers (and handshake/ACKs), each byte once per side.
    let (client_rx, client_tx) = get(Proto::Tcp, client_port);
    let (server_rx, server_tx) = get(Proto::Tcp, server_port);
    assert!((100_000..115_000).contains(&client_tx) && client_tx == server_rx, "{client_tx} {server_rx}");
    assert!((20_000..30_000).contains(&client_rx) && client_rx == server_tx, "{client_rx} {server_tx}");
    // Monitor side: the same totals land on this process's row via /proc/net + our fd links.
    let mut sampler = Sampler::new(Options { gpu_command: None, drm_root: None, net_capture: Some(capture.clone()), ..Options::default() });
    sampler.sample();
    for _ in 0..50 {
        a.send_to(&[3u8; 1000], b.local_addr().unwrap()).unwrap();
        b.recv_from(&mut buffer).unwrap();
    }
    std::thread::sleep(Duration::from_millis(1500));
    let result = sampler.sample();
    let me = result["processes"].as_array().unwrap().iter().find(|r| r["pid"] == json!(std::process::id())).unwrap().clone();
    println!("own row: down {} up {}", me["net_recv_bytes_per_sec"], me["net_sent_bytes_per_sec"]);
    assert!(me["net_sent_bytes_per_sec"].as_f64().unwrap() > 0.0 && me["net_recv_bytes_per_sec"].as_f64().unwrap() > 0.0);
    capture.set_wanted(false);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    println!("namespace capture ok");
}
