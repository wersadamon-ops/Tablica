use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::auth::now_epoch_ms;
use tablica_protocol::model::ScreenArrow;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetStockObject, InvalidateRect, LineTo, MoveToEx, Polygon, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DT_CALCRECT, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT,
    HGDIOBJ, HPEN, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, KillTimer, PostMessageW, PostQuitMessage, PostThreadMessageW,
    RegisterClassExW, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, HWND_TOPMOST, LWA_COLORKEY, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT,
    WM_QUIT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_ID_POINTER: usize = 7;
const WM_APP_POINTER_SYNC: u32 = 0x8010;
const KEY_COLOR_REF: COLORREF = COLORREF(0x00FF_00FF); // Magenta RGB(255, 0, 255)
const MAX_ACTIVE_ARROWS: usize = 8;

static GLOBAL_POINTER_STATE: OnceLock<Arc<PointerSharedState>> = OnceLock::new();

#[derive(Clone)]
struct ActiveArrow {
    arrow: ScreenArrow,
    expires_ms: i64,
}

struct PointerSharedState {
    arrows: Mutex<Vec<ActiveArrow>>,
    dirty: AtomicBool,
    hwnd: Mutex<Option<isize>>,
}

impl PointerSharedState {
    fn new() -> Self {
        Self {
            arrows: Mutex::new(Vec::new()),
            dirty: AtomicBool::new(false),
            hwnd: Mutex::new(None),
        }
    }
}

#[derive(Default)]
struct PointerGdiCache {
    font: HFONT,
    mem_dc: HDC,
    back_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    buf_w: i32,
    buf_h: i32,
}

impl PointerGdiCache {
    unsafe fn ensure_font(&mut self) {
        if !self.font.is_invalid() {
            return;
        }
        let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        self.font = CreateFontW(
            18,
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
            PCWSTR(face.as_ptr()),
        );
    }

    unsafe fn ensure_back_buffer(&mut self, hdc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.mem_dc.is_invalid()
            && !self.back_bmp.is_invalid()
            && self.buf_w == w
            && self.buf_h == h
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
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        self.mem_dc = mem_dc;
        self.back_bmp = bmp;
        self.old_bmp = old;
        self.buf_w = w;
        self.buf_h = h;
        true
    }

    unsafe fn release_back_buffer(&mut self) {
        if !self.mem_dc.is_invalid() {
            if !self.old_bmp.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_bmp);
                self.old_bmp = HGDIOBJ::default();
            }
            let _ = DeleteDC(self.mem_dc);
            self.mem_dc = HDC::default();
        }
        if !self.back_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
            self.back_bmp = HBITMAP::default();
        }
        self.buf_w = 0;
        self.buf_h = 0;
    }

    unsafe fn release_all(&mut self) {
        self.release_back_buffer();
        if !self.font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            self.font = HFONT::default();
        }
    }
}

thread_local! {
    static POINTER_GDI_CACHE: RefCell<PointerGdiCache> = RefCell::new(PointerGdiCache::default());
}

