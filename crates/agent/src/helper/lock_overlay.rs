use image::ImageFormat;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::auth::{now_epoch_ms, verify_secret};
use tablica_protocol::demo_codec::apply_tile_batch_to_bgra;
use tracing::{info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    Polygon, SelectObject, SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_SINGLELINE,
    DT_WORDBREAK, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetSystemMetrics, KillTimer, PostMessageW, PostQuitMessage,
    PostThreadMessageW, RegisterClassExW, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, HWND_TOPMOST, KBDLLHOOKSTRUCT, MSG, SM_CXSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const DEFAULT_LOCK_HEADLINE: &str = "Pauza na chwilę — spójrz na tablicę";

fn resolve_lock_headline(raw_msg: &str) -> String {
    let trimmed = raw_msg.trim();
    if trimmed.is_empty() {
        return DEFAULT_LOCK_HEADLINE.to_string();
    }
    let lower = trimmed.to_lowercase();
    if matches!(
        lower.as_str(),
        "ekran zablokowany"
            | "ekran zablokowany przez nauczyciela"
            | "uwaga! spójrz na tablicę."
            | "proszę o ciszę i uwagę na tablicę!"
            | "oczy na tablicę!"
            | "odłóż myszkę • podnieś wzrok • posłuchaj nauczyciela"
            | "pauza na chwilę — spójrz na tablicę"
    ) {
        return DEFAULT_LOCK_HEADLINE.to_string();
    }
    trimmed.to_string()
}

#[derive(Default)]
struct OverlayGdiCache {
    mem_dc: HDC,
    back_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    back_w: i32,
    back_h: i32,
    bg_brush: HBRUSH,
    badge_font: HFONT,
    title_font: HFONT,
    body_font: HFONT,
    footer_font: HFONT,
    lock_headline_font: HFONT,
    lock_headline_px: i32,
    lock_backdrop_w: i32,
    lock_backdrop_h: i32,
    lock_backdrop_bgra: Vec<u8>,
}

impl OverlayGdiCache {
    unsafe fn ensure_fonts_and_brush(&mut self) {
        if self.bg_brush.is_invalid() {
            self.bg_brush = CreateSolidBrush(COLORREF(0x001C_0F07));
        }
        if self.badge_font.is_invalid() {
            let font_face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
            self.badge_font = CreateFontW(
                16,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(font_face.as_ptr()),
            );
            self.title_font = CreateFontW(
                42,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(font_face.as_ptr()),
            );
            self.body_font = CreateFontW(
                26,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(font_face.as_ptr()),
            );
            self.footer_font = CreateFontW(
                -15,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(font_face.as_ptr()),
            );
        }
    }

    unsafe fn ensure_lock_headline_font(&mut self, px: i32) -> HFONT {
        let clamped_px = px.clamp(18, 96);
        if self.lock_headline_font.is_invalid() || self.lock_headline_px != clamped_px {
            if !self.lock_headline_font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.lock_headline_font.0));
                self.lock_headline_font = HFONT::default();
            }
            let face: Vec<u16> = "Bahnschrift SemiBold Condensed\0".encode_utf16().collect();
            self.lock_headline_font = CreateFontW(
                -clamped_px,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(face.as_ptr()),
            );
            self.lock_headline_px = clamped_px;
        }
        self.lock_headline_font
    }

    fn ensure_lock_backdrop(&mut self, w: i32, h: i32) -> &[u8] {
        let cw = w.max(1);
        let ch = h.max(1);
        if self.lock_backdrop_w != cw
            || self.lock_backdrop_h != ch
            || self.lock_backdrop_bgra.is_empty()
        {
            self.lock_backdrop_bgra = build_lock_backdrop_bgra(cw as u32, ch as u32);
            self.lock_backdrop_w = cw;
            self.lock_backdrop_h = ch;
        }
        &self.lock_backdrop_bgra
    }

    unsafe fn ensure_back_buffer(&mut self, hdc: HDC, w: i32, h: i32) -> bool {
        if !self.mem_dc.is_invalid()
            && !self.back_bmp.is_invalid()
            && self.back_w == w
            && self.back_h == h
        {
            return true;
        }
        self.release_back_buffer();
        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.is_invalid() {
            return false;
        }
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem_dc);
            return false;
        }
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        self.mem_dc = mem_dc;
        self.back_bmp = bmp;
        self.old_bmp = old_bmp;
        self.back_w = w;
        self.back_h = h;
        true
    }

    unsafe fn release_back_buffer(&mut self) {
        if !self.mem_dc.is_invalid() {
            if !self.old_bmp.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_bmp);
            }
            if !self.back_bmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
            }
            let _ = DeleteDC(self.mem_dc);
        } else if !self.back_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
        }
        self.mem_dc = HDC::default();
        self.back_bmp = HBITMAP::default();
        self.old_bmp = HGDIOBJ::default();
        self.back_w = 0;
        self.back_h = 0;
    }

    unsafe fn release_idle_buffers(&mut self) {
        self.release_back_buffer();
        self.lock_backdrop_w = 0;
        self.lock_backdrop_h = 0;
        self.lock_backdrop_bgra = Vec::new();
    }

    unsafe fn release_all(&mut self) {
        self.release_idle_buffers();
        if !self.bg_brush.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(self.bg_brush.0));
            self.bg_brush = HBRUSH::default();
        }
        for font in [
            &mut self.badge_font,
            &mut self.title_font,
            &mut self.body_font,
            &mut self.footer_font,
            &mut self.lock_headline_font,
        ] {
            if !font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(font.0));
                *font = HFONT::default();
            }
        }
        self.lock_headline_px = 0;
    }
}

thread_local! {
    static OVERLAY_GDI_CACHE: RefCell<OverlayGdiCache> = RefCell::new(OverlayGdiCache::default());
}

const WATCHDOG_TIMEOUT_MS: i64 = 30_000;
const TIMER_ID_WATCHDOG: usize = 1;
const WM_APP_SYNC_STATE: u32 = 0x8001;

const VK_BACK_U32: u32 = 0x08;
const VK_RETURN_U32: u32 = 0x0D;
const VK_SHIFT_I32: i32 = 0x10;
const VK_CONTROL_I32: i32 = 0x11;
const VK_MENU_I32: i32 = 0x12; // Alt
const VK_ESCAPE_U32: u32 = 0x1B;
const VK_U_U32: u32 = 0x55;

static GLOBAL_LOCK_STATE: OnceLock<Arc<LockSharedState>> = OnceLock::new();

struct DemoFrameBgra {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

struct LockSharedState {
    active: AtomicBool,
    soft_pause: AtomicBool,
    demo_active: AtomicBool,
    demo_decoding: AtomicBool,
    pin_prompt_open: AtomicBool,
    last_contact_ms: AtomicI64,
    frame_version: AtomicI64,
    message: Mutex<String>,
    unlock_pin_hash: Mutex<String>,
    pin_buffer: Mutex<String>,
    pin_status: Mutex<String>,
    demo_frame: Mutex<Option<DemoFrameBgra>>,
    demo_cursor: Mutex<Option<(u16, u16, u16, u16)>>,
    overlay_hwnd: Mutex<Option<isize>>,
}

impl LockSharedState {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            soft_pause: AtomicBool::new(false),
            demo_active: AtomicBool::new(false),
            demo_decoding: AtomicBool::new(false),
            pin_prompt_open: AtomicBool::new(false),
            last_contact_ms: AtomicI64::new(now_epoch_ms()),
            frame_version: AtomicI64::new(1),
            message: Mutex::new(DEFAULT_LOCK_HEADLINE.to_string()),
            unlock_pin_hash: Mutex::new(String::new()),
            pin_buffer: Mutex::new(String::new()),
            pin_status: Mutex::new(String::new()),
            demo_frame: Mutex::new(None),
            demo_cursor: Mutex::new(None),
            overlay_hwnd: Mutex::new(None),
        }
    }

    fn is_overlay_visible(&self) -> bool {
        self.active.load(Ordering::SeqCst) || self.demo_active.load(Ordering::SeqCst)
    }

    fn should_block_input(&self) -> bool {
        self.demo_active.load(Ordering::SeqCst)
            || (self.active.load(Ordering::SeqCst) && !self.soft_pause.load(Ordering::SeqCst))
    }

    fn bump_version(&self) {
        self.frame_version.fetch_add(1, Ordering::SeqCst);
    }
}

