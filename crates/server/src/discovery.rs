use anyhow::{Context, Result};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::process::Command;
use tablica_protocol::auth::now_epoch_ms;
use tablica_protocol::model::DiscoveryBeacon;
use tablica_protocol::PROTOCOL_VERSION;
use tokio::net::UdpSocket;
use tokio::time::{interval, Duration};

/// Skonsolidowana informacja o lokalnych interfejsach IPv4 serwera.
#[derive(Debug, Clone, Default)]
pub struct NetworkInfo {
    pub lan_ips: Vec<String>,
    pub tailscale_ips: Vec<String>,
    pub broadcast_addrs: Vec<Ipv4Addr>,
    pub unicast_probe_addrs: Vec<Ipv4Addr>,
}

impl NetworkInfo {
    /// Zwraca wszystkie wykryte adresy IPv4 serwera (najpierw LAN, potem Tailscale).
    pub fn all_ips(&self) -> Vec<String> {
        let mut all = Vec::with_capacity(self.lan_ips.len() + self.tailscale_ips.len());
        all.extend(self.lan_ips.iter().cloned());
        all.extend(self.tailscale_ips.iter().cloned());
        all
    }
}

/// Zwraca nazwę komputera nauczyciela na podstawie zmiennych środowiskowych Windows/Unix.
pub fn detect_teacher_host() -> String {
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "tablica-nauczyciel".to_string()
}

/// Sprawdza, czy adres IPv4 należy do puli CGNAT używanej przez Tailscale (`100.64.0.0/10`).
pub fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Sprawdza, czy adres IPv4 reprezentuje poprawną ciągłą maskę podsieci (np. `255.255.255.0`).
pub fn is_valid_netmask(ip: Ipv4Addr) -> bool {
    let mask = u32::from(ip);
    if mask == 0 || ip.octets()[0] < 128 {
        return false;
    }
    let inv = !mask;
    (inv & inv.wrapping_add(1)) == 0
}

fn is_usable_host_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

fn extract_ipv4_after_colon(line: &str) -> Option<Ipv4Addr> {
    let (_, rhs) = line.split_once(':')?;
    let first_token = rhs.split_whitespace().next()?;
    let clean_token = first_token.split('(').next()?.trim();
    clean_token.parse::<Ipv4Addr>().ok()
}

/// Parsuje wyjście `ipconfig` niezależnie od języka systemu operacyjnego, wyodrębniając pary `(IP, Maska)`.
pub fn parse_ipconfig_output(raw: &str) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut pairs = Vec::new();
    let mut pending_ip: Option<Ipv4Addr> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            pending_ip = None;
            continue;
        }
        let Some(ip) = extract_ipv4_after_colon(line) else {
            // Nagłówek adaptera lub linia nienależąca do pary IP/Maska resetuje stan oczekiwania.
            if !trimmed.starts_with(' ') && trimmed.ends_with(':') {
                pending_ip = None;
            }
            continue;
        };

        if is_valid_netmask(ip) {
            if let Some(host_ip) = pending_ip.take() {
                pairs.push((host_ip, ip));
            }
        } else if is_usable_host_ipv4(ip) {
            pending_ip = Some(ip);
        } else {
            pending_ip = None;
        }
    }

    pairs
}

fn probe_route_ip(target: &str) -> Option<Ipv4Addr> {
    let sock = StdUdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if is_usable_host_ipv4(v4) => Some(v4),
        _ => None,
    }
}

/// Zwraca listę pozostałych hostów dla małych podsieci (`/30`..`/26`, max 62 hosty),
/// aby wykrywanie działało także w hotspotach blokujących ruch broadcast (np. `/28`).
pub fn collect_small_subnet_hosts(ip: Ipv4Addr, mask: Ipv4Addr) -> Vec<Ipv4Addr> {
    let mask_u32 = u32::from(mask);
    let host_mask = !mask_u32;
    if !(3..=63).contains(&host_mask) {
        return Vec::new();
    }
    let ip_u32 = u32::from(ip);
    let network = ip_u32 & mask_u32;
    let broadcast = network | host_mask;
    ((network + 1)..broadcast)
        .filter(|&addr| addr != ip_u32)
        .map(Ipv4Addr::from)
        .collect()
}

