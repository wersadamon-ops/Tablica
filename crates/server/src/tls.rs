use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::collections::HashSet;
use std::sync::Arc;
use tablica_protocol::crypto::sha256_hex;

use crate::config::ServerPaths;
use crate::discovery::NetworkInfo;

/// Załadowane materiały TLS serwera gotowe do użycia przez `tokio_rustls::TlsAcceptor`.
#[derive(Clone)]
pub struct TlsMaterials {
    pub server_config: Arc<rustls::ServerConfig>,
    pub cert_sha256: String,
    pub cert_der: Vec<u8>,
}

/// Dekoduje pojedynczy blok PEM (np. `CERTIFICATE` lub `PRIVATE KEY`) na surowe bajty DER przy użyciu `base64`.
pub fn parse_pem_block(pem_text: &str, label: &str) -> Result<Vec<u8>> {
    let begin_marker = format!("-----BEGIN {label}-----");
    let end_marker = format!("-----END {label}-----");

    let mut in_block = false;
    let mut b64_payload = String::new();

    for line in pem_text.lines() {
        let trimmed = line.trim();
        if !in_block {
            if trimmed == begin_marker {
                in_block = true;
            }
            continue;
        }
        if trimmed == end_marker {
            if b64_payload.is_empty() {
                bail!("Pusty blok PEM {label}");
            }
            return BASE64_STANDARD
                .decode(b64_payload.as_bytes())
                .with_context(|| format!("Błąd dekodowania Base64 w bloku PEM {label}"));
        }
        b64_payload.push_str(trimmed);
    }

    bail!("Nie znaleziono kompletnego bloku PEM {label}");
}

fn collect_san_entries(net_info: &NetworkInfo) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut sans = Vec::new();

    for base in ["localhost", "127.0.0.1"] {
        if seen.insert(base.to_string()) {
            sans.push(base.to_string());
        }
    }
    for ip in net_info.lan_ips.iter().chain(net_info.tailscale_ips.iter()) {
        if seen.insert(ip.clone()) {
            sans.push(ip.clone());
        }
    }
    sans
}

fn generate_and_persist_certs(
    paths: &ServerPaths,
    net_info: &NetworkInfo,
) -> Result<(String, String)> {
    let sans = collect_san_entries(net_info);
    let mut params = CertificateParams::new(sans.clone())
        .with_context(|| format!("Nieprawidłowe wpisy SAN dla certyfikatu TLS: {sans:?}"))?;

    params
        .distinguished_name
        .push(DnType::CommonName, "Tablica Lab RMM");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2035, 12, 31);

    let key_pair = KeyPair::generate().context("Nie udało się wygenerować pary kluczy TLS")?;
    let cert = params
        .self_signed(&key_pair)
        .context("Nie udało się podpisać samopodpisanego certyfikatu TLS")?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    std::fs::write(&paths.cert_file, &cert_pem).with_context(|| {
        format!(
            "Nie można zapisać certyfikatu {}",
            paths.cert_file.display()
        )
    })?;
    std::fs::write(&paths.key_file, &key_pem)
        .with_context(|| format!("Nie można zapisać klucza {}", paths.key_file.display()))?;

    tracing::info!(
        cert_path = %paths.cert_file.display(),
        sans = ?sans,
        "Wygenerowano nowy samopodpisany certyfikat TLS z polami SAN (LAN + Tailscale)"
    );

    Ok((cert_pem, key_pem))
}

fn build_rustls_materials(cert_pem: &str, key_pem: &str) -> Result<TlsMaterials> {
    let cert_der = parse_pem_block(cert_pem, "CERTIFICATE")?;
    let key_der = parse_pem_block(key_pem, "PRIVATE KEY")?;
    let cert_sha256 = sha256_hex(&cert_der);

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("Błąd konfiguracji wersji TLS")?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )
        .context("Błąd budowania konfiguracji rustls z pary certyfikat/klucz")?;

    // Wymuszamy HTTP/1.1 po ALPN, aby WebSocket Upgrade działał niezawodnie we wszystkich klientach.
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok(TlsMaterials {
        server_config: Arc::new(server_config),
        cert_sha256,
        cert_der,
    })
}

/// Ładuje istniejącą parę TLS z `data/certs/` lub generuje nową wraz z kompletnymi SAN.
pub fn load_or_init_tls(paths: &ServerPaths, net_info: &NetworkInfo) -> Result<TlsMaterials> {
    if paths.cert_file.is_file() && paths.key_file.is_file() {
        let cert_res = std::fs::read_to_string(&paths.cert_file);
        let key_res = std::fs::read_to_string(&paths.key_file);
        if let (Ok(cert_pem), Ok(key_pem)) = (cert_res, key_res) {
            match build_rustls_materials(&cert_pem, &key_pem) {
                Ok(materials) => {
                    tracing::info!(
                        cert_sha256 = %materials.cert_sha256,
                        "Załadowano istniejący certyfikat TLS"
                    );
                    return Ok(materials);
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Istniejące pliki TLS są niepoprawne — generowanie nowej pary certyfikatów"
                    );
                }
            }
        }
    }

    let (cert_pem, key_pem) = generate_and_persist_certs(paths, net_info)?;
    build_rustls_materials(&cert_pem, &key_pem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_tls_with_san_and_computes_sha256() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let temp_root = std::env::temp_dir().join(format!("tablica_tls_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");

        let net = NetworkInfo {
            lan_ips: vec!["192.168.10.5".to_string()],
            tailscale_ips: vec!["100.77.12.34".to_string()],
            broadcast_addrs: vec![],
            unicast_probe_addrs: vec![],
        };

        let mat1 = load_or_init_tls(&paths, &net).expect("tls init");
        assert_eq!(mat1.cert_sha256.len(), 64);
        assert!(!mat1.cert_der.is_empty());
        assert!(paths.cert_file.is_file());
        assert!(paths.key_file.is_file());

        // Ponowne ładowanie musi dać dokładnie ten sam odcisk SHA-256.
        let mat2 = load_or_init_tls(&paths, &net).expect("tls reload");
        assert_eq!(mat1.cert_sha256, mat2.cert_sha256);

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
