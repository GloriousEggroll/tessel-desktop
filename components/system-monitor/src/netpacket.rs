//! Shared by the library and the `tessel-system-monitor-net` helper (std only):
//! IP/TCP/UDP header parsing, `/proc/net/{tcp,tcp6,udp,udp6}` parsing, local
//! address matching, and the helper's line protocol.
//!
//! Protocol (helper stdout, one line each, `\n`-terminated, ASCII):
//! - `V 1` once at start (protocol version).
//! - `S <entry> <entry> …` about once a second: cumulative byte totals since the
//!   helper started, one entry per local endpoint, `<t|u>,<local address>,<local port>,<rx bytes>,<tx bytes>`
//!   (`t` TCP, `u` UDP; address in std textual form, IPv6 without brackets). An endpoint
//!   whose socket is gone may be dropped; if it comes back it starts again at 0.
//! - `E <message>` on a fatal error, after which the helper exits.
//!
//! Only local endpoints appear: never a remote peer's address, never payload.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn letter(self) -> char {
        match self { Proto::Tcp => 't', Proto::Udp => 'u' }
    }

    pub fn from_letter(text: &str) -> Option<Proto> {
        match text { "t" => Some(Proto::Tcp), "u" => Some(Proto::Udp), _ => None }
    }
}

/// A local endpoint: what the helper counts bytes for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Endpoint {
    pub proto: Proto,
    pub addr: IpAddr,
    pub port: u16,
}

/// One parsed packet: its local endpoint, direction and IP length in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketInfo {
    pub local: Endpoint,
    pub outgoing: bool,
    pub bytes: u64,
}

/// Parse an IPv4/IPv6 packet (network layer first, as an AF_PACKET SOCK_DGRAM
/// socket delivers it; may be truncated to the headers). `outgoing` selects the
/// local side: source for sent packets, destination for received ones.
/// `wire_len` is the untruncated length, used only when the IP length field is 0
/// (TSO/GSO "big" packets). Non-first fragments, ESP and other protocols → None.
pub fn parse_packet(data: &[u8], outgoing: bool, wire_len: usize) -> Option<PacketInfo> {
    let version = data.first()? >> 4;
    let (proto, src, dst, l4, length) = match version {
        4 => {
            if data.len() < 20 {
                return None;
            }
            let ihl = (data[0] & 0x0f) as usize * 4;
            if ihl < 20 {
                return None;
            }
            let total = u16::from_be_bytes([data[2], data[3]]) as u64;
            let fragment = u16::from_be_bytes([data[6], data[7]]) & 0x1fff;
            if fragment != 0 {
                return None;
            }
            let src = IpAddr::V4(Ipv4Addr::new(data[12], data[13], data[14], data[15]));
            let dst = IpAddr::V4(Ipv4Addr::new(data[16], data[17], data[18], data[19]));
            (data[9], src, dst, ihl, total)
        }
        6 => {
            if data.len() < 40 {
                return None;
            }
            let payload = u16::from_be_bytes([data[4], data[5]]) as u64;
            let mut next = data[6];
            let mut offset = 40usize;
            let src = IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[8..24]).ok()?));
            let dst = IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[24..40]).ok()?));
            // Extension headers (at most 8, as a sanity bound).
            for _ in 0..8 {
                match next {
                    0 | 43 | 60 => {
                        let header = data.get(offset..offset + 2)?;
                        next = header[0];
                        offset += (header[1] as usize + 1) * 8;
                    }
                    44 => {
                        let header = data.get(offset..offset + 8)?;
                        if u16::from_be_bytes([header[2], header[3]]) >> 3 != 0 {
                            return None; // Not the first fragment: no ports.
                        }
                        next = header[0];
                        offset += 8;
                    }
                    51 => {
                        let header = data.get(offset..offset + 2)?;
                        next = header[0];
                        offset += (header[1] as usize + 2) * 4;
                    }
                    _ => break,
                }
            }
            (next, src, dst, offset, if payload == 0 { 0 } else { payload + 40 })
        }
        _ => return None,
    };
    let proto = match proto { 6 => Proto::Tcp, 17 => Proto::Udp, _ => return None };
    let ports = data.get(l4..l4 + 4)?;
    let (sport, dport) = (u16::from_be_bytes([ports[0], ports[1]]), u16::from_be_bytes([ports[2], ports[3]]));
    let bytes = if length == 0 { wire_len as u64 } else { length };
    let local = if outgoing { Endpoint { proto, addr: src, port: sport } } else { Endpoint { proto, addr: dst, port: dport } };
    Some(PacketInfo { local, outgoing, bytes })
}

