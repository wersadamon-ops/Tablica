use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::crypto::constant_time_eq;
use crate::protocol::DemoRelayRole;
use crate::SharedError;

pub const RELAY_HANDSHAKE_LEAF_MAGIC: &[u8; 4] = b"TDR1";
pub const RELAY_HANDSHAKE_ROOT_MAGIC: &[u8; 4] = b"TDRA";
pub const RELAY_FRAME_TILES: u8 = 1;
pub const RELAY_FRAME_CURSOR: u8 = 2;
pub const RELAY_FRAME_HEARTBEAT: u8 = 3;
pub const MAX_RELAY_FRAME_BYTES: usize = 16 * 1024 * 1024;

type HmacSha256 = Hmac<Sha256>;

fn compute_relay_hmac(
    session_token: &str,
    label: &[u8],
    nonce: &[u8; 16],
) -> Result<[u8; 32], SharedError> {
    let clean = session_token.trim();
    if clean.is_empty() {
        return Err(SharedError::Crypto(
            "Pusty session_token dla Demo Relay".to_string(),
        ));
    }
    let mut mac = HmacSha256::new_from_slice(clean.as_bytes())
        .map_err(|e| SharedError::Crypto(e.to_string()))?;
    mac.update(label);
    mac.update(nonce);
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&tag);
    Ok(out)
}

/// Tworzy 52-bajtowy pakiet powitalny ucznia-liścia (`"TDR1"` + 16B nonce + 32B HMAC).
pub fn build_leaf_handshake(
    session_token: &str,
    nonce: &[u8; 16],
) -> Result<[u8; 52], SharedError> {
    let mac = compute_relay_hmac(session_token, b"leaf:", nonce)?;
    let mut out = [0u8; 52];
    out[0..4].copy_from_slice(RELAY_HANDSHAKE_LEAF_MAGIC);
    out[4..20].copy_from_slice(nonce);
    out[20..52].copy_from_slice(&mac);
    Ok(out)
}

/// Weryfikuje pakiet powitalny ucznia-liścia i zwraca jego 16-bajtowy nonce przy poprawnym HMAC.
pub fn verify_leaf_handshake(session_token: &str, packet: &[u8; 52]) -> Option<[u8; 16]> {
    if &packet[0..4] != RELAY_HANDSHAKE_LEAF_MAGIC {
        return None;
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&packet[4..20]);
    let expected = compute_relay_hmac(session_token, b"leaf:", &nonce).ok()?;
    if constant_time_eq(&packet[20..52], &expected) {
        Some(nonce)
    } else {
        None
    }
}

/// Tworzy 36-bajtową odpowiedź zwrotną przekaźnika Root (`"TDRA"` + 32B HMAC).
pub fn build_root_handshake(
    session_token: &str,
    nonce: &[u8; 16],
) -> Result<[u8; 36], SharedError> {
    let mac = compute_relay_hmac(session_token, b"root:", nonce)?;
    let mut out = [0u8; 36];
    out[0..4].copy_from_slice(RELAY_HANDSHAKE_ROOT_MAGIC);
    out[4..36].copy_from_slice(&mac);
    Ok(out)
}

/// Weryfikuje odpowiedź zwrotną przekaźnika Root przy pomocy wcześniej wysłanego nonce.
pub fn verify_root_handshake(session_token: &str, nonce: &[u8; 16], packet: &[u8; 36]) -> bool {
    if &packet[0..4] != RELAY_HANDSHAKE_ROOT_MAGIC {
        return false;
    }
    let Ok(expected) = compute_relay_hmac(session_token, b"root:", nonce) else {
        return false;
    };
    constant_time_eq(&packet[4..36], &expected)
}

