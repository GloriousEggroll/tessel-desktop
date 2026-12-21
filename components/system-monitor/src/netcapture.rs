//! Runs `tessel-system-monitor-net` while per-process network use is wanted
//! (the Processes page is shown) and keeps its latest totals. The helper is our
//! own child: it is stopped by closing its stdin and killing it. A helper that
//! is missing, lacks its capability or exits leaves the values unavailable and
//! one warning; it is never retried until it is wanted again, and nothing ever
//! asks for a password.

use crate::netpacket::{parse_totals, Endpoint};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

pub const HELPER_NAME: &str = "tessel-system-monitor-net";

/// Where the helper is: `$TESSEL_SYSTEM_MONITOR_NET_HELPER`, else next to this
/// executable (`%{tessel_libdir}` when installed, `target/<profile>` in a build).
pub fn default_helper() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TESSEL_SYSTEM_MONITOR_NET_HELPER") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    // Unit and integration test executables live in target/<profile>/deps.
    let candidates = [dir.join(HELPER_NAME), dir.parent().map(|p| p.join(HELPER_NAME)).unwrap_or_default()];
    Some(candidates.iter().find(|p| p.is_file()).cloned().unwrap_or_else(|| candidates[0].clone()))
}

/// What the latest helper line said.
#[derive(Debug, Clone, Default)]
pub struct Latest {
    /// Incremented for every helper started; totals restart from 0 with it.
    pub generation: u64,
    pub totals: Option<HashMap<Endpoint, (u64, u64)>>,
    pub error: Option<String>,
}

/// State reported to the sampler.
#[derive(Debug, Clone)]
pub enum Status {
    /// Not wanted (or no helper configured): values are unavailable, no warning.
    Off,
    /// Running; `totals` is None until the first line arrived.
    Running { generation: u64, totals: Option<HashMap<Endpoint, (u64, u64)>> },
    Failed(String),
}

struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
}

pub struct NetCapture {
    helper: Option<PathBuf>,
    args: Vec<String>,
    state: Mutex<(bool, Option<Running>)>,
    latest: Arc<Mutex<Latest>>,
    /// Unit tests feed totals without a helper process.
    simulated: std::sync::atomic::AtomicBool,
}

impl NetCapture {
    pub fn new(helper: Option<PathBuf>) -> Arc<Self> {
        Self::with_args(helper, Vec::new())
    }

    /// `args` are passed to the helper (tests: `--include-interface lo`).
    pub fn with_args(helper: Option<PathBuf>, args: Vec<String>) -> Arc<Self> {
        Arc::new(Self { helper, args, state: Mutex::new((false, None)), latest: Arc::default(), simulated: Default::default() })
    }

    pub fn wanted(&self) -> bool {
        self.state.lock().unwrap().0
    }

    /// Start the helper on a false → true change, stop it on true → false.
    pub fn set_wanted(&self, wanted: bool) {
        let mut state = self.state.lock().unwrap();
        if state.0 == wanted {
            return;
        }
        state.0 = wanted;
        if let Some(running) = state.1.take() {
            stop(running);
        }
        if wanted {
            state.1 = self.start();
        }
    }

    fn start(&self) -> Option<Running> {
        let helper = self.helper.clone()?;
        let generation = {
            let mut latest = self.latest.lock().unwrap();
            latest.generation += 1;
            latest.totals = None;
            latest.error = None;
            latest.generation
        };
        let spawned = Command::new(&helper).args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped())
            .stderr(Stdio::null()).spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let text = if error.kind() == std::io::ErrorKind::NotFound {
                    "the network helper is not installed".to_owned()
                } else {
                    tessel_core::pyerr::os_error_path(&error, &helper)
                };
                self.latest.lock().unwrap().error = Some(text);
                return None;
            }
        };
        let stdout = child.stdout.take().unwrap();
        let latest = self.latest.clone();
        std::thread::spawn(move || {
            let set_error = |text: String| {
                let mut latest = latest.lock().unwrap();
                if latest.generation == generation && latest.error.is_none() {
                    latest.error = Some(text);
                }
            };
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(rest) = line.strip_prefix("S") {
                    match parse_totals(rest) {
                        Some(entries) => {
                            let mut latest = latest.lock().unwrap();
                            if latest.generation != generation {
                                return;
                            }
                            latest.totals = Some(entries.into_iter().map(|(e, rx, tx)| (e, (rx, tx))).collect());
                        }
                        None => set_error("the network helper sent malformed data".into()),
                    }
                } else if let Some(message) = line.strip_prefix("E ") {
                    set_error(message.to_owned());
                } else if line != "V 1" {
                    set_error("the network helper speaks another protocol version".into());
                    break;
                }
            }
            set_error("the network helper stopped".into());
        });
        Some(Running { stdin: child.stdin.take(), child })
    }

    pub fn status(&self) -> Status {
        let state = self.state.lock().unwrap();
        if !state.0 || self.helper.is_none() {
            return Status::Off;
        }
        let latest = self.latest.lock().unwrap();
        if let Some(error) = &latest.error {
            return Status::Failed(error.clone());
        }
        if state.1.is_none() && !self.simulated.load(std::sync::atomic::Ordering::Relaxed) {
            return Status::Failed("the network helper is not running".into());
        }
        Status::Running { generation: latest.generation, totals: latest.totals.clone() }
    }

    /// Tests: behave as a running helper whose latest line had `totals`
    /// (generation 1). Needs a helper path (any) so that status is not Off.
    #[cfg(test)]
    pub(crate) fn simulate(&self, totals: Option<HashMap<Endpoint, (u64, u64)>>) {
        self.simulated.store(true, std::sync::atomic::Ordering::Relaxed);
        self.state.lock().unwrap().0 = true;
        let mut latest = self.latest.lock().unwrap();
        latest.generation = 1;
        latest.totals = totals;
    }

    /// The running helper's pid (tests).
    pub fn helper_pid(&self) -> Option<u32> {
        self.state.lock().unwrap().1.as_ref().map(|r| r.child.id())
    }
}

fn stop(mut running: Running) {
    drop(running.stdin.take());
    let _ = running.child.kill();
    let _ = running.child.wait();
}

impl Drop for NetCapture {
    fn drop(&mut self) {
        if let Some(running) = self.state.lock().unwrap().1.take() {
            stop(running);
        }
    }
}