/// Wykrywa lokalne adresy LAN, adresy Tailscale (`100.64.0.0/10`) oraz adresy rozgłoszeniowe podsieci.
pub fn detect_network_info() -> NetworkInfo {
    let mut pairs = Vec::new();

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = Command::new("ipconfig")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            pairs.extend(parse_ipconfig_output(&text));
        }
    }

    if pairs.is_empty() {
        if let Some(lan) = probe_route_ip("8.8.8.8:80") {
            pairs.push((lan, Ipv4Addr::new(255, 255, 255, 0)));
        }
        if let Some(ts) = probe_route_ip("100.100.100.100:80") {
            if !pairs.iter().any(|(ip, _)| *ip == ts) {
                pairs.push((ts, Ipv4Addr::new(255, 192, 0, 0)));
            }
        }
    }

    let mut info = NetworkInfo::default();
    let mut seen_ips = HashSet::new();
    let mut bcasts = HashSet::new();
    let mut unicast_targets = HashSet::new();
    bcasts.insert(Ipv4Addr::BROADCAST);

    for (ip, mask) in pairs {
        if !is_usable_host_ipv4(ip) {
            continue;
        }
        let is_ts = is_tailscale_ipv4(ip);
        if seen_ips.insert(ip) {
            if is_ts {
                info.tailscale_ips.push(ip.to_string());
            } else {
                info.lan_ips.push(ip.to_string());
            }
        }

        let mask_u32 = u32::from(mask);
        if !is_ts && mask_u32 != u32::MAX {
            let bcast = Ipv4Addr::from(u32::from(ip) | !mask_u32);
            bcasts.insert(bcast);
            unicast_targets.extend(collect_small_subnet_hosts(ip, mask));
        }
    }

    info.broadcast_addrs = bcasts.into_iter().collect();
    info.broadcast_addrs.sort();
    info.unicast_probe_addrs = unicast_targets.into_iter().collect();
    info.unicast_probe_addrs.sort();
    info
}

fn build_beacon_json(
    net_info: &NetworkInfo,
    teacher_host: &str,
    tls_port: u16,
    udp_port: u16,
    cert_sha256: &str,
) -> Result<Vec<u8>> {
    let beacon = DiscoveryBeacon {
        magic: "TABLICA_RMM_BEACON".to_string(),
        version: PROTOCOL_VERSION,
        teacher_host: teacher_host.to_string(),
        teacher_ips: net_info.all_ips(),
        tls_port,
        udp_port,
        cert_sha256: cert_sha256.to_string(),
        timestamp_ms: now_epoch_ms(),
    };
    serde_json::to_vec(&beacon).context("Błąd serializacji DiscoveryBeacon")
}