/// Koduje ramkę TCP Relay: `[4B len LE][1B kind][payload]`.
pub fn encode_relay_frame(kind: u8, payload: &[u8]) -> Result<Vec<u8>, SharedError> {
    let body_len = 1usize.saturating_add(payload.len());
    if body_len > MAX_RELAY_FRAME_BYTES {
        return Err(SharedError::FrameTooLarge(body_len));
    }
    let mut out = Vec::with_capacity(4 + body_len);
    out.extend_from_slice(&(body_len as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Koduje kompaktową 9-bajtową ramkę pozycji kursora dla Demo Relay.
pub fn encode_relay_cursor(x: u16, y: u16, canvas_w: u16, canvas_h: u16, visible: bool) -> [u8; 9] {
    let mut out = [0u8; 9];
    out[0..2].copy_from_slice(&x.to_le_bytes());
    out[2..4].copy_from_slice(&y.to_le_bytes());
    out[4..6].copy_from_slice(&canvas_w.to_le_bytes());
    out[6..8].copy_from_slice(&canvas_h.to_le_bytes());
    out[8] = u8::from(visible);
    out
}

/// Dekoduje 9-bajtową ramkę kursora Demo Relay.
pub fn decode_relay_cursor(data: &[u8]) -> Option<(u16, u16, u16, u16, bool)> {
    if data.len() != 9 {
        return None;
    }
    Some((
        u16::from_le_bytes([data[0], data[1]]),
        u16::from_le_bytes([data[2], data[3]]),
        u16::from_le_bytes([data[4], data[5]]),
        u16::from_le_bytes([data[6], data[7]]),
        data[8] != 0,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayAssignment {
    pub station_id: String,
    pub role: DemoRelayRole,
    pub parent_addr: String,
    pub listen_port: u16,
}

/// Wyznacza automatyczne drzewo przekazywania LAN (`1 -> sqrt(N) -> N`).
/// Wejście: `(station_id, peer_ip, is_lan_eligible)`.
pub fn plan_demo_relay_tree(
    v25_targets: &[(String, String, bool)],
    relay_port: u16,
) -> Vec<RelayAssignment> {
    let mut lan_entries: Vec<(usize, &str, &str)> = v25_targets
        .iter()
        .enumerate()
        .filter_map(|(idx, (sid, ip, is_lan))| {
            let clean_ip = ip.trim();
            if *is_lan && !clean_ip.is_empty() {
                Some((idx, sid.as_str(), clean_ip))
            } else {
                None
            }
        })
        .collect();

    if lan_entries.len() < 8 {
        return v25_targets
            .iter()
            .map(|(sid, _, _)| RelayAssignment {
                station_id: sid.clone(),
                role: DemoRelayRole::Direct,
                parent_addr: String::new(),
                listen_port: 0,
            })
            .collect();
    }

    lan_entries.sort_by(|a, b| a.1.cmp(b.1));
    let root_count = ((lan_entries.len() as f64).sqrt().ceil() as usize)
        .clamp(2, 6)
        .min(lan_entries.len());

    let mut result: Vec<RelayAssignment> = v25_targets
        .iter()
        .map(|(sid, _, _)| RelayAssignment {
            station_id: sid.clone(),
            role: DemoRelayRole::Direct,
            parent_addr: String::new(),
            listen_port: 0,
        })
        .collect();

    for &(orig_idx, _, _) in &lan_entries[..root_count] {
        result[orig_idx].role = DemoRelayRole::Root;
        result[orig_idx].listen_port = relay_port;
    }

    for (leaf_i, &(orig_idx, _, _)) in lan_entries[root_count..].iter().enumerate() {
        let (_, _, root_ip) = lan_entries[leaf_i % root_count];
        result[orig_idx].role = DemoRelayRole::Leaf;
        result[orig_idx].parent_addr = format!("{root_ip}:{relay_port}");
        result[orig_idx].listen_port = 0;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutual_hmac_handshake_and_cursor_roundtrip() {
        let token = "demo_session_secret_abc123";
        let nonce = [7u8; 16];
        let leaf_pkt = build_leaf_handshake(token, &nonce).expect("leaf hs");
        assert_eq!(verify_leaf_handshake(token, &leaf_pkt), Some(nonce));
        assert_eq!(verify_leaf_handshake("wrong_token", &leaf_pkt), None);

        let mut tampered = leaf_pkt;
        tampered[25] ^= 0xFF;
        assert_eq!(verify_leaf_handshake(token, &tampered), None);

        let root_pkt = build_root_handshake(token, &nonce).expect("root hs");
        assert!(verify_root_handshake(token, &nonce, &root_pkt));
        assert!(!verify_root_handshake("wrong_token", &nonce, &root_pkt));
        assert!(!verify_root_handshake(token, &[8u8; 16], &root_pkt));

        let c_bytes = encode_relay_cursor(1919, 1079, 1920, 1080, true);
        assert_eq!(
            decode_relay_cursor(&c_bytes),
            Some((1919, 1079, 1920, 1080, true))
        );
        assert_eq!(decode_relay_cursor(&[1, 2]), None);
    }

    #[test]
    fn plans_relay_tree_for_5_30_and_100_stations_plus_tailscale() {
        // 5 stacji LAN -> tryb Direct
        let small: Vec<(String, String, bool)> = (1..=5)
            .map(|i| (format!("pc_{i:02}"), format!("192.168.1.{i}"), true))
            .collect();
        let small_plan = plan_demo_relay_tree(&small, 4502);
        assert!(small_plan.iter().all(|a| a.role == DemoRelayRole::Direct));

        // 30 stacji LAN -> ceil(sqrt(30)) = 6 Root + 24 Leaf równomiernie
        let mid: Vec<(String, String, bool)> = (1..=30)
            .map(|i| (format!("pc_{i:02}"), format!("192.168.1.{}", 10 + i), true))
            .collect();
        let mid_plan = plan_demo_relay_tree(&mid, 4502);
        assert_eq!(
            mid_plan
                .iter()
                .filter(|a| a.role == DemoRelayRole::Root)
                .count(),
            6
        );
        assert_eq!(
            mid_plan
                .iter()
                .filter(|a| a.role == DemoRelayRole::Leaf)
                .count(),
            24
        );

        // 100 stacji LAN + 2 stacje Tailscale -> max 6 Root, 94 Leaf, 2 Direct
        let mut large: Vec<(String, String, bool)> = (1..=100)
            .map(|i| (format!("pc_{i:03}"), format!("10.0.1.{i}"), true))
            .collect();
        large.push(("remote_1".to_string(), "100.88.1.2".to_string(), false));
        large.push(("remote_2".to_string(), "100.88.1.3".to_string(), false));
        let large_plan = plan_demo_relay_tree(&large, 4502);
        assert_eq!(
            large_plan
                .iter()
                .filter(|a| a.role == DemoRelayRole::Root)
                .count(),
            6
        );
        assert_eq!(
            large_plan
                .iter()
                .filter(|a| a.role == DemoRelayRole::Leaf)
                .count(),
            94
        );
        assert_eq!(
            large_plan
                .iter()
                .filter(|a| a.role == DemoRelayRole::Direct)
                .count(),
            2
        );
        assert!(large_plan
            .iter()
            .filter(|a| a.role == DemoRelayRole::Leaf)
            .all(|a| a.parent_addr.ends_with(":4502")));
    }
}
