/// Bazowa szerokość/wysokość kursora w Windows 10/11 dopasowana do systemowego rozmiaru 5 (`32 + (5 - 1) * 16 = 96 px`).
pub const CURSOR_POLICY_BASE_PX: u32 = 96;
/// Wartość `CursorSize` zapisywana w `Software\Microsoft\Accessibility` (spójna z bazą 96 px w Windows).
pub const CURSOR_ACCESSIBILITY_SIZE_POLICY: u32 = 5;
/// Wartość `CursorType` dla czarnego kursora w `Software\Microsoft\Accessibility` (1 = Czarny).
pub const CURSOR_ACCESSIBILITY_TYPE_BLACK: u32 = 1;
/// Nazwa schematu kursorów przypięta w `Control Panel\Cursors`.
pub const TABLICA_BLACK_CURSOR_SCHEME_NAME: &str = "Tablica Black";

/// Wszystkie 17 ról kursorów Windows zapisywanych w `HKCU\Control Panel\Cursors`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorRole {
    Arrow,
    Help,
    AppStarting,
    Wait,
    Crosshair,
    IBeam,
    NWPen,
    No,
    SizeNS,
    SizeWE,
    SizeNWSE,
    SizeNESW,
    SizeAll,
    UpArrow,
    Hand,
    Pin,
    Person,
}

impl CursorRole {
    pub const ALL: [CursorRole; 17] = [
        CursorRole::Arrow,
        CursorRole::Help,
        CursorRole::AppStarting,
        CursorRole::Wait,
        CursorRole::Crosshair,
        CursorRole::IBeam,
        CursorRole::NWPen,
        CursorRole::No,
        CursorRole::SizeNS,
        CursorRole::SizeWE,
        CursorRole::SizeNWSE,
        CursorRole::SizeNESW,
        CursorRole::SizeAll,
        CursorRole::UpArrow,
        CursorRole::Hand,
        CursorRole::Pin,
        CursorRole::Person,
    ];

