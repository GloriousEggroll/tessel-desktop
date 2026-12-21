//! tessel-system-monitor-net: per-endpoint network byte counter for the System
//! Monitor's Processes page (the role of KDE's ksgrd_network_helper).
//!
//! Installed with `cap_net_raw=ep` only. It opens one AF_PACKET socket, attaches a
//! classic BPF filter that truncates every packet to its headers, maps a
//! TPACKET_V2 receive ring (no receive-buffer drops for big packets), then sets
//! NO_NEW_PRIVS and drops every capability before reading anything else. It
//! counts IP bytes per local (protocol, address, port) for sockets owned by the
//! caller's real uid (all sockets only when that uid is 0), and prints cumulative
//! totals once a second (protocol in src/netpacket.rs). Never remote addresses,
//! never payload. Loopback is skipped. It exits when stdin reaches EOF or stdout
//! is closed (the monitor is gone or stopped it).
//!
//! `--include-interface NAME` (testing) additionally counts that interface even if
//! it is a loopback; it cannot remove the uid filter.

#[path = "../netpacket.rs"]
#[allow(dead_code)]
mod netpacket;

use netpacket::{best_socket, format_totals, parse_packet, parse_proc_net, Endpoint, InetSocket, PROC_NET_TABLES};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::time::{Duration, Instant};

const SNAP_LEN: u32 = 256;
// TPACKET_V2 receive ring: the kernel copies at most SNAP_LEN bytes of each packet into
// a frame, so big packets cannot exhaust a socket receive buffer (which an unprivileged
// process cannot enlarge). 8192 frames of 512 bytes in 64 blocks: 4 MiB.
const FRAME_SIZE: u32 = 512;
const BLOCK_SIZE: u32 = 1 << 16;
const BLOCK_COUNT: u32 = 64;
const SOL_PACKET: libc::c_int = 263;
const PACKET_RX_RING: libc::c_int = 5;
const PACKET_VERSION: libc::c_int = 10;
const TPACKET_V2: libc::c_int = 1;
const TP_STATUS_KERNEL: u32 = 0;
const TP_STATUS_USER: u32 = 1;
/// `TPACKET_ALIGN(sizeof(struct tpacket2_hdr))`: where the `sockaddr_ll` starts in a frame.
const SLL_OFFSET: usize = 32;
const ARPHRD_LOOPBACK: u16 = 772;
const PACKET_OTHERHOST: u8 = 3;
const PACKET_OUTGOING: u8 = 4;
const TICK: Duration = Duration::from_secs(1);
const REFRESH_ON_MISS: Duration = Duration::from_millis(200);
const MAX_ENDPOINTS: usize = 65536;

#[repr(C)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

#[repr(C)]
struct TpacketReq {
    block_size: u32,
    block_nr: u32,
    frame_size: u32,
    frame_nr: u32,
}

/// `struct tpacket2_hdr`.
#[repr(C)]
struct Tpacket2Hdr {
    status: u32,
    len: u32,
    snaplen: u32,
    mac: u16,
    net: u16,
    sec: u32,
    nsec: u32,
    vlan_tci: u16,
    vlan_tpid: u16,
    padding: [u8; 4],
}

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

const CAP_VERSION_3: u32 = 0x2008_0522;

fn fail(message: &str) -> ! {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "E {}", message.replace('\n', " "));
    let _ = out.flush();
    std::process::exit(1);
}

fn last_error() -> std::io::Error {
    std::io::Error::last_os_error()
}

struct Ring {
    base: *mut u8,
    frames: usize,
    next: usize,
}

fn setsockopt<T>(fd: libc::c_int, level: libc::c_int, name: libc::c_int, value: &T) -> bool {
    unsafe { libc::setsockopt(fd, level, name, value as *const T as *const libc::c_void, std::mem::size_of::<T>() as libc::socklen_t) == 0 }
}

fn open_ring(fd: libc::c_int) -> Ring {
    if !setsockopt(fd, SOL_PACKET, PACKET_VERSION, &TPACKET_V2) {
        fail(&format!("cannot select TPACKET_V2: {}", last_error()));
    }
    let frames = BLOCK_SIZE / FRAME_SIZE * BLOCK_COUNT;
    let request = TpacketReq { block_size: BLOCK_SIZE, block_nr: BLOCK_COUNT, frame_size: FRAME_SIZE, frame_nr: frames };
    if !setsockopt(fd, SOL_PACKET, PACKET_RX_RING, &request) {
        fail(&format!("cannot set up the receive ring: {}", last_error()));
    }
    let size = (BLOCK_SIZE * BLOCK_COUNT) as usize;
    let base = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0) };
    if base == libc::MAP_FAILED {
        fail(&format!("cannot map the receive ring: {}", last_error()));
    }
    Ring { base: base as *mut u8, frames: frames as usize, next: 0 }
}

