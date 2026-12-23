use anyhow::{anyhow, Context};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tablica_protocol::demo_codec::{encode_single_tile, pack_tile_batch, DEMO_TILE_SIZE};
use tablica_protocol::protocol::ImageFormat;
use windows::core::Interface;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, GetCursorPos, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, SM_CMONITORS,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

const REMOTE_INPUT_CURSOR_SUPPRESS_MS: u64 = 2000;
static LAST_REMOTE_INPUT_MS: AtomicU64 = AtomicU64::new(0);

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn SetProcessWorkingSetSize(
        h_process: isize,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
    ) -> i32;
}

/// Prosi system Windows o przycięcie nieużywanych stron pamięci RAM (Working Set) bieżącego procesu
/// po wyłączeniu podglądu lub ukryciu nakładki ekranu.
pub fn trim_process_working_set() {
    // SAFETY: `SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)` informuje
    // menedżer pamięci Windows o oddaniu nieaktywnych stron pamięci procesu.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Wycisza rysowanie zdalnego kursora w klatkach Focus na 2 s od ostatniego sterowania przez nauczyciela,
/// aby uniknąć efektu dwóch kursorów podczas przejęcia kontroli.
pub fn notify_remote_input_activity() {
    LAST_REMOTE_INPUT_MS.store(current_unix_ms(), Ordering::Relaxed);
}

fn is_remote_input_recently_active() -> bool {
    let last = LAST_REMOTE_INPUT_MS.load(Ordering::Relaxed);
    last > 0 && current_unix_ms().saturating_sub(last) < REMOTE_INPUT_CURSOR_SUPPRESS_MS
}

/// Przechwycona i zakodowana klatka ekranu gotowa do wysyłki IPC/WebSocket.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub is_keyframe: bool,
    pub bytes: Vec<u8>,
}

/// Wynik skalowania i kodowania pojedynczego obrazu.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct DownscaleMap {
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    x_table: Vec<(usize, usize, u32)>,
}

impl DownscaleMap {
    fn ensure(&mut self, src_w: u32, src_h: u32, out_w: u32, out_h: u32) {
        if self.src_w == src_w
            && self.src_h == src_h
            && self.out_w == out_w
            && self.out_h == out_h
            && self.x_table.len() == out_w as usize
        {
            return;
        }
        self.src_w = src_w;
        self.src_h = src_h;
        self.out_w = out_w;
        self.out_h = out_h;
        self.x_table.clear();
        self.x_table.reserve(out_w as usize);

        let ow = out_w as u64;
        let max_sx = src_w.saturating_sub(1) as u64;
        let denom_x = ow.saturating_sub(1).max(1);

        for x in 0..ow {
            let sx_fp = if ow <= 1 {
                0
            } else {
                (x * max_sx * 256) / denom_x
            };
            let sx0 = (sx_fp >> 8).min(max_sx) as usize;
            let sx1 = (sx0 + 1).min(max_sx as usize);
            let fx = (sx_fp & 0xFF) as u32;
            self.x_table.push((sx0 * 4, sx1 * 4, fx));
        }
    }

    fn clear_and_shrink(&mut self) {
        self.src_w = 0;
        self.src_h = 0;
        self.out_w = 0;
        self.out_h = 0;
        self.x_table.clear();
        self.x_table.shrink_to_fit();
    }
}

struct PersistentGdiSurface {
    mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *const u8,
    width: i32,
    height: i32,
}

// SAFETY: `PersistentGdiSurface` należy wyłącznie do jednego wątku przechwytującego (`ScreenCapturer`)
// i bezpiecznie zwalnia wszystkie zasoby GDI podczas `Drop`.
unsafe impl Send for PersistentGdiSurface {}

impl PersistentGdiSurface {
    fn new(screen_dc: HDC, width: i32, height: i32) -> anyhow::Result<Self> {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height; // top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        // SAFETY: Tworzymy jedno pamięciowe DC oraz jedną sekcję DIB 32-bit reużywaną między klatkami.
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
                return Err(anyhow!("CreateDIBSection zwróciło pusty bufor pikseli"));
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
        // SAFETY: `bits_ptr` wskazuje na ważny bufor DIB Section o długości `width * height * 4`
        // utrzymywany przez `self.dib_bmp` do chwili `Drop`.
        unsafe { std::slice::from_raw_parts(self.bits_ptr, len) }
    }
}