    /// Nazwa wartości rejestru w `Control Panel\Cursors`.
    pub const fn registry_value_name(self) -> &'static str {
        match self {
            CursorRole::Arrow => "Arrow",
            CursorRole::Help => "Help",
            CursorRole::AppStarting => "AppStarting",
            CursorRole::Wait => "Wait",
            CursorRole::Crosshair => "Crosshair",
            CursorRole::IBeam => "IBeam",
            CursorRole::NWPen => "NWPen",
            CursorRole::No => "No",
            CursorRole::SizeNS => "SizeNS",
            CursorRole::SizeWE => "SizeWE",
            CursorRole::SizeNWSE => "SizeNWSE",
            CursorRole::SizeNESW => "SizeNESW",
            CursorRole::SizeAll => "SizeAll",
            CursorRole::UpArrow => "UpArrow",
            CursorRole::Hand => "Hand",
            CursorRole::Pin => "Pin",
            CursorRole::Person => "Person",
        }
    }

    /// Nazwa pliku `.cur` generowanego dla danej roli (dopasowanego do rozmiaru 5 / 96 px).
    pub const fn black_filename(self) -> &'static str {
        match self {
            CursorRole::Arrow => "arrow_b12.cur",
            CursorRole::Help => "help_b12.cur",
            CursorRole::AppStarting => "appstarting_b12.cur",
            CursorRole::Wait => "wait_b12.cur",
            CursorRole::Crosshair => "cross_b12.cur",
            CursorRole::IBeam => "ibeam_b12.cur",
            CursorRole::NWPen => "pen_b12.cur",
            CursorRole::No => "no_b12.cur",
            CursorRole::SizeNS => "sizens_b12.cur",
            CursorRole::SizeWE => "sizewe_b12.cur",
            CursorRole::SizeNWSE => "sizenwse_b12.cur",
            CursorRole::SizeNESW => "sizenesw_b12.cur",
            CursorRole::SizeAll => "sizeall_b12.cur",
            CursorRole::UpArrow => "uparrow_b12.cur",
            CursorRole::Hand => "hand_b12.cur",
            CursorRole::Pin => "pin_b12.cur",
            CursorRole::Person => "person_b12.cur",
        }
    }

    /// Zwraca domyślny plik kursora `Windows Aero` w `%SystemRoot%\cursors` (przy odblokowaniu).
    pub const fn default_aero_filename(self) -> &'static str {
        match self {
            CursorRole::Arrow => "aero_arrow.cur",
            CursorRole::Help => "aero_helpsel.cur",
            CursorRole::AppStarting => "aero_working.ani",
            CursorRole::Wait => "aero_busy.ani",
            CursorRole::Crosshair => "",
            CursorRole::IBeam => "",
            CursorRole::NWPen => "aero_pen.cur",
            CursorRole::No => "aero_unavail.cur",
            CursorRole::SizeNS => "aero_ns.cur",
            CursorRole::SizeWE => "aero_ew.cur",
            CursorRole::SizeNWSE => "aero_nwse.cur",
            CursorRole::SizeNESW => "aero_nesw.cur",
            CursorRole::SizeAll => "aero_move.cur",
            CursorRole::UpArrow => "aero_up.cur",
            CursorRole::Hand => "aero_link.cur",
            CursorRole::Pin => "aero_pin.cur",
            CursorRole::Person => "aero_person.cur",
        }
    }

    /// Identyfikator zasobu systemowego Win32 (`OCR_*`) dla `SetSystemCursor`.
    pub const fn ocr_system_id(self) -> Option<u32> {
        match self {
            CursorRole::Arrow => Some(32_512),
            CursorRole::IBeam => Some(32_513),
            CursorRole::Wait => Some(32_514),
            CursorRole::Crosshair => Some(32_515),
            CursorRole::UpArrow => Some(32_516),
            CursorRole::SizeNWSE => Some(32_642),
            CursorRole::SizeNESW => Some(32_643),
            CursorRole::SizeWE => Some(32_644),
            CursorRole::SizeNS => Some(32_645),
            CursorRole::SizeAll => Some(32_646),
            CursorRole::No => Some(32_648),
            CursorRole::Hand => Some(32_649),
            CursorRole::AppStarting => Some(32_650),
            CursorRole::Help | CursorRole::NWPen | CursorRole::Pin | CursorRole::Person => None,
        }
    }

    /// Zwraca znormalizowany hotspot `(hx, hy)` w przestrzeni `0.0..1.0`.
    pub const fn normalized_hotspot(self) -> (f32, f32) {
        match self {
            CursorRole::Arrow
            | CursorRole::Help
            | CursorRole::AppStarting
            | CursorRole::NWPen
            | CursorRole::Pin
            | CursorRole::Person => (0.03, 0.02),
            CursorRole::Hand => (0.36, 0.14),
            CursorRole::UpArrow => (0.50, 0.20),
            CursorRole::Wait
            | CursorRole::Crosshair
            | CursorRole::IBeam
            | CursorRole::No
            | CursorRole::SizeNS
            | CursorRole::SizeWE
            | CursorRole::SizeNWSE
            | CursorRole::SizeNESW
            | CursorRole::SizeAll => (0.50, 0.50),
        }
    }
}