/// Kontroler przezroczystej, nieprzechwytującej kliknięć nakładki ze strzałkami wskazującymi na ekranie ucznia.
pub struct ScreenPointerController {
    state: Arc<PointerSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl ScreenPointerController {
    pub fn spawn() -> Self {
        let state = GLOBAL_POINTER_STATE
            .get_or_init(|| Arc::new(PointerSharedState::new()))
            .clone();

        if let Ok(mut guard) = state.arrows.lock() {
            guard.clear();
        }

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-screen-pointer".to_string())
            .spawn(move || run_pointer_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    pub fn add_arrow(&self, raw_arrow: ScreenArrow) {
        let arrow = raw_arrow.sanitized();
        let expires_ms = now_epoch_ms().saturating_add(i64::from(arrow.duration_secs) * 1000);
        if let Ok(mut guard) = self.state.arrows.lock() {
            let now = now_epoch_ms();
            guard.retain(|a| a.expires_ms > now);
            if guard.len() >= MAX_ACTIVE_ARROWS {
                guard.remove(0);
            }
            guard.push(ActiveArrow { arrow, expires_ms });
        }
        self.state.dirty.store(true, Ordering::SeqCst);
        self.notify_sync();
    }

    pub fn clear_arrows(&self) {
        if let Ok(mut guard) = self.state.arrows.lock() {
            guard.clear();
        }
        self.state.dirty.store(true, Ordering::SeqCst);
        self.notify_sync();
    }

    fn notify_sync(&self) {
        if let Ok(guard) = self.state.hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` to aktywny uchwyt okna nakładki utworzonego w wątku pointera.
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_POINTER_SYNC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

impl Drop for ScreenPointerController {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.arrows.lock() {
            guard.clear();
        }
        if self.thread_id != 0 {
            // SAFETY: Bezpieczne zamknięcie pętli komunikatów Win32 wątku pointera.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn get_primary_screen_size() -> (i32, i32) {
    // SAFETY: Bezpieczne odczytanie wymiarów głównego monitora.
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let h = GetSystemMetrics(SM_CYSCREEN).max(480);
        (w, h)
    }
}

fn run_pointer_loop(state: Arc<PointerSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: Pobranie identyfikatora wątku UI dla czystego zamknięcia w `Drop`.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaScreenPointerClass\0".encode_utf16().collect();
    let title: Vec<u16> = "Tablica Screen Pointer\0".encode_utf16().collect();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(pointer_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    let (sw, sh) = get_primary_screen_size();

    // SAFETY: Rejestracja i utworzenie przezroczystego okna klikalnego na wylot (`WS_EX_TRANSPARENT`).
    let hwnd = unsafe {
        POINTER_GDI_CACHE.with(|cell| cell.borrow_mut().ensure_font());
        RegisterClassExW(&wc);
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            sw,
            sh,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć nakładki strzałek wskazujących");
                return;
            }
        }
    };

    // SAFETY: Konfiguracja kluczowania koloru tła (magenta -> całkowicie przezroczysta).
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, KEY_COLOR_REF, 0, LWA_COLORKEY);
    }

    if let Ok(mut guard) = state.hwnd.lock() {
        *guard = Some(hwnd.0 as isize);
    }

    let mut visible = false;
    let mut timer_active = false;
    let mut msg = MSG::default();

    // SAFETY: Pętla komunikatów Win32 wątku pointera.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP_POINTER_SYNC || msg.message == WM_TIMER {
                sync_pointer_window(&state, hwnd, &mut visible, &mut timer_active);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if timer_active {
            let _ = KillTimer(hwnd, TIMER_ID_POINTER);
        }
        POINTER_GDI_CACHE.with(|cell| {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                cache.release_all();
            }
        });
        let _ = DestroyWindow(hwnd);
    }

    if let Ok(mut guard) = state.hwnd.lock() {
        *guard = None;
    }
}

fn sync_pointer_window(
    state: &Arc<PointerSharedState>,
    hwnd: HWND,
    visible: &mut bool,
    timer_active: &mut bool,
) {
    let now = now_epoch_ms();
    let (has_active, count_changed) = if let Ok(mut guard) = state.arrows.lock() {
        let before = guard.len();
        guard.retain(|a| a.expires_ms > now);
        let after = guard.len();
        (after > 0, before != after)
    } else {
        (false, false)
    };
    let dirty = state.dirty.swap(false, Ordering::SeqCst) || count_changed;

    if has_active {
        if !*timer_active {
            // SAFETY: Włączamy timer wygaszania wyłącznie przy aktywnych strzałkach.
            unsafe {
                let _ = SetTimer(hwnd, TIMER_ID_POINTER, 500, None);
            }
            *timer_active = true;
        }
        if !*visible || dirty {
            let (sw, sh) = get_primary_screen_size();
            // SAFETY: Pozycjonujemy i pokazujemy okno bez aktywacji fokusu.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    sw,
                    sh,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                if !*visible {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    *visible = true;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    } else {
        if *timer_active {
            // SAFETY: Zatrzymujemy timer w spoczynku (0 wybudzeń CPU).
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ID_POINTER);
            }
            *timer_active = false;
        }
        if *visible {
            // SAFETY: Ukrywamy nakładkę i zwalniamy back-buffer GDI.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                POINTER_GDI_CACHE.with(|cell| {
                    if let Ok(mut cache) = cell.try_borrow_mut() {
                        cache.release_back_buffer();
                    }
                });
            }
            *visible = false;
        }
    }
}

unsafe extern "system" fn pointer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_pointer_overlay(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Parsuje kolor `#RRGGBB` do Win32 `COLORREF` (`0x00BBGGRR`), unikając koloru kluczującego magenta.
pub fn parse_hex_colorref(hex: &str) -> COLORREF {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            // Unikamy dokładnej magenty (255, 0, 255), która jest kluczowana jako przezroczysta.
            let g_safe = if r == 255 && g == 0 && b == 255 { 2 } else { g };
            return COLORREF((u32::from(b) << 16) | (u32::from(g_safe) << 8) | u32::from(r));
        }
    }
    COLORREF(0x0016_73F9) // #f97316 w formacie BGR
}

/// Wylicza punkty początkowy i końcowy w pikselach (dla pojedynczego kliknięcia automatycznie dodaje wyraźny trzon strzałki).
pub fn compute_arrow_endpoints(
    arrow: &ScreenArrow,
    screen_w: i32,
    screen_h: i32,
) -> ((i32, i32), (i32, i32)) {
    let w = screen_w.max(1) as f32;
    let h = screen_h.max(1) as f32;
    let to_x = (arrow.to_x.clamp(0.0, 1.0) * w).round() as i32;
    let to_y = (arrow.to_y.clamp(0.0, 1.0) * h).round() as i32;
    let mut from_x = (arrow.from_x.clamp(0.0, 1.0) * w).round() as i32;
    let mut from_y = (arrow.from_y.clamp(0.0, 1.0) * h).round() as i32;

    let dx = (to_x - from_x) as f32;
    let dy = (to_y - from_y) as f32;
    if (dx * dx + dy * dy).sqrt() < 24.0 {
        let offset_x = if to_x > 140 { -105 } else { 105 };
        let offset_y = if to_y > 140 { -115 } else { 115 };
        from_x = (to_x + offset_x).clamp(16, (screen_w - 16).max(16));
        from_y = (to_y + offset_y).clamp(16, (screen_h - 16).max(16));
    }

    ((from_x, from_y), (to_x, to_y))
}

/// Wylicza trzy wierzchołki trójkątnego grota strzałki skierowanego do `to`.
pub fn compute_arrowhead_triangle(from: (i32, i32), to: (i32, i32), size: f32) -> [POINT; 3] {
    let dx = (to.0 - from.0) as f32;
    let dy = (to.1 - from.1) as f32;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let base_x = to.0 as f32 - ux * size;
    let base_y = to.1 as f32 - uy * size;
    let half_w = size * 0.48;

    [
        POINT { x: to.0, y: to.1 },
        POINT {
            x: (base_x + px * half_w).round() as i32,
            y: (base_y + py * half_w).round() as i32,
        },
        POINT {
            x: (base_x - px * half_w).round() as i32,
            y: (base_y - py * half_w).round() as i32,
        },
    ]
}

unsafe fn paint_pointer_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let w = (ps.rcPaint.right - ps.rcPaint.left).max(1);
    let h = (ps.rcPaint.bottom - ps.rcPaint.top).max(1);
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
    let cw = (rect.right - rect.left).max(w);
    let ch = (rect.bottom - rect.top).max(h);

    let now = now_epoch_ms();
    let active: Vec<ScreenArrow> = GLOBAL_POINTER_STATE
        .get()
        .and_then(|s| s.arrows.lock().ok())
        .map(|g| {
            g.iter()
                .filter(|a| a.expires_ms > now)
                .map(|a| a.arrow.clone())
                .collect()
        })
        .unwrap_or_default();

    let use_back = POINTER_GDI_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_font();
        cache.ensure_back_buffer(hdc, cw, ch)
    });