impl Drop for PersistentGdiSurface {
    fn drop(&mut self) {
        // SAFETY: Odpinamy sekcję DIB z `mem_dc`, a następnie zwalniamy `HBITMAP` i `HDC`.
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

enum DxgiAcquireStatus {
    NewFrame,
    Unchanged,
    AccessLost,
}

struct DxgiDuplicator {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    desktop_rect: RECT,
}

// SAFETY: `DxgiDuplicator` należy wyłącznie do jednego wątku przechwytującego (`ScreenCapturer`)
// i nie jest współdzielony między wątkami; wszystkie interfejsy COM zwalniane są w `Drop`.
unsafe impl Send for DxgiDuplicator {}

impl DxgiDuplicator {
    fn try_init() -> anyhow::Result<Self> {
        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: Tworzymy lekkie urządzenie Direct3D 11 ze wsparciem BGRA dla Desktop Duplication API.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("D3D11CreateDevice nie powiodło się")?;
        }
        let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice nie zwróciło urządzenia"))?;
        let context = context.ok_or_else(|| anyhow!("D3D11CreateDevice nie zwróciło kontekstu"))?;

        let dxgi_device: IDXGIDevice = device.cast().context("Cast ID3D11Device -> IDXGIDevice")?;
        // SAFETY: Pobieramy adapter i główne wyjście `EnumOutputs(0)` do duplikacji pulpitu.
        let (dupl, desc, desktop_rect) = unsafe {
            let adapter: IDXGIAdapter = dxgi_device
                .GetAdapter()
                .context("IDXGIDevice::GetAdapter")?;
            let output: IDXGIOutput = adapter
                .EnumOutputs(0)
                .context("IDXGIAdapter::EnumOutputs(0)")?;
            let output_desc = output.GetDesc().context("IDXGIOutput::GetDesc")?;
            let output1: IDXGIOutput1 =
                output.cast().context("Cast IDXGIOutput -> IDXGIOutput1")?;
            let dupl = output1
                .DuplicateOutput(&device)
                .context("IDXGIOutput1::DuplicateOutput")?;
            let dupl_desc = dupl.GetDesc();
            (dupl, dupl_desc, output_desc.DesktopCoordinates)
        };

        let width = desc.ModeDesc.Width;
        let height = desc.ModeDesc.Height;
        if width == 0 || height == 0 {
            return Err(anyhow!(
                "Nieprawidłowe wymiary wyjścia DXGI: {width}x{height}"
            ));
        }

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        // SAFETY: Tworzymy jedną reużywalną teksturę staging CPU-readable o wymiarach monitora.
        unsafe {
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .context("CreateTexture2D(staging) nie powiodło się")?;
        }
        let staging = staging.ok_or_else(|| anyhow!("CreateTexture2D nie zwróciło tekstury"))?;

        Ok(Self {
            _device: device,
            context,
            dupl,
            staging,
            width,
            height,
            desktop_rect,
        })
    }

    #[allow(clippy::type_complexity)]
    fn acquire_downscaled_into(
        &self,
        target_width: u32,
        wait_ms: u32,
        downscale_map: &mut DownscaleMap,
        out_rgb: &mut Vec<u8>,
    ) -> anyhow::Result<(DxgiAcquireStatus, u32, u32, Option<(bool, i32, i32)>)> {
        let (out_w, out_h) = compute_scaled_dims(self.width, self.height, target_width);
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_res: Option<IDXGIResource> = None;

        // SAFETY: Pobieramy bieżącą klatkę z DXGI Output Duplication z ograniczonym timeoutem oczekiwania.
        let acquire_res = unsafe {
            self.dupl
                .AcquireNextFrame(wait_ms.min(32), &mut frame_info, &mut desktop_res)
        };
        if let Err(err) = acquire_res {
            let code = err.code();
            if code == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok((DxgiAcquireStatus::Unchanged, out_w, out_h, None));
            }
            if code == DXGI_ERROR_ACCESS_LOST {
                return Ok((DxgiAcquireStatus::AccessLost, out_w, out_h, None));
            }
            return Err(anyhow!("DXGI AcquireNextFrame błąd: {err}"));
        }

        struct FrameGuard<'a>(&'a IDXGIOutputDuplication);
        impl Drop for FrameGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: Zwalnia klatkę DXGI po zakończeniu kopiowania na teksturę staging.
                unsafe {
                    let _ = self.0.ReleaseFrame();
                }
            }
        }
        let _frame_guard = FrameGuard(&self.dupl);

        let dxgi_cursor = if frame_info.LastMouseUpdateTime != 0 {
            Some((
                frame_info.PointerPosition.Visible.as_bool(),
                frame_info.PointerPosition.Position.x,
                frame_info.PointerPosition.Position.y,
            ))
        } else {
            None
        };

        if frame_info.AccumulatedFrames == 0 && !out_rgb.is_empty() {
            return Ok((DxgiAcquireStatus::Unchanged, out_w, out_h, dxgi_cursor));
        }

        let res = desktop_res.ok_or_else(|| anyhow!("DXGI AcquireNextFrame bez zasobu"))?;
        let gpu_tex: ID3D11Texture2D = res
            .cast()
            .context("Cast IDXGIResource -> ID3D11Texture2D")?;

        // SAFETY: Kopiujemy ramkę GPU do tekstury staging oraz mapujemy pamięć do odczytu CPU.
        unsafe {
            self.context.CopyResource(&self.staging, &gpu_tex);
        }
        drop(_frame_guard);

        struct MapGuard<'a> {
            ctx: &'a ID3D11DeviceContext,
            tex: &'a ID3D11Texture2D,
        }
        impl Drop for MapGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: Odmapowuje teksturę staging po zakończeniu odczytu pikseli.
                unsafe {
                    self.ctx.Unmap(self.tex, 0);
                }
            }
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: Mapujemy teksturę `D3D11_USAGE_STAGING` tylko do odczytu.
        unsafe {
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("ID3D11DeviceContext::Map nie powiodło się")?;
        }
        let _map_guard = MapGuard {
            ctx: &self.context,
            tex: &self.staging,
        };

        if mapped.pData.is_null() {
            return Err(anyhow!("DXGI Map zwróciło pusty wskaźnik pData"));
        }
        let row_pitch = mapped.RowPitch as usize;
        let total_bytes = row_pitch.saturating_mul(self.height as usize);
        // SAFETY: `mapped.pData` jest ważnym buforem o rozmiarze `RowPitch * height` do czasu `Unmap`.
        let bgra_slice =
            unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_bytes) };

        downscale_map.ensure(self.width, self.height, out_w, out_h);
        bgra_downscale_with_map(
            bgra_slice,
            self.width,
            self.height,
            row_pitch,
            downscale_map,
            out_rgb,
        );

        Ok((DxgiAcquireStatus::NewFrame, out_w, out_h, dxgi_cursor))
    }
}

/// Przechwytuje obraz pulpitu sprzętowo przez **DXGI Desktop Duplication** (`IDXGIOutputDuplication`),
/// z automatycznym i płynnym fallbackiem do lekkiego GDI `BitBlt` przy zmianie trybu/UAC/ekranie blokady.
pub struct ScreenCapturer {
    has_sent_frame: bool,
    last_target_width: u32,
    last_quality: u8,
    last_was_focus: bool,
    dxgi_dupl: Option<DxgiDuplicator>,
    dxgi_retry_after: Option<Instant>,
    gdi_surface: Option<PersistentGdiSurface>,
    clean_rgb_buf: Vec<u8>,
    work_rgb_buf: Vec<u8>,
    encode_buf: Vec<u8>,
    prev_focus_rgb: Vec<u8>,
    tile_scratch: Vec<u8>,
    tile_seq: u32,
    downscale_map: DownscaleMap,
    last_dims: (u32, u32),
    last_src_dims: (u32, u32),
    last_gdi_hash: u64,
    cursor_visible: bool,
    cursor_x: i32,
    cursor_y: i32,
}