/// Uruchamia asynchroniczny nadajnik i responder UDP Discovery Beacon na porcie `udp_port`.
pub async fn run_udp_discovery_loop(
    udp_port: u16,
    tls_port: u16,
    cert_sha256: String,
    teacher_host: String,
) -> Result<()> {
    let bind_addr = SocketAddr::from(([0, 0, 0, 0], udp_port));
    let socket = UdpSocket::bind(bind_addr)
        .await
        .with_context(|| format!("Nie można uruchomić UDP Discovery na {bind_addr}"))?;
    socket
        .set_broadcast(true)
        .context("Nie można włączyć trybu broadcast na gnieździe UDP Discovery")?;

    tracing::info!(port = udp_port, "Uruchomiono UDP Discovery Beacon");

    let mut net_info = tokio::task::spawn_blocking(detect_network_info)
        .await
        .unwrap_or_default();
    let mut tick_count: u64 = 0;
    let mut ticker = interval(Duration::from_secs(3));
    let mut recv_buf = [0u8; 2048];

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if tick_count > 0 && tick_count.is_multiple_of(10) {
                    if let Ok(fresh) = tokio::task::spawn_blocking(detect_network_info).await {
                        net_info = fresh;
                    }
                }
                tick_count = tick_count.wrapping_add(1);

                match build_beacon_json(&net_info, &teacher_host, tls_port, udp_port, &cert_sha256) {
                    Ok(payload) => {
                        for bcast_ip in &net_info.broadcast_addrs {
                            let target = SocketAddr::from((*bcast_ip, udp_port));
                            if let Err(err) = socket.send_to(&payload, target).await {
                                tracing::debug!(%target, error = %err, "Pominięto wysyłkę broadcast UDP");
                            }
                        }
                        for peer_ip in &net_info.unicast_probe_addrs {
                            let target = SocketAddr::from((*peer_ip, udp_port));
                            if let Err(err) = socket.send_to(&payload, target).await {
                                tracing::debug!(%target, error = %err, "Pominięto wysyłkę unicast UDP");
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Nie udało się zbudować pakietu DiscoveryBeacon");
                    }
                }
            }
            recv_res = socket.recv_from(&mut recv_buf) => {
                match recv_res {
                    Ok((len, peer_addr)) => {
                        let msg = String::from_utf8_lossy(&recv_buf[..len]);
                        if msg.trim().contains("TABLICA_STUDENT_HELLO") {
                            match build_beacon_json(&net_info, &teacher_host, tls_port, udp_port, &cert_sha256) {
                                Ok(payload) => {
                                    if let Err(err) = socket.send_to(&payload, peer_addr).await {
                                        tracing::debug!(%peer_addr, error = %err, "Błąd odpowiedzi UDP na HELLO");
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "Błąd budowy odpowiedzi DiscoveryBeacon");
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Błąd odbioru UDP Discovery");
                    }
                }
            }
        }
    }
}

/// Parsuje adres MAC w dowolnym formacie (`AA:BB:CC:DD:EE:FF`, `AA-BB-CC-DD-EE-FF` lub `AABBCCDDEEFF`).
pub fn parse_mac_bytes(mac: &str) -> Option<[u8; 6]> {
    let hex_only: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex_only.len() != 12 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, byte_slot) in out.iter_mut().enumerate() {
        *byte_slot = u8::from_str_radix(&hex_only[i * 2..i * 2 + 2], 16).ok()?;
    }
    if out == [0u8; 6] || out == [0xFF; 6] {
        return None;
    }
    Some(out)
}

/// Tworzy 102-bajtowy Magic Packet Wake-on-LAN (`6 x 0xFF` + `16 x MAC`).
pub fn build_wol_magic_packet(mac: &[u8; 6]) -> [u8; 102] {
    let mut packet = [0u8; 102];
    packet[..6].fill(0xFF);
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        chunk.copy_from_slice(mac);
    }
    packet
}

