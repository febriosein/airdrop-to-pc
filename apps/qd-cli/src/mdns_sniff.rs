//! `qd mdns-sniff` (spike S0.5): listens to mDNS on the LAN and reports which
//! services each device announces or asks for. The question it answers: does
//! an iPhone with the AirDrop sheet open ever use `_airdrop._tcp` on normal
//! Wi-Fi, or only on AWDL?
//!
//! `_companion-link._tcp` serves as a control: iPhones normally announce it on
//! the LAN, so seeing it proves the sniffer can hear the phone at all.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use simple_dns::rdata::RData;
use simple_dns::{CLASS, Name, Packet, QTYPE, Question, TYPE};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

const MDNS_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
const MDNS_PORT: u16 = 5353;

/// Services we actively ask about when `--query` is on.
pub const PROBED_SERVICES: [&str; 3] = [
    "_airdrop._tcp.local",
    "_companion-link._tcp.local",
    "_FC9F5ED42C8A._tcp.local",
];

#[derive(clap::Args)]
pub struct SniffArgs {
    /// Lama mendengarkan, dalam detik
    #[arg(long, default_value_t = 60)]
    seconds: u64,
    /// Juga kirim pertanyaan mDNS untuk _airdrop, _companion-link, dan Quick Share setiap 5 detik
    #[arg(long)]
    query: bool,
    /// Tampilkan semua nama, bukan hanya layanan Apple/Quick Share
    #[arg(long)]
    all: bool,
}

/// How a name appeared in a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    /// The device asked for it (query).
    Asked,
    /// The device announced it (response).
    Announced,
}

/// Every name in questions and records of one mDNS packet, plus PTR/SRV
/// targets (service instances and host names).
pub fn names_in_packet(bytes: &[u8]) -> Option<Vec<(Seen, String)>> {
    let packet = Packet::parse(bytes).ok()?;
    let mut names = Vec::new();
    for q in &packet.questions {
        names.push((Seen::Asked, normalize(&q.qname.to_string())));
    }
    for record in packet
        .answers
        .iter()
        .chain(&packet.additional_records)
        .chain(&packet.name_servers)
    {
        names.push((Seen::Announced, normalize(&record.name.to_string())));
        match &record.rdata {
            RData::PTR(ptr) => names.push((Seen::Announced, normalize(&ptr.0.to_string()))),
            RData::SRV(srv) => names.push((Seen::Announced, normalize(&srv.target.to_string()))),
            _ => {}
        }
    }
    Some(names)
}

fn normalize(name: &str) -> String {
    name.trim_end_matches('.').to_string()
}

/// Names that matter for the spike.
pub fn is_interesting(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "_airdrop",
        "_companion-link",
        "_apple-mobdev",
        "_fc9f5ed42c8a",
        "_device-info",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn is_airdrop(name: &str) -> bool {
    name.to_ascii_lowercase().contains("_airdrop.")
}

/// A PTR query for `service`, as sent to the multicast group.
pub fn build_query(service: &str) -> anyhow::Result<Vec<u8>> {
    let mut packet = Packet::new_query(0);
    packet.questions.push(Question::new(
        Name::new_unchecked(service),
        QTYPE::TYPE(TYPE::PTR),
        simple_dns::QCLASS::CLASS(CLASS::IN),
        false,
    ));
    Ok(packet.build_bytes_vec()?)
}

// socket2 sets the options; the socket is then used as a std UdpSocket, whose
// receive API is safe.
fn open_v4() -> anyhow::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket
        .bind(&SockAddr::from(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            MDNS_PORT,
        )))
        .context("gagal bind UDP 5353 (IPv4)")?;
    let mut joined = 0;
    for ip in qd_iosbridge::lan_ipv4_addrs() {
        if socket.join_multicast_v4(&MDNS_V4, &ip).is_ok() {
            joined += 1;
        }
    }
    if joined == 0 {
        socket.join_multicast_v4(&MDNS_V4, &Ipv4Addr::UNSPECIFIED)?;
    }
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    Ok(socket.into())
}

fn open_v6() -> anyhow::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(true)?;
    socket.set_reuse_address(true)?;
    socket
        .bind(&SockAddr::from(SocketAddrV6::new(
            Ipv6Addr::UNSPECIFIED,
            MDNS_PORT,
            0,
            0,
        )))
        .context("gagal bind UDP 5353 (IPv6)")?;
    let mut indexes = BTreeSet::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            if !iface.is_loopback() {
                if let Some(index) = iface.index {
                    indexes.insert(index);
                }
            }
        }
    }
    for index in indexes {
        let _ = socket.join_multicast_v6(&MDNS_V6, index);
    }
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    Ok(socket.into())
}