impl Default for ScreenCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenCapturer {
    pub fn new() -> Self {
        Self {
            has_sent_frame: false,
            last_target_width: 0,
            last_quality: 0,
            last_was_focus: false,
            dxgi_dupl: None,
            dxgi_retry_after: None,
            gdi_surface: None,
            clean_rgb_buf: Vec::new(),
            work_rgb_buf: Vec::new(),
            encode_buf: Vec::new(),
            prev_focus_rgb: Vec::new(),
            tile_scratch: Vec::new(),
            tile_seq: 0,
            downscale_map: DownscaleMap::default(),
            last_dims: (0, 0),
            last_src_dims: (0, 0),
            last_gdi_hash: 0,
            cursor_visible: false,
            cursor_x: 0,
            cursor_y: 0,
        }
    }

    /// Zwalnia wszystkie bufory klatek oraz zasoby DXGI/GDI, gdy strumieniowanie jest wyłączone (`StreamMode::Off`).
    pub fn reset(&mut self) {
        let had_resources = self.dxgi_dupl.is_some()
            || self.gdi_surface.is_some()
            || self.clean_rgb_buf.capacity() > 0
            || self.work_rgb_buf.capacity() > 0
            || self.encode_buf.capacity() > 0
            || self.prev_focus_rgb.capacity() > 0
            || self.tile_scratch.capacity() > 0;

        self.has_sent_frame = false;
        self.last_target_width = 0;
        self.last_quality = 0;
        self.last_was_focus = false;
        self.dxgi_dupl = None;
        self.dxgi_retry_after = None;
        self.gdi_surface = None;
        self.last_dims = (0, 0);
        self.last_src_dims = (0, 0);
        self.last_gdi_hash = 0;
        self.tile_seq = 0;
        self.cursor_visible = false;
        self.cursor_x = 0;
        self.cursor_y = 0;

        self.clean_rgb_buf = Vec::new();
        self.work_rgb_buf = Vec::new();
        self.encode_buf = Vec::new();
        self.prev_focus_rgb = Vec::new();
        self.tile_scratch = Vec::new();
        self.downscale_map.clear_and_shrink();

        if had_resources {
            trim_process_working_set();
        }
    }

    /// Wymusza wysłanie pełnej klatki kluczowej przy kolejnym zrzucie (np. przy ponownym otwarciu Focus).
    pub fn force_keyframe(&mut self) {
        self.has_sent_frame = false;
        self.last_gdi_hash = 0;
        self.prev_focus_rgb.clear();
    }

    /// Przechwytuje i koduje klatkę ekranu. Zwraca `Ok(None)`, jeśli od ostatniej klatki obraz (i kursor w Focus) nie uległy zmianie.
    pub fn capture_encoded(
        &mut self,
        target_width: u32,
        quality: u8,
        prefer_webp: bool,
        is_focus: bool,
        wait_ms: u32,
    ) -> anyhow::Result<Option<CapturedFrame>> {
        let effective_width = if target_width == 0 {
            if is_focus {
                1600
            } else {
                480
            }
        } else if !is_focus {
            target_width.clamp(160, 800)
        } else {
            target_width
        };
        let effective_quality = quality.clamp(10, 100);
        let grid_quality_changed = !is_focus
            && self.last_quality != 0
            && self.last_quality.abs_diff(effective_quality) >= 8;

        if self.last_target_width != effective_width
            || self.last_was_focus != is_focus
            || grid_quality_changed
        {
            let left_focus = self.last_was_focus && !is_focus;
            // Po zmianie rozdzielczości, trybu (Grid <-> Focus) lub istotnej zmianie jakości w Grid
            // wymuś natychmiastowe wysłanie pełnej klatki.
            self.has_sent_frame = false;
            self.last_gdi_hash = 0;
            self.last_target_width = effective_width;
            self.last_quality = effective_quality;
            self.last_was_focus = is_focus;
            if !is_focus {
                self.dxgi_dupl = None;
                self.dxgi_retry_after = None;
                self.prev_focus_rgb = Vec::new();
                self.tile_scratch = Vec::new();
                self.tile_seq = 0;
                if left_focus {
                    self.clean_rgb_buf = Vec::new();
                    self.work_rgb_buf = Vec::new();
                    self.encode_buf = Vec::new();
                    self.downscale_map.clear_and_shrink();
                    trim_process_working_set();
                }
            } else {
                self.prev_focus_rgb.clear();
            }
        } else {
            self.last_quality = effective_quality;
        }

        let was_sent = self.has_sent_frame;
        if !self.capture_best_into(effective_width, is_focus, wait_ms)? {
            return Ok(None);
        }

        let (out_w, out_h) = self.last_dims;
        if out_w == 0 || out_h == 0 || self.clean_rgb_buf.is_empty() {
            return Ok(None);
        }

        let src_rgb: &[u8] = if is_focus
            && self.cursor_visible
            && self.last_src_dims.0 > 0
            && !is_remote_input_recently_active()
        {
            self.work_rgb_buf.clear();
            self.work_rgb_buf.extend_from_slice(&self.clean_rgb_buf);
            let (src_w, src_h) = self.last_src_dims;
            let cx = ((self.cursor_x as i64 * out_w as i64) / (src_w as i64).max(1))
                .clamp(0, out_w as i64 - 1) as i32;
            let cy = ((self.cursor_y as i64 * out_h as i64) / (src_h as i64).max(1))
                .clamp(0, out_h as i64 - 1) as i32;
            draw_cursor_overlay(&mut self.work_rgb_buf, out_w, out_h, cx, cy);
            &self.work_rgb_buf
        } else {
            &self.clean_rgb_buf
        };

        if is_focus {
            let Some((format, is_keyframe, frame_bytes)) = encode_focus_tile_delta(
                src_rgb,
                &mut self.prev_focus_rgb,
                out_w,
                out_h,
                &mut self.tile_seq,
                !was_sent,
                effective_quality,
                &mut self.tile_scratch,
                &mut self.encode_buf,
            )?
            else {
                return Ok(None);
            };
            self.has_sent_frame = true;
            return Ok(Some(CapturedFrame {
                width: out_w,
                height: out_h,
                format,
                is_keyframe,
                bytes: frame_bytes,
            }));
        }

        let format = encode_rgb_into(
            src_rgb,
            out_w,
            out_h,
            effective_quality,
            prefer_webp,
            &mut self.encode_buf,
        )?;
        self.has_sent_frame = true;

        Ok(Some(CapturedFrame {
            width: out_w,
            height: out_h,
            format,
            is_keyframe: !was_sent,
            bytes: self.encode_buf.clone(),
        }))
    }

