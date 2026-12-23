//! Wspólny proceduralny rasteryzator ikon v8 (monogram „T”) 4×4 SSAA
//! oraz generator wielorozmiarowych plików `.ico` (DIB bottom-up BGRA + maska AND).
//! Używany przez `crates/server/build.rs`, `crates/agent/build.rs` i `crates/server/src/tray.rs`.

/// Wariant kolorystyczny ikony aplikacji.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconVariant {
    /// Panel Nauczyciela (`#0F172A -> #1D4ED8 -> #4F46E5`, poświata `#38BDF8`, iskra `#34D399`).
    Teacher,
    /// Agent Ucznia (`#064E3B -> #059669 -> #10B981`, poświata `#2DD4BF`, iskra `#FCD34D`).
    Student,
}

#[derive(Clone, Copy)]
struct IconPalette {
    c0: [f32; 3],
    c1: [f32; 3],
    c2: [f32; 3],
    glow: [f32; 3],
    tile: [f32; 3],
    tile_alpha: f32,
    spark: [u8; 3],
}

impl IconVariant {
    fn palette(self) -> IconPalette {
        match self {
            IconVariant::Teacher => IconPalette {
                c0: [15.0, 23.0, 42.0],
                c1: [29.0, 78.0, 216.0],
                c2: [79.0, 70.0, 229.0],
                glow: [56.0, 189.0, 248.0],
                tile: [56.0, 189.0, 248.0],
                tile_alpha: 0.85,
                spark: [52, 211, 153],
            },
            IconVariant::Student => IconPalette {
                c0: [6.0, 78.0, 59.0],
                c1: [5.0, 150.0, 105.0],
                c2: [16.0, 185.0, 129.0],
                glow: [45.0, 212.0, 191.0],
                tile: [94.0, 234.0, 212.0],
                tile_alpha: 0.82,
                spark: [252, 211, 77],
            },
        }
    }
}

