use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::collections::HashSet;
use std::io::Write;

const MAX_ZIP_TOTAL_BYTES: usize = 200 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 65_535;
const FLAG_UTF8_FILENAME: u16 = 0x0800;

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

fn should_store_uncompressed(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".webp", ".gif", ".zip", ".docx", ".xlsx", ".pptx", ".odt",
        ".ods", ".pdf", ".sb3", ".mp4", ".mp3", ".7z", ".rar",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn deduplicate_zip_name(raw_name: &str, used: &mut HashSet<String>) -> String {
    let base = raw_name
        .trim()
        .trim_start_matches(['/', '\\'])
        .replace('\\', "/");
    let clean = if base.is_empty() {
        "plik.bin".to_string()
    } else {
        base
    };
    if used.insert(clean.clone()) {
        return clean;
    }
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.contains('/') => (s.to_string(), format!(".{e}")),
        _ => (clean.clone(), String::new()),
    };
    let mut idx = 2usize;
    loop {
        let candidate = format!("{stem}_{idx}{ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

struct CentralRecord {
    name_bytes: Vec<u8>,
    method: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_header_offset: u32,
}

/// Buduje kompletne archiwum PKZIP w pamięci (UTF-8 nazwy plików, STORE dla mediów/archiwów, DEFLATE dla tekstu/kodu).
pub fn build_zip_archive(entries: &[(String, Vec<u8>)]) -> anyhow::Result<Vec<u8>> {
    if entries.len() > MAX_ZIP_ENTRIES {
        anyhow::bail!("Przekroczono maksymalną liczbę plików w archiwum ZIP ({MAX_ZIP_ENTRIES})");
    }

    let mut total_input_bytes = 0usize;
    for (_, data) in entries {
        total_input_bytes = total_input_bytes.saturating_add(data.len());
        if total_input_bytes > MAX_ZIP_TOTAL_BYTES {
            anyhow::bail!("Przekroczono limit łącznego rozmiaru archiwum ZIP (200 MB)");
        }
    }

    let mut out = Vec::with_capacity(total_input_bytes.min(8 * 1024 * 1024) + 1024);
    let mut central = Vec::with_capacity(entries.len());
    let mut used_names = HashSet::with_capacity(entries.len());

    let dos_time: u16 = 0;
    let dos_date: u16 = (46 << 9) | (1 << 5) | 1; // 2026-01-01

    for (raw_name, data) in entries {
        let unique_name = deduplicate_zip_name(raw_name, &mut used_names);
        let name_bytes = unique_name.into_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| anyhow::anyhow!("Zbyt długa nazwa pliku w archiwum ZIP"))?;
        let uncomp_size = u32::try_from(data.len())
            .map_err(|_| anyhow::anyhow!("Plik przekracza limit 4 GB formatu ZIP32"))?;
        let crc = crc32_ieee(data);

        let (method, payload): (u16, Vec<u8>) =
            if data.is_empty() || should_store_uncompressed(raw_name) {
                (0u16, data.clone())
            } else {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(data)?;
                let compressed = encoder.finish()?;
                if compressed.len() < data.len() {
                    (8u16, compressed)
                } else {
                    (0u16, data.clone())
                }
            };

        let comp_size = u32::try_from(payload.len()).map_err(|_| {
            anyhow::anyhow!("Skompresowany wpis przekracza limit 4 GB formatu ZIP32")
        })?;
        let local_header_offset = u32::try_from(out.len())
            .map_err(|_| anyhow::anyhow!("Archiwum ZIP przekracza limit 4 GB"))?;

        // Local File Header (30 B + nazwa + dane)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&FLAG_UTF8_FILENAME.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&dos_time.to_le_bytes());
        out.extend_from_slice(&dos_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&name_bytes);
        out.extend_from_slice(&payload);

        central.push(CentralRecord {
            name_bytes,
            method,
            crc32: crc,
            comp_size,
            uncomp_size,
            local_header_offset,
        });
    }

    let central_offset = u32::try_from(out.len())
        .map_err(|_| anyhow::anyhow!("Offset Central Directory przekracza 4 GB"))?;

    for rec in &central {
        let name_len = u16::try_from(rec.name_bytes.len())
            .map_err(|_| anyhow::anyhow!("Zbyt długa nazwa pliku w Central Directory"))?;
        out.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        out.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // version made by: UNIX/2.0
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&FLAG_UTF8_FILENAME.to_le_bytes());
        out.extend_from_slice(&rec.method.to_le_bytes());
        out.extend_from_slice(&dos_time.to_le_bytes());
        out.extend_from_slice(&dos_date.to_le_bytes());
        out.extend_from_slice(&rec.crc32.to_le_bytes());
        out.extend_from_slice(&rec.comp_size.to_le_bytes());
        out.extend_from_slice(&rec.uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&rec.local_header_offset.to_le_bytes());
        out.extend_from_slice(&rec.name_bytes);
    }

    let central_size = u32::try_from(out.len() - (central_offset as usize))
        .map_err(|_| anyhow::anyhow!("Rozmiar Central Directory przekracza 4 GB"))?;
    let entry_count = u16::try_from(central.len())
        .map_err(|_| anyhow::anyhow!("Liczba wpisów przekracza limit 65535"))?;

    // End of Central Directory Record (22 B)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // start disk
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::DeflateDecoder;
    use std::io::Read;

    #[test]
    fn builds_valid_utf8_zip_with_store_and_deflate() {
        let text_content = b"Witaj swiecie! ".repeat(40);
        let png_content = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

        let archive = build_zip_archive(&[
            (
                "stanowisko_01__Łukasz_Żółć__zadanie.txt".to_string(),
                text_content.clone(),
            ),
            (
                "stanowisko_01__rysunek.png".to_string(),
                png_content.clone(),
            ),
        ])
        .expect("build zip");

        // Sygnatura Local File Header + End of Central Directory
        assert_eq!(&archive[0..4], &0x0403_4B50u32.to_le_bytes());
        let eocd_pos = archive
            .windows(4)
            .rposition(|w| w == 0x0605_4B50u32.to_le_bytes())
            .expect("EOCD signature");
        assert_eq!(
            u16::from_le_bytes([archive[eocd_pos + 8], archive[eocd_pos + 9]]),
            2
        );

        // Parsuj pierwszy wpis i zdekompresuj metodą DEFLATE (8)
        let flags1 = u16::from_le_bytes([archive[6], archive[7]]);
        assert_eq!(flags1, FLAG_UTF8_FILENAME);
        let method1 = u16::from_le_bytes([archive[8], archive[9]]);
        assert_eq!(method1, 8);
        let crc1 = u32::from_le_bytes([archive[14], archive[15], archive[16], archive[17]]);
        assert_eq!(crc1, crc32_ieee(&text_content));
        let comp1 =
            u32::from_le_bytes([archive[18], archive[19], archive[20], archive[21]]) as usize;
        let name_len1 = u16::from_le_bytes([archive[26], archive[27]]) as usize;
        let name1 = std::str::from_utf8(&archive[30..30 + name_len1]).expect("utf8 name");
        assert_eq!(name1, "stanowisko_01__Łukasz_Żółć__zadanie.txt");

        let comp_slice = &archive[30 + name_len1..30 + name_len1 + comp1];
        let mut decoder = DeflateDecoder::new(comp_slice);
        let mut inflated = Vec::new();
        decoder.read_to_end(&mut inflated).expect("inflate");
        assert_eq!(inflated, text_content);

        // Drugi wpis (PNG) musi być zapisany jako STORE (0)
        let off2 = 30 + name_len1 + comp1;
        assert_eq!(&archive[off2..off2 + 4], &0x0403_4B50u32.to_le_bytes());
        let method2 = u16::from_le_bytes([archive[off2 + 8], archive[off2 + 9]]);
        assert_eq!(method2, 0);
    }
}