    fn update_cursor_state(
        &mut self,
        is_focus: bool,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        dxgi_cursor: Option<(bool, i32, i32)>,
    ) -> bool {
        let mut cursor_changed = false;
        if is_focus {
            let sample = if let Some((dxgi_vis, nx, ny)) = dxgi_cursor {
                Some((
                    dxgi_vis && nx >= 0 && nx < width && ny >= 0 && ny < height,
                    nx,
                    ny,
                ))
            } else {
                let mut ci = CURSORINFO {
                    cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                // SAFETY: `GetCursorInfo` wypełnia `CURSORINFO` z poprawnym `cbSize`.
                if unsafe { GetCursorInfo(&mut ci) }.is_ok() {
                    let showing = (ci.flags.0 & CURSOR_SHOWING.0) != 0;
                    let nx = ci.ptScreenPos.x - left;
                    let ny = ci.ptScreenPos.y - top;
                    let vis = showing && nx >= 0 && nx < width && ny >= 0 && ny < height;
                    Some((vis, nx, ny))
                } else {
                    let mut pt = POINT::default();
                    // SAFETY: `GetCursorPos` wypełnia przekazaną strukturę `POINT` współrzędnymi ekranowymi.
                    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                        let nx = pt.x - left;
                        let ny = pt.y - top;
                        let vis = nx >= 0 && nx < width && ny >= 0 && ny < height;
                        Some((vis, nx, ny))
                    } else {
                        None
                    }
                }
            };

            if let Some((vis, nx, ny)) = sample {
                if vis != self.cursor_visible
                    || (vis && ((nx - self.cursor_x).abs() >= 2 || (ny - self.cursor_y).abs() >= 2))
                {
                    cursor_changed = true;
                }
                self.cursor_visible = vis;
                self.cursor_x = nx;
                self.cursor_y = ny;
            }
        } else {
            self.cursor_visible = false;
        }
        cursor_changed
    }