fn open_socket() -> libc::c_int {
    let protocol = (libc::ETH_P_ALL as u16).to_be() as libc::c_int;
    let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, protocol) };
    if fd < 0 {
        let error = last_error();
        if matches!(error.raw_os_error(), Some(libc::EPERM) | Some(libc::EACCES)) {
            fail(&format!("the helper lacks the cap_net_raw capability ({error})"));
        }
        fail(&format!("cannot open a packet socket: {error}"));
    }
    // `ret #SNAP_LEN`: keep only the headers of every packet.
    let program = [SockFilter { code: 0x06, jt: 0, jf: 0, k: SNAP_LEN }];
    let fprog = SockFprog { len: 1, filter: program.as_ptr() };
    let result = unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, &fprog as *const SockFprog as *const libc::c_void,
                         std::mem::size_of::<SockFprog>() as libc::socklen_t)
    };
    if result != 0 {
        fail(&format!("cannot attach the packet filter: {}", last_error()));
    }
    fd
}

/// NO_NEW_PRIVS, then empty effective/permitted/inheritable sets (ambient follows
/// permitted). Verified with capget; any failure is fatal.
fn drop_privileges() {
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            fail(&format!("cannot set no_new_privs: {}", last_error()));
        }
        let _ = libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0);
        let mut header = CapHeader { version: CAP_VERSION_3, pid: 0 };
        let data = [CapData::default(); 2];
        if libc::syscall(libc::SYS_capset, &mut header as *mut CapHeader, data.as_ptr()) != 0 {
            fail(&format!("cannot drop capabilities: {}", last_error()));
        }
        let mut header = CapHeader { version: CAP_VERSION_3, pid: 0 };
        let mut check = [CapData { effective: 1, permitted: 1, inheritable: 1 }; 2];
        if libc::syscall(libc::SYS_capget, &mut header as *mut CapHeader, check.as_mut_ptr()) != 0
            || check.iter().any(|c| c.effective != 0 || c.permitted != 0 || c.inheritable != 0) {
            fail("capabilities are still set after dropping them");
        }
    }
}