    let target_dc = if use_back {
        POINTER_GDI_CACHE.with(|cell| cell.borrow().mem_dc)
    } else {
        hdc
    };

    let key_brush = CreateSolidBrush(KEY_COLOR_REF);
    let full_rect = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    FillRect(target_dc, &full_rect, key_brush);
    let _ = DeleteObject(HGDIOBJ(key_brush.0));

    let label_font = POINTER_GDI_CACHE.with(|cell| cell.borrow().font);
    let old_font = if !label_font.is_invalid() {
        SelectObject(target_dc, HGDIOBJ(label_font.0))
    } else {
        HGDIOBJ::default()
    };

    for arrow in &active {
        draw_single_arrow(target_dc, arrow, cw, ch);
    }

    if !old_font.is_invalid() {
        SelectObject(target_dc, old_font);
    }

    if use_back {
        let _ = BitBlt(hdc, 0, 0, cw, ch, target_dc, 0, 0, SRCCOPY);
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_single_arrow(hdc: HDC, arrow: &ScreenArrow, cw: i32, ch: i32) {
    let color = parse_hex_colorref(&arrow.color);
    let ((fx, fy), (tx, ty)) = compute_arrow_endpoints(arrow, cw, ch);

    // Skróć linię trzonu lekko przed grotem, aby linia nie wystawała poza szpic grota.
    let dx = (tx - fx) as f32;
    let dy = (ty - fy) as f32;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let shaft_end_x = (tx as f32 - (dx / len) * 14.0).round() as i32;
    let shaft_end_y = (ty as f32 - (dy / len) * 14.0).round() as i32;

    // Pierścień celu w miejscu kliknięcia
    let null_brush = HBRUSH(GetStockObject(NULL_BRUSH).0);
    let old_brush = SelectObject(hdc, HGDIOBJ(null_brush.0));

    let ring_outline_pen: HPEN = CreatePen(PS_SOLID, 6, COLORREF(0x0018_181B));
    let old_pen = SelectObject(hdc, HGDIOBJ(ring_outline_pen.0));
    let _ = Ellipse(hdc, tx - 20, ty - 20, tx + 20, ty + 20);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(ring_outline_pen.0));

    let ring_pen: HPEN = CreatePen(PS_SOLID, 3, color);
    let old_pen = SelectObject(hdc, HGDIOBJ(ring_pen.0));
    let _ = Ellipse(hdc, tx - 20, ty - 20, tx + 20, ty + 20);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(ring_pen.0));