/// Wysyła Magic Packet Wake-on-LAN na wszystkie wykryte adresy rozgłoszeniowe LAN (porty UDP 9 i 7).
pub fn send_wol_packets(
    mac: &[u8; 6],
    last_ip: Option<&str>,
    broadcast_addrs: &[Ipv4Addr],
) -> anyhow::Result<usize> {
    let sock = StdUdpSocket::bind("0.0.0.0:0").context("Błąd bind UDP dla Wake-on-LAN")?;
    sock.set_broadcast(true)
        .context("Nie można włączyć SO_BROADCAST dla Wake-on-LAN")?;

    let mut targets: HashSet<Ipv4Addr> = broadcast_addrs.iter().copied().collect();
    targets.insert(Ipv4Addr::BROADCAST);
    if let Some(ip_str) = last_ip {
        if let Ok(ip) = ip_str.trim().parse::<Ipv4Addr>() {
            if !ip.is_loopback() && !is_tailscale_ipv4(ip) {
                let o = ip.octets();
                targets.insert(Ipv4Addr::new(o[0], o[1], o[2], 255));
            }
        }
    }

    let packet = build_wol_magic_packet(mac);
    let mut sent = 0usize;
    for bcast in targets {
        for port in [9u16, 7u16] {
            let addr = SocketAddr::from((bcast, port));
            if sock.send_to(&packet, addr).is_ok() {
                sent += 1;
            }
        }
    }
    if sent == 0 {
        anyhow::bail!("Nie udało się wysłać żadnego pakietu Magic Packet Wake-on-LAN");
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_tailscale_and_netmasks() {
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailscale_ipv4(Ipv4Addr::new(192, 168, 1, 10)));

        assert!(is_valid_netmask(Ipv4Addr::new(255, 255, 255, 0)));
        assert!(is_valid_netmask(Ipv4Addr::new(255, 192, 0, 0)));
        assert!(is_valid_netmask(Ipv4Addr::new(255, 255, 255, 255)));
        assert!(!is_valid_netmask(Ipv4Addr::new(10, 115, 200, 126)));
        assert!(!is_valid_netmask(Ipv4Addr::new(192, 168, 1, 1)));
    }

    #[test]
    fn parses_ipconfig_multilingual_lan_and_tailscale() {
        let sample = r#"
Windows IP Configuration

Wireless LAN adapter Wi-Fi:

   Connection-specific DNS Suffix  . :
   Link-local IPv6 Address . . . . . : fe80::1%17
   IPv4 Address. . . . . . . . . . . : 10.115.200.186(Preferred)
   Subnet Mask . . . . . . . . . . . : 255.255.255.0
   Default Gateway . . . . . . . . . : 10.115.200.126

Unknown adapter Tailscale:

   Adres IPv4. . . . . . . . . . . . : 100.92.14.55 (Preferowane)
   Maska podsieci. . . . . . . . . . : 255.192.0.0
   Brama domyślna. . . . . . . . . . :
"#;
        let parsed = parse_ipconfig_output(sample);
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn parses_mac_and_builds_wol_magic_packet() {
        let mac = parse_mac_bytes("aa-bb-cc-dd-ee-ff").expect("valid mac");
        assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert!(parse_mac_bytes("00:00:00:00:00:00").is_none());
        assert!(parse_mac_bytes("FF:FF:FF:FF:FF:FF").is_none());
        assert!(parse_mac_bytes("invalid-mac").is_none());

        let packet = build_wol_magic_packet(&mac);
        assert_eq!(packet.len(), 102);
        assert_eq!(&packet[0..6], &[0xFF; 6]);
        for i in 0..16 {
            assert_eq!(&packet[6 + i * 6..6 + (i + 1) * 6], &mac);
        }
    }

    #[test]
    fn collects_small_subnet_unicast_hosts_for_hotspot_slash28() {
        let hosts = collect_small_subnet_hosts(
            Ipv4Addr::new(172, 20, 10, 14),
            Ipv4Addr::new(255, 255, 255, 240),
        );
        assert_eq!(hosts.len(), 13);
        assert_eq!(hosts[0], Ipv4Addr::new(172, 20, 10, 1));
        assert_eq!(hosts[12], Ipv4Addr::new(172, 20, 10, 13));
        assert!(!hosts.contains(&Ipv4Addr::new(172, 20, 10, 0)));
        assert!(!hosts.contains(&Ipv4Addr::new(172, 20, 10, 14)));
        assert!(!hosts.contains(&Ipv4Addr::new(172, 20, 10, 15)));

        let slash24 = collect_small_subnet_hosts(
            Ipv4Addr::new(192, 168, 1, 10),
            Ipv4Addr::new(255, 255, 255, 0),
        );
        assert!(slash24.is_empty());
    }
}