fn interface_name(index: i32) -> Option<String> {
    let mut buffer = [0 as libc::c_char; libc::IF_NAMESIZE];
    let result = unsafe { libc::if_indextoname(index as libc::c_uint, buffer.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    Some(unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned())
}

/// Sockets in this network namespace that the caller may see.
fn owned_sockets(uid: u32) -> Vec<InetSocket> {
    let mut sockets = Vec::new();
    for (name, proto) in PROC_NET_TABLES {
        if let Ok(text) = std::fs::read_to_string(format!("/proc/net/{name}")) {
            sockets.extend(parse_proc_net(&text, proto).into_iter().filter(|s| uid == 0 || s.uid == uid));
        }
    }
    sockets
}

struct Counter {
    uid: u32,
    sockets: Vec<InetSocket>,
    refreshed: Instant,
    totals: BTreeMap<Endpoint, (u64, u64)>,
    /// Bytes of endpoints with no visible socket yet (created after the last
    /// table read): kept until the next read decides, never printed.
    pending: HashMap<Endpoint, (u64, u64)>,
}

fn add(entry: &mut (u64, u64), outgoing: bool, bytes: u64) {
    if outgoing { entry.1 += bytes } else { entry.0 += bytes }
}

impl Counter {
    /// Re-read the socket table; pending bytes of endpoints now owned are kept, the rest dropped.
    fn refresh(&mut self) {
        self.sockets = owned_sockets(self.uid);
        self.refreshed = Instant::now();
        for (endpoint, (rx, tx)) in std::mem::take(&mut self.pending) {
            if best_socket(&self.sockets, &endpoint).is_some() && self.totals.len() < MAX_ENDPOINTS {
                let entry = self.totals.entry(endpoint).or_insert((0, 0));
                entry.0 += rx;
                entry.1 += tx;
            }
        }
    }

    fn count(&mut self, local: Endpoint, outgoing: bool, bytes: u64) {
        if let Some(entry) = self.totals.get_mut(&local) {
            return add(entry, outgoing, bytes);
        }
        if best_socket(&self.sockets, &local).is_none() {
            if self.pending.len() < MAX_ENDPOINTS || self.pending.contains_key(&local) {
                add(self.pending.entry(local).or_insert((0, 0)), outgoing, bytes);
            }
            if self.refreshed.elapsed() >= REFRESH_ON_MISS {
                self.refresh();
            }
            return;
        }
        if self.totals.len() < MAX_ENDPOINTS {
            add(self.totals.entry(local).or_insert((0, 0)), outgoing, bytes);
        }
    }

    /// Drop endpoints whose socket is gone, so ephemeral ports do not pile up.
    fn prune(&mut self) {
        let sockets = &self.sockets;
        self.totals.retain(|endpoint, _| best_socket(sockets, endpoint).is_some());
    }
}

fn main() {
    // Socket first, then drop privileges before parsing anything else.
    let fd = open_socket();
    let mut ring = open_ring(fd);
    drop_privileges();
    let mut include: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--include-interface" => match args.next() {
                Some(name) => include.push(name),
                None => fail("--include-interface needs a name"),
            },
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let uid = unsafe { libc::getuid() };
    let mut stdout = std::io::stdout();
    if writeln!(stdout, "V 1").and_then(|_| stdout.flush()).is_err() {
        return;
    }
    let mut counter = Counter { uid, sockets: Vec::new(), refreshed: Instant::now(), totals: BTreeMap::new(), pending: HashMap::new() };
    counter.refresh();
    let mut names: HashMap<i32, Option<String>> = HashMap::new();
    let mut next_tick = Instant::now() + TICK;
    loop {
        let wait = next_tick.saturating_duration_since(Instant::now());
        let mut polls = [libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
                         libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 }];
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), 2, wait.as_millis().min(1000) as libc::c_int) };
        if ready < 0 && last_error().raw_os_error() != Some(libc::EINTR) {
            fail(&format!("poll failed: {}", last_error()));
        }
        if polls[0].revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            fail("the packet socket failed");
        }
        if polls[1].revents != 0 {
            // Anything on stdin, EOF or a hang-up: the parent is gone or wants us to stop.
            let mut byte = [0u8; 64];
            let read = unsafe { libc::read(0, byte.as_mut_ptr() as *mut libc::c_void, byte.len()) };
            if read <= 0 || polls[1].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return;
            }
        }
        // Every frame the kernel has handed over (status TP_STATUS_USER), in ring order.
        for _ in 0..ring.frames {
            let frame = unsafe { ring.base.add(ring.next * FRAME_SIZE as usize) };
            let header = frame as *mut Tpacket2Hdr;
            let status = unsafe { std::ptr::read_volatile(&(*header).status) };
            if status & TP_STATUS_USER == 0 {
                break;
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
            let (wire, captured, net) = unsafe { ((*header).len as usize, (*header).snaplen as usize, (*header).net as usize) };
            let address = unsafe { std::ptr::read_unaligned(frame.add(SLL_OFFSET) as *const libc::sockaddr_ll) };
            let mut wanted = address.sll_pkttype != PACKET_OTHERHOST;
            if wanted && address.sll_hatype == ARPHRD_LOOPBACK {
                let name = names.entry(address.sll_ifindex).or_insert_with(|| interface_name(address.sll_ifindex));
                wanted = name.as_ref().is_some_and(|n| include.contains(n));
            }
            if wanted && net + captured <= FRAME_SIZE as usize {
                let data = unsafe { std::slice::from_raw_parts(frame.add(net), captured.min(SNAP_LEN as usize)) };
                let outgoing = address.sll_pkttype == PACKET_OUTGOING;
                if let Some(packet) = parse_packet(data, outgoing, wire) {
                    counter.count(packet.local, packet.outgoing, packet.bytes);
                }
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            unsafe { std::ptr::write_volatile(&mut (*header).status, TP_STATUS_KERNEL) };
            ring.next = (ring.next + 1) % ring.frames;
        }
        if Instant::now() >= next_tick {
            next_tick = Instant::now() + TICK;
            counter.refresh();
            counter.prune();
            let line = format_totals(counter.totals.iter());
            if writeln!(stdout, "{line}").and_then(|_| stdout.flush()).is_err() {
                return;
            }
        }
    }
}
