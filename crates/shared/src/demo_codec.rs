use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageFormat};
use std::io::{Read, Write};

use crate::SharedError;

pub const DEMO_TILE_MAGIC: &[u8; 4] = b"TDT1";
pub const DEMO_TILE_SIZE: u32 = 64;
pub const DEMO_FLAG_KEYFRAME: u8 = 0x01;
pub const CODEC_SOLID_RGB: u8 = 0;
pub const CODEC_ZLIB_SUB_RGB: u8 = 1;
pub const CODEC_JPEG_TILE: u8 = 2;
pub const MAX_DEMO_CANVAS_DIM: u32 = 8192;

#[derive(Debug, Clone)]
pub struct EncodedTile {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub codec: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoTileBatchHeader {
    pub seq: u32,
    pub canvas_w: u16,
    pub canvas_h: u16,
    pub is_keyframe: bool,
    pub tile_count: u16,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DemoTileStats {
    pub solid_tiles: usize,
    pub lossless_tiles: usize,
    pub jpeg_tiles: usize,
}

/// Koduje pojedynczy prostokątny kafelek `(x, y, w, h)` z płótna RGB metodą hybrydową:
/// `SolidRgb` (3 B), bezstratną `ZlibSubRgb` (tekst/UI) lub `Jpeg` (zdjęcia/ruch).
#[allow(clippy::too_many_arguments)]
pub fn encode_single_tile(
    rgb: &[u8],
    canvas_w: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    force_lossy: bool,
    force_lossless: bool,
    jpeg_quality: u8,
    scratch: &mut Vec<u8>,
) -> Result<EncodedTile, SharedError> {
    if w == 0 || h == 0 || canvas_w == 0 || x.saturating_add(w) > canvas_w {
        return Err(SharedError::Serialization(
            "Nieprawidłowe wymiary kafelka TDT1".to_string(),
        ));
    }
    let src_stride = (canvas_w as usize).saturating_mul(3);
    let required_rows = (y as usize)
        .saturating_add(h as usize)
        .saturating_mul(src_stride);
    if required_rows > rgb.len() {
        return Err(SharedError::Serialization(
            "Kafelek TDT1 wykracza poza rozmiar płótna RGB".to_string(),
        ));
    }

    let tile_row_bytes = (w as usize) * 3;
    let total_bytes = tile_row_bytes * (h as usize);
    scratch.clear();
    scratch.reserve(total_bytes);

    let first_off = (y as usize) * src_stride + (x as usize) * 3;
    let first_px = [rgb[first_off], rgb[first_off + 1], rgb[first_off + 2]];
    let mut all_solid = true;
    let mut same_adj = 0usize;
    let mut total_adj = 0usize;

    for row_idx in 0..(h as usize) {
        let start = ((y as usize) + row_idx) * src_stride + (x as usize) * 3;
        let row = &rgb[start..start + tile_row_bytes];
        scratch.extend_from_slice(row);

        let mut prev_px = [row[0], row[1], row[2]];
        if all_solid && prev_px != first_px {
            all_solid = false;
        }
        for chunk in row.as_chunks::<3>().0.iter().skip(1) {
            let cur = *chunk;
            if all_solid && cur != first_px {
                all_solid = false;
            }
            total_adj += 1;
            if cur == prev_px {
                same_adj += 1;
            }
            prev_px = cur;
        }
    }

    let x_u16 = u16::try_from(x)
        .map_err(|_| SharedError::Serialization("Przepełnienie współrzędnej X TDT1".to_string()))?;
    let y_u16 = u16::try_from(y)
        .map_err(|_| SharedError::Serialization("Przepełnienie współrzędnej Y TDT1".to_string()))?;
    let w_u16 = u16::try_from(w)
        .map_err(|_| SharedError::Serialization("Przepełnienie szerokości TDT1".to_string()))?;
    let h_u16 = u16::try_from(h)
        .map_err(|_| SharedError::Serialization("Przepełnienie wysokości TDT1".to_string()))?;

    if all_solid {
        return Ok(EncodedTile {
            x: x_u16,
            y: y_u16,
            w: w_u16,
            h: h_u16,
            codec: CODEC_SOLID_RGB,
            data: vec![first_px[0], first_px[1], first_px[2]],
        });
    }

    let same_adj_pct = (same_adj * 100).checked_div(total_adj).unwrap_or(100);

    if force_lossless || (!force_lossy && same_adj_pct >= 35) {
        let mut filtered = Vec::with_capacity(total_bytes);
        for row in scratch.chunks_exact(tile_row_bytes) {
            filtered.extend_from_slice(&row[..3]);
            for i in 3..tile_row_bytes {
                filtered.push(row[i].wrapping_sub(row[i - 3]));
            }
        }
        let mut encoder = ZlibEncoder::new(Vec::with_capacity(1024), Compression::fast());
        encoder
            .write_all(&filtered)
            .map_err(|e| SharedError::Serialization(e.to_string()))?;
        let compressed = encoder
            .finish()
            .map_err(|e| SharedError::Serialization(e.to_string()))?;
        return Ok(EncodedTile {
            x: x_u16,
            y: y_u16,
            w: w_u16,
            h: h_u16,
            codec: CODEC_ZLIB_SUB_RGB,
            data: compressed,
        });
    }

    let mut jpeg_data = Vec::with_capacity(4096);
    let encoder = JpegEncoder::new_with_quality(&mut jpeg_data, jpeg_quality.clamp(45, 95));
    encoder
        .write_image(scratch, w, h, ExtendedColorType::Rgb8)
        .map_err(|e| SharedError::Serialization(e.to_string()))?;

    Ok(EncodedTile {
        x: x_u16,
        y: y_u16,
        w: w_u16,
        h: h_u16,
        codec: CODEC_JPEG_TILE,
        data: jpeg_data,
    })
}

/// Pakuje nagłówek `TDT1` (16 B) i listę zakodowanych kafelków do spójnego bufora binarnego.
pub fn pack_tile_batch(
    seq: u32,
    canvas_w: u16,
    canvas_h: u16,
    is_keyframe: bool,
    tiles: &[EncodedTile],
) -> Vec<u8> {
    let count = tiles.len().min(u16::MAX as usize);
    let body_hint: usize = tiles
        .iter()
        .take(count)
        .map(|t| 13usize.saturating_add(t.data.len()))
        .sum();
    let mut out = Vec::with_capacity(16 + body_hint);
    out.extend_from_slice(DEMO_TILE_MAGIC);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&canvas_w.to_le_bytes());
    out.extend_from_slice(&canvas_h.to_le_bytes());
    out.push(if is_keyframe { DEMO_FLAG_KEYFRAME } else { 0 });
    out.push(0);
    out.extend_from_slice(&(count as u16).to_le_bytes());