/// Wylicza prostokąt docelowy z zachowaniem proporcji obrazu wewnątrz ekranu ucznia.
pub fn compute_letterbox_rect(
    canvas_w: i32,
    canvas_h: i32,
    src_w: i32,
    src_h: i32,
) -> (i32, i32, i32, i32) {
    if canvas_w <= 0 || canvas_h <= 0 || src_w <= 0 || src_h <= 0 {
        return (0, 0, canvas_w.max(1), canvas_h.max(1));
    }
    let scaled_w_for_h = (src_w as i64 * canvas_h as i64) / (src_h as i64);
    if scaled_w_for_h <= canvas_w as i64 {
        let w = (scaled_w_for_h as i32).max(1);
        let x = (canvas_w - w) / 2;
        (x, 0, w, canvas_h)
    } else {
        let h = (((src_h as i64 * canvas_w as i64) / (src_w as i64)) as i32).max(1);
        let y = (canvas_h - h) / 2;
        (0, y, canvas_w, h)
    }
}

/// Dekoduje klatkę JPEG trybu Demo do bufora pikseli BGRA gotowego dla GDI `StretchDIBits`.
pub fn decode_demo_jpeg_to_bgra(jpeg_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if jpeg_bytes.is_empty() {
        return Err("Pusty bufor JPEG".to_string());
    }
    let dyn_img = image::load_from_memory_with_format(jpeg_bytes, ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    let rgb = dyn_img.to_rgb8();
    let width = rgb.width();
    let height = rgb.height();
    if width == 0 || height == 0 {
        return Err("Nieprawidłowe wymiary obrazu JPEG (0x0)".to_string());
    }
    let raw = rgb.into_raw();
    let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for px in raw.as_chunks::<3>().0 {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(255);
    }
    Ok((width, height, bgra))
}

fn apply_demo_tiles_to_shared_state(state: &LockSharedState, payload: &[u8]) -> Result<(), String> {
    let mut guard = match state.demo_frame.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let df = guard.get_or_insert_with(|| DemoFrameBgra {
        width: 0,
        height: 0,
        bgra: Vec::new(),
    });
    if let Err(err) = apply_tile_batch_to_bgra(payload, &mut df.width, &mut df.height, &mut df.bgra)
    {
        if df.width == 0 || df.height == 0 || df.bgra.is_empty() {
            *guard = None;
        }
        return Err(err);
    }
    if !state.demo_active.load(Ordering::SeqCst) {
        *guard = None;
        return Ok(());
    }
    state.bump_version();
    Ok(())
}

fn run_demo_tile_decoder_loop(state: Arc<LockSharedState>, rx: std::sync::mpsc::Receiver<Vec<u8>>) {
    while let Ok(payload) = rx.recv() {
        if !state.demo_active.load(Ordering::SeqCst) {
            if let Ok(mut guard) = state.demo_frame.lock() {
                *guard = None;
            }
            continue;
        }
        match apply_demo_tiles_to_shared_state(&state, &payload) {
            Ok(()) => refresh_overlay_window(&state),
            Err(err) => {
                warn!(
                    error = %err,
                    bytes = payload.len(),
                    "Nie udało się zdekodować paczki kafelków TDT1 Demo"
                );
            }
        }
    }
}

/// Bezpieczny kontroler pełnoekranowej nakładki blokującej i trybu Pokazu Ekranu Nauczyciela
/// (`WS_EX_TOPMOST` + haki LL) z awaryjnym skrótem `Ctrl + Alt + Shift + U` oraz 30s watchdogiem.
pub struct LockOverlayController {
    state: Arc<LockSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
    decode_tx: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    decode_join: Option<JoinHandle<()>>,
}

impl LockOverlayController {
    pub fn spawn() -> Self {
        let state = GLOBAL_LOCK_STATE
            .get_or_init(|| Arc::new(LockSharedState::new()))
            .clone();

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-lock-overlay".to_string())
            .spawn(move || {
                run_win32_overlay_loop(thread_state, tid_tx);
            })
            .ok();

        let (decode_tx_raw, decode_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(24);
        let decode_state = state.clone();
        let decode_join = std::thread::Builder::new()
            .name("tablica-demo-decoder".to_string())
            .spawn(move || {
                run_demo_tile_decoder_loop(decode_state, decode_rx);
            })
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
            decode_tx: Some(decode_tx_raw),
            decode_join,
        }
    }

    pub fn is_locked(&self) -> bool {
        self.state.active.load(Ordering::SeqCst)
    }

    pub fn touch_service_contact(&self) {
        self.state
            .last_contact_ms
            .store(now_epoch_ms(), Ordering::SeqCst);
    }

    pub fn set_lock(&self, active: bool, message: &str, unlock_pin_hash: &str, soft_pause: bool) {
        self.touch_service_contact();
        self.state.soft_pause.store(soft_pause, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.message.lock() {
            *guard = if message.trim().is_empty() {
                DEFAULT_LOCK_HEADLINE.to_string()
            } else {
                message.to_string()
            };
        }
        if let Ok(mut guard) = self.state.unlock_pin_hash.lock() {
            *guard = unlock_pin_hash.trim().to_string();
        }
        if !active && !self.state.demo_active.load(Ordering::SeqCst) {
            self.state.pin_prompt_open.store(false, Ordering::SeqCst);
            if let Ok(mut p) = self.state.pin_buffer.lock() {
                p.clear();
            }
            if let Ok(mut s) = self.state.pin_status.lock() {
                s.clear();
            }
        }
        self.state.active.store(active, Ordering::SeqCst);
        self.state.bump_version();
        self.notify_window_sync();
    }

    pub fn set_demo_mode(&self, active: bool) {
        info!(
            active,
            "Zmiana stanu Pokazu Ekranu Nauczyciela (Demo) w nakładce"
        );
        self.touch_service_contact();
        self.state.demo_active.store(active, Ordering::SeqCst);
        if !active {
            if let Ok(mut guard) = self.state.demo_frame.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = self.state.demo_cursor.lock() {
                *guard = None;
            }
            if !self.state.active.load(Ordering::SeqCst) {
                self.state.pin_prompt_open.store(false, Ordering::SeqCst);
            }
        }
        self.state.bump_version();
        self.notify_window_sync();
    }

    pub fn enqueue_demo_tiles(&self, payload: Vec<u8>) {
        self.touch_service_contact();
        if !self.state.demo_active.load(Ordering::SeqCst) || payload.is_empty() {
            return;
        }
        if let Some(ref tx) = self.decode_tx {
            if let Err(std::sync::mpsc::TrySendError::Full(_)) = tx.try_send(payload) {
                warn!("Kolejka dekodera kafelków TDT1 pełna — pominięto najnowszą paczkę");
            }
        }
    }

    pub fn set_demo_cursor(&self, x: u16, y: u16, canvas_w: u16, canvas_h: u16, visible: bool) {
        self.touch_service_contact();
        if !self.state.demo_active.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.state.demo_cursor.lock() {
            *guard = if visible && canvas_w > 0 && canvas_h > 0 {
                Some((x, y, canvas_w, canvas_h))
            } else {
                None
            };
        }
        self.state.bump_version();
        self.notify_window_sync();
    }

    pub fn set_demo_frame(&self, jpeg_bytes: &[u8]) {
        self.touch_service_contact();
        if !self.state.demo_active.load(Ordering::SeqCst) || jpeg_bytes.is_empty() {
            return;
        }
        if self
            .state
            .demo_decoding
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        match decode_demo_jpeg_to_bgra(jpeg_bytes) {
            Ok((width, height, bgra)) => {
                if self.state.demo_active.load(Ordering::SeqCst) {
                    if let Ok(mut guard) = self.state.demo_frame.lock() {
                        *guard = Some(DemoFrameBgra {
                            width,
                            height,
                            bgra,
                        });
                    }
                    self.state.bump_version();
                    self.notify_window_sync();
                }
            }
            Err(err) => {
                warn!(
                    error = %err,
                    bytes = jpeg_bytes.len(),
                    "Nie udało się zdekodować klatki JPEG Demo"
                );
            }
        }

        self.state.demo_decoding.store(false, Ordering::SeqCst);
    }

    fn notify_window_sync(&self) {
        if let Ok(guard) = self.state.overlay_hwnd.lock() {
            if let Some(raw) = *guard {
                let hwnd = HWND(raw as *mut _);
                // SAFETY: `hwnd` pochodzi z naszego żywego wątku Win32 i obsługuje `WM_APP_SYNC_STATE`.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_APP_SYNC_STATE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for LockOverlayController {
    fn drop(&mut self) {
        self.state.active.store(false, Ordering::SeqCst);
        self.state.demo_active.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.demo_frame.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.state.demo_cursor.lock() {
            *guard = None;
        }
        self.decode_tx.take();
        if let Some(handle) = self.decode_join.take() {
            let _ = handle.join();
        }
        self.notify_window_sync();
        if self.thread_id != 0 {
            // SAFETY: Wysyła `WM_QUIT` do własnego wątku Win32 w celu czystego zdjęcia haków i zamknięcia okna.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

struct HookGuard {
    kbd: Option<HHOOK>,
    mouse: Option<HHOOK>,
}

impl HookGuard {
    fn new() -> Self {
        Self {
            kbd: None,
            mouse: None,
        }
    }

    fn ensure_installed(&mut self) {
        if self.kbd.is_none() {
            // SAFETY: `WH_KEYBOARD_LL` działa w kontekście wątku z pętlą komunikatów `GetMessageW`
            // i akceptuje `None` jako moduł dla haków low-level w aplikacji desktopowej.
            match unsafe {
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0)
            } {
                Ok(h) => self.kbd = Some(h),
                Err(err) => warn!(error = %err, "Nie udało się zainstalować WH_KEYBOARD_LL"),
            }
        }
        if self.mouse.is_none() {
            // SAFETY: `WH_MOUSE_LL` jak wyżej.
            match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), None, 0) } {
                Ok(h) => self.mouse = Some(h),
                Err(err) => warn!(error = %err, "Nie udało się zainstalować WH_MOUSE_LL"),
            }
        }
    }

    fn uninstall(&mut self) {
        if let Some(h) = self.kbd.take() {
            // SAFETY: `h` było poprawnie zwrócone przez `SetWindowsHookExW`.
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
        if let Some(h) = self.mouse.take() {
            // SAFETY: `h` było poprawnie zwrócone przez `SetWindowsHookExW`.
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        self.uninstall();
    }
}

fn get_virtual_screen_rect() -> (i32, i32, i32, i32) {
    // SAFETY: `GetSystemMetrics` jest bezpieczną funkcją Win32 zwracającą wymiary pulpitu.
    unsafe {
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
    }
}

fn run_win32_overlay_loop(state: Arc<LockSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: `GetCurrentThreadId` zwraca ID bieżącego wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaLockOverlayWnd\0".encode_utf16().collect();
    let window_title: Vec<u16> = "Tablica RMM Blokada\0".encode_utf16().collect();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: Rejestrujemy klasę okna i tworzymy ukryte okno `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_POPUP`
    // na wyłącznym wątku Win32 zarządzającym kolejką komunikatów.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        let (x, y, w, h) = get_virtual_screen_rect();
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_title.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna nakładki blokującej");
                return;
            }
        }
    };

    if let Ok(mut guard) = state.overlay_hwnd.lock() {
        *guard = Some(hwnd.0 as isize);
    }

    let mut hooks = HookGuard::new();
    let mut currently_visible = false;
    let mut timer_active = false;
    let mut last_rendered_version: i64 = 0;
    let mut last_bounds: (i32, i32, i32, i32) = (0, 0, 0, 0);
    let mut msg = MSG::default();

    // SAFETY: Pętla komunikatów Win32 działa do otrzymania `WM_QUIT`; timer watchdoga jest
    // aktywny wyłącznie gdy nakładka/Demo jest widoczna (0 wybudzeń w stanie bezczynności).
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP_SYNC_STATE || msg.message == WM_TIMER {
                sync_overlay_and_hooks(
                    &state,
                    hwnd,
                    &mut hooks,
                    &mut currently_visible,
                    &mut timer_active,
                    &mut last_rendered_version,
                    &mut last_bounds,
                );
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        hooks.uninstall();
        if timer_active {
            let _ = KillTimer(hwnd, TIMER_ID_WATCHDOG);
        }
        OVERLAY_GDI_CACHE.with(|cell| {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                cache.release_all();
            }
        });
        let _ = DestroyWindow(hwnd);
    }

    if let Ok(mut guard) = state.overlay_hwnd.lock() {
        *guard = None;
    }
}

fn sync_overlay_and_hooks(
    state: &Arc<LockSharedState>,
    hwnd: HWND,
    hooks: &mut HookGuard,
    currently_visible: &mut bool,
    timer_active: &mut bool,
    last_rendered_version: &mut i64,
    last_bounds: &mut (i32, i32, i32, i32),
) {
    let mut any_visible = state.is_overlay_visible();
    if any_visible {
        let last_contact = state.last_contact_ms.load(Ordering::SeqCst);
        if now_epoch_ms().saturating_sub(last_contact) > WATCHDOG_TIMEOUT_MS {
            warn!("Watchdog nakładki/Demo (30s braku kontaktu z agent-service) — automatyczne wyłączenie");
            state.active.store(false, Ordering::SeqCst);
            state.demo_active.store(false, Ordering::SeqCst);
            state.pin_prompt_open.store(false, Ordering::SeqCst);
            if let Ok(mut guard) = state.demo_frame.lock() {
                *guard = None;
            }
            state.bump_version();
            any_visible = false;
        }
    }

    if any_visible {
        hooks.ensure_installed();
        if !*timer_active {
            // SAFETY: Ustawiamy lekki timer 1000 ms tylko na czas widoczności nakładki/Demo.
            unsafe {
                let _ = SetTimer(hwnd, TIMER_ID_WATCHDOG, 1000, None);
            }
            *timer_active = true;
        }
        let bounds = get_virtual_screen_rect();
        let (x, y, w, h) = bounds;
        let current_ver = state.frame_version.load(Ordering::SeqCst);
        let bounds_changed = bounds != *last_bounds;
        if !*currently_visible || bounds_changed || current_ver != *last_rendered_version {
            // SAFETY: Okno `hwnd` należy do bieżącego wątku; utrzymujemy je ponad innymi oknami bez migotania tła.
            unsafe {
                if !*currently_visible || bounds_changed {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        x,
                        y,
                        w,
                        h,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    *last_bounds = bounds;
                }
                if !*currently_visible {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    *currently_visible = true;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            *last_rendered_version = current_ver;
        }
    } else if *currently_visible {
        hooks.uninstall();
        if *timer_active {
            // SAFETY: Wyłączamy timer w spoczynku, aby wątek haków spał w `GetMessageW`.
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ID_WATCHDOG);
            }
            *timer_active = false;
        }
        // SAFETY: Ukrywamy nakładkę po zdjęciu blokady / zakończeniu pokazu oraz zwalniamy bufory ekranu i tła.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            OVERLAY_GDI_CACHE.with(|cell| {
                if let Ok(mut cache) = cell.try_borrow_mut() {
                    cache.release_idle_buffers();
                }
            });
        }
        crate::helper::dxgi_capture::trim_process_working_set();
        *currently_visible = false;
    } else {
        hooks.uninstall();
        if *timer_active {
            // SAFETY: Wyłączamy timer w spoczynku.
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ID_WATCHDOG);
            }
            *timer_active = false;
        }
    }
}