/// One row of `/proc/net/{tcp,tcp6,udp,udp6}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InetSocket {
    pub local: Endpoint,
    pub uid: u32,
    pub inode: u64,
}

fn hex_address(text: &str) -> Option<IpAddr> {
    // The kernel prints the address words in host byte order.
    match text.len() {
        8 => Some(IpAddr::V4(Ipv4Addr::from(u32::from_str_radix(text, 16).ok()?.to_ne_bytes()))),
        32 => {
            let mut bytes = [0u8; 16];
            for word in 0..4 {
                let value = u32::from_str_radix(&text[word * 8..word * 8 + 8], 16).ok()?;
                bytes[word * 4..word * 4 + 4].copy_from_slice(&value.to_ne_bytes());
            }
            Some(IpAddr::V6(Ipv6Addr::from(bytes)))
        }
        _ => None,
    }
}

/// Parse one `/proc/net/<proto>` table (header line skipped, bad lines ignored).
pub fn parse_proc_net(text: &str, proto: Proto) -> Vec<InetSocket> {
    text.lines().skip(1).filter_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            return None;
        }
        let (address, port) = fields[1].split_once(':')?;
        let addr = hex_address(address)?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let uid = fields[7].parse().ok()?;
        let inode = fields[9].parse().ok()?;
        Some(InetSocket { local: Endpoint { proto, addr, port }, uid, inode })
    }).collect()
}

/// The `/proc/net` files and their protocols.
pub const PROC_NET_TABLES: [(&str, Proto); 4] =
    [("tcp", Proto::Tcp), ("tcp6", Proto::Tcp), ("udp", Proto::Udp), ("udp6", Proto::Udp)];

fn canonical(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(addr),
        other => other,
    }
}

/// How well a socket's local address covers a packet's local address:
/// 2 exact (v4-mapped IPv6 counts as its IPv4), 1 wildcard (0.0.0.0 for IPv4,
/// `::` for both families: dual-stack), 0 no match. Ports must be equal.
pub fn match_rank(socket: &Endpoint, packet: &Endpoint) -> u8 {
    if socket.proto != packet.proto || socket.port != packet.port {
        return 0;
    }
    let (s, p) = (canonical(socket.addr), canonical(packet.addr));
    if s == p {
        return 2;
    }
    match (socket.addr, p) {
        (IpAddr::V4(a), IpAddr::V4(_)) if a.is_unspecified() => 1,
        (IpAddr::V6(a), _) if a.is_unspecified() => 1,
        _ => 0,
    }
}

/// The best-matching socket for a packet's local endpoint (exact before wildcard).
pub fn best_socket<'a>(sockets: &'a [InetSocket], packet: &Endpoint) -> Option<&'a InetSocket> {
    let mut best: Option<(&InetSocket, u8)> = None;
    for socket in sockets {
        let rank = match_rank(&socket.local, packet);
        if rank > best.map(|b| b.1).unwrap_or(0) {
            best = Some((socket, rank));
        }
    }
    best.map(|b| b.0)
}

/// Format one `S` line from `(endpoint, rx, tx)` totals.
pub fn format_totals<'a>(totals: impl IntoIterator<Item = (&'a Endpoint, &'a (u64, u64))>) -> String {
    let mut line = String::from("S");
    for (endpoint, (rx, tx)) in totals {
        line.push_str(&format!(" {},{},{},{rx},{tx}", endpoint.proto.letter(), endpoint.addr, endpoint.port));
    }
    line
}

/// Parse the entries of an `S` line (without the leading `S`). Bad entries → None.
pub fn parse_totals(text: &str) -> Option<Vec<(Endpoint, u64, u64)>> {
    text.split_whitespace().map(|entry| {
        let parts: Vec<&str> = entry.split(',').collect();
        if parts.len() != 5 {
            return None;
        }
        let proto = Proto::from_letter(parts[0])?;
        let addr: IpAddr = parts[1].parse().ok()?;
        Some((Endpoint { proto, addr, port: parts[2].parse().ok()? }, parts[3].parse().ok()?, parts[4].parse().ok()?))
    }).collect()
}