    fn capture_best_into(
        &mut self,
        target_width: u32,
        is_focus: bool,
        wait_ms: u32,
    ) -> anyhow::Result<bool> {
        // W układzie wielomonitorowym (`SM_CMONITORS > 1` / `SM_CXVIRTUALSCREEN > SM_CXSCREEN`) używamy GDI wirtualnego pulpitu,
        // a na standardowych stanowiskach z jednym ekranem głównym — sprzętowego DXGI Desktop Duplication.
        let is_multi_monitor = unsafe {
            let monitors = GetSystemMetrics(SM_CMONITORS);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let pw = GetSystemMetrics(SM_CXSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let ph = GetSystemMetrics(SM_CYSCREEN);
            monitors > 1 || vw > pw || vh > ph
        };

        // W trybie siatki (Grid, <= 1 FPS) nie utrzymujemy kontekstu D3D11/DXGI — oszczędza to 30-70 MB RAM/VRAM
        // oraz nie dezaktywuje sprzętowego DWM DirectFlip/MPO na stacji ucznia.
        if !is_focus {
            self.dxgi_dupl = None;
            self.dxgi_retry_after = None;
        } else if !is_multi_monitor {
            let retry_ok = self.dxgi_retry_after.is_none_or(|t| Instant::now() >= t);
            if self.dxgi_dupl.is_none() && retry_ok {
                match DxgiDuplicator::try_init() {
                    Ok(dupl) => {
                        self.dxgi_dupl = Some(dupl);
                        self.dxgi_retry_after = None;
                        // Zwolnij zbędny bufor GDI po przejściu na DXGI
                        self.gdi_surface = None;
                    }
                    Err(_) => {
                        self.dxgi_retry_after = Some(Instant::now() + Duration::from_millis(1500));
                    }
                }
            }

            if let Some(ref dupl) = self.dxgi_dupl {
                let src_w = dupl.width;
                let src_h = dupl.height;
                let left = dupl.desktop_rect.left;
                let top = dupl.desktop_rect.top;
                match dupl.acquire_downscaled_into(
                    target_width,
                    wait_ms,
                    &mut self.downscale_map,
                    &mut self.clean_rgb_buf,
                ) {
                    Ok((DxgiAcquireStatus::NewFrame, out_w, out_h, dxgi_cursor)) => {
                        // Zwolnij ewentualny bufor GDI utworzony podczas wcześniejszego fallbacku WAIT_TIMEOUT.
                        self.gdi_surface = None;
                        let cursor_changed = self.update_cursor_state(
                            is_focus,
                            left,
                            top,
                            src_w as i32,
                            src_h as i32,
                            dxgi_cursor,
                        );
                        self.last_src_dims = (src_w, src_h);
                        self.last_dims = (out_w, out_h);
                        let _ = cursor_changed;
                        return Ok(true);
                    }
                    Ok((DxgiAcquireStatus::Unchanged, out_w, out_h, dxgi_cursor)) => {
                        let expected_len = (out_w as usize)
                            .saturating_mul(out_h as usize)
                            .saturating_mul(3);
                        if self.has_sent_frame
                            && self.last_dims == (out_w, out_h)
                            && self.clean_rgb_buf.len() == expected_len
                        {
                            let cursor_changed = self.update_cursor_state(
                                is_focus,
                                left,
                                top,
                                src_w as i32,
                                src_h as i32,
                                dxgi_cursor,
                            );
                            return Ok(is_focus && cursor_changed);
                        }
                        // Jeśli brak jeszcze pierwszej klatki w tej rozdzielczości (świeży start Focus/Grid),
                        // pobierz pojedynczą klatkę bazową przez GDI, a od kolejnej będzie już samo DXGI.
                        return self.capture_gdi_into(target_width, is_focus);
                    }
                    Ok((DxgiAcquireStatus::AccessLost, _, _, _)) | Err(_) => {
                        self.dxgi_dupl = None;
                        self.last_gdi_hash = 0;
                        self.dxgi_retry_after = Some(Instant::now() + Duration::from_millis(400));
                    }
                }
            }
        }

        self.capture_gdi_into(target_width, is_focus)
    }

    fn capture_gdi_into(&mut self, target_width: u32, is_focus: bool) -> anyhow::Result<bool> {
        // SAFETY: `GetSystemMetrics` bezpiecznie odczytuje wymiary wirtualnego/głównego pulpitu.
        let (left, top, raw_w, raw_h) = unsafe {
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw > 0 && vh > 0 {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    vw,
                    vh,
                )
            } else {
                (
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                )
            }
        };

        if raw_w <= 0 || raw_h <= 0 {
            return Err(anyhow!("Nieprawidłowe wymiary ekranu GDI: {raw_w}x{raw_h}"));
        }
        let width = raw_w as u32;
        let height = raw_h as u32;

        struct DcGuard(HDC);
        impl Drop for DcGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    // SAFETY: Zwalnia DC pulpitu pobrane przez `GetDC(None)`.
                    unsafe {
                        let _ = ReleaseDC(None, self.0);
                    }
                }
            }
        }

        let stride = (width as usize) * 4;

        // SAFETY: Pobieramy DC ekranu tylko na czas `BitBlt` do trwałego bufora `PersistentGdiSurface`.
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(anyhow!("GetDC(None) nie powiodło się"));
            }
            let _screen_guard = DcGuard(screen_dc);

            let needs_recreate = match self.gdi_surface {
                Some(ref surf) => surf.width != raw_w || surf.height != raw_h,
                None => true,
            };
            if needs_recreate {
                self.gdi_surface = None;
                self.gdi_surface = Some(PersistentGdiSurface::new(screen_dc, raw_w, raw_h)?);
            }

            let Some(ref surface) = self.gdi_surface else {
                return Err(anyhow!("Brak bufora GDI DIBSection"));
            };
            BitBlt(
                surface.mem_dc,
                0,
                0,
                raw_w,
                raw_h,
                screen_dc,
                left,
                top,
                SRCCOPY,
            )
            .context("GDI BitBlt nie powiodło się")?;
            let _ = GdiFlush();
        }

        let cursor_changed = self.update_cursor_state(is_focus, left, top, raw_w, raw_h, None);

        let (out_w, out_h) = compute_scaled_dims(width, height, target_width);
        self.downscale_map.ensure(width, height, out_w, out_h);
        if let Some(ref surface) = self.gdi_surface {
            bgra_downscale_with_map(
                surface.bits_slice(),
                width,
                height,
                stride,
                &self.downscale_map,
                &mut self.clean_rgb_buf,
            );
        }
        self.last_src_dims = (width, height);
        self.last_dims = (out_w, out_h);

        if !is_focus {
            let hash = sample_frame_hash(&self.clean_rgb_buf);
            if self.has_sent_frame && hash == self.last_gdi_hash {
                return Ok(false);
            }
            self.last_gdi_hash = hash;
        } else {
            let _ = cursor_changed;
        }
        Ok(true)
    }
}

/// Wylicza docelowe wymiary proporcjonalne bez powiększania obrazu powyżej rozdzielczości natywnej.
pub fn compute_scaled_dims(src_w: u32, src_h: u32, target_width: u32) -> (u32, u32) {
    if target_width > 0 && src_w > target_width {
        let out_h = ((src_h as u64 * target_width as u64) / (src_w as u64).max(1)).max(1) as u32;
        (target_width, out_h)
    } else {
        (src_w, src_h)
    }
}

/// Jednoprzebiegowo skaluje ramkę `BGRA` (z opcjonalnym `row_pitch`) do ciasnego bufora `RGB`.
#[cfg(test)]
pub fn bgra_downscale_to_rgb_into(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    row_pitch: usize,
    out_w: u32,
    out_h: u32,
    dst: &mut Vec<u8>,
) {
    let mut map = DownscaleMap::default();
    map.ensure(src_w, src_h, out_w, out_h);
    bgra_downscale_with_map(src, src_w, src_h, row_pitch, &map, dst);
}