fn in_rounded_rect(x: f32, y: f32, left: f32, top: f32, width: f32, height: f32, r: f32) -> bool {
    let right = left + width;
    let bottom = top + height;
    if x < left || x > right || y < top || y > bottom {
        return false;
    }
    let cx = if x < left + r {
        left + r
    } else if x > right - r {
        right - r
    } else {
        return true;
    };
    let cy = if y < top + r {
        top + r
    } else if y > bottom - r {
        bottom - r
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn sample_icon_rgba(sx: f32, sy: f32, variant: IconVariant) -> [u8; 4] {
    if !in_rounded_rect(sx, sy, 2.0, 2.0, 60.0, 60.0, 16.0) {
        return [0, 0, 0, 0];
    }

    let p = variant.palette();
    let t = ((sx + sy - 4.0) / 120.0).clamp(0.0, 1.0);
    let (mut r, mut g, mut b) = if t < 0.5 {
        let u = t * 2.0;
        (
            p.c0[0] + (p.c1[0] - p.c0[0]) * u,
            p.c0[1] + (p.c1[1] - p.c0[1]) * u,
            p.c0[2] + (p.c1[2] - p.c0[2]) * u,
        )
    } else {
        let u = (t - 0.5) * 2.0;
        (
            p.c1[0] + (p.c2[0] - p.c1[0]) * u,
            p.c1[1] + (p.c2[1] - p.c1[1]) * u,
            p.c1[2] + (p.c2[2] - p.c1[2]) * u,
        )
    };

    let blend = |base: f32, tr: f32, a: f32| base * (1.0 - a) + tr * a;

    // Radialna poświata w prawym górnym rogu
    let gx = sx - 52.5;
    let gy = sy - 11.5;
    let gdist = (gx * gx + gy * gy).sqrt();
    let glow = (1.0 - (gdist / 36.0)).clamp(0.0, 1.0);
    if glow > 0.0 {
        let a = glow * glow * 0.42;
        r = blend(r, p.glow[0], a);
        g = blend(g, p.glow[1], a);
        b = blend(b, p.glow[2], a);
    }

    // Subtelny szklany obrys 1.2px
    if !in_rounded_rect(sx, sy, 3.2, 3.2, 57.6, 57.6, 14.8) {
        r = blend(r, 255.0, 0.26);
        g = blend(g, 255.0, 0.26);
        b = blend(b, 255.0, 0.26);
    }

    // Rzeźbiarski monogram „T” w czystej bieli
    if in_rounded_rect(sx, sy, 14.0, 15.0, 36.0, 9.0, 4.5)
        || in_rounded_rect(sx, sy, 26.5, 23.0, 11.0, 27.0, 4.5)
    {
        return [255, 255, 255, 255];
    }

    // Lewa płytka akcentująca
    if in_rounded_rect(sx, sy, 14.0, 30.0, 8.5, 12.0, 3.0) {
        r = blend(r, p.tile[0], p.tile_alpha);
        g = blend(g, p.tile[1], p.tile_alpha);
        b = blend(b, p.tile[2], p.tile_alpha);
    }

    // Prawa iskra + halo
    let dx = sx - 46.0;
    let dy = sy - 36.0;
    let d2 = dx * dx + dy * dy;
    if d2 <= 4.8 * 4.8 {
        return [p.spark[0], p.spark[1], p.spark[2], 255];
    }
    if d2 <= 7.5 * 7.5 {
        r = blend(r, p.spark[0] as f32, 0.28);
        g = blend(g, p.spark[1] as f32, 0.28);
        b = blend(b, p.spark[2] as f32, 0.28);
    }

    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        255,
    ]
}

/// Renderuje ikonę w formacie top-down BGRA z 4×4 SSAA.
pub fn render_icon_bgra_top_down(size: usize, variant: IconVariant) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(size * size * 4);
    let offsets = [0.125_f32, 0.375_f32, 0.625_f32, 0.875_f32];
    let scale = 64.0 / (size as f32);
    let samples_total = (offsets.len() * offsets.len()) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;
            let mut opaque_samples = 0.0_f32;
            for &oy in &offsets {
                for &ox in &offsets {
                    let sx = (x as f32 + ox) * scale;
                    let sy = (y as f32 + oy) * scale;
                    let [r, g, b, a] = sample_icon_rgba(sx, sy, variant);
                    if a > 0 {
                        sum_r += r as f32;
                        sum_g += g as f32;
                        sum_b += b as f32;
                        sum_a += a as f32;
                        opaque_samples += 1.0;
                    }
                }
            }
            if opaque_samples > 0.0 {
                let b = (sum_b / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let g = (sum_g / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let r = (sum_r / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let a = (sum_a / samples_total).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[b, g, r, a]);
            } else {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    out
}

fn build_ico_dib_image(size: usize, variant: IconVariant) -> Vec<u8> {
    let top_down_bgra = render_icon_bgra_top_down(size, variant);
    let xor_len = size * size * 4;
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_len = size * and_row_bytes;
    let mut dib = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(xor_len as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up XOR pixels (BGRA)
    for y in (0..size).rev() {
        let row_start = y * size * 4;
        dib.extend_from_slice(&top_down_bgra[row_start..row_start + size * 4]);
    }
    // Bottom-up 1bpp AND mask (DWORD-aligned)
    let mut row = vec![0u8; and_row_bytes];
    for y in (0..size).rev() {
        row.fill(0);
        for x in 0..size {
            let alpha = top_down_bgra[(y * size + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

/// Buduje wielorozmiarowy plik `.ico` (DIB) dla podanych wymiarów i wariantu ikony.
pub fn build_multi_size_ico(sizes: &[usize], variant: IconVariant) -> Vec<u8> {
    let entries: Vec<(usize, Vec<u8>)> = sizes
        .iter()
        .map(|&s| (s, build_ico_dib_image(s, variant)))
        .collect();
    let dir_bytes = 6 + 16 * entries.len();
    let total_dib: usize = entries.iter().map(|(_, d)| d.len()).sum();
    let mut ico = Vec::with_capacity(dir_bytes + total_dib);

    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut offset = dir_bytes;
    for (size, dib) in &entries {
        let dim_byte = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim_byte);
        ico.push(dim_byte);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += dib.len();
    }

    for (_, dib) in entries {
        ico.extend_from_slice(&dib);
    }
    ico
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_both_variants_with_transparent_corners_and_white_monogram() {
        for variant in [IconVariant::Teacher, IconVariant::Student] {
            let bgra = render_icon_bgra_top_down(32, variant);
            assert_eq!(bgra.len(), 32 * 32 * 4);
            // Lewy górny róg jest przezroczysty
            assert_eq!(bgra[3], 0);
            // Środek górnej belki litery „T” (około x=16, y=9) jest biały
            let center_idx = (9 * 32 + 16) * 4;
            assert_eq!(&bgra[center_idx..center_idx + 4], &[255, 255, 255, 255]);
        }
    }

    #[test]
    fn builds_valid_ico_header() {
        let ico = build_multi_size_ico(&[16, 32], IconVariant::Teacher);
        assert!(ico.len() > 6 + 32);
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 2, 0]);
    }
}