// SAFETY: Callback procedury okna Win32 wywoływany przez `DispatchMessageW` na wątku posiadającym okno.
unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_overlay(hwnd);
            LRESULT(0)
        }
        WM_APP_SYNC_STATE => LRESULT(0),
        WM_CLOSE => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// SAFETY: Wywoływana wyłącznie z `overlay_wnd_proc` podczas obsługi `WM_PAINT` dla ważnego `HWND`.
unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let canvas_w = (rect.right - rect.left).max(1);
    let canvas_h = (rect.bottom - rect.top).max(1);

    let (target_dc, using_back_buf, bg_brush, badge_font, title_font, body_font, footer_font) =
        OVERLAY_GDI_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.ensure_fonts_and_brush();
            let has_buf = cache.ensure_back_buffer(hdc, canvas_w, canvas_h);
            let dc = if has_buf { cache.mem_dc } else { hdc };
            (
                dc,
                has_buf,
                cache.bg_brush,
                cache.badge_font,
                cache.title_font,
                cache.body_font,
                cache.footer_font,
            )
        });

    let _ = SetBkMode(target_dc, TRANSPARENT);

    let (demo_active, message_text, pin_open, pin_len, pin_status) =
        if let Some(state) = GLOBAL_LOCK_STATE.get() {
            let d_act = state.demo_active.load(Ordering::SeqCst);
            let msg = state
                .message
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| DEFAULT_LOCK_HEADLINE.to_string());
            let open = state.pin_prompt_open.load(Ordering::SeqCst);
            let plen = state.pin_buffer.lock().map(|g| g.len()).unwrap_or(0);
            let pstatus = state
                .pin_status
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            (d_act, msg, open, plen, pstatus)
        } else {
            (
                false,
                DEFAULT_LOCK_HEADLINE.to_string(),
                false,
                0,
                String::new(),
            )
        };

    if demo_active {
        let _ = FillRect(target_dc, &rect, bg_brush);
    }

    let mut demo_rect_drawn: Option<(i32, i32, i32, i32)> = None;
    if demo_active {
        if let Some(state) = GLOBAL_LOCK_STATE.get() {
            if let Ok(guard) = state.demo_frame.lock() {
                if let Some(ref df) = *guard {
                    if df.width > 0 && df.height > 0 && !df.bgra.is_empty() {
                        let (dx, dy, dw, dh) = compute_letterbox_rect(
                            canvas_w,
                            canvas_h,
                            df.width as i32,
                            df.height as i32,
                        );
                        let mut bmi = BITMAPINFO::default();
                        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        bmi.bmiHeader.biWidth = df.width as i32;
                        bmi.bmiHeader.biHeight = -(df.height as i32);
                        bmi.bmiHeader.biPlanes = 1;
                        bmi.bmiHeader.biBitCount = 32;
                        bmi.bmiHeader.biCompression = BI_RGB.0;

                        let _ = SetStretchBltMode(target_dc, COLORONCOLOR);
                        let _ = StretchDIBits(
                            target_dc,
                            dx,
                            dy,
                            dw,
                            dh,
                            0,
                            0,
                            df.width as i32,
                            df.height as i32,
                            Some(df.bgra.as_ptr().cast()),
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                        demo_rect_drawn = Some((dx, dy, dw, dh));
                    }
                }
            }
        }
    }
    let painted_demo = demo_rect_drawn.is_some();

    if let Some((dx, dy, dw, dh)) = demo_rect_drawn {
        if let Some(state) = GLOBAL_LOCK_STATE.get() {
            if let Ok(cur_guard) = state.demo_cursor.lock() {
                if let Some((cx, cy, cw, ch)) = *cur_guard {
                    if cw > 0 && ch > 0 {
                        let px =
                            dx + ((cx as i64 * dw as i64) / (cw as i64)).clamp(0, dw as i64) as i32;
                        let py =
                            dy + ((cy as i64 * dh as i64) / (ch as i64)).clamp(0, dh as i64) as i32;
                        draw_vector_cursor_gdi(target_dc, px, py);
                    }
                }
            }
        }
    }

    let old_font = SelectObject(target_dc, HGDIOBJ(title_font.0));

    if demo_active {
        if !painted_demo {
            SetTextColor(target_dc, COLORREF(0x00F8_BD38));
            let mut wait_title: Vec<u16> = "POKAZ EKRANU NAUCZYCIELA — NA ŻYWO"
                .encode_utf16()
                .collect();
            let mut title_rect = RECT {
                left: rect.left + 40,
                top: canvas_h / 2 - 48,
                right: rect.right - 40,
                bottom: canvas_h / 2 + 12,
            };
            DrawTextW(
                target_dc,
                &mut wait_title,
                &mut title_rect,
                DT_CENTER | DT_WORDBREAK,
            );

            SelectObject(target_dc, HGDIOBJ(body_font.0));
            SetTextColor(target_dc, COLORREF(0x00F5_F5F5));
            let mut wait_sub: Vec<u16> = "Trwa łączenie z ekranem nauczyciela..."
                .encode_utf16()
                .collect();
            let mut sub_rect = RECT {
                left: rect.left + 40,
                top: canvas_h / 2 + 18,
                right: rect.right - 40,
                bottom: canvas_h / 2 + 70,
            };
            DrawTextW(target_dc, &mut wait_sub, &mut sub_rect, DT_CENTER);
        }

        // Kompaktowa górna etykieta statusu w trybie Demo
        let pill_w = 320.min((canvas_w - 32).max(1));
        let pill_x = (canvas_w - pill_w) / 2;
        let pill_rect = RECT {
            left: pill_x,
            top: 6,
            right: pill_x + pill_w,
            bottom: 30,
        };
        let pill_brush = CreateSolidBrush(COLORREF(0x00D8_4E1D)); // Błękit #1D4ED8 (BGR)
        let _ = FillRect(target_dc, &pill_rect, pill_brush);
        let _ = DeleteObject(HGDIOBJ(pill_brush.0));

        SelectObject(target_dc, HGDIOBJ(badge_font.0));
        SetTextColor(target_dc, COLORREF(0x00FF_FFFF));
        let mut pill_u16: Vec<u16> = "POKAZ EKRANU NAUCZYCIELA — NA ŻYWO"
            .encode_utf16()
            .collect();
        let mut pill_text_rect = pill_rect;
        DrawTextW(
            target_dc,
            &mut pill_u16,
            &mut pill_text_rect,
            DT_CENTER | DT_SINGLELINE,
        );

        if pin_open {
            SelectObject(target_dc, HGDIOBJ(body_font.0));
            SetTextColor(target_dc, COLORREF(0x00FF_FFFF));
            let stars = "*".repeat(pin_len);
            let pin_txt =
                format!("Awaryjne odblokowanie PIN: [{stars}]  {pin_status}  (ESC anuluje)");
            let pin_band = RECT {
                left: 0,
                top: canvas_h - 60,
                right: canvas_w,
                bottom: canvas_h,
            };
            let band_brush = CreateSolidBrush(COLORREF(0x002A_170F));
            let _ = FillRect(target_dc, &pin_band, band_brush);
            let _ = DeleteObject(HGDIOBJ(band_brush.0));
            let mut pin_u16: Vec<u16> = pin_txt.encode_utf16().collect();
            let mut pin_rect = pin_band;
            DrawTextW(
                target_dc,
                &mut pin_u16,
                &mut pin_rect,
                DT_CENTER | DT_WORDBREAK,
            );
        }
    } else {
        OVERLAY_GDI_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            let backdrop = cache.ensure_lock_backdrop(canvas_w, canvas_h);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = canvas_w;
            bmi.bmiHeader.biHeight = -canvas_h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let _ = StretchDIBits(
                target_dc,
                0,
                0,
                canvas_w,
                canvas_h,
                0,
                0,
                canvas_w,
                canvas_h,
                Some(backdrop.as_ptr().cast()),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        });

        let headline = resolve_lock_headline(&message_text);
        let mut headline_u16: Vec<u16> = headline.encode_utf16().collect();
        let max_text_w = (canvas_w - 96).max(220);
        let mut font_px = ((canvas_h as f32 * 0.076).round() as i32).clamp(24, 64);
        let mut fits_single_line = false;
        let mut chosen_font = title_font;

        while font_px >= 22 {
            let candidate_font =
                OVERLAY_GDI_CACHE.with(|cell| cell.borrow_mut().ensure_lock_headline_font(font_px));
            SelectObject(target_dc, HGDIOBJ(candidate_font.0));
            let mut calc_rect = RECT {
                left: 0,
                top: 0,
                right: max_text_w,
                bottom: 200,
            };
            DrawTextW(
                target_dc,
                &mut headline_u16,
                &mut calc_rect,
                DT_CALCRECT | DT_SINGLELINE,
            );
            chosen_font = candidate_font;
            if (calc_rect.right - calc_rect.left) <= max_text_w {
                fits_single_line = true;
                break;
            }
            font_px -= 3;
        }

        SelectObject(target_dc, HGDIOBJ(chosen_font.0));
        SetTextColor(target_dc, COLORREF(0x00FA_F4EE));
        let headline_top = ((canvas_h as f32 * 0.795).round() as i32).min(canvas_h - 92);
        let headline_bottom = (canvas_h - 52).max(headline_top + 48);
        let mut headline_rect = RECT {
            left: 48,
            top: headline_top,
            right: (canvas_w - 48).max(200),
            bottom: headline_bottom,
        };
        let draw_flags = if fits_single_line {
            DT_CENTER | DT_SINGLELINE
        } else {
            DT_CENTER | DT_WORDBREAK
        };
        DrawTextW(target_dc, &mut headline_u16, &mut headline_rect, draw_flags);

        SelectObject(target_dc, HGDIOBJ(footer_font.0));
        if pin_open {
            let stars = "*".repeat(pin_len);
            let pin_txt = format!(
                "Awaryjne odblokowanie — wpisz PIN i naciśnij Enter: [{stars}]  {pin_status}  (ESC anuluje)"
            );
            let pin_band = RECT {
                left: 0,
                top: (canvas_h - 48).max(0),
                right: canvas_w,
                bottom: canvas_h,
            };
            let band_brush = CreateSolidBrush(COLORREF(0x0018_0C06));
            let _ = FillRect(target_dc, &pin_band, band_brush);
            let _ = DeleteObject(HGDIOBJ(band_brush.0));

            SetTextColor(target_dc, COLORREF(0x00FA_F4EE));
            let mut pin_rect = RECT {
                left: 24,
                top: (canvas_h - 36).max(0),
                right: (canvas_w - 24).max(160),
                bottom: canvas_h - 6,
            };
            let mut pin_u16: Vec<u16> = pin_txt.encode_utf16().collect();
            DrawTextW(
                target_dc,
                &mut pin_u16,
                &mut pin_rect,
                DT_CENTER | DT_SINGLELINE,
            );
        } else {
            SetTextColor(target_dc, COLORREF(0x00A6_9484));
            let mut footer_rect = RECT {
                left: 24,
                top: (canvas_h - 32).max(0),
                right: (canvas_w - 24).max(160),
                bottom: canvas_h - 8,
            };
            let mut footer_u16: Vec<u16> =
                "Odblokowanie awaryjne administratora: Ctrl + Alt + Shift + U"
                    .encode_utf16()
                    .collect();
            DrawTextW(
                target_dc,
                &mut footer_u16,
                &mut footer_rect,
                DT_CENTER | DT_SINGLELINE,
            );
        }
    }

    SelectObject(target_dc, old_font);

    if using_back_buf {
        let _ = BitBlt(hdc, 0, 0, canvas_w, canvas_h, target_dc, 0, 0, SRCCOPY);
    }
    let _ = EndPaint(hwnd, &ps);
}

