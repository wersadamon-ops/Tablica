use anyhow::{anyhow, Context};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use tablica_protocol::demo_codec::{
    encode_single_tile, pack_tile_batch, DemoTileStats, EncodedTile, CODEC_JPEG_TILE,
    DEMO_TILE_SIZE,
};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};

const MAX_REFINEMENT_TILES_PER_TICK: usize = 40;

const CURSOR_BITMAP: [[u8; 10]; 15] = [
    [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 1, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 1, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 1, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 1, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 1, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 1, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 2, 1, 0],
    [1, 2, 2, 2, 2, 2, 1, 1, 1, 1],
    [1, 2, 2, 1, 2, 2, 1, 0, 0, 0],
    [1, 2, 1, 0, 1, 2, 2, 1, 0, 0],
    [1, 1, 0, 0, 1, 2, 2, 1, 0, 0],
    [1, 0, 0, 0, 0, 1, 2, 2, 1, 0],
    [0, 0, 0, 0, 0, 1, 1, 1, 0, 0],
];

/// Przechwycona i zakodowana klatka ekranu nauczyciela gotowa do emisji do uczniów.
#[derive(Debug, Clone)]
pub struct TeacherDemoFrame {
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: Vec<u8>,
}

type ScreenCaptureMeta = (u32, u32, Option<(i32, i32)>);

struct PersistentDemoSurface {
    mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *const u8,
    width: i32,
    height: i32,
}

// SAFETY: `PersistentDemoSurface` należy wyłącznie do jednego capturer'a Demo i zwalnia zasoby GDI w `Drop`.
unsafe impl Send for PersistentDemoSurface {}

impl PersistentDemoSurface {
    fn new(screen_dc: HDC, width: i32, height: i32) -> anyhow::Result<Self> {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        // SAFETY: Alokujemy trwałe `HDC` oraz `DIBSection` 32-bit BGRA reużywane pomiędzy klatkami Demo.
        unsafe {
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                return Err(anyhow!("CreateCompatibleDC nie powiodło się"));
            }
            let mut raw_bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib_bmp =
                match CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0) {
                    Ok(bmp) if !bmp.is_invalid() => bmp,
                    Ok(_) => {
                        let _ = DeleteDC(mem_dc);
                        return Err(anyhow!("CreateDIBSection zwróciło pusty uchwyt"));
                    }
                    Err(err) => {
                        let _ = DeleteDC(mem_dc);
                        return Err(anyhow!("CreateDIBSection nie powiodło się: {err}"));
                    }
                };
            if raw_bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(dib_bmp.0));
                let _ = DeleteDC(mem_dc);
                return Err(anyhow!("CreateDIBSection zwróciło pusty wskaźnik pikseli"));
            }
            let old_obj = SelectObject(mem_dc, HGDIOBJ(dib_bmp.0));
            Ok(Self {
                mem_dc,
                dib_bmp,
                old_obj,
                bits_ptr: raw_bits.cast::<u8>(),
                width,
                height,
            })
        }
    }

    fn bits_slice(&self) -> &[u8] {
        let len = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        // SAFETY: Bufor DIB należy do `self.dib_bmp` i pozostaje ważny aż do `Drop`.
        unsafe { std::slice::from_raw_parts(self.bits_ptr, len) }
    }
}

impl Drop for PersistentDemoSurface {
    fn drop(&mut self) {
        // SAFETY: Odpinamy sekcję DIB i zwalniamy uchwyty GDI dokładnie raz.
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.dib_bmp.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.dib_bmp.0));
                }
                let _ = DeleteDC(self.mem_dc);
            } else if !self.dib_bmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.dib_bmp.0));
            }
        }
    }
}

/// Wspólny przechwyt GDI głównego ekranu nauczyciela do bufora BGRA przez trwałą powierzchnię DIB
/// (zero tworzenia i zwalniania bitmap jądra na każdej klatce).
fn capture_primary_screen_bgra(
    surface_slot: &mut Option<PersistentDemoSurface>,
    bgra_buf: &mut Vec<u8>,
) -> anyhow::Result<ScreenCaptureMeta> {
    // SAFETY: Odczytujemy wymiary głównego monitora nauczyciela.
    let (raw_w, raw_h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if raw_w <= 0 || raw_h <= 0 {
        return Err(anyhow!("Nieprawidłowe wymiary ekranu GDI: {raw_w}x{raw_h}"));
    }
    let src_w = raw_w as u32;
    let src_h = raw_h as u32;

    struct DcGuard(HDC);
    impl Drop for DcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Zwalnia DC pobrane przez `GetDC(None)`.
                unsafe {
                    let _ = ReleaseDC(None, self.0);
                }
            }
        }
    }

    let stride = (src_w as usize) * 4;
    let required = stride * (src_h as usize);
    if bgra_buf.len() != required {
        bgra_buf.resize(required, 0);
    }

    // SAFETY: Standardowy zrzut pulpitu GDI BitBlt(SRCCOPY) do trwałego `PersistentDemoSurface`.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(anyhow!("GetDC(None) nie powiodło się"));
        }
        let _screen_guard = DcGuard(screen_dc);

        let needs_recreate = match surface_slot {
            Some(ref s) => s.width != raw_w || s.height != raw_h,
            None => true,
        };
        if needs_recreate {
            *surface_slot = None;
            *surface_slot = Some(PersistentDemoSurface::new(screen_dc, raw_w, raw_h)?);
        }

        let Some(ref surface) = surface_slot else {
            return Err(anyhow!("Brak powierzchni DIB Demo"));
        };
        BitBlt(surface.mem_dc, 0, 0, raw_w, raw_h, screen_dc, 0, 0, SRCCOPY)
            .context("GDI BitBlt ekranu nauczyciela nie powiodło się")?;
        let _ = GdiFlush();

        let src_slice = surface.bits_slice();
        if src_slice.len() >= required {
            bgra_buf.copy_from_slice(&src_slice[..required]);
        }
    }

    let mut pt = POINT::default();
    let raw_cursor =
        // SAFETY: Odczyt bieżącej pozycji kursora na głównym monitorze.
        if unsafe { GetCursorPos(&mut pt) }.is_ok()
            && pt.x >= 0
            && pt.x < raw_w
            && pt.y >= 0
            && pt.y < raw_h
        {
            Some((pt.x, pt.y))
        } else {
            None
        };

    Ok((src_w, src_h, raw_cursor))
}