/// Generuje elegancką granatową tapetę 24-bit BMP w czystym Rust (bez zewnętrznych bibliotek).
/// Format BMP bottom-up gwarantuje pełną zgodność z `SystemParametersInfoW(SPI_SETDESKWALLPAPER)`.
pub fn build_navy_wallpaper_bmp(width: u32, height: u32) -> Vec<u8> {
    let w = width.clamp(16, 3840);
    let h = height.clamp(16, 2160);
    let raw_row = (w as usize) * 3;
    let row_stride = (raw_row + 3) & !3;
    let pixel_bytes = row_stride * (h as usize);
    let total_bytes = 54 + pixel_bytes;

    let mut bmp = Vec::with_capacity(total_bytes);
    // BITMAPFILEHEADER (14 B)
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(total_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 B)
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(w as i32).to_le_bytes());
    bmp.extend_from_slice(&(h as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes()); // ~72 DPI
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());

    bmp.resize(total_bytes, 0);

    // Macierz Bayera 4x4 do miękkiego rozproszenia przejść gradientu (brak pasmowania)
    const BAYER: [f32; 16] = [
        -0.46875, 0.03125, -0.34375, 0.15625, 0.28125, -0.21875, 0.40625, -0.09375, -0.28125,
        0.21875, -0.40625, 0.09375, 0.46875, -0.03125, 0.34375, -0.15625,
    ];

    let wf = (w - 1).max(1) as f32;
    let hf = (h - 1).max(1) as f32;
    let glow_cx = 0.78_f32;
    let glow_cy = 0.22_f32;

    for row in 0..(h as usize) {
        // W BMP dodatnia wysokość oznacza kolejność od dolnego wiersza ku górze.
        let y_top = (h as usize - 1) - row;
        let ny = (y_top as f32) / hf;
        let row_off = 54 + row * row_stride;

        for x in 0..(w as usize) {
            let nx = (x as f32) / wf;
            let t = (0.62 * nx + 0.38 * ny).clamp(0.0, 1.0);

            // Bazowy gradient granatowy: #0B162C -> #132A52 -> #1B3B73
            let (mut r, mut g, mut b) = if t < 0.55 {
                let u = t / 0.55;
                (11.0 + 8.0 * u, 22.0 + 20.0 * u, 44.0 + 38.0 * u)
            } else {
                let u = (t - 0.55) / 0.45;
                (19.0 + 8.0 * u, 42.0 + 17.0 * u, 82.0 + 33.0 * u)
            };

            // Subtelna poświata szafirowa w prawym górnym obszarze
            let dx = (nx - glow_cx) * 1.45;
            let dy = ny - glow_cy;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq < 0.65 {
                let glow = ((0.65 - dist_sq) / 0.65).powi(2);
                r += 24.0 * glow;
                g += 52.0 * glow;
                b += 96.0 * glow;
            }

            // Delikatne przyciemnienie dolnych rogów
            let vig = ((nx - 0.5).powi(2) + (ny - 0.45).powi(2)) * 0.22;
            r *= 1.0 - vig;
            g *= 1.0 - vig;
            b *= 1.0 - vig;

            let dither = BAYER[((y_top & 3) << 2) | (x & 3)] * 0.75;
            let off = row_off + x * 3;
            bmp[off] = (b + dither).round().clamp(0.0, 255.0) as u8;
            bmp[off + 1] = (g + dither).round().clamp(0.0, 255.0) as u8;
            bmp[off + 2] = (r + dither).round().clamp(0.0, 255.0) as u8;
        }
    }

    bmp
}

/// Buduje wielorozdzielczościowy binarny plik `.cur` (`96×96` + `144×144` + `192×192`, identycznie jak systemowe `arrow_eoa.cur` dla rozmiaru 5)
/// dla czarnego kursora z kontrastowym białym obrysem i precyzyjnym hotspotem.
pub fn build_black_cursor_cur_bytes(role: CursorRole) -> Vec<u8> {
    let sizes = [CURSOR_POLICY_BASE_PX, 144u32, 192u32];
    let header_bytes = 6 + sizes.len() * 16;

    let mut frames = Vec::with_capacity(sizes.len());
    for size in sizes {
        frames.push(build_single_cur_image_blob(role, size));
    }

    let total_size = header_bytes
        + frames
            .iter()
            .map(|(_, _, _, blob)| blob.len())
            .sum::<usize>();
    let mut out = Vec::with_capacity(total_size);

    // ICONDIR (idReserved=0, idType=2 -> CURSOR, idCount=2)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(frames.len() as u16).to_le_bytes());

    let mut next_offset = header_bytes as u32;
    for (size, hx, hy, blob) in &frames {
        let dim_byte = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim_byte);
        out.push(dim_byte);
        out.push(0u8); // bColorCount
        out.push(0u8); // bReserved
        out.extend_from_slice(&hx.to_le_bytes()); // wPlanes = hotspot X
        out.extend_from_slice(&hy.to_le_bytes()); // wBitCount = hotspot Y
        out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&next_offset.to_le_bytes());
        next_offset = next_offset.saturating_add(blob.len() as u32);
    }

    for (_, _, _, blob) in frames {
        out.extend_from_slice(&blob);
    }

    out
}