/// Buforowany jednokrotnie w pamięci emblemat HUD pauzy (560×560 RGBA).
static PAUSE_HUD_EMBLEM: OnceLock<(u32, Vec<u8>)> = OnceLock::new();

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn dist_pt_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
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
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, rad: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - rad);
    let qy = (py - cy).abs() - (hh - rad);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
}

#[inline]
fn point_in_tri(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let d1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let d2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let d3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

#[inline]
fn sd_triangle(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let d_ab = dist_pt_seg(px, py, a.0, a.1, b.0, b.1);
    let d_bc = dist_pt_seg(px, py, b.0, b.1, c.0, c.1);
    let d_ca = dist_pt_seg(px, py, c.0, c.1, a.0, a.1);
    let d_edge = d_ab.min(d_bc).min(d_ca);
    if point_in_tri(px, py, a, b, c) {
        -d_edge
    } else {
        d_edge
    }
}

#[inline]
fn blend_rgba(dst: &mut [f32; 4], r: f32, g: f32, b: f32, a: f32) {
    let sa = a.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    let inv = 1.0 - sa;
    let out_a = sa + dst[3] * inv;
    if out_a <= 1e-6 {
        return;
    }
    dst[0] = (r * sa + dst[0] * dst[3] * inv) / out_a;
    dst[1] = (g * sa + dst[1] * dst[3] * inv) / out_a;
    dst[2] = (b * sa + dst[2] * dst[3] * inv) / out_a;
    dst[3] = out_a;
}

fn sample_pause_hud_emblem_rgba(u: f32, v: f32) -> [f32; 4] {
    let mut col = [0.0_f32; 4];
    let dx = u - 0.5;
    let dy = v - 0.5;
    let r = (dx * dx + dy * dy).sqrt();
    let ang = dy.atan2(dx);
    let card_gap = 0.11_f32;
    let near_cardinal = ang.abs() < card_gap
        || (ang.abs() - std::f32::consts::FRAC_PI_2).abs() < card_gap
        || (std::f32::consts::PI - ang.abs()) < card_gap;

    // 1. Delikatna półprzezroczysta tarcza wewnętrzna
    if r < 0.352 {
        let edge = 1.0 - smoothstep(0.344, 0.352, r);
        let core = (1.0 - (r / 0.352)).powi(2);
        blend_rgba(
            &mut col,
            24.0 + 18.0 * core,
            40.0 + 26.0 * core,
            56.0 + 34.0 * core,
            (0.24 + 0.14 * core) * edge,
        );
    }

    // 2. Zewnętrzny cienki pierścień kompasu z przerwami przy 4 kierunkach
    let d_outer = (r - 0.428).abs();
    if d_outer <= 0.0045 && !near_cardinal {
        let a = 1.0 - smoothstep(0.0014, 0.0036, d_outer);
        blend_rgba(&mut col, 118.0, 152.0, 180.0, 0.58 * a);
    }

    // 4 ukośne znaczniki kalibracyjne na zewnętrznym pierścieniu (+/-45°, +/-135°)
    let diag_ang = ((ang.abs() - std::f32::consts::FRAC_PI_4).abs())
        .min((ang.abs() - 3.0 * std::f32::consts::FRAC_PI_4).abs());
    if diag_ang <= 0.028 {
        let radial_dist = diag_ang * r;
        if (0.428..=0.453).contains(&r) && radial_dist <= 0.0022 {
            let a = 1.0 - smoothstep(0.0008, 0.0022, radial_dist);
            blend_rgba(&mut col, 130.0, 166.0, 194.0, 0.62 * a);
        }
        if (r - 0.452).abs() <= 0.0022 && radial_dist <= 0.011 {
            let a = 1.0 - smoothstep(0.0008, 0.0022, (r - 0.452).abs());
            blend_rgba(&mut col, 130.0, 166.0, 194.0, 0.56 * a);
        }
    }

    // 3. Cztery kierunkowe trójkąty kompasu (N jasny lodowobłękitny, S/E/W stalowe)
    let tris = [
        (
            (0.500, 0.016),
            (0.484, 0.048),
            (0.516, 0.048),
            [232.0, 244.0, 254.0, 0.98],
        ),
        (
            (0.500, 0.984),
            (0.487, 0.953),
            (0.513, 0.953),
            [138.0, 174.0, 202.0, 0.88],
        ),
        (
            (0.016, 0.500),
            (0.047, 0.487),
            (0.047, 0.513),
            [138.0, 174.0, 202.0, 0.88],
        ),
        (
            (0.984, 0.500),
            (0.953, 0.487),
            (0.953, 0.513),
            [138.0, 174.0, 202.0, 0.88],
        ),
    ];
    for (a, b, c, rgba) in tris {
        let d_tri = sd_triangle(u, v, a, b, c);
        if d_tri <= 0.0025 {
            let cov = 1.0 - smoothstep(-0.0012, 0.0018, d_tri);
            blend_rgba(&mut col, rgba[0], rgba[1], rgba[2], rgba[3] * cov);
        }
    }

    // 4. Główny świecący okrąg HUD + miękka poświata
    let d_main = (r - 0.388).abs();
    if d_main <= 0.040 {
        let glow = (-((d_main / 0.018).powi(2))).exp() * 0.24;
        blend_rgba(&mut col, 130.0, 174.0, 210.0, glow);
    }
    if d_main <= 0.0075 {
        let ring_a = 1.0 - smoothstep(0.0032, 0.0068, d_main);
        let top_highlight = ((-dy / 0.388).clamp(-1.0, 1.0) * 0.5 + 0.5).powf(1.4);
        blend_rgba(
            &mut col,
            174.0 + 44.0 * top_highlight,
            204.0 + 30.0 * top_highlight,
            228.0 + 22.0 * top_highlight,
            0.96 * ring_a,
        );
    }

    // 5. Wewnętrzny okrąg techniczny + drobna podziałka co 5° / 15° + krzyż celownika
    let d_inner = (r - 0.346).abs();
    if d_inner <= 0.0040 {
        let a = 1.0 - smoothstep(0.0012, 0.0032, d_inner);
        blend_rgba(&mut col, 102.0, 140.0, 170.0, 0.65 * a);
    }
    if (0.326..=0.346).contains(&r) {
        let deg_step = std::f32::consts::PI / 36.0; // 5 deg
        let mod_ang = ((ang + std::f32::consts::PI) % deg_step) - deg_step * 0.5;
        let arc_dist = mod_ang.abs() * r;
        let idx = ((ang + std::f32::consts::PI) / deg_step).round() as i32;
        let major = idx % 3 == 0;
        let tick_r_min = if major { 0.327 } else { 0.335 };
        if r >= tick_r_min && arc_dist <= 0.0018 {
            let a = (1.0 - smoothstep(0.0005, 0.0017, arc_dist)) * if major { 0.48 } else { 0.26 };
            blend_rgba(&mut col, 128.0, 166.0, 196.0, a);
        }
    }

    // Wewnętrzne znaczniki osi N/S/E/W i subtelne widełki boczne
    let n_tick = dist_pt_seg(u, v, 0.500, 0.112, 0.500, 0.192);
    let s_tick = dist_pt_seg(u, v, 0.500, 0.808, 0.500, 0.888);
    let w_tick = dist_pt_seg(u, v, 0.112, 0.500, 0.214, 0.500);
    let e_tick = dist_pt_seg(u, v, 0.786, 0.500, 0.888, 0.500);
    let w_bar = dist_pt_seg(u, v, 0.184, 0.456, 0.184, 0.544);
    let e_bar = dist_pt_seg(u, v, 0.816, 0.456, 0.816, 0.544);
    let d_cross = n_tick.min(s_tick).min(w_tick).min(e_tick);
    if d_cross <= 0.0032 {
        let a = 1.0 - smoothstep(0.0010, 0.0028, d_cross);
        blend_rgba(&mut col, 146.0, 182.0, 210.0, 0.72 * a);
    }
    let d_side = w_bar.min(e_bar);
    if d_side <= 0.0028 {
        let a = 1.0 - smoothstep(0.0008, 0.0024, d_side);
        blend_rgba(&mut col, 118.0, 152.0, 180.0, 0.42 * a);
    }

    // 6. Centralny symbol PAUZY (`||`) z subtelnym cieniem i metalicznym gradientem
    let d_shadow = sd_rounded_box(u, v - 0.011, 0.434, 0.500, 0.036, 0.132, 0.012).min(
        sd_rounded_box(u, v - 0.011, 0.566, 0.500, 0.036, 0.132, 0.012),
    );
    if d_shadow <= 0.022 {
        let sh_a = (1.0 - smoothstep(-0.002, 0.022, d_shadow)) * 0.52;
        blend_rgba(&mut col, 4.0, 10.0, 18.0, sh_a);
    }

    let d_bar = sd_rounded_box(u, v, 0.434, 0.500, 0.036, 0.132, 0.012)
        .min(sd_rounded_box(u, v, 0.566, 0.500, 0.036, 0.132, 0.012));
    if d_bar <= 0.0028 {
        let cov = 1.0 - smoothstep(-0.0015, 0.0018, d_bar);
        let grad_t = ((v - 0.368) / 0.264).clamp(0.0, 1.0);
        let r_col = 246.0 - (246.0 - 168.0) * grad_t;
        let g_col = 251.0 - (251.0 - 194.0) * grad_t;
        let b_col = 255.0 - (255.0 - 214.0) * grad_t;
        blend_rgba(&mut col, r_col, g_col, b_col, cov);
    }

    col
}

/// Generuje wygładzony (3×3 AA) futurystyczny emblemat HUD pauzy w formacie RGBA top-down.
pub fn build_pause_hud_emblem_rgba(size: u32) -> Vec<u8> {
    let s = size.clamp(128, 720) as usize;
    let mut rgba = Vec::with_capacity(s * s * 4);
    let inv = 1.0 / (s as f32);
    const SUB: [f32; 3] = [1.0 / 6.0, 0.5, 5.0 / 6.0];

    for y in 0..s {
        for x in 0..s {
            let mut acc = [0.0_f32; 4];
            let mut sum_a = 0.0_f32;
            for &oy in &SUB {
                for &ox in &SUB {
                    let u = (x as f32 + ox) * inv;
                    let v = (y as f32 + oy) * inv;
                    let px = sample_pause_hud_emblem_rgba(u, v);
                    let a = px[3].clamp(0.0, 1.0);
                    acc[0] += px[0] * a;
                    acc[1] += px[1] * a;
                    acc[2] += px[2] * a;
                    sum_a += a;
                }
            }
            let avg_a = sum_a / 9.0;
            if avg_a > 1e-5 {
                let norm = sum_a;
                rgba.push((acc[0] / norm).round().clamp(0.0, 255.0) as u8);
                rgba.push((acc[1] / norm).round().clamp(0.0, 255.0) as u8);
                rgba.push((acc[2] / norm).round().clamp(0.0, 255.0) as u8);
                rgba.push((avg_a * 255.0).round().clamp(0.0, 255.0) as u8);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    rgba
}

#[inline]
fn sample_emblem_bilinear(emblem: &[u8], emb_size: usize, u: f32, v: f32) -> [f32; 4] {
    let max_idx = (emb_size - 1) as f32;
    let fx = (u * max_idx).clamp(0.0, max_idx);
    let fy = (v * max_idx).clamp(0.0, max_idx);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(emb_size - 1);
    let y1 = (y0 + 1).min(emb_size - 1);
    let tx = fx - (x0 as f32);
    let ty = fy - (y0 as f32);

    let px = |x: usize, y: usize| -> [f32; 4] {
        let i = (y * emb_size + x) * 4;
        [
            f32::from(emblem[i]),
            f32::from(emblem[i + 1]),
            f32::from(emblem[i + 2]),
            f32::from(emblem[i + 3]),
        ]
    };

    let c00 = px(x0, y0);
    let c10 = px(x1, y0);
    let c01 = px(x0, y1);
    let c11 = px(x1, y1);
    let mut out = [0.0_f32; 4];
    for ch in 0..4 {
        let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
        let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
        out[ch] = top + (bot - top) * ty;
    }
    out
}

/// Renderuje pełnoekranowe granatowo-łupkowe tło z miękką winietą (dithering Bayera 4×4) oraz emblematem HUD pauzy.
pub fn build_lock_backdrop_bgra(width: u32, height: u32) -> Vec<u8> {
    let w = width.clamp(64, 7680) as usize;
    let h = height.clamp(64, 4320) as usize;
    let mut bgra = Vec::with_capacity(w * h * 4);

    let (emb_size_u32, ref emblem) =
        *PAUSE_HUD_EMBLEM.get_or_init(|| (560u32, build_pause_hud_emblem_rgba(560)));
    let emb_size = emb_size_u32 as usize;

    let wf = w as f32;
    let hf = h as f32;
    let cx = wf * 0.50;
    let cy = hf * 0.465;
    let emb_diam = (hf * 0.515).min(wf * 0.42).round().clamp(160.0, 720.0);
    let emb_left = cx - emb_diam * 0.5;
    let emb_top = cy - emb_diam * 0.5;
    let emb_inv = 1.0 / emb_diam;

    const BAYER: [f32; 16] = [
        -0.46875, 0.03125, -0.34375, 0.15625, 0.28125, -0.21875, 0.40625, -0.09375, -0.28125,
        0.21875, -0.40625, 0.09375, 0.46875, -0.03125, 0.34375, -0.15625,
    ];

    for y in 0..h {
        let yf = y as f32 + 0.5;
        let ndy = (yf - cy) / (hf * 0.62);
        let in_emb_y = yf >= emb_top && yf < emb_top + emb_diam;
        let emb_v = (yf - emb_top) * emb_inv;
        let bayer_row = (y & 3) << 2;

        for x in 0..w {
            let xf = x as f32 + 0.5;
            let ndx = (xf - cx) / (wf * 0.54);
            let radial = (ndx * ndx + ndy * ndy).sqrt().clamp(0.0, 1.35);
            let t = smoothstep(0.0, 1.15, radial);

            // Gradient winiety: centrum #1B2D3C -> środek #0F1B27 -> narożniki #070F1C
            let (mut r, mut g, mut b) = if t < 0.52 {
                let u = t / 0.52;
                (
                    27.0 + (15.0 - 27.0) * u,
                    45.0 + (27.0 - 45.0) * u,
                    60.0 + (39.0 - 60.0) * u,
                )
            } else {
                let u = (t - 0.52) / 0.48;
                (
                    15.0 + (7.0 - 15.0) * u,
                    27.0 + (15.0 - 27.0) * u,
                    39.0 + (28.0 - 39.0) * u,
                )
            };

            if in_emb_y && xf >= emb_left && xf < emb_left + emb_diam {
                let emb_u = (xf - emb_left) * emb_inv;
                let e = sample_emblem_bilinear(emblem, emb_size, emb_u, emb_v);
                if e[3] > 0.5 {
                    let a = (e[3] / 255.0).clamp(0.0, 1.0);
                    let inv = 1.0 - a;
                    r = r * inv + e[0] * a;
                    g = g * inv + e[1] * a;
                    b = b * inv + e[2] * a;
                }
            }

            let dither = BAYER[bayer_row | (x & 3)] * 0.85;
            bgra.push((b + dither).round().clamp(0.0, 255.0) as u8);
            bgra.push((g + dither).round().clamp(0.0, 255.0) as u8);
            bgra.push((r + dither).round().clamp(0.0, 255.0) as u8);
            bgra.push(255);
        }
    }

    bgra
}

/// Rysuje wyraźny wektorowy kursor nauczyciela bezpośrednio przez GDI bez ponownego kodowania kafelków obrazu.
unsafe fn draw_vector_cursor_gdi(hdc: HDC, px: i32, py: i32) {
    let pts = [
        POINT { x: px, y: py },
        POINT {
            x: px,
            y: py.saturating_add(22),
        },
        POINT {
            x: px.saturating_add(5),
            y: py.saturating_add(17),
        },
        POINT {
            x: px.saturating_add(9),
            y: py.saturating_add(25),
        },
        POINT {
            x: px.saturating_add(12),
            y: py.saturating_add(23),
        },
        POINT {
            x: px.saturating_add(8),
            y: py.saturating_add(15),
        },
        POINT {
            x: px.saturating_add(15),
            y: py.saturating_add(15),
        },
    ];

    let brush: HBRUSH = CreateSolidBrush(COLORREF(0x00FF_FFFF));
    let pen: HPEN = CreatePen(PS_SOLID, 2, COLORREF(0x001E_1B18));

    let old_brush = if !brush.is_invalid() {
        Some(SelectObject(hdc, HGDIOBJ(brush.0)))
    } else {
        None
    };
    let old_pen = if !pen.is_invalid() {
        Some(SelectObject(hdc, HGDIOBJ(pen.0)))
    } else {
        None
    };

    let _ = Polygon(hdc, &pts);

    if let Some(prev) = old_pen {
        if !prev.is_invalid() {
            SelectObject(hdc, prev);
        }
    }
    if let Some(prev) = old_brush {
        if !prev.is_invalid() {
            SelectObject(hdc, prev);
        }
    }
    if !pen.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
    if !brush.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

// SAFETY: Hook `WH_KEYBOARD_LL` wywoływany przez Windows z ważnym `lparam` dla `code >= 0`.
unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let Some(state) = GLOBAL_LOCK_STATE.get() else {
        return CallNextHookEx(None, code, wparam, lparam);
    };
    if !state.should_block_input() {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    let msg = wparam.0 as u32;
    let is_keydown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;

    if is_keydown {
        let ctrl = (GetAsyncKeyState(VK_CONTROL_I32) as u16 & 0x8000) != 0;
        let alt = (GetAsyncKeyState(VK_MENU_I32) as u16 & 0x8000) != 0;
        let shift = (GetAsyncKeyState(VK_SHIFT_I32) as u16 & 0x8000) != 0;

        if ctrl && alt && shift && kb.vkCode == VK_U_U32 {
            let current = state.pin_prompt_open.load(Ordering::SeqCst);
            state.pin_prompt_open.store(!current, Ordering::SeqCst);
            if let Ok(mut p) = state.pin_buffer.lock() {
                p.clear();
            }
            if let Ok(mut s) = state.pin_status.lock() {
                s.clear();
            }
            state.bump_version();
            refresh_overlay_window(state);
            return LRESULT(1);
        }

        if state.pin_prompt_open.load(Ordering::SeqCst) {
            handle_pin_key_in_hook(state, kb.vkCode, shift);
            state.bump_version();
            refresh_overlay_window(state);
        }
    }

    // Pochłoń zdarzenie klawiatury ucznia podczas blokady lub pokazu.
    LRESULT(1)
}

// SAFETY: Hook `WH_MOUSE_LL` wywoływany przez Windows podczas aktywnej blokady ekranu lub pokazu.
unsafe extern "system" fn low_level_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    if let Some(state) = GLOBAL_LOCK_STATE.get() {
        if state.should_block_input() {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn refresh_overlay_window(state: &LockSharedState) {
    if let Ok(guard) = state.overlay_hwnd.lock() {
        if let Some(raw) = *guard {
            let hwnd = HWND(raw as *mut _);
            // SAFETY: Wysyła `WM_APP_SYNC_STATE` do okna naszego wątku.
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_SYNC_STATE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn handle_pin_key_in_hook(state: &LockSharedState, vk: u32, shift: bool) {
    match vk {
        VK_ESCAPE_U32 => {
            state.pin_prompt_open.store(false, Ordering::SeqCst);
            if let Ok(mut p) = state.pin_buffer.lock() {
                p.clear();
            }
            if let Ok(mut s) = state.pin_status.lock() {
                s.clear();
            }
        }
        VK_BACK_U32 => {
            if let Ok(mut p) = state.pin_buffer.lock() {
                p.pop();
            }
        }
        VK_RETURN_U32 => {
            let pin = state
                .pin_buffer
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let hash = state
                .unlock_pin_hash
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if !hash.is_empty() && verify_secret(&pin, &hash) {
                info!("Odblokowano stanowisko awaryjnym PIN-em administratora");
                state.active.store(false, Ordering::SeqCst);
                state.demo_active.store(false, Ordering::SeqCst);
                if let Ok(mut df) = state.demo_frame.lock() {
                    *df = None;
                }
                state.pin_prompt_open.store(false, Ordering::SeqCst);
                if let Ok(mut p) = state.pin_buffer.lock() {
                    p.clear();
                }
                if let Ok(mut s) = state.pin_status.lock() {
                    s.clear();
                }
            } else {
                if let Ok(mut p) = state.pin_buffer.lock() {
                    p.clear();
                }
                if let Ok(mut s) = state.pin_status.lock() {
                    *s = if hash.is_empty() {
                        "(Brak skonfigurowanego PIN-u awaryjnego)".to_string()
                    } else {
                        "(Nieprawidłowy PIN)".to_string()
                    };
                }
            }
        }
        _ => {
            if let Some(ch) = vk_to_pin_char(vk, shift) {
                if let Ok(mut p) = state.pin_buffer.lock() {
                    if p.len() < 32 {
                        p.push(ch);
                    }
                }
            }
        }
    }
}

/// Mapuje podstawowe kody VK (cyfry, litery, numpad) na znaki dla lokalnego promptu PIN.
pub fn vk_to_pin_char(vk: u32, shift: bool) -> Option<char> {
    match vk {
        0x30..=0x39 => char::from_u32(vk),
        0x60..=0x69 => char::from_u32(vk - 0x60 + 0x30),
        0x41..=0x5A => {
            let base = char::from_u32(vk)?;
            if shift {
                Some(base)
            } else {
                Some(base.to_ascii_lowercase())
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tablica_protocol::auth::hash_secret;

    #[test]
    fn pin_char_mapping_and_secret_verification() {
        assert_eq!(vk_to_pin_char(0x35, false), Some('5'));
        assert_eq!(vk_to_pin_char(0x65, false), Some('5'));
        assert_eq!(vk_to_pin_char(0x41, true), Some('A'));
        assert_eq!(vk_to_pin_char(0x41, false), Some('a'));

        let hash = hash_secret("2468").expect("hash");
        assert!(verify_secret("2468", &hash));
        assert!(!verify_secret("0000", &hash));

        assert_eq!(
            compute_letterbox_rect(1920, 1080, 1280, 720),
            (0, 0, 1920, 1080)
        );
        assert_eq!(
            compute_letterbox_rect(1280, 1024, 1920, 1080),
            (0, 152, 1280, 720)
        );
        assert_eq!(
            compute_letterbox_rect(1920, 1080, 800, 1000),
            (528, 0, 864, 1080)
        );
    }

    #[test]
    fn decodes_jpeg_demo_frame_to_bgra() {
        use image::codecs::jpeg::JpegEncoder;
        use image::{ExtendedColorType, ImageEncoder};

        assert!(decode_demo_jpeg_to_bgra(&[]).is_err());

        let mut rgb = Vec::with_capacity(4 * 2 * 3);
        for _ in 0..(4 * 2) {
            rgb.extend_from_slice(&[26, 86, 219]);
        }
        let mut jpeg = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut jpeg, 90);
        encoder
            .write_image(&rgb, 4, 2, ExtendedColorType::Rgb8)
            .expect("jpeg encode");

        let (w, h, bgra) = decode_demo_jpeg_to_bgra(&jpeg).expect("decode demo jpeg");
        assert_eq!((w, h), (4, 2));
        assert_eq!(bgra.len(), 4 * 2 * 4);
        for px in bgra.as_chunks::<4>().0 {
            assert!(px[0] > px[2], "Kanał B powinien być większy niż R: {px:?}");
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn applies_demo_tile_keyframe_and_delta_to_canvas() {
        use tablica_protocol::demo_codec::{encode_single_tile, pack_tile_batch};

        let mut rgb = vec![0u8; 8 * 8 * 3];
        // Lewy kafelek (4x4): jednolity niebieski [10, 40, 220]
        // Prawy-dolny obszar (4x4): zróżnicowane kolory do ZlibSubRgb
        for y in 0..8usize {
            for x in 0..8usize {
                let idx = (y * 8 + x) * 3;
                if y < 4 && x < 4 {
                    rgb[idx] = 10;
                    rgb[idx + 1] = 40;
                    rgb[idx + 2] = 220;
                } else {
                    rgb[idx] = (x * 31) as u8;
                    rgb[idx + 1] = (y * 29) as u8;
                    rgb[idx + 2] = 180;
                }
            }
        }

        let mut scratch = Vec::new();
        let t_tl = encode_single_tile(&rgb, 8, 0, 0, 4, 4, false, true, 82, &mut scratch)
            .expect("tile tl");
        let t_tr = encode_single_tile(&rgb, 8, 4, 0, 4, 4, false, true, 82, &mut scratch)
            .expect("tile tr");
        let t_bl = encode_single_tile(&rgb, 8, 0, 4, 4, 4, false, true, 82, &mut scratch)
            .expect("tile bl");
        let t_br = encode_single_tile(&rgb, 8, 4, 4, 4, 4, false, true, 82, &mut scratch)
            .expect("tile br");
        let keyframe = pack_tile_batch(1, 8, 8, true, &[t_tl, t_tr, t_bl, t_br]);

        let state = LockSharedState::new();
        state.demo_active.store(true, Ordering::SeqCst);
        assert!(apply_demo_tiles_to_shared_state(&state, &keyframe).is_ok());
        {
            let guard = state.demo_frame.lock().expect("demo_frame");
            let df = guard.as_ref().expect("frame");
            assert_eq!((df.width, df.height), (8, 8));
            assert_eq!(&df.bgra[0..4], &[220, 40, 10, 255]);
        }

        // Delta: zmień wyłącznie kafelek (0,0,4,4) na zielony [20, 210, 30]
        for y in 0..4usize {
            for x in 0..4usize {
                let idx = (y * 8 + x) * 3;
                rgb[idx] = 20;
                rgb[idx + 1] = 210;
                rgb[idx + 2] = 30;
            }
        }
        let delta_tl = encode_single_tile(&rgb, 8, 0, 0, 4, 4, false, true, 82, &mut scratch)
            .expect("delta tl");
        let delta = pack_tile_batch(2, 8, 8, false, &[delta_tl]);

        assert!(apply_demo_tiles_to_shared_state(&state, &delta).is_ok());
        {
            let guard = state.demo_frame.lock().expect("demo_frame");
            let df = guard.as_ref().expect("frame");
            assert_eq!(&df.bgra[0..4], &[30, 210, 20, 255]);
            let br_off = (7 * 8 + 7) * 4;
            assert_eq!(&df.bgra[br_off..br_off + 4], &[180, 203, 217, 255]);
        }
    }

    #[test]
    fn builds_pause_hud_emblem_and_lock_backdrop_cleanly() {
        let emb = build_pause_hud_emblem_rgba(256);
        assert_eq!(emb.len(), 256 * 256 * 4);

        let emb_px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 256 + x) * 4;
            [emb[i], emb[i + 1], emb[i + 2], emb[i + 3]]
        };

        // Przezroczysty narożnik emblematu
        assert_eq!(emb_px(4, 4)[3], 0);
        // Górny trójkąt kompasu N (~u=0.5, v=0.036 -> x=128, y=9) powinien być jasny lodowobłękitny
        let top_tri = emb_px(128, 9);
        assert!(top_tri[3] > 200 && top_tri[2] > 220);
        // Pasek pauzy (lewy x=111): górna część jaśniejsza niż dolna (gradient metaliczny)
        let bar_top = emb_px(111, 102);
        let bar_bot = emb_px(111, 152);
        assert!(bar_top[3] == 255 && bar_bot[3] == 255);
        assert!(bar_top[0] > bar_bot[0] && bar_top[2] > 230);

        let backdrop = build_lock_backdrop_bgra(640, 360);
        assert_eq!(backdrop.len(), 640 * 360 * 4);
        // Ciemny narożnik winiety (BGR: Ciemnoniebieski #070F1C -> B > R)
        assert!(backdrop[2] < 20 && backdrop[0] > backdrop[2]);

        assert_eq!(
            resolve_lock_headline("Oczy na tablicę!"),
            DEFAULT_LOCK_HEADLINE
        );
        assert_eq!(resolve_lock_headline("Sprawdzian trwa"), "Sprawdzian trwa");
    }
}