/// Lekki przechwyt głównego ekranu nauczyciela oparty wyłącznie na GDI `BitBlt(..., SRCCOPY)`
/// (tryb zgodności dla agentów v2.4.0).
pub struct TeacherScreenCapturer {
    gdi_surface: Option<PersistentDemoSurface>,
    bgra_buf: Vec<u8>,
    rgb_buf: Vec<u8>,
    jpeg_buf: Vec<u8>,
    last_hash: u64,
}

impl Default for TeacherScreenCapturer {
    fn default() -> Self {
        Self::new()
    }
}

fn scale_demo_cursor(
    raw_cursor: Option<(i32, i32)>,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
) -> Option<(i32, i32)> {
    raw_cursor.map(|(rx, ry)| {
        let cx =
            ((rx as i64 * out_w as i64) / (src_w as i64).max(1)).clamp(0, out_w as i64 - 1) as i32;
        let cy =
            ((ry as i64 * out_h as i64) / (src_h as i64).max(1)).clamp(0, out_h as i64 - 1) as i32;
        (cx, cy)
    })
}

impl TeacherScreenCapturer {
    pub fn new() -> Self {
        Self {
            gdi_surface: None,
            bgra_buf: Vec::new(),
            rgb_buf: Vec::new(),
            jpeg_buf: Vec::new(),
            last_hash: 0,
        }
    }