fn build_single_cur_image_blob(role: CursorRole, size: u32) -> (u32, u16, u16, Vec<u8>) {
    let s = size.max(32) as usize;
    let xor_bytes = s * s * 4;
    let and_stride = s.div_ceil(32) * 4;
    let and_bytes = and_stride * s;
    let mut blob = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 B, biHeight = 2 * s)
    blob.extend_from_slice(&40u32.to_le_bytes());
    blob.extend_from_slice(&(s as i32).to_le_bytes());
    blob.extend_from_slice(&((s * 2) as i32).to_le_bytes());
    blob.extend_from_slice(&1u16.to_le_bytes());
    blob.extend_from_slice(&32u16.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    blob.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes());
    blob.extend_from_slice(&0i32.to_le_bytes());
    blob.extend_from_slice(&0i32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());

    let header_len = blob.len();
    blob.resize(header_len + xor_bytes + and_bytes, 0);

    let (hx_norm, hy_norm) = role.normalized_hotspot();
    let hx = ((hx_norm * (s as f32 - 1.0)).round() as u16).min((s - 1) as u16);
    let hy = ((hy_norm * (s as f32 - 1.0)).round() as u16).min((s - 1) as u16);

    // Próbkowanie z 2x2 subpixel AA na wiersze bottom-up
    let inv_s = 1.0 / (s as f32);
    let sub_offsets = [0.25_f32, 0.75_f32];
    let and_base = header_len + xor_bytes;

    for row in 0..s {
        let y_top = (s - 1) - row;
        let xor_row_off = header_len + row * s * 4;
        let and_row_off = and_base + row * and_stride;

        for x in 0..s {
            let mut sum_fill = 0.0_f32;
            let mut sum_outline = 0.0_f32;

            for &oy in &sub_offsets {
                for &ox in &sub_offsets {
                    let u = ((x as f32) + ox) * inv_s;
                    let v = ((y_top as f32) + oy) * inv_s;
                    match sample_cursor_pixel(role, u, v) {
                        SampleTone::BlackFill => sum_fill += 1.0,
                        SampleTone::WhiteOutline => sum_outline += 1.0,
                        SampleTone::Transparent => {}
                    }
                }
            }

            let cov = (sum_fill + sum_outline) * 0.25;
            if cov > 0.01 {
                let white_ratio = sum_outline / (sum_fill + sum_outline);
                // Czarny korpus #080808, biały obrys #FFFFFF (premultiplied względem alpha dla płynnych krawędzi)
                let base_luma = 8.0 * (1.0 - white_ratio) + 255.0 * white_ratio;
                let a = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
                let premul = (base_luma * cov).round().clamp(0.0, 255.0) as u8;
                let px_off = xor_row_off + x * 4;
                blob[px_off] = premul;
                blob[px_off + 1] = premul;
                blob[px_off + 2] = premul;
                blob[px_off + 3] = a;
                // Bit maski AND = 0 (nieprzezroczysty / kompozytowany z kanału Alpha)
            } else {
                // Bit maski AND = 1 (w pełni przezroczyste tło)
                blob[and_row_off + (x / 8)] |= 0x80 >> (x % 8);
            }
        }
    }

    (size, hx, hy, blob)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleTone {
    Transparent,
    BlackFill,
    WhiteOutline,
}

#[inline]
fn dist_point_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-8 {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0);
    let qx = ax + t * abx;
    let qy = ay + t * aby;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