fn listen(socket: UdpSocket, deadline: Instant, tx: mpsc::Sender<(IpAddr, Vec<u8>)>) {
    let mut buf = [0u8; 9000];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                if tx.send((from.ip(), buf[..len].to_vec())).is_err() {
                    return;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

pub fn run(args: SniffArgs) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(args.seconds);
    let (tx, rx) = mpsc::channel();

    let v4 = open_v4()?;
    let query_socket = v4.try_clone()?;
    let mut threads = vec![{
        let tx = tx.clone();
        std::thread::spawn(move || listen(v4, deadline, tx))
    }];
    match open_v6() {
        Ok(v6) => {
            let tx = tx.clone();
            threads.push(std::thread::spawn(move || listen(v6, deadline, tx)));
        }
        Err(e) => println!("(IPv6 dilewati: {e})"),
    }
    drop(tx);

    println!("Mendengarkan mDNS selama {} detik ...", args.seconds);
    println!("Sekarang di iPhone: buka Foto → Bagikan → AirDrop, dan biarkan panelnya terbuka.\n");

    let queries: Vec<Vec<u8>> = if args.query {
        PROBED_SERVICES
            .iter()
            .map(|s| build_query(s))
            .collect::<anyhow::Result<_>>()?
    } else {
        Vec::new()
    };
    let mut next_query = Instant::now();
    let group = SocketAddr::V4(SocketAddrV4::new(MDNS_V4, MDNS_PORT));

    let mut seen: BTreeMap<IpAddr, BTreeSet<(Seen, String)>> = BTreeMap::new();
    let mut packets = 0usize;
    while Instant::now() < deadline {
        if !queries.is_empty() && Instant::now() >= next_query {
            for q in &queries {
                let _ = query_socket.send_to(q, group);
            }
            next_query = Instant::now() + Duration::from_secs(5);
        }
        let Ok((from, data)) = rx.recv_timeout(Duration::from_millis(250)) else {
            continue;
        };
        packets += 1;
        let Some(names) = names_in_packet(&data) else {
            continue;
        };
        let entry = seen.entry(from).or_default();
        for (how, name) in names {
            let show = args.all || is_interesting(&name);
            if entry.insert((how, name.clone())) && show {
                let verb = match how {
                    Seen::Asked => "bertanya",
                    Seen::Announced => "mengumumkan",
                };
                let flag = if is_airdrop(&name) {
                    "  ◀◀ AIRDROP"
                } else {
                    ""
                };
                println!("{from:<40} {verb:<12} {name}{flag}");
            }
        }
    }
    for thread in threads {
        let _ = thread.join();
    }

    println!("\n=== Ringkasan ({packets} paket mDNS) ===");
    let mut airdrop_sources = BTreeSet::new();
    let mut companion_sources = BTreeSet::new();
    for (ip, names) in &seen {
        for (_, name) in names {
            if is_airdrop(name) {
                airdrop_sources.insert(*ip);
            }
            if name.to_ascii_lowercase().contains("_companion-link.") {
                companion_sources.insert(*ip);
            }
        }
    }
    let mine: BTreeSet<IpAddr> = qd_iosbridge::lan_ipv4_addrs()
        .into_iter()
        .map(IpAddr::V4)
        .collect();
    let airdrop_others: Vec<_> = airdrop_sources.difference(&mine).collect();
    println!(
        "Perangkat dengan _companion-link (Apple terdengar di LAN): {}",
        companion_sources.len()
    );
    if airdrop_others.is_empty() {
        println!("_airdrop._tcp dari perangkat lain di LAN: TIDAK ADA");
        if companion_sources.is_empty() {
            println!(
                "→ Tidak meyakinkan: perangkat Apple tidak terdengar sama sekali. Cek Wi-Fi sama & firewall."
            );
        } else {
            println!(
                "→ Perangkat Apple terdengar, tapi tidak memakai _airdrop._tcp di LAN (sesuai dugaan: AirDrop iPhone hanya lewat AWDL)."
            );
        }
    } else {
        println!("_airdrop._tcp dari perangkat lain di LAN: ADA → {airdrop_others:?}");
        println!("→ Temuan penting! Simpan output ini untuk analisis.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trip() {
        let bytes = build_query("_airdrop._tcp.local").unwrap();
        let names = names_in_packet(&bytes).unwrap();
        assert_eq!(
            names,
            vec![(Seen::Asked, "_airdrop._tcp.local".to_string())]
        );
    }

    #[test]
    fn classification() {
        assert!(is_airdrop("_airdrop._tcp.local"));
        assert!(is_airdrop("8d3f2a1b9c0e._airdrop._tcp.local"));
        assert!(!is_airdrop("_companion-link._tcp.local"));
        assert!(is_interesting("iPhone._companion-link._tcp.local"));
        assert!(is_interesting("_FC9F5ED42C8A._tcp.local"));
        assert!(!is_interesting("_googlecast._tcp.local"));
    }

    #[test]
    fn garbage_is_ignored() {
        assert!(names_in_packet(&[1, 2, 3]).is_none());
    }
}