    pub fn capture_jpeg(
        &mut self,
        target_width: u32,
        quality: u8,
        force_send: bool,
    ) -> anyhow::Result<Option<TeacherDemoFrame>> {
        let (src_w, src_h, raw_cursor) =
            capture_primary_screen_bgra(&mut self.gdi_surface, &mut self.bgra_buf)?;
        let (out_w, out_h) = compute_demo_dims(src_w, src_h, target_width);
        let cursor_pos = scale_demo_cursor(raw_cursor, src_w, src_h, out_w, out_h);

        Self::encode_bgra_with_dedup(
            &self.bgra_buf,
            src_w,
            src_h,
            target_width,
            quality,
            cursor_pos,
            force_send,
            &mut self.last_hash,
            &mut self.rgb_buf,
            &mut self.jpeg_buf,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn capture_jpeg_from_bgra(
        &mut self,
        bgra: &[u8],
        src_w: u32,
        src_h: u32,
        raw_cursor: Option<(i32, i32)>,
        target_width: u32,
        quality: u8,
        force_send: bool,
    ) -> anyhow::Result<Option<TeacherDemoFrame>> {
        let (out_w, out_h) = compute_demo_dims(src_w, src_h, target_width);
        let cursor_pos = scale_demo_cursor(raw_cursor, src_w, src_h, out_w, out_h);

        Self::encode_bgra_with_dedup(
            bgra,
            src_w,
            src_h,
            target_width,
            quality,
            cursor_pos,
            force_send,
            &mut self.last_hash,
            &mut self.rgb_buf,
            &mut self.jpeg_buf,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_bgra_with_dedup(
        bgra: &[u8],
        src_w: u32,
        src_h: u32,
        target_width: u32,
        quality: u8,
        cursor_pos: Option<(i32, i32)>,
        force_send: bool,
        last_hash: &mut u64,
        rgb_buf: &mut Vec<u8>,
        jpeg_buf: &mut Vec<u8>,
    ) -> anyhow::Result<Option<TeacherDemoFrame>> {
        let (out_w, out_h) =
            prepare_demo_rgb_into(bgra, src_w, src_h, target_width, cursor_pos, rgb_buf)?;
        let mut hash = demo_rgb_hash(rgb_buf);
        let cursor_tag: u64 = match cursor_pos {
            Some((cx, cy)) => {
                ((cx as u32 as u64) << 32) ^ (cy as u32 as u64) ^ 0x9e37_79b9_7f4a_7c15
            }
            None => 0x517c_c1b7_2722_0a95,
        };
        hash ^= cursor_tag;
        hash = hash.wrapping_mul(0x100000001b3);
        if !force_send && *last_hash != 0 && hash == *last_hash {
            return Ok(None);
        }
        *last_hash = hash;
        encode_demo_rgb_to_jpeg_into(rgb_buf, out_w, out_h, quality, jpeg_buf)?;
        Ok(Some(TeacherDemoFrame {
            width: out_w,
            height: out_h,
            jpeg_bytes: jpeg_buf.clone(),
        }))
    }
}

pub fn compute_demo_dims(src_w: u32, src_h: u32, target_width: u32) -> (u32, u32) {
    if target_width > 0 && src_w > target_width {
        let out_h = ((src_h as u64 * target_width as u64) / (src_w as u64).max(1)).max(1) as u32;
        (target_width, out_h)
    } else {
        (src_w, src_h)
    }
}

fn compute_axis_bilinear_sample(idx: usize, src_len: u32, out_len: u32) -> (usize, usize, u32) {
    let max_idx = src_len.saturating_sub(1) as u64;
    let out_denom = (out_len.max(1) as u64) * 2;
    let num = ((2 * (idx as u64) + 1) * (src_len as u64) * 256) / out_denom;
    let clamped = num.saturating_sub(128).min(max_idx * 256);
    let i0 = (clamped >> 8).min(max_idx) as usize;
    let i1 = (i0 + 1).min(max_idx as usize);
    let frac = if i0 == max_idx as usize {
        0
    } else {
        (clamped & 0xFF) as u32
    };
    (i0, i1, frac)
}

fn prepare_demo_rgb_into(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    target_width: u32,
    cursor_pos: Option<(i32, i32)>,
    rgb_buf: &mut Vec<u8>,
) -> anyhow::Result<(u32, u32)> {
    if src_w == 0 || src_h == 0 || bgra.len() < (src_w as usize) * (src_h as usize) * 4 {
        return Err(anyhow!("Nieprawidłowe wymiary bufora BGRA"));
    }
    let (out_w, out_h) = compute_demo_dims(src_w, src_h, target_width);
    rgb_buf.resize((out_w as usize) * (out_h as usize) * 3, 0);

    let src_stride = (src_w as usize) * 4;
    if out_w == src_w && out_h == src_h {
        let out_stride = (src_w as usize) * 3;
        for y in 0..(src_h as usize) {
            let row = &bgra[y * src_stride..(y + 1) * src_stride];
            let dst_row = &mut rgb_buf[y * out_stride..(y + 1) * out_stride];
            for (px, out_px) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
            {
                out_px[0] = px[2];
                out_px[1] = px[1];
                out_px[2] = px[0];
            }
        }
    } else {
        let mut x_table = Vec::with_capacity(out_w as usize);
        for x in 0..(out_w as usize) {
            let (sx0, sx1, fx) = compute_axis_bilinear_sample(x, src_w, out_w);
            x_table.push((sx0 * 4, sx1 * 4, fx));
        }

        let out_stride = (out_w as usize) * 3;
        for y in 0..(out_h as usize) {
            let (sy0, sy1, fy) = compute_axis_bilinear_sample(y, src_h, out_h);
            let inv_fy = 256 - fy;
            let r0 = &bgra[sy0 * src_stride..(sy0 + 1) * src_stride];
            let r1 = &bgra[sy1 * src_stride..(sy1 + 1) * src_stride];
            let dst_row = &mut rgb_buf[y * out_stride..(y + 1) * out_stride];

            for (&(x0, x1, fx), out_px) in x_table
                .iter()
                .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
            {
                let inv_fx = 256 - fx;
                let w00 = inv_fx * inv_fy;
                let w10 = fx * inv_fy;
                let w01 = inv_fx * fy;
                let w11 = fx * fy;

                let r = (r0[x0 + 2] as u32 * w00
                    + r0[x1 + 2] as u32 * w10
                    + r1[x0 + 2] as u32 * w01
                    + r1[x1 + 2] as u32 * w11
                    + 32_768)
                    >> 16;
                let g = (r0[x0 + 1] as u32 * w00
                    + r0[x1 + 1] as u32 * w10
                    + r1[x0 + 1] as u32 * w01
                    + r1[x1 + 1] as u32 * w11
                    + 32_768)
                    >> 16;
                let b = (r0[x0] as u32 * w00
                    + r0[x1] as u32 * w10
                    + r1[x0] as u32 * w01
                    + r1[x1] as u32 * w11
                    + 32_768)
                    >> 16;

                out_px[0] = r as u8;
                out_px[1] = g as u8;
                out_px[2] = b as u8;
            }
        }
    }

    if let Some((cx, cy)) = cursor_pos {
        for (dy, row) in CURSOR_BITMAP.iter().enumerate() {
            let py = cy + dy as i32;
            if py < 0 || py >= out_h as i32 {
                continue;
            }
            for (dx, &px_kind) in row.iter().enumerate() {
                if px_kind == 0 {
                    continue;
                }
                let px = cx + dx as i32;
                if px < 0 || px >= out_w as i32 {
                    continue;
                }
                let offset = ((py as usize) * (out_w as usize) + (px as usize)) * 3;
                if let Some(slot) = rgb_buf.get_mut(offset..offset + 3) {
                    if px_kind == 1 {
                        slot[0] = 15;
                        slot[1] = 23;
                        slot[2] = 42;
                    } else {
                        slot[0] = 255;
                        slot[1] = 255;
                        slot[2] = 255;
                    }
                }
            }
        }
    }

    Ok((out_w, out_h))
}

fn encode_demo_rgb_to_jpeg_into(
    rgb_buf: &[u8],
    out_w: u32,
    out_h: u32,
    quality: u8,
    jpeg_buf: &mut Vec<u8>,
) -> anyhow::Result<()> {
    jpeg_buf.clear();
    let encoder = JpegEncoder::new_with_quality(&mut *jpeg_buf, quality.clamp(25, 95));
    encoder
        .write_image(rgb_buf, out_w, out_h, ExtendedColorType::Rgb8)
        .context("Kodowanie JPEG ekranu nauczyciela nie powiodło się")
}

#[allow(clippy::too_many_arguments)]
pub fn encode_bgra_to_demo_jpeg_into(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    target_width: u32,
    quality: u8,
    cursor_pos: Option<(i32, i32)>,
    rgb_buf: &mut Vec<u8>,
    jpeg_buf: &mut Vec<u8>,
) -> anyhow::Result<TeacherDemoFrame> {
    let (out_w, out_h) =
        prepare_demo_rgb_into(bgra, src_w, src_h, target_width, cursor_pos, rgb_buf)?;
    encode_demo_rgb_to_jpeg_into(rgb_buf, out_w, out_h, quality, jpeg_buf)?;

    Ok(TeacherDemoFrame {
        width: out_w,
        height: out_h,
        jpeg_bytes: Vec::new(),
    })
}

fn demo_rgb_hash(rgb: &[u8]) -> u64 {
    if rgb.is_empty() {
        return 0;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    let step = (rgb.len() / 4096).max(3);
    let mut idx = 0usize;
    while idx < rgb.len() {
        hash ^= rgb[idx] as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        idx += step;
    }
    hash ^ (rgb.len() as u64)
}

/// Wynik pojedynczego kroku przechwytywania kafelków Delta `TDT1`.
#[derive(Debug, Clone)]
pub struct TileStepOutput {
    pub batch_payload: Option<Vec<u8>>,
    pub cursor_update: Option<(u16, u16, u16, u16, bool)>,
    pub canvas_w: u16,
    pub canvas_h: u16,
    pub stats: DemoTileStats,
    pub is_keyframe: bool,
}

/// Pełnoekranowy (1:1 do 2560px) silnik kafelków Delta `64x64` (`TDT1`)
/// z progresywnym wyostrzaniem bezstratnym i oddzielnym kanałem kursora.
pub struct TeacherTileCapturer {
    gdi_surface: Option<PersistentDemoSurface>,
    bgra_buf: Vec<u8>,
    rgb_buf: Vec<u8>,
    tile_scratch: Vec<u8>,
    canvas_w: u32,
    canvas_h: u32,
    cols: usize,
    rows: usize,
    seq: u32,
    prev_tile_hashes: Vec<u64>,
    lossy_tiles: Vec<bool>,
    last_cursor: Option<(u16, u16, u16, u16, bool)>,
    has_keyframe_rgb: bool,
}

impl Default for TeacherTileCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl TeacherTileCapturer {
    pub fn new() -> Self {
        Self {
            gdi_surface: None,
            bgra_buf: Vec::new(),
            rgb_buf: Vec::new(),
            tile_scratch: Vec::with_capacity((DEMO_TILE_SIZE * DEMO_TILE_SIZE * 3) as usize),
            canvas_w: 0,
            canvas_h: 0,
            cols: 0,
            rows: 0,
            seq: 0,
            prev_tile_hashes: Vec::new(),
            lossy_tiles: Vec::new(),
            last_cursor: None,
            has_keyframe_rgb: false,
        }
    }

    /// Przechwytuje główny ekran nauczyciela, wykrywa zmienione kafelki `64x64` oraz ruch kursora.
    pub fn capture_step(
        &mut self,
        max_width: u32,
        force_keyframe: bool,
    ) -> anyhow::Result<TileStepOutput> {
        let (src_w, src_h, raw_cursor) =
            capture_primary_screen_bgra(&mut self.gdi_surface, &mut self.bgra_buf)?;
        let (out_w, out_h) = prepare_demo_rgb_into(
            &self.bgra_buf,
            src_w,
            src_h,
            max_width,
            None,
            &mut self.rgb_buf,
        )?;
        let cw_u16 = u16::try_from(out_w.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let ch_u16 = u16::try_from(out_h.min(u16::MAX as u32)).unwrap_or(u16::MAX);

        let mapped_cursor = raw_cursor.map(|(rx, ry)| {
            let cx = ((rx as i64 * out_w as i64) / (src_w as i64).max(1)).clamp(0, out_w as i64 - 1)
                as u16;
            let cy = ((ry as i64 * out_h as i64) / (src_h as i64).max(1)).clamp(0, out_h as i64 - 1)
                as u16;
            (cx, cy, cw_u16, ch_u16, true)
        });
        let cur_cursor = mapped_cursor.unwrap_or((0, 0, cw_u16, ch_u16, false));
        let cursor_update = if self.last_cursor != Some(cur_cursor) {
            self.last_cursor = Some(cur_cursor);
            Some(cur_cursor)
        } else {
            None
        };

        self.step_from_prepared_rgb(out_w, out_h, force_keyframe, cursor_update)
    }

    /// Deterministyczny wariant kroku na dostarczonym buforze BGRA (do testów integracyjnych i jednostkowych).
    pub fn step_from_bgra(
        &mut self,
        bgra: &[u8],
        src_w: u32,
        src_h: u32,
        max_width: u32,
        cursor: Option<(u16, u16, bool)>,
        force_keyframe: bool,
    ) -> anyhow::Result<TileStepOutput> {
        let (out_w, out_h) =
            prepare_demo_rgb_into(bgra, src_w, src_h, max_width, None, &mut self.rgb_buf)?;
        let cw_u16 = u16::try_from(out_w.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let ch_u16 = u16::try_from(out_h.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let cur_cursor = match cursor {
            Some((x, y, vis)) => (x, y, cw_u16, ch_u16, vis),
            None => (0, 0, cw_u16, ch_u16, false),
        };
        let cursor_update = if self.last_cursor != Some(cur_cursor) {
            self.last_cursor = Some(cur_cursor);
            Some(cur_cursor)
        } else {
            None
        };
        self.step_from_prepared_rgb(out_w, out_h, force_keyframe, cursor_update)
    }

    /// Buduje pełną klatkę kluczową (`TDT1` Keyframe) z aktualnie zachowanego płótna RGB
    /// (bez powtarzania zrzutu GDI) na potrzeby nowych odbiorców lub przełączenia z Relay.
    pub fn build_full_keyframe(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        if !self.has_keyframe_rgb || self.canvas_w == 0 || self.canvas_h == 0 {
            return Ok(None);
        }
        let expected_len = (self.canvas_w as usize) * (self.canvas_h as usize) * 3;
        if self.rgb_buf.len() < expected_len {
            return Ok(None);
        }
        let cols = self.canvas_w.div_ceil(DEMO_TILE_SIZE) as usize;
        let rows = self.canvas_h.div_ceil(DEMO_TILE_SIZE) as usize;
        let total_tiles = cols * rows;
        let mut tiles = Vec::with_capacity(total_tiles);
        if self.lossy_tiles.len() != total_tiles {
            self.lossy_tiles.resize(total_tiles, false);
        }

        for row in 0..rows {
            for col in 0..cols {
                let (tx, ty, tw, th) = tile_rect(col, row, self.canvas_w, self.canvas_h);
                let encoded = encode_single_tile(
                    &self.rgb_buf,
                    self.canvas_w,
                    tx,
                    ty,
                    tw,
                    th,
                    false,
                    false,
                    88,
                    &mut self.tile_scratch,
                )
                .map_err(|e| anyhow!("{e}"))?;
                let idx = row * cols + col;
                self.lossy_tiles[idx] = false;
                tiles.push(encoded);
            }
        }

        self.seq = self.seq.wrapping_add(1).max(1);
        let cw_u16 = u16::try_from(self.canvas_w.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let ch_u16 = u16::try_from(self.canvas_h.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        Ok(Some(pack_tile_batch(
            self.seq, cw_u16, ch_u16, true, &tiles,
        )))
    }

    fn step_from_prepared_rgb(
        &mut self,
        out_w: u32,
        out_h: u32,
        force_keyframe: bool,
        cursor_update: Option<(u16, u16, u16, u16, bool)>,
    ) -> anyhow::Result<TileStepOutput> {
        let cw_u16 = u16::try_from(out_w.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let ch_u16 = u16::try_from(out_h.min(u16::MAX as u32)).unwrap_or(u16::MAX);
        let cols = out_w.div_ceil(DEMO_TILE_SIZE) as usize;
        let rows = out_h.div_ceil(DEMO_TILE_SIZE) as usize;
        let total_tiles = cols * rows;

        let size_changed = self.canvas_w != out_w
            || self.canvas_h != out_h
            || self.prev_tile_hashes.len() != total_tiles;
        let emit_keyframe = force_keyframe || size_changed || !self.has_keyframe_rgb;

        if size_changed {
            self.canvas_w = out_w;
            self.canvas_h = out_h;
            self.cols = cols;
            self.rows = rows;
            self.prev_tile_hashes.clear();
            self.prev_tile_hashes.resize(total_tiles, 0);
            self.lossy_tiles.clear();
            self.lossy_tiles.resize(total_tiles, false);
        }

        let mut curr_hashes = Vec::with_capacity(total_tiles);
        let mut dirty_indices = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let idx = row * cols + col;
                let (tx, ty, tw, th) = tile_rect(col, row, out_w, out_h);
                let h = tile_exact_hash(&self.rgb_buf, out_w, tx, ty, tw, th);
                curr_hashes.push(h);
                if emit_keyframe || h != self.prev_tile_hashes[idx] {
                    dirty_indices.push(idx);
                }
            }
        }

        let mut stats = DemoTileStats::default();
        if dirty_indices.is_empty() {
            let mut refine_indices = Vec::new();
            for (idx, &was_lossy) in self.lossy_tiles.iter().enumerate() {
                if was_lossy {
                    refine_indices.push(idx);
                    if refine_indices.len() >= MAX_REFINEMENT_TILES_PER_TICK {
                        break;
                    }
                }
            }
            if refine_indices.is_empty() {
                return Ok(TileStepOutput {
                    batch_payload: None,
                    cursor_update,
                    canvas_w: cw_u16,
                    canvas_h: ch_u16,
                    stats,
                    is_keyframe: false,
                });
            }

            let mut tiles = Vec::with_capacity(refine_indices.len());
            for idx in refine_indices {
                let row = idx / cols;
                let col = idx % cols;
                let (tx, ty, tw, th) = tile_rect(col, row, out_w, out_h);
                let encoded = encode_single_tile(
                    &self.rgb_buf,
                    out_w,
                    tx,
                    ty,
                    tw,
                    th,
                    false,
                    true,
                    88,
                    &mut self.tile_scratch,
                )
                .map_err(|e| anyhow!("{e}"))?;
                record_tile_stat(&mut stats, encoded.codec);
                self.lossy_tiles[idx] = false;
                tiles.push(encoded);
            }

            self.seq = self.seq.wrapping_add(1).max(1);
            let payload = pack_tile_batch(self.seq, cw_u16, ch_u16, false, &tiles);
            return Ok(TileStepOutput {
                batch_payload: Some(payload),
                cursor_update,
                canvas_w: cw_u16,
                canvas_h: ch_u16,
                stats,
                is_keyframe: false,
            });
        }

        let fast_motion = !emit_keyframe && (dirty_indices.len() * 100 > total_tiles * 35);
        let jpeg_quality = if fast_motion { 82 } else { 88 };
        let mut tiles: Vec<EncodedTile> = Vec::with_capacity(dirty_indices.len());

        for idx in dirty_indices {
            let row = idx / cols;
            let col = idx % cols;
            let (tx, ty, tw, th) = tile_rect(col, row, out_w, out_h);
            let encoded = encode_single_tile(
                &self.rgb_buf,
                out_w,
                tx,
                ty,
                tw,
                th,
                fast_motion,
                false,
                jpeg_quality,
                &mut self.tile_scratch,
            )
            .map_err(|e| anyhow!("{e}"))?;
            record_tile_stat(&mut stats, encoded.codec);
            self.prev_tile_hashes[idx] = curr_hashes[idx];
            self.lossy_tiles[idx] = fast_motion && encoded.codec == CODEC_JPEG_TILE;
            tiles.push(encoded);
        }

        self.has_keyframe_rgb = true;
        self.seq = self.seq.wrapping_add(1).max(1);
        let payload = pack_tile_batch(self.seq, cw_u16, ch_u16, emit_keyframe, &tiles);
        Ok(TileStepOutput {
            batch_payload: Some(payload),
            cursor_update,
            canvas_w: cw_u16,
            canvas_h: ch_u16,
            stats,
            is_keyframe: emit_keyframe,
        })
    }
}

fn tile_rect(col: usize, row: usize, canvas_w: u32, canvas_h: u32) -> (u32, u32, u32, u32) {
    let x = (col as u32) * DEMO_TILE_SIZE;
    let y = (row as u32) * DEMO_TILE_SIZE;
    let w = (canvas_w - x).min(DEMO_TILE_SIZE);
    let h = (canvas_h - y).min(DEMO_TILE_SIZE);
    (x, y, w, h)
}

fn record_tile_stat(stats: &mut DemoTileStats, codec: u8) {
    match codec {
        tablica_protocol::demo_codec::CODEC_SOLID_RGB => stats.solid_tiles += 1,
        tablica_protocol::demo_codec::CODEC_ZLIB_SUB_RGB => stats.lossless_tiles += 1,
        _ => stats.jpeg_tiles += 1,
    }
}

fn tile_exact_hash(rgb: &[u8], canvas_w: u32, x: u32, y: u32, w: u32, h: u32) -> u64 {
    let stride = (canvas_w as usize) * 3;
    let row_bytes = (w as usize) * 3;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for row_idx in 0..(h as usize) {
        let start = ((y as usize) + row_idx) * stride + (x as usize) * 3;
        for &b in &rgb[start..start + row_bytes] {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_synthetic_bgra_teacher_screen_to_jpeg() {
        let mut bgra = vec![0u8; 8 * 4 * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px[0] = 219; // B
            px[1] = 86; // G
            px[2] = 26; // R
            px[3] = 255;
        }
        let mut rgb = Vec::new();
        let mut jpeg = Vec::new();
        let meta =
            encode_bgra_to_demo_jpeg_into(&bgra, 8, 4, 4, 72, Some((1, 1)), &mut rgb, &mut jpeg)
                .expect("demo encode");
        assert_eq!((meta.width, meta.height), (4, 2));
        assert!(!jpeg.is_empty());
        assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn prepares_1to1_and_bilinear_downscaled_rgb_accurately() {
        // 1:1 bez skalowania zachowuje dokładnie bajty RGB każdego piksela
        let mut bgra_1to1 = Vec::with_capacity(4 * 2 * 4);
        for i in 0..8u8 {
            bgra_1to1.extend_from_slice(&[i * 10, i * 20, i * 30, 255]); // B, G, R, A
        }
        let mut rgb = Vec::new();
        let (w1, h1) =
            prepare_demo_rgb_into(&bgra_1to1, 4, 2, 1920, None, &mut rgb).expect("1:1 rgb");
        assert_eq!((w1, h1), (4, 2));
        assert_eq!(rgb.len(), 4 * 2 * 3);
        assert_eq!(&rgb[0..6], &[0, 0, 0, 30, 20, 10]);

        // Szachownica 2x2 (czerń i biel) -> 1x1 musi uśrednić dwuliniowo do ~128 zamiast 0 lub 255
        let checkerboard = vec![
            0, 0, 0, 255, 255, 255, 255, 255, // wiersz 0: czarny, biały
            255, 255, 255, 255, 0, 0, 0, 255, // wiersz 1: biały, czarny
        ];
        let (w2, h2) =
            prepare_demo_rgb_into(&checkerboard, 2, 2, 1, None, &mut rgb).expect("bilinear 2->1");
        assert_eq!((w2, h2), (1, 1));
        assert_eq!(rgb, vec![128, 128, 128]);
    }

    #[test]
    fn deduplicates_unchanged_frames_and_breaks_dedup_when_cursor_moves() {
        let mut bgra = vec![0u8; 16 * 8 * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px[0] = 100;
            px[1] = 150;
            px[2] = 200;
            px[3] = 255;
        }
        let mut last_hash = 0u64;
        let mut rgb = Vec::new();
        let mut jpeg = Vec::new();

        let first = TeacherScreenCapturer::encode_bgra_with_dedup(
            &bgra,
            16,
            8,
            16,
            88,
            Some((2, 2)),
            false,
            &mut last_hash,
            &mut rgb,
            &mut jpeg,
        )
        .expect("first capture")
        .expect("first frame should be encoded");
        assert_eq!((first.width, first.height), (16, 8));
        assert_ne!(last_hash, 0);

        // Identyczny bufor i ta sama pozycja kursora bez force_send powinien zostać pominięty przed kodowaniem JPEG.
        jpeg.clear();
        let dup = TeacherScreenCapturer::encode_bgra_with_dedup(
            &bgra,
            16,
            8,
            16,
            88,
            Some((2, 2)),
            false,
            &mut last_hash,
            &mut rgb,
            &mut jpeg,
        )
        .expect("dup capture");
        assert!(dup.is_none());
        assert!(
            jpeg.is_empty(),
            "Bufor JPEG nie powinien zostać zapisany przy duplikacie"
        );

        // Przesunięcie kursora przy statycznym tle musi natychmiast przełamać deduplikację bez force_send.
        let moved = TeacherScreenCapturer::encode_bgra_with_dedup(
            &bgra,
            16,
            8,
            16,
            88,
            Some((3, 2)),
            false,
            &mut last_hash,
            &mut rgb,
            &mut jpeg,
        )
        .expect("cursor move capture");
        assert!(
            moved.is_some(),
            "Ruch kursora powinien natychmiast wysłać nową klatkę Demo"
        );

        // Wymuszone wysłanie (force_send = true) powinno wygenerować klatkę nawet bez zmian.
        let forced = TeacherScreenCapturer::encode_bgra_with_dedup(
            &bgra,
            16,
            8,
            16,
            88,
            Some((3, 2)),
            true,
            &mut last_hash,
            &mut rgb,
            &mut jpeg,
        )
        .expect("forced capture");
        assert!(forced.is_some());
    }

    #[test]
    fn captures_live_desktop_when_session_allows_gdi() {
        let mut cap = TeacherScreenCapturer::new();
        if let Ok(Some(frame)) = cap.capture_jpeg(1920, 88, true) {
            assert!(frame.width > 0 && frame.height > 0);
            assert!(frame.jpeg_bytes.len() > 2);
            assert!(
                frame.jpeg_bytes.len() < 2 * 1024 * 1024,
                "Pojedyncza klatka Full HD Demo powinna mieścić się poniżej 2 MB"
            );
            assert_eq!(&frame.jpeg_bytes[0..2], &[0xFF, 0xD8]);
            let decoded =
                image::load_from_memory_with_format(&frame.jpeg_bytes, image::ImageFormat::Jpeg)
                    .expect("captured demo JPEG must decode cleanly");
            assert_eq!(
                (decoded.width(), decoded.height()),
                (frame.width, frame.height)
            );
        }
    }

    #[test]
    fn tile_capturer_emits_keyframe_then_tiny_delta_and_refines_lossy_tiles() {
        use tablica_protocol::demo_codec::{
            apply_tile_batch_to_bgra, parse_tile_batch_header, CODEC_JPEG_TILE,
        };

        let w = 128u32;
        let h = 128u32;
        // 4 kafelki 64x64: biały UI z kilkoma ciemnymi liniami
        let mut bgra = vec![255u8; (w * h * 4) as usize];
        for x in 10..50 {
            let off = ((10 * w + x) * 4) as usize;
            bgra[off] = 20;
            bgra[off + 1] = 20;
            bgra[off + 2] = 20;
        }

        let mut cap = TeacherTileCapturer::new();
        let step1 = cap
            .step_from_bgra(&bgra, w, h, 2560, Some((15, 25, true)), false)
            .expect("keyframe step");
        assert!(step1.is_keyframe);
        let key_payload = step1.batch_payload.expect("keyframe batch");
        assert_eq!(
            step1.cursor_update,
            Some((15, 25, 128, 128, true)),
            "Pierwszy krok powinien wyemitować pozycję kursora osobno"
        );

        let mut dec_w = 0;
        let mut dec_h = 0;
        let mut dec_bgra = Vec::new();
        let h1 = apply_tile_batch_to_bgra(&key_payload, &mut dec_w, &mut dec_h, &mut dec_bgra)
            .expect("decode key");
        assert!(h1.is_keyframe);
        assert_eq!(h1.tile_count, 4);

        // Krok 2: poruszenie samego kursora przy identycznym tle nie może emitować żadnych kafelków
        let step2 = cap
            .step_from_bgra(&bgra, w, h, 2560, Some((80, 90, true)), false)
            .expect("cursor only step");
        assert!(step2.batch_payload.is_none());
        assert_eq!(step2.cursor_update, Some((80, 90, 128, 128, true)));

        // Krok 3: gwałtowna zmiana 100% kafelków (szum/przewijanie) -> wymusza szybki tryb lossy JPEG
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                bgra[off] = ((x * 7 + y * 13) % 255) as u8;
                bgra[off + 1] = ((x * 11 + y * 5) % 255) as u8;
                bgra[off + 2] = ((x * 19 + y * 3) % 255) as u8;
            }
        }
        let step3 = cap
            .step_from_bgra(&bgra, w, h, 2560, Some((80, 90, true)), false)
            .expect("fast motion step");
        assert!(!step3.is_keyframe);
        assert!(step3.stats.jpeg_tiles > 0);
        assert!(cap.lossy_tiles.iter().any(|&v| v));
        let p3 = step3.batch_payload.expect("fast motion payload");
        apply_tile_batch_to_bgra(&p3, &mut dec_w, &mut dec_h, &mut dec_bgra).expect("decode p3");

        // Krok 4: zatrzymanie obrazu -> progresywne wyostrzanie bezstratne podmienia lossy JPEG na ZlibSubRgb
        let step4 = cap
            .step_from_bgra(&bgra, w, h, 2560, Some((80, 90, true)), false)
            .expect("refinement step");
        assert!(!step4.is_keyframe);
        let p4 = step4.batch_payload.expect("refinement payload");
        let hdr4 = parse_tile_batch_header(&p4).expect("hdr4");
        assert!(hdr4.tile_count > 0);
        assert_eq!(step4.stats.jpeg_tiles, 0);
        assert!(!cap.lossy_tiles.iter().any(|&v| v));
        apply_tile_batch_to_bgra(&p4, &mut dec_w, &mut dec_h, &mut dec_bgra).expect("decode p4");

        // Po wyostrzeniu płótno u ucznia jest 100% bit-w-bit identyczne ze źródłowym BGRA nauczyciela
        assert_eq!(dec_bgra, bgra);

        // Krok 5: bufor `build_full_keyframe` generuje pełną klatkę 4 kafelków
        let full_kf = cap
            .build_full_keyframe()
            .expect("build_full_keyframe")
            .expect("some kf");
        let kf_hdr = parse_tile_batch_header(&full_kf).expect("kf hdr");
        assert!(kf_hdr.is_keyframe);
        assert_eq!(kf_hdr.tile_count, 4);
        let _ = CODEC_JPEG_TILE;
    }

    #[test]
    fn tile_capturer_captures_live_desktop_when_session_allows_gdi() {
        use tablica_protocol::demo_codec::apply_tile_batch_to_bgra;

        let mut cap = TeacherTileCapturer::new();
        if let Ok(step) = cap.capture_step(2560, true) {
            if let Some(payload) = step.batch_payload {
                assert!(step.is_keyframe);
                assert!(
                    payload.len() < 4 * 1024 * 1024,
                    "Paczka TDT1 Keyframe na żywym pulpicie jest nieoczekiwanie duża: {} B",
                    payload.len()
                );
                let mut w = 0;
                let mut h = 0;
                let mut bgra = Vec::new();
                let hdr = apply_tile_batch_to_bgra(&payload, &mut w, &mut h, &mut bgra)
                    .expect("live TDT1 batch must decode cleanly");
                assert_eq!((w, h), (hdr.canvas_w as u32, hdr.canvas_h as u32));
            }
        }
    }
}