#[inline]
fn point_in_polygon(px: f32, py: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        let intersect = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / ((yj - yi) + if yj == yi { 1e-6 } else { 0.0 }) + xi);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn polygon_sdf_sample(px: f32, py: f32, pts: &[(f32, f32)], outline_w: f32) -> SampleTone {
    let inside = point_in_polygon(px, py, pts);
    let mut min_d = f32::MAX;
    for i in 0..pts.len() {
        let (ax, ay) = pts[i];
        let (bx, by) = pts[(i + 1) % pts.len()];
        let d = dist_point_to_segment(px, py, ax, ay, bx, by);
        if d < min_d {
            min_d = d;
        }
    }
    if min_d <= outline_w {
        SampleTone::WhiteOutline
    } else if inside {
        SampleTone::BlackFill
    } else {
        SampleTone::Transparent
    }
}

#[inline]
fn stroke_sdf_sample(dist: f32, fill_half_w: f32, outline_w: f32) -> SampleTone {
    if dist <= fill_half_w {
        SampleTone::BlackFill
    } else if dist <= fill_half_w + outline_w {
        SampleTone::WhiteOutline
    } else {
        SampleTone::Transparent
    }
}

#[inline]
fn merge_tones(a: SampleTone, b: SampleTone) -> SampleTone {
    match (a, b) {
        (SampleTone::BlackFill, _) | (_, SampleTone::BlackFill) => SampleTone::BlackFill,
        (SampleTone::WhiteOutline, _) | (_, SampleTone::WhiteOutline) => SampleTone::WhiteOutline,
        _ => SampleTone::Transparent,
    }
}

fn arrow_polygon(scale: f32, ox: f32, oy: f32) -> [(f32, f32); 7] {
    [
        (ox + 0.03 * scale, oy + 0.02 * scale),
        (ox + 0.03 * scale, oy + 0.51 * scale),
        (ox + 0.16 * scale, oy + 0.39 * scale),
        (ox + 0.25 * scale, oy + 0.57 * scale),
        (ox + 0.33 * scale, oy + 0.53 * scale),
        (ox + 0.24 * scale, oy + 0.36 * scale),
        (ox + 0.40 * scale, oy + 0.36 * scale),
    ]
}

fn hourglass_sample(u: f32, v: f32, cx: f32, cy: f32, r: f32, outline: f32) -> SampleTone {
    let dx = (u - cx) / r;
    let dy = (v - cy) / r;
    let top_bar = dx.abs() <= 0.68 && (dy + 0.82).abs() <= 0.14;
    let bot_bar = dx.abs() <= 0.68 && (dy - 0.82).abs() <= 0.14;
    let glass = dy.abs() <= 0.76 && dx.abs() <= (0.14 + 0.50 * (dy.abs() / 0.76));
    let inside = top_bar || bot_bar || glass;
    if inside {
        let on_edge = (top_bar && ((dy + 0.82).abs() > 0.05 || dx.abs() > 0.55))
            || (bot_bar && ((dy - 0.82).abs() > 0.05 || dx.abs() > 0.55))
            || (glass && dx.abs() > (0.14 + 0.50 * (dy.abs() / 0.76)) - outline * 2.2);
        if on_edge {
            SampleTone::WhiteOutline
        } else {
            SampleTone::BlackFill
        }
    } else {
        let top_out = dx.abs() <= 0.78 && (dy + 0.82).abs() <= 0.24;
        let bot_out = dx.abs() <= 0.78 && (dy - 0.82).abs() <= 0.24;
        let glass_out = dy.abs() <= 0.84 && dx.abs() <= (0.24 + 0.52 * (dy.abs() / 0.76));
        if top_out || bot_out || glass_out {
            SampleTone::WhiteOutline
        } else {
            SampleTone::Transparent
        }
    }
}