    // Czarny obrys trzonu strzałki + kolorowy trzon
    let outline_pen = CreatePen(PS_SOLID, 10, COLORREF(0x0018_181B));
    let old_pen = SelectObject(hdc, HGDIOBJ(outline_pen.0));
    let _ = MoveToEx(hdc, fx, fy, None);
    let _ = LineTo(hdc, shaft_end_x, shaft_end_y);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(outline_pen.0));

    let color_pen = CreatePen(PS_SOLID, 6, color);
    let old_pen = SelectObject(hdc, HGDIOBJ(color_pen.0));
    let _ = MoveToEx(hdc, fx, fy, None);
    let _ = LineTo(hdc, shaft_end_x, shaft_end_y);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(color_pen.0));

    // Trójkątny grot strzałki
    let tri = compute_arrowhead_triangle((fx, fy), (tx, ty), 24.0);
    let head_pen = CreatePen(PS_SOLID, 2, COLORREF(0x0018_181B));
    let head_brush = CreateSolidBrush(color);
    let old_pen = SelectObject(hdc, HGDIOBJ(head_pen.0));
    let _ = SelectObject(hdc, HGDIOBJ(head_brush.0));
    let _ = Polygon(hdc, &tri);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(head_pen.0));
    let _ = DeleteObject(HGDIOBJ(head_brush.0));

    // Etykieta tekstowa przy ogonie strzałki
    let badge_text = if !arrow.label.trim().is_empty() {
        arrow.label.trim().to_string()
    } else if !arrow.sender_name.trim().is_empty() {
        arrow.sender_name.trim().to_string()
    } else {
        String::new()
    };

    if !badge_text.is_empty() {
        let mut text_u16: Vec<u16> = badge_text.encode_utf16().collect();
        let mut calc = RECT {
            left: 0,
            top: 0,
            right: 280,
            bottom: 40,
        };
        DrawTextW(hdc, &mut text_u16, &mut calc, DT_CALCRECT | DT_SINGLELINE);
        let box_w = (calc.right - calc.left + 20).clamp(60, 320);
        let box_h = (calc.bottom - calc.top + 12).clamp(28, 44);
        let bx = (fx - box_w / 2).clamp(10, (cw - box_w - 10).max(10));
        let by = (fy - box_h - 8).clamp(10, (ch - box_h - 10).max(10));

        let box_pen = CreatePen(PS_SOLID, 2, color);
        let box_brush = CreateSolidBrush(COLORREF(0x0027_1811)); // ciemny granat/grafit #111827
        let op = SelectObject(hdc, HGDIOBJ(box_pen.0));
        let ob = SelectObject(hdc, HGDIOBJ(box_brush.0));
        let _ = RoundRect(hdc, bx, by, bx + box_w, by + box_h, 12, 12);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        let _ = DeleteObject(HGDIOBJ(box_pen.0));
        let _ = DeleteObject(HGDIOBJ(box_brush.0));

        let _ = SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut draw_rc = RECT {
            left: bx + 6,
            top: by,
            right: bx + box_w - 6,
            bottom: by + box_h,
        };
        DrawTextW(
            hdc,
            &mut text_u16,
            &mut draw_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors_and_avoids_colorkey_magenta() {
        assert_eq!(parse_hex_colorref("#2563eb"), COLORREF(0x00EB_6325));
        // Dokładna magenta kluczująca (255, 0, 255) musi zostać przesunięta o 2 na kanale G
        assert_ne!(parse_hex_colorref("#ff00ff"), KEY_COLOR_REF);
        assert_eq!(parse_hex_colorref("invalid"), COLORREF(0x0016_73F9));
    }

    #[test]
    fn computes_endpoints_and_arrowhead_for_point_click() {
        let arrow = ScreenArrow {
            id: "a1".to_string(),
            from_x: 0.5,
            from_y: 0.5,
            to_x: 0.5,
            to_y: 0.5,
            label: "Kliknij".to_string(),
            color: "#2563eb".to_string(),
            sender_name: "Moderator".to_string(),
            duration_secs: 10,
        };
        let (from, to) = compute_arrow_endpoints(&arrow, 1920, 1080);
        assert_eq!(to, (960, 540));
        let dist = (((to.0 - from.0).pow(2) + (to.1 - from.1).pow(2)) as f32).sqrt();
        assert!(
            dist > 80.0,
            "Oczekiwano wyraźnego trzonu strzałki, było {dist}"
        );

        let tri = compute_arrowhead_triangle(from, to, 24.0);
        assert_eq!(tri[0].x, to.0);
        assert_eq!(tri[0].y, to.1);
        assert_ne!(tri[1].x, tri[2].x);
    }
}