fn bgra_downscale_with_map(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    row_pitch: usize,
    map: &DownscaleMap,
    dst: &mut Vec<u8>,
) {
    dst.clear();
    if src_w == 0 || src_h == 0 || map.out_w == 0 || map.out_h == 0 {
        return;
    }
    let min_stride = (src_w as usize) * 4;
    if row_pitch < min_stride {
        return;
    }

    let out_len = (map.out_w as usize) * (map.out_h as usize) * 3;
    dst.resize(out_len, 0);

    // Ścieżka SIMD (AVX2/SSE4.1 przez fast_image_resize) dla ciasnego bufora BGRA przy skalowaniu.
    // Dla większych obrazów (Focus/Demo) używamy CatmullRom, a dla miniaturek Bilinear (ostry tekst ClearType).
    if (map.out_w != src_w || map.out_h != src_h)
        && row_pitch == min_stride
        && src.len() >= min_stride.saturating_mul(src_h as usize)
    {
        if let (Ok(src_img), Ok(mut dst_bgra)) = (
            fast_image_resize::images::ImageRef::new(
                src_w,
                src_h,
                &src[..min_stride * (src_h as usize)],
                fast_image_resize::PixelType::U8x4,
            ),
            Ok::<_, ()>(fast_image_resize::images::Image::new(
                map.out_w,
                map.out_h,
                fast_image_resize::PixelType::U8x4,
            )),
        ) {
            let mut resizer = fast_image_resize::Resizer::new();
            let filter = if map.out_w >= 1000 {
                fast_image_resize::FilterType::CatmullRom
            } else {
                fast_image_resize::FilterType::Bilinear
            };
            let opts = fast_image_resize::ResizeOptions::new()
                .resize_alg(fast_image_resize::ResizeAlg::Convolution(filter));
            if resizer.resize(&src_img, &mut dst_bgra, Some(&opts)).is_ok() {
                for (px, out_px) in dst_bgra
                    .buffer()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<3>().0.iter_mut())
                {
                    out_px[0] = px[2];
                    out_px[1] = px[1];
                    out_px[2] = px[0];
                }
                return;
            }
        }
    }

    if map.out_w == src_w && map.out_h == src_h {
        let out_stride = (src_w as usize) * 3;
        for y in 0..(src_h as usize) {
            let row_start = y * row_pitch;
            let row_end = row_start + min_stride;
            if row_end > src.len() {
                break;
            }
            let src_row = &src[row_start..row_end];
            let dst_row = &mut dst[y * out_stride..(y + 1) * out_stride];
            for (px, out_px) in src_row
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
        return;
    }

    let oh = map.out_h as u64;
    let max_sy = src_h.saturating_sub(1) as u64;
    let denom_y = oh.saturating_sub(1).max(1);
    let out_stride = (map.out_w as usize) * 3;

    for y in 0..(oh as usize) {
        let sy_fp = if oh <= 1 {
            0
        } else {
            ((y as u64) * max_sy * 256) / denom_y
        };
        let sy0 = (sy_fp >> 8).min(max_sy) as usize;
        let sy1 = (sy0 + 1).min(max_sy as usize);
        let fy = (sy_fp & 0xFF) as u32;
        let inv_fy = 256 - fy;

        let off0 = sy0 * row_pitch;
        let off1 = sy1 * row_pitch;
        if off0 + min_stride > src.len() || off1 + min_stride > src.len() {
            break;
        }
        let r0 = &src[off0..off0 + min_stride];
        let r1 = &src[off1..off1 + min_stride];
        let dst_row = &mut dst[y * out_stride..(y + 1) * out_stride];

        for (&(x0, x1, fx), out_px) in map
            .x_table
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

/// Konwertuje wiersze pikseli `BGRA` (z opcjonalnym wyrównaniem `row_pitch`) do ciasnego bufora `RGB`.
#[cfg(test)]
pub fn bgra_rows_to_rgb(src: &[u8], width: u32, height: u32, row_pitch: usize) -> Vec<u8> {
    let mut rgb = Vec::new();
    bgra_downscale_to_rgb_into(src, width, height, row_pitch, width, height, &mut rgb);
    rgb
}

/// Wylicza szybki 64-bitowy próbkowany skrót FNV-1a klatki RGB do pomijania identycznych obrazów GDI.
pub fn sample_frame_hash(rgb: &[u8]) -> u64 {
    if rgb.is_empty() {
        return 0;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    let step = (rgb.len() / 1024).max(3);
    let mut idx = 0usize;
    while idx < rgb.len() {
        hash ^= rgb[idx] as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        idx += step;
    }
    hash ^ (rgb.len() as u64)
}

// 1 = biała obwódka kursora, 2 = czarny środek strzałki, 0 = przezroczystość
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

/// Nakłada sprzętową strzałkę kursora DXGI na bufor RGB w trybie Focus z pełnym sprawdzeniem granic.
pub fn draw_cursor_overlay(rgb: &mut [u8], width: u32, height: u32, cx: i32, cy: i32) {
    let w = width as i32;
    let h = height as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(3);
    if rgb.len() < expected_len {
        return;
    }

    let scale: i32 = if width >= 960 { 2 } else { 1 };
    for (dy, row) in CURSOR_BITMAP.iter().enumerate() {
        for (dx, &px_kind) in row.iter().enumerate() {
            if px_kind == 0 {
                continue;
            }
            for sy in 0..scale {
                let py = cy + (dy as i32) * scale + sy;
                if py < 0 || py >= h {
                    continue;
                }
                for sx in 0..scale {
                    let px = cx + (dx as i32) * scale + sx;
                    if px < 0 || px >= w {
                        continue;
                    }
                    let offset = ((py as usize) * (width as usize) + (px as usize)) * 3;
                    if let Some(slot) = rgb.get_mut(offset..offset + 3) {
                        if px_kind == 1 {
                            slot[0] = 255;
                            slot[1] = 255;
                            slot[2] = 255;
                        } else {
                            slot[0] = 15;
                            slot[1] = 23;
                            slot[2] = 42;
                        }
                    }
                }
            }
        }
    }
}

/// Hybrydowo koduje klatkę Focus: pełny `JPEG` dla klatki kluczowej lub dużej zmiany (>45% ekranu)
/// albo lekką paczkę zmienionych kafelków `64×64` (`TDT1`) dla małych i średnich zmian.
#[allow(clippy::too_many_arguments)]
pub fn encode_focus_tile_delta(
    src_rgb: &[u8],
    prev_rgb: &mut Vec<u8>,
    width: u32,
    height: u32,
    seq: &mut u32,
    force_keyframe: bool,
    quality: u8,
    tile_scratch: &mut Vec<u8>,
    encode_buf: &mut Vec<u8>,
) -> anyhow::Result<Option<(ImageFormat, bool, Vec<u8>)>> {
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(3);
    if width == 0 || height == 0 || src_rgb.len() != expected_len {
        return Err(anyhow!(
            "Nieprawidłowy rozmiar bufora RGB dla Focus ({width}x{height})"
        ));
    }

    let canvas_w = u16::try_from(width)
        .map_err(|_| anyhow!("Szerokość ekranu przekracza limit TDT1: {width}"))?;
    let canvas_h = u16::try_from(height)
        .map_err(|_| anyhow!("Wysokość ekranu przekracza limit TDT1: {height}"))?;

    let is_keyframe = force_keyframe || prev_rgb.len() != src_rgb.len();
    if is_keyframe {
        prev_rgb.clear();
        prev_rgb.extend_from_slice(src_rgb);
        *seq = seq.wrapping_add(1).max(1);
        let fmt = encode_rgb_into(src_rgb, width, height, quality, false, encode_buf)?;
        return Ok(Some((fmt, true, encode_buf.clone())));
    }

    let cols = width.div_ceil(DEMO_TILE_SIZE);
    let rows = height.div_ceil(DEMO_TILE_SIZE);
    let total_tiles = (cols as usize).saturating_mul(rows as usize);
    let row_stride = (width as usize) * 3;
    let max_delta_tiles = (total_tiles.saturating_mul(45)) / 100;

    let mut dirty_rects = Vec::with_capacity(16);
    for ty_idx in 0..rows {
        let y = ty_idx * DEMO_TILE_SIZE;
        let th = DEMO_TILE_SIZE.min(height - y);
        for tx_idx in 0..cols {
            let x = tx_idx * DEMO_TILE_SIZE;
            let tw = DEMO_TILE_SIZE.min(width - x);
            let tile_row_bytes = (tw as usize) * 3;
            let x_off = (x as usize) * 3;
            let mut changed = false;
            for r in 0..(th as usize) {
                let off = ((y as usize) + r) * row_stride + x_off;
                if src_rgb[off..off + tile_row_bytes] != prev_rgb[off..off + tile_row_bytes] {
                    changed = true;
                    break;
                }
            }
            if changed {
                dirty_rects.push((x, y, tw, th));
                if dirty_rects.len() > max_delta_tiles {
                    prev_rgb.clear();
                    prev_rgb.extend_from_slice(src_rgb);
                    *seq = seq.wrapping_add(1).max(1);
                    let fmt = encode_rgb_into(src_rgb, width, height, quality, false, encode_buf)?;
                    return Ok(Some((fmt, true, encode_buf.clone())));
                }
            }
        }
    }

    if dirty_rects.is_empty() {
        return Ok(None);
    }

    let mut encoded_tiles = Vec::with_capacity(dirty_rects.len());
    for (x, y, tw, th) in dirty_rects {
        let tile = encode_single_tile(
            src_rgb,
            width,
            x,
            y,
            tw,
            th,
            false,
            false,
            quality,
            tile_scratch,
        )
        .map_err(|e| anyhow!("Błąd kodowania kafelka TDT1: {e}"))?;
        encoded_tiles.push(tile);
    }

    prev_rgb.clear();
    prev_rgb.extend_from_slice(src_rgb);
    *seq = seq.wrapping_add(1).max(1);
    let batch = pack_tile_batch(*seq, canvas_w, canvas_h, false, &encoded_tiles);
    Ok(Some((ImageFormat::TileDelta, false, batch)))
}

fn encode_rgb_into(
    rgb: &[u8],
    width: u32,
    height: u32,
    quality: u8,
    prefer_webp: bool,
    out_buf: &mut Vec<u8>,
) -> anyhow::Result<ImageFormat> {
    out_buf.clear();
    let clamped_q = quality.clamp(10, 100);
    if prefer_webp {
        let encoder = WebPEncoder::new_lossless(out_buf);
        encoder
            .write_image(rgb, width, height, ExtendedColorType::Rgb8)
            .context("Błąd kodowania WebP")?;
        Ok(ImageFormat::WebP)
    } else {
        let encoder = JpegEncoder::new_with_quality(out_buf, clamped_q);
        encoder
            .write_image(rgb, width, height, ExtendedColorType::Rgb8)
            .context("Błąd kodowania JPEG")?;
        Ok(ImageFormat::Jpeg)
    }
}

/// Skaluje proporcjonalnie obraz RGB do `target_width` i koduje do JPEG (z kontrolą jakości) lub WebP.
#[cfg(test)]
pub fn resize_and_encode(
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    target_width: u32,
    quality: u8,
    prefer_webp: bool,
) -> anyhow::Result<EncodedFrame> {
    if width == 0 || height == 0 || rgb.len() != (width as usize) * (height as usize) * 3 {
        return Err(anyhow!(
            "Nieprawidłowy rozmiar bufora RGB dla {width}x{height}"
        ));
    }

    let (out_w, out_h) = compute_scaled_dims(width, height, target_width);
    let mut encoded_bytes = Vec::with_capacity(32 * 1024);

    let (final_rgb, w_final, h_final) = if out_w == width && out_h == height {
        (rgb, width, height)
    } else {
        let mut bgra_tmp = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for px in rgb.as_chunks::<3>().0 {
            bgra_tmp.push(px[2]);
            bgra_tmp.push(px[1]);
            bgra_tmp.push(px[0]);
            bgra_tmp.push(255);
        }
        let mut scaled = Vec::new();
        bgra_downscale_to_rgb_into(
            &bgra_tmp,
            width,
            height,
            (width as usize) * 4,
            out_w,
            out_h,
            &mut scaled,
        );
        (scaled, out_w, out_h)
    };

    let format = encode_rgb_into(
        &final_rgb,
        w_final,
        h_final,
        quality,
        prefer_webp,
        &mut encoded_bytes,
    )?;

    Ok(EncodedFrame {
        width: w_final,
        height: h_final,
        format,
        bytes: encoded_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bgra_with_stride_and_encodes_jpeg_and_webp() {
        // 4x2 BGRA z paddingiem row_pitch = 20 bajtów zamiast 16
        let mut bgra = vec![0u8; 20 * 2];
        // Pierwszy piksel (0,0): B=10, G=20, R=30, A=255
        bgra[0] = 10;
        bgra[1] = 20;
        bgra[2] = 30;
        bgra[3] = 255;

        let rgb = bgra_rows_to_rgb(&bgra, 4, 2, 20);
        assert_eq!(rgb.len(), 4 * 2 * 3);
        assert_eq!(&rgb[0..3], &[30, 20, 10]);

        let jpeg = resize_and_encode(4, 2, rgb.clone(), 2, 75, false).expect("jpeg");
        assert_eq!(
            (jpeg.width, jpeg.height, jpeg.format),
            (2, 1, ImageFormat::Jpeg)
        );
        assert!(!jpeg.bytes.is_empty());

        let webp = resize_and_encode(4, 2, rgb, 4, 90, true).expect("webp");
        assert_eq!(
            (webp.width, webp.height, webp.format),
            (4, 2, ImageFormat::WebP)
        );
        assert!(webp.bytes.starts_with(b"RIFF"));
    }

    #[test]
    fn single_pass_downscale_cursor_overlay_and_hash_behave_safely() {
        let (ow, oh) = compute_scaled_dims(1920, 1080, 480);
        assert_eq!((ow, oh), (480, 270));
        let (fw, fh) = compute_scaled_dims(1920, 1080, 1280);
        assert_eq!((fw, fh), (1280, 720));

        // 8x4 BGRA -> 4x2 RGB z paddingiem row_pitch = 36 zamiast 32
        let src = vec![120u8; 36 * 4];
        let mut dst = Vec::new();
        bgra_downscale_to_rgb_into(&src, 8, 4, 36, 4, 2, &mut dst);
        assert_eq!(dst.len(), 4 * 2 * 3);
        assert_eq!(&dst[0..3], &[120, 120, 120]);

        let h1 = sample_frame_hash(&dst);
        dst[0] = 200;
        let h2 = sample_frame_hash(&dst);
        assert_ne!(h1, h2);

        // Kursor przy krawędzi obrazu nie powoduje paniki
        draw_cursor_overlay(&mut dst, 4, 2, 3, 1);
        draw_cursor_overlay(&mut dst, 4, 2, -2, -2);
        assert_eq!(&dst[(4 + 3) * 3..(4 + 3) * 3 + 3], &[255, 255, 255]);
    }

    #[test]
    fn focus_tdt1_keyframe_and_single_dirty_tile_delta_roundtrips() {
        use tablica_protocol::demo_codec::{apply_tile_batch_to_bgra, parse_tile_batch_header};

        let w = 128u32;
        let h = 128u32;
        let mut frame = vec![24u8; (w * h * 3) as usize];
        let mut prev = Vec::new();
        let mut scratch = Vec::new();
        let mut encode_buf = Vec::new();
        let mut seq = 0u32;

        // 1. Keyframe koduje pełny pojedynczy JPEG
        let (fmt1, is_kf, kf_bytes) = encode_focus_tile_delta(
            &frame,
            &mut prev,
            w,
            h,
            &mut seq,
            true,
            78,
            &mut scratch,
            &mut encode_buf,
        )
        .expect("kf ok")
        .expect("kf some");
        assert_eq!(fmt1, ImageFormat::Jpeg);
        assert!(is_kf);
        assert!(kf_bytes.starts_with(&[0xFF, 0xD8]));

        // Brak zmian -> None
        let empty = encode_focus_tile_delta(
            &frame,
            &mut prev,
            w,
            h,
            &mut seq,
            false,
            78,
            &mut scratch,
            &mut encode_buf,
        )
        .expect("noop ok");
        assert!(empty.is_none());

        // 2. Zmiana tylko w prawym dolnym kafelku (x=80, y=90) -> delta TDT1 zawiera dokładnie 1 kafelek
        for row in 90..110usize {
            for col in 80..110usize {
                let off = (row * (w as usize) + col) * 3;
                frame[off] = 10;
                frame[off + 1] = 140;
                frame[off + 2] = 240;
            }
        }
        let (fmt2, is_kf2, delta_bytes) = encode_focus_tile_delta(
            &frame,
            &mut prev,
            w,
            h,
            &mut seq,
            false,
            78,
            &mut scratch,
            &mut encode_buf,
        )
        .expect("delta ok")
        .expect("delta some");
        assert_eq!(fmt2, ImageFormat::TileDelta);
        assert!(!is_kf2);
        let delta_hdr = parse_tile_batch_header(&delta_bytes).expect("delta hdr");
        assert_eq!(
            (delta_hdr.seq, delta_hdr.is_keyframe, delta_hdr.tile_count),
            (2, false, 1)
        );

        let mut cw = w;
        let mut ch = h;
        let mut bgra = vec![24u8; (w * h * 4) as usize];
        apply_tile_batch_to_bgra(&delta_bytes, &mut cw, &mut ch, &mut bgra).expect("apply delta");
        assert_eq!((cw, ch), (w, h));
        let check_off = (95 * (w as usize) + 90) * 4;
        assert_eq!(&bgra[check_off..check_off + 3], &[240, 140, 10]);
    }

    #[test]
    fn reset_releases_all_buffers_capacity() {
        let mut cap = ScreenCapturer::new();
        cap.clean_rgb_buf = vec![1u8; 4096];
        cap.work_rgb_buf = vec![2u8; 4096];
        cap.encode_buf = vec![3u8; 4096];
        cap.prev_focus_rgb = vec![4u8; 4096];
        cap.tile_scratch = vec![5u8; 4096];
        cap.has_sent_frame = true;
        cap.last_was_focus = true;

        cap.reset();

        assert_eq!(cap.clean_rgb_buf.capacity(), 0);
        assert_eq!(cap.work_rgb_buf.capacity(), 0);
        assert_eq!(cap.encode_buf.capacity(), 0);
        assert_eq!(cap.prev_focus_rgb.capacity(), 0);
        assert_eq!(cap.tile_scratch.capacity(), 0);
        assert!(cap.dxgi_dupl.is_none());
        assert!(cap.gdi_surface.is_none());
        assert!(!cap.has_sent_frame);
        assert!(!cap.last_was_focus);
    }
}