fn sample_double_arrow_line(
    u: f32,
    v: f32,
    (ax, ay): (f32, f32),
    (bx, by): (f32, f32),
    half_w: f32,
    outline: f32,
) -> SampleTone {
    let dx = bx - ax;
    let dy = by - ay;
    let len = (dx * dx + dy * dy).sqrt().max(1e-5);
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let head_len = 0.12_f32;
    let head_w = 0.10_f32;

    let shaft = dist_point_to_segment(
        u,
        v,
        ax + ux * (head_len * 0.65),
        ay + uy * (head_len * 0.65),
        bx - ux * (head_len * 0.65),
        by - uy * (head_len * 0.65),
    );
    let shaft_tone = stroke_sdf_sample(shaft, half_w, outline);

    let head_a = [
        (ax, ay),
        (
            ax + ux * head_len + px * head_w,
            ay + uy * head_len + py * head_w,
        ),
        (
            ax + ux * head_len - px * head_w,
            ay + uy * head_len - py * head_w,
        ),
    ];
    let head_b = [
        (bx, by),
        (
            bx - ux * head_len + px * head_w,
            by - uy * head_len + py * head_w,
        ),
        (
            bx - ux * head_len - px * head_w,
            by - uy * head_len - py * head_w,
        ),
    ];
    let tone_a = polygon_sdf_sample(u, v, &head_a, outline);
    let tone_b = polygon_sdf_sample(u, v, &head_b, outline);
    merge_tones(shaft_tone, merge_tones(tone_a, tone_b))
}