    for tile in tiles.iter().take(count) {
        out.extend_from_slice(&tile.x.to_le_bytes());
        out.extend_from_slice(&tile.y.to_le_bytes());
        out.extend_from_slice(&tile.w.to_le_bytes());
        out.extend_from_slice(&tile.h.to_le_bytes());
        out.push(tile.codec);
        let len_u32 = u32::try_from(tile.data.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len_u32.to_le_bytes());
        out.extend_from_slice(&tile.data);
    }
    out
}

/// Odczytuje i waliduje 16-bajtowy nagłówek paczki kafelków `TDT1`.
pub fn parse_tile_batch_header(payload: &[u8]) -> Result<DemoTileBatchHeader, String> {
    if payload.len() < 16 {
        return Err("Zbyt krótki nagłówek paczki TDT1".to_string());
    }
    if &payload[0..4] != DEMO_TILE_MAGIC {
        return Err("Nieprawidłowa sygnatura paczki TDT1".to_string());
    }
    let seq = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let canvas_w = u16::from_le_bytes([payload[8], payload[9]]);
    let canvas_h = u16::from_le_bytes([payload[10], payload[11]]);
    let flags = payload[12];
    let tile_count = u16::from_le_bytes([payload[14], payload[15]]);

    if canvas_w == 0
        || canvas_h == 0
        || (canvas_w as u32) > MAX_DEMO_CANVAS_DIM
        || (canvas_h as u32) > MAX_DEMO_CANVAS_DIM
    {
        return Err(format!(
            "Nieprawidłowe wymiary płótna TDT1: {canvas_w}x{canvas_h}"
        ));
    }

    Ok(DemoTileBatchHeader {
        seq,
        canvas_w,
        canvas_h,
        is_keyframe: (flags & DEMO_FLAG_KEYFRAME) != 0,
        tile_count,
    })
}

/// Dekoduje paczkę kafelków `TDT1` bezpośrednio do płótna BGRA (format GDI `32bpp BI_RGB`).
pub fn apply_tile_batch_to_bgra(
    payload: &[u8],
    canvas_w: &mut u32,
    canvas_h: &mut u32,
    bgra: &mut Vec<u8>,
) -> Result<DemoTileBatchHeader, String> {
    let hdr = parse_tile_batch_header(payload)?;
    let target_w = hdr.canvas_w as u32;
    let target_h = hdr.canvas_h as u32;
    let target_bgra_len = (target_w as usize) * (target_h as usize) * 4;

    if !hdr.is_keyframe
        && (*canvas_w != target_w || *canvas_h != target_h || bgra.len() != target_bgra_len)
    {
        return Err("Paczka delta TDT1 bez aktywnej ramki kluczowej".to_string());
    }

    if *canvas_w != target_w || *canvas_h != target_h || bgra.len() != target_bgra_len {
        *canvas_w = target_w;
        *canvas_h = target_h;
        bgra.resize(target_bgra_len, 0);
    }

    let bgra_stride = (target_w as usize) * 4;
    let mut offset = 16usize;
    let mut row_rgb_scratch = Vec::new();

    for _ in 0..hdr.tile_count {
        if offset + 13 > payload.len() {
            return Err("Obcięty nagłówek kafelka TDT1".to_string());
        }
        let tx = u16::from_le_bytes([payload[offset], payload[offset + 1]]) as u32;
        let ty = u16::from_le_bytes([payload[offset + 2], payload[offset + 3]]) as u32;
        let tw = u16::from_le_bytes([payload[offset + 4], payload[offset + 5]]) as u32;
        let th = u16::from_le_bytes([payload[offset + 6], payload[offset + 7]]) as u32;
        let codec = payload[offset + 8];
        let data_len = u32::from_le_bytes([
            payload[offset + 9],
            payload[offset + 10],
            payload[offset + 11],
            payload[offset + 12],
        ]) as usize;
        offset += 13;

        if tw == 0
            || th == 0
            || tx.saturating_add(tw) > target_w
            || ty.saturating_add(th) > target_h
        {
            return Err("Kafelek TDT1 wykracza poza granice płótna".to_string());
        }
        if offset.saturating_add(data_len) > payload.len() {
            return Err("Obcięte dane kafelka TDT1".to_string());
        }
        let tile_data = &payload[offset..offset + data_len];
        offset += data_len;

        match codec {
            CODEC_SOLID_RGB => {
                if tile_data.len() != 3 {
                    return Err("Nieprawidłowy rozmiar kafelka SolidRgb".to_string());
                }
                let px_bgra = [tile_data[2], tile_data[1], tile_data[0], 255];
                for row_idx in 0..(th as usize) {
                    let row_start = ((ty as usize) + row_idx) * bgra_stride + (tx as usize) * 4;
                    let dst = &mut bgra[row_start..row_start + (tw as usize) * 4];
                    for slot in dst.as_chunks_mut::<4>().0 {
                        slot.copy_from_slice(&px_bgra);
                    }
                }
            }
            CODEC_ZLIB_SUB_RGB => {
                let row_rgb_len = (tw as usize) * 3;
                let expected_len = row_rgb_len * (th as usize);
                let mut dec = ZlibDecoder::new(tile_data).take((expected_len as u64) + 1);
                let mut filtered = Vec::with_capacity(expected_len);
                dec.read_to_end(&mut filtered)
                    .map_err(|e| format!("Błąd dekompresji Zlib kafelka TDT1: {e}"))?;
                if filtered.len() != expected_len {
                    return Err(format!(
                        "Niezgodny rozmiar ZlibSubRgb kafelka TDT1: {} != {expected_len}",
                        filtered.len()
                    ));
                }
                row_rgb_scratch.resize(row_rgb_len, 0);
                for row_idx in 0..(th as usize) {
                    let src_row = &filtered[row_idx * row_rgb_len..(row_idx + 1) * row_rgb_len];
                    row_rgb_scratch[..3].copy_from_slice(&src_row[..3]);
                    for i in 3..row_rgb_len {
                        row_rgb_scratch[i] = src_row[i].wrapping_add(row_rgb_scratch[i - 3]);
                    }
                    let dst_start = ((ty as usize) + row_idx) * bgra_stride + (tx as usize) * 4;
                    let dst_row = &mut bgra[dst_start..dst_start + (tw as usize) * 4];
                    for (rgb_px, bgra_px) in row_rgb_scratch
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        bgra_px[0] = rgb_px[2];
                        bgra_px[1] = rgb_px[1];
                        bgra_px[2] = rgb_px[0];
                        bgra_px[3] = 255;
                    }
                }
            }
            CODEC_JPEG_TILE => {
                let img = image::load_from_memory_with_format(tile_data, ImageFormat::Jpeg)
                    .map_err(|e| format!("Błąd dekodowania JPEG kafelka TDT1: {e}"))?;
                let rgb_img = img.to_rgb8();
                if rgb_img.width() != tw || rgb_img.height() != th {
                    return Err("Niezgodne wymiary kafelka JPEG TDT1".to_string());
                }
                let raw = rgb_img.into_raw();
                let row_rgb_len = (tw as usize) * 3;
                for row_idx in 0..(th as usize) {
                    let src_row = &raw[row_idx * row_rgb_len..(row_idx + 1) * row_rgb_len];
                    let dst_start = ((ty as usize) + row_idx) * bgra_stride + (tx as usize) * 4;
                    let dst_row = &mut bgra[dst_start..dst_start + (tw as usize) * 4];
                    for (rgb_px, bgra_px) in src_row
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        bgra_px[0] = rgb_px[2];
                        bgra_px[1] = rgb_px[1];
                        bgra_px[2] = rgb_px[0];
                        bgra_px[3] = 255;
                    }
                }
            }
            other => {
                return Err(format!("Nieobsługiwany kodek kafelka TDT1: {other}"));
            }
        }
    }

    Ok(hdr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_tile_roundtrip() {
        let mut rgb = Vec::with_capacity(64 * 64 * 3);
        for _ in 0..(64 * 64) {
            rgb.extend_from_slice(&[18, 52, 86]);
        }
        let mut scratch = Vec::new();
        let tile = encode_single_tile(&rgb, 64, 0, 0, 64, 64, false, false, 88, &mut scratch)
            .expect("solid tile");
        assert_eq!(tile.codec, CODEC_SOLID_RGB);
        assert_eq!(tile.data, vec![18, 52, 86]);

        let batch = pack_tile_batch(1, 64, 64, true, &[tile]);
        let mut cw = 0;
        let mut ch = 0;
        let mut bgra = Vec::new();
        let hdr = apply_tile_batch_to_bgra(&batch, &mut cw, &mut ch, &mut bgra).expect("decode");
        assert_eq!((cw, ch), (64, 64));
        assert!(hdr.is_keyframe);
        assert_eq!(&bgra[0..4], &[86, 52, 18, 255]);
        assert_eq!(&bgra[bgra.len() - 4..], &[86, 52, 18, 255]);
    }

    #[test]
    fn lossless_ui_tile_is_bit_exact() {
        // Biały dokument z 1-pikselowym czerwonym i czarnym tekstem
        let w = 64u32;
        let h = 64u32;
        let mut rgb = vec![255u8; (w * h * 3) as usize];
        for y in 10..20u32 {
            for x in 8..50u32 {
                let off = ((y * w + x) * 3) as usize;
                if (x + y) % 5 == 0 {
                    rgb[off] = 220;
                    rgb[off + 1] = 30;
                    rgb[off + 2] = 45;
                }
            }
        }
        let mut scratch = Vec::new();
        let tile = encode_single_tile(&rgb, w, 0, 0, w, h, false, false, 88, &mut scratch)
            .expect("lossless ui");
        assert_eq!(tile.codec, CODEC_ZLIB_SUB_RGB);

        let batch = pack_tile_batch(2, w as u16, h as u16, true, &[tile]);
        let mut cw = 0;
        let mut ch = 0;
        let mut bgra = Vec::new();
        apply_tile_batch_to_bgra(&batch, &mut cw, &mut ch, &mut bgra).expect("apply");
        for i in 0..((w * h) as usize) {
            assert_eq!(bgra[i * 4 + 2], rgb[i * 3]);
            assert_eq!(bgra[i * 4 + 1], rgb[i * 3 + 1]);
            assert_eq!(bgra[i * 4], rgb[i * 3 + 2]);
            assert_eq!(bgra[i * 4 + 3], 255);
        }
    }

    #[test]
    fn jpeg_photo_tile_roundtrip() {
        let w = 64u32;
        let h = 64u32;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                rgb.push(((x * 4) % 255) as u8);
                rgb.push(((y * 4) % 255) as u8);
                rgb.push((((x ^ y) * 3) % 255) as u8);
            }
        }
        let mut scratch = Vec::new();
        let tile = encode_single_tile(&rgb, w, 0, 0, w, h, false, false, 88, &mut scratch)
            .expect("photo jpeg");
        assert_eq!(tile.codec, CODEC_JPEG_TILE);

        let batch = pack_tile_batch(3, w as u16, h as u16, true, &[tile]);
        let mut cw = 0;
        let mut ch = 0;
        let mut bgra = Vec::new();
        apply_tile_batch_to_bgra(&batch, &mut cw, &mut ch, &mut bgra).expect("apply jpeg");
        assert_eq!(bgra.len(), (w * h * 4) as usize);
        assert_eq!(bgra[bgra.len() - 1], 255);
    }

    #[test]
    fn incremental_delta_updates_only_dirty_tile() {
        let w = 128u32;
        let h = 64u32;
        let rgb_full = vec![240u8; (w * h * 3) as usize];
        let mut scratch = Vec::new();
        let t0 = encode_single_tile(&rgb_full, w, 0, 0, 64, 64, false, true, 90, &mut scratch)
            .expect("t0");
        let t1 = encode_single_tile(&rgb_full, w, 64, 0, 64, 64, false, true, 90, &mut scratch)
            .expect("t1");
        let keyframe = pack_tile_batch(1, 128, 64, true, &[t0, t1]);

        let mut cw = 0;
        let mut ch = 0;
        let mut bgra = Vec::new();
        apply_tile_batch_to_bgra(&keyframe, &mut cw, &mut ch, &mut bgra).expect("key");

        let mut rgb_delta = rgb_full;
        for y in 0..h {
            for x in 64..128 {
                let off = ((y * w + x) * 3) as usize;
                rgb_delta[off] = 10;
                rgb_delta[off + 1] = 20;
                rgb_delta[off + 2] = 30;
            }
        }
        let dirty = encode_single_tile(&rgb_delta, w, 64, 0, 64, 64, false, true, 90, &mut scratch)
            .expect("dirty");
        let delta = pack_tile_batch(2, 128, 64, false, &[dirty]);
        let hdr = apply_tile_batch_to_bgra(&delta, &mut cw, &mut ch, &mut bgra).expect("delta");
        assert!(!hdr.is_keyframe);
        // Lewy kafelek pozostał bez zmian (240, 240, 240), prawy zaktualizowany na [30, 20, 10, 255]
        assert_eq!(&bgra[0..4], &[240, 240, 240, 255]);
        assert_eq!(&bgra[64 * 4..64 * 4 + 4], &[30, 20, 10, 255]);
    }

    #[test]
    fn rejects_corrupted_and_oob_batches() {
        let mut cw = 0;
        let mut ch = 0;
        let mut bgra = Vec::new();
        assert!(apply_tile_batch_to_bgra(b"BAD!", &mut cw, &mut ch, &mut bgra).is_err());

        // Delta bez keyframe musi być odrzucona
        let fake_delta = pack_tile_batch(1, 64, 64, false, &[]);
        assert!(apply_tile_batch_to_bgra(&fake_delta, &mut cw, &mut ch, &mut bgra).is_err());

        // Kafelek wychodzący poza płótno
        let oob_tile = EncodedTile {
            x: 60,
            y: 0,
            w: 16,
            h: 16,
            codec: CODEC_SOLID_RGB,
            data: vec![1, 2, 3],
        };
        let bad_batch = pack_tile_batch(2, 64, 64, true, &[oob_tile]);
        assert!(apply_tile_batch_to_bgra(&bad_batch, &mut cw, &mut ch, &mut bgra).is_err());
    }
}