fn sample_cursor_pixel(role: CursorRole, u: f32, v: f32) -> SampleTone {
    let outline = 0.024_f32;
    let fill_w = 0.024_f32;

    match role {
        CursorRole::Arrow => {
            let pts = arrow_polygon(1.0, 0.0, 0.0);
            polygon_sdf_sample(u, v, &pts, outline)
        }
        CursorRole::AppStarting => {
            let pts = arrow_polygon(0.90, 0.0, 0.0);
            let arrow = polygon_sdf_sample(u, v, &pts, outline);
            let hg = hourglass_sample(u, v, 0.52, 0.56, 0.15, outline * 0.75);
            merge_tones(arrow, hg)
        }
        CursorRole::Help => {
            let pts = arrow_polygon(0.90, 0.0, 0.0);
            let arrow = polygon_sdf_sample(u, v, &pts, outline);
            // Kontrastowa plakietka ze znakiem zapytania obok strzałki
            let bx = 0.52_f32;
            let by = 0.56_f32;
            let q_dist = ((u - bx).powi(2) + (v - by).powi(2)).sqrt();
            let q_badge = stroke_sdf_sample(q_dist, 0.13, outline * 0.9);
            let q_arc = ((u - bx).powi(2) + (v - (by - 0.03)).powi(2)).sqrt();
            let is_q_mark = ((0.022..=0.056).contains(&q_arc) && v <= by + 0.01)
                || ((u - bx).abs() <= 0.018 && (v - by).abs() <= 0.036)
                || ((u - bx).powi(2) + (v - (by + 0.075)).powi(2)).sqrt() <= 0.021;
            let help_tone = if is_q_mark && q_dist <= 0.13 {
                SampleTone::WhiteOutline
            } else {
                q_badge
            };
            merge_tones(arrow, help_tone)
        }
        CursorRole::Wait => hourglass_sample(u, v, 0.50, 0.50, 0.25, outline * 0.85),
        CursorRole::Crosshair => {
            let d_h = dist_point_to_segment(u, v, 0.21, 0.50, 0.79, 0.50);
            let d_v = dist_point_to_segment(u, v, 0.50, 0.21, 0.50, 0.79);
            merge_tones(
                stroke_sdf_sample(d_h, fill_w * 0.85, outline),
                stroke_sdf_sample(d_v, fill_w * 0.85, outline),
            )
        }
        CursorRole::IBeam => {
            let stem = dist_point_to_segment(u, v, 0.50, 0.22, 0.50, 0.78);
            let top_cap = dist_point_to_segment(u, v, 0.37, 0.22, 0.63, 0.22);
            let bot_cap = dist_point_to_segment(u, v, 0.37, 0.78, 0.63, 0.78);
            merge_tones(
                stroke_sdf_sample(stem, fill_w, outline),
                merge_tones(
                    stroke_sdf_sample(top_cap, fill_w * 0.85, outline),
                    stroke_sdf_sample(bot_cap, fill_w * 0.85, outline),
                ),
            )
        }
        CursorRole::No => {
            let dx = u - 0.50;
            let dy = v - 0.50;
            let r = (dx * dx + dy * dy).sqrt();
            let ring_dist = (r - 0.23).abs();
            let slash = dist_point_to_segment(u, v, 0.33, 0.33, 0.67, 0.67);
            merge_tones(
                stroke_sdf_sample(ring_dist, 0.032, outline),
                stroke_sdf_sample(slash, 0.032, outline),
            )
        }
        CursorRole::SizeNS => {
            sample_double_arrow_line(u, v, (0.50, 0.20), (0.50, 0.80), fill_w, outline)
        }
        CursorRole::SizeWE => {
            sample_double_arrow_line(u, v, (0.20, 0.50), (0.80, 0.50), fill_w, outline)
        }
        CursorRole::SizeNWSE => {
            sample_double_arrow_line(u, v, (0.25, 0.25), (0.75, 0.75), fill_w, outline)
        }
        CursorRole::SizeNESW => {
            sample_double_arrow_line(u, v, (0.75, 0.25), (0.25, 0.75), fill_w, outline)
        }
        CursorRole::SizeAll => merge_tones(
            sample_double_arrow_line(u, v, (0.50, 0.20), (0.50, 0.80), fill_w * 0.9, outline),
            sample_double_arrow_line(u, v, (0.20, 0.50), (0.80, 0.50), fill_w * 0.9, outline),
        ),
        CursorRole::UpArrow => {
            let shaft = dist_point_to_segment(u, v, 0.50, 0.40, 0.50, 0.80);
            let head = [(0.50, 0.20), (0.34, 0.42), (0.66, 0.42)];
            merge_tones(
                stroke_sdf_sample(shaft, 0.042, outline),
                polygon_sdf_sample(u, v, &head, outline),
            )
        }
        CursorRole::Hand => {
            // Czytelna dłoń ze wskazującym palcem z hotspotem na czubku (0.36, 0.14)
            let finger = dist_point_to_segment(u, v, 0.36, 0.18, 0.36, 0.48);
            let palm_top = dist_point_to_segment(u, v, 0.38, 0.40, 0.61, 0.43);
            let palm_body = [
                (0.30, 0.42),
                (0.64, 0.42),
                (0.62, 0.70),
                (0.34, 0.73),
                (0.24, 0.54),
            ];
            let t_finger = stroke_sdf_sample(finger, 0.052, outline * 0.9);
            let t_knuckles = stroke_sdf_sample(palm_top, 0.068, outline * 0.9);
            let t_palm = polygon_sdf_sample(u, v, &palm_body, outline * 0.9);
            merge_tones(t_finger, merge_tones(t_knuckles, t_palm))
        }
        CursorRole::NWPen => {
            let pts = [
                (0.03, 0.03),
                (0.18, 0.09),
                (0.56, 0.47),
                (0.47, 0.56),
                (0.09, 0.18),
            ];
            polygon_sdf_sample(u, v, &pts, outline)
        }
        CursorRole::Pin => {
            let pts = arrow_polygon(0.90, 0.0, 0.0);
            let arrow = polygon_sdf_sample(u, v, &pts, outline);
            let circle_d = ((u - 0.52).powi(2) + (v - 0.56).powi(2)).sqrt();
            let badge = stroke_sdf_sample(circle_d, 0.12, outline * 0.9);
            merge_tones(arrow, badge)
        }
        CursorRole::Person => {
            let pts = arrow_polygon(0.90, 0.0, 0.0);
            let arrow = polygon_sdf_sample(u, v, &pts, outline);
            let head_d = ((u - 0.52).powi(2) + (v - 0.45).powi(2)).sqrt();
            let torso_d = dist_point_to_segment(u, v, 0.44, 0.61, 0.60, 0.61);
            merge_tones(
                arrow,
                merge_tones(
                    stroke_sdf_sample(head_d, 0.06, outline * 0.9),
                    stroke_sdf_sample(torso_d, 0.06, outline * 0.9),
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navy_wallpaper_bmp_has_valid_24bit_bottom_up_header() {
        let bmp = build_navy_wallpaper_bmp(64, 48);
        assert_eq!(&bmp[0..2], b"BM");
        let file_len = u32::from_le_bytes([bmp[2], bmp[3], bmp[4], bmp[5]]) as usize;
        assert_eq!(file_len, bmp.len());
        let width = i32::from_le_bytes([bmp[18], bmp[19], bmp[20], bmp[21]]);
        let height = i32::from_le_bytes([bmp[22], bmp[23], bmp[24], bmp[25]]);
        let bpp = u16::from_le_bytes([bmp[28], bmp[29]]);
        assert_eq!((width, height, bpp), (64, 48, 24));
        // B > R w odcieniu granatowym
        assert!(bmp[54] > bmp[56]);
    }

    #[test]
    fn generates_all_17_black_size5_cur_files_matching_system_96px_proportions() {
        assert_eq!(CursorRole::ALL.len(), 17);
        assert_eq!(CursorRole::Arrow.ocr_system_id(), Some(32_512));
        assert_eq!(CursorRole::Hand.ocr_system_id(), Some(32_649));
        for role in CursorRole::ALL {
            let cur = build_black_cursor_cur_bytes(role);
            assert!(cur.len() > 6 + 48 + 40);
            assert_eq!(u16::from_le_bytes([cur[0], cur[1]]), 0);
            assert_eq!(u16::from_le_bytes([cur[2], cur[3]]), 2); // CUR type = 2
            assert_eq!(u16::from_le_bytes([cur[4], cur[5]]), 3); // 96px + 144px + 192px

            // Wpis 0: 96x96
            assert_eq!(cur[6], 96);
            assert_eq!(cur[7], 96);
            let res0_len = u32::from_le_bytes([cur[14], cur[15], cur[16], cur[17]]) as usize;
            let res0_off = u32::from_le_bytes([cur[18], cur[19], cur[20], cur[21]]) as usize;
            let expected_res0 = 40 + (96 * 96 * 4) + (96 * (96usize.div_ceil(32) * 4));
            assert_eq!(res0_len, expected_res0);
            assert!(res0_off + res0_len <= cur.len());

            // Sprawdź obecność zarówno białego obrysu jak i czarnego wypełnienia na klatce 96x96
            let xor_slice = &cur[res0_off + 40..res0_off + 40 + (96 * 96 * 4)];
            let mut has_black = false;
            let mut has_white = false;
            let mut min_x = usize::MAX;
            let mut max_x = 0usize;
            let mut min_y = usize::MAX;
            let mut max_y = 0usize;
            for (idx, px) in xor_slice.as_chunks::<4>().0.iter().enumerate() {
                if px[3] > 16 {
                    let x = idx % 96;
                    let y_top = 95 - (idx / 96);
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y_top);
                    max_y = max_y.max(y_top);
                }
                if px[3] > 200 {
                    if px[0] < 32 && px[1] < 32 && px[2] < 32 {
                        has_black = true;
                    } else if px[0] > 220 && px[1] > 220 && px[2] > 220 {
                        has_white = true;
                    }
                }
            }
            assert!(has_black, "Rola {:?} nie ma czarnego wypełnienia", role);
            assert!(has_white, "Rola {:?} nie ma białego obrysu", role);

            if role == CursorRole::Arrow {
                let bbox_w = max_x - min_x + 1;
                let bbox_h = max_y - min_y + 1;
                assert!(
                    (36..=44).contains(&bbox_w) && (54..=62).contains(&bbox_h),
                    "Arrow na klatce 96x96 ma zły rozmiar {}x{} px (oczekiwano 36..=44 x 54..=62 px jak w systemie)",
                    bbox_w,
                    bbox_h
                );
            }

            // Wpis 1: 144x144 (offset 6 + 16 = 22)
            assert_eq!(cur[22], 144);
            assert_eq!(cur[23], 144);

            // Wpis 2: 192x192 (offset 6 + 32 = 38)
            assert_eq!(cur[38], 192);
            assert_eq!(cur[39], 192);
        }
    }
}
