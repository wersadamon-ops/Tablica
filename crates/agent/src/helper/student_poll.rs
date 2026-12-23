use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::model::PollPrompt;
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, InvalidateRect, RoundRect, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, SetWindowRgn, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostThreadMessageW,
    RegisterClassExW, SetCursor, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WM_QUIT, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const POLL_WIN_W: i32 = 344;
const POLL_HDR_H: i32 = 66;
const POLL_ROW_H: i32 = 42;
const POLL_ROW_GAP: i32 = 8;
const POLL_BOTTOM_PAD: i32 = 16;

const WM_APP_POLL_SYNC: u32 = 0x8041;
const TIMER_ID_POLL_AUTO_HIDE: usize = 41;

static GLOBAL_POLL_STATE: OnceLock<Arc<PollSharedState>> = OnceLock::new();

struct PollSharedState {
    prompt: Mutex<PollPrompt>,
    voted_label: Mutex<Option<String>>,
    hover_idx: AtomicIsize,
    dirty: AtomicBool,
    main_hwnd: Mutex<Option<isize>>,
    vote_tx: Mutex<Option<UnboundedSender<(String, String)>>>,
}

impl PollSharedState {
    fn new() -> Self {
        Self {
            prompt: Mutex::new(PollPrompt::default()),
            voted_label: Mutex::new(None),
            hover_idx: AtomicIsize::new(-1),
            dirty: AtomicBool::new(false),
            main_hwnd: Mutex::new(None),
            vote_tx: Mutex::new(None),
        }
    }
}

/// Kontroler natywnego okna szybkiej ankiety / „Termometru zrozumienia” w sesji ucznia.
pub struct StudentPollController {
    state: Arc<PollSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentPollController {
    pub fn spawn(vote_tx: UnboundedSender<(String, String)>) -> Self {
        let state = GLOBAL_POLL_STATE
            .get_or_init(|| Arc::new(PollSharedState::new()))
            .clone();
        if let Ok(mut g) = state.vote_tx.lock() {
            *g = Some(vote_tx);
        }
        if let Ok(mut g) = state.prompt.lock() {
            *g = PollPrompt::default();
        }
        if let Ok(mut g) = state.voted_label.lock() {
            *g = None;
        }
        state.hover_idx.store(-1, Ordering::SeqCst);

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-student-poll".to_string())
            .spawn(move || run_poll_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    /// Aktualizuje i wyświetla (lub ukrywa) ankietę na ekranie ucznia.
    pub fn set_poll(&self, poll: PollPrompt) {
        let clean = poll.sanitized();
        if let Ok(mut g) = self.state.voted_label.lock() {
            *g = None;
        }
        self.state.hover_idx.store(-1, Ordering::SeqCst);
        if let Ok(mut g) = self.state.prompt.lock() {
            *g = clean;
        }
        self.state.dirty.store(true, Ordering::SeqCst);
        self.post_msg(WM_APP_POLL_SYNC);
    }

    fn post_msg(&self, msg: u32) {
        if let Ok(guard) = self.state.main_hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` jest uchwytem okna ankiety należącym do tego kontrolera.
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentPollController {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: Zamykamy pętlę komunikatów Win32 wątku ankiety.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

pub fn compute_poll_rect(
    screen_w: i32,
    screen_h: i32,
    option_count: usize,
) -> (i32, i32, i32, i32) {
    let count = option_count.clamp(1, 4) as i32;
    let w = POLL_WIN_W.min((screen_w - 24).max(240));
    let h = POLL_HDR_H + count * POLL_ROW_H + (count - 1).max(0) * POLL_ROW_GAP + POLL_BOTTOM_PAD;
    let x = (screen_w - w - 16).max(8);
    let y = (screen_h - h - 156).max(16);
    (x, y, w, h)
}

fn parse_hex_color_colorref(hex: &str) -> COLORREF {
    let raw = hex.trim().trim_start_matches('#');
    if raw.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&raw[0..2], 16),
            u8::from_str_radix(&raw[2..4], 16),
            u8::from_str_radix(&raw[4..6], 16),
        ) {
            return COLORREF((u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r));
        }
    }
    COLORREF(0x00EB_6325) // #2563EB
}

fn option_row_rect(panel_w: i32, idx: usize) -> RECT {
    let top = POLL_HDR_H + (idx as i32) * (POLL_ROW_H + POLL_ROW_GAP);
    RECT {
        left: 14,
        top,
        right: (panel_w - 14).max(40),
        bottom: top + POLL_ROW_H,
    }
}

fn hit_test_poll(state: &Arc<PollSharedState>, panel_w: i32, x: i32, y: i32) -> Option<usize> {
    if state
        .voted_label
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .is_some()
    {
        return None;
    }
    let count = state.prompt.lock().map(|p| p.options.len()).unwrap_or(0);
    for idx in 0..count {
        let rc = option_row_rect(panel_w, idx);
        if x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom {
            return Some(idx);
        }
    }
    None
}

struct PollFonts {
    header: HFONT,
    question: HFONT,
    option: HFONT,
}

impl PollFonts {
    unsafe fn create() -> Self {
        let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        let make = |h: i32, w: i32| {
            CreateFontW(h, 0, 0, 0, w, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(face.as_ptr()))
        };
        Self {
            header: make(13, 700),
            question: make(17, 700),
            option: make(15, 600),
        }
    }

    unsafe fn release(&mut self) {
        for f in [&mut self.header, &mut self.question, &mut self.option] {
            if !f.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(f.0));
                *f = HFONT::default();
            }
        }
    }
}

fn run_poll_loop(state: Arc<PollSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: Pobieramy ID wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaStudentPollWnd\0".encode_utf16().collect();
    let title: Vec<u16> = "Ankieta klasy — Tablica\0".encode_utf16().collect();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(poll_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: Tworzymy pływające okno ankiety z `WS_EX_NOACTIVATE`.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let (wx, wy, ww, wh) = compute_poll_rect(sw, sh, 3);
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            wx,
            wy,
            ww,
            wh,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => {
                crate::helper::ui_theme::apply_modern_window_chrome(h, false);
                h
            }
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna ankiety ucznia");
                return;
            }
        }
    };

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = Some(hwnd.0 as isize);
    }

    let mut msg = MSG::default();
    // SAFETY: Pętla komunikatów Win32.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP_POLL_SYNC {
                sync_poll_window(&state, hwnd);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_ID_POLL_AUTO_HIDE);
        let _ = DestroyWindow(hwnd);
    }

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = None;
    }
}

unsafe fn sync_poll_window(state: &Arc<PollSharedState>, hwnd: HWND) {
    let _ = state.dirty.swap(false, Ordering::SeqCst);
    let _ = KillTimer(hwnd, TIMER_ID_POLL_AUTO_HIDE);
    let prompt = state.prompt.lock().map(|p| p.clone()).unwrap_or_default();
    if prompt.active && prompt.options.len() >= 2 {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let (wx, wy, ww, wh) = compute_poll_rect(sw, sh, prompt.options.len());
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            wx,
            wy,
            ww,
            wh,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        let rgn = CreateRoundRectRgn(0, 0, ww + 1, wh + 1, 16, 16);
        if !rgn.is_invalid() && SetWindowRgn(hwnd, rgn, true) == 0 {
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(hwnd, None, false);
    } else {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn draw_round_rect(
    hdc: HDC,
    rc: RECT,
    radius: i32,
    fill_color: COLORREF,
    border_color: COLORREF,
    border_width: i32,
) {
    let pen: HPEN = CreatePen(PS_SOLID, border_width, border_color);
    let brush: HBRUSH = CreateSolidBrush(fill_color);
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

unsafe fn paint_poll(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let w = (rect.right - rect.left).max(1);

    draw_round_rect(
        hdc,
        rect,
        16,
        COLORREF(0x00FF_FFFF),
        COLORREF(0x00E1_D5CB), // #CBD5E1
        1,
    );

    let mut fonts = PollFonts::create();
    let _ = SetBkMode(hdc, TRANSPARENT);
    let old_font = SelectObject(hdc, HGDIOBJ(fonts.header.0));

    let (prompt, voted_label, hover_idx) = GLOBAL_POLL_STATE
        .get()
        .map(|s| {
            (
                s.prompt.lock().map(|g| g.clone()).unwrap_or_default(),
                s.voted_label.lock().ok().and_then(|g| g.clone()),
                s.hover_idx.load(Ordering::SeqCst),
            )
        })
        .unwrap_or((PollPrompt::default(), None, -1));

    SetTextColor(hdc, COLORREF(0x00EB_6325)); // #2563EB
    let mut tag_u16: Vec<u16> = "Szybka ankieta klasy".encode_utf16().collect();
    let mut tag_rc = RECT {
        left: 14,
        top: 10,
        right: (w - 14).max(40),
        bottom: 26,
    };
    DrawTextW(hdc, &mut tag_u16, &mut tag_rc, DT_LEFT | DT_SINGLELINE);

    SelectObject(hdc, HGDIOBJ(fonts.question.0));
    SetTextColor(hdc, COLORREF(0x002A_170F)); // #0F172A
    let mut q_u16: Vec<u16> = prompt.question.encode_utf16().collect();
    let mut q_rc = RECT {
        left: 14,
        top: 28,
        right: (w - 14).max(40),
        bottom: POLL_HDR_H - 4,
    };
    DrawTextW(hdc, &mut q_u16, &mut q_rc, DT_LEFT | DT_WORDBREAK);

    if let Some(chosen) = voted_label {
        let done_rc = RECT {
            left: 14,
            top: POLL_HDR_H + 8,
            right: (w - 14).max(40),
            bottom: (rect.bottom - 16).max(POLL_HDR_H + 54),
        };
        draw_round_rect(
            hdc,
            done_rc,
            12,
            COLORREF(0x00F4_FDF0), // #F0FDF4
            COLORREF(0x004A_A316), // #16A34A
            1,
        );
        SelectObject(hdc, HGDIOBJ(fonts.option.0));
        SetTextColor(hdc, COLORREF(0x002D_7A15));
        let msg = format!("Dziękujemy! Wybrano:\n{chosen}");
        let mut m_u16: Vec<u16> = msg.encode_utf16().collect();
        let mut tr = done_rc;
        tr.top += 12;
        DrawTextW(hdc, &mut m_u16, &mut tr, DT_CENTER | DT_WORDBREAK);
    } else {
        SelectObject(hdc, HGDIOBJ(fonts.option.0));
        for (idx, opt) in prompt.options.iter().enumerate() {
            let row_rc = option_row_rect(w, idx);
            let hovered = hover_idx == idx as isize;
            let accent = parse_hex_color_colorref(&opt.color);
            draw_round_rect(
                hdc,
                row_rc,
                10,
                if hovered {
                    COLORREF(0x00FC_FAF8) // #F8FAFC
                } else {
                    COLORREF(0x00FF_FFFF)
                },
                if hovered {
                    accent
                } else {
                    COLORREF(0x00E1_D5CB)
                },
                if hovered { 2 } else { 1 },
            );

            let dot_rc = RECT {
                left: row_rc.left + 12,
                top: row_rc.top + 14,
                right: row_rc.left + 26,
                bottom: row_rc.top + 28,
            };
            draw_round_rect(hdc, dot_rc, 14, accent, accent, 1);

            SetTextColor(hdc, COLORREF(0x002A_170F));
            let mut opt_u16: Vec<u16> = opt.label.encode_utf16().collect();
            let mut text_rc = RECT {
                left: row_rc.left + 36,
                top: row_rc.top,
                right: row_rc.right - 10,
                bottom: row_rc.bottom,
            };
            DrawTextW(
                hdc,
                &mut opt_u16,
                &mut text_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    SelectObject(hdc, old_font);
    fonts.release();
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn poll_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Some(state) = GLOBAL_POLL_STATE.get() {
                let mut pt = POINT::default();
                let mut rect = RECT::default();
                if GetCursorPos(&mut pt).is_ok()
                    && ScreenToClient(hwnd, &mut pt).as_bool()
                    && GetClientRect(hwnd, &mut rect).is_ok()
                {
                    let cur_id =
                        if hit_test_poll(state, rect.right - rect.left, pt.x, pt.y).is_some() {
                            IDC_HAND
                        } else {
                            IDC_ARROW
                        };
                    if let Ok(hcur) = LoadCursorW(None, cur_id) {
                        SetCursor(hcur);
                        return LRESULT(1);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if let Some(state) = GLOBAL_POLL_STATE.get() {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next = hit_test_poll(state, rect.right - rect.left, mx, my)
                    .map(|i| i as isize)
                    .unwrap_or(-1);
                if state.hover_idx.swap(next, Ordering::SeqCst) != next {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_POLL_STATE.get() {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(idx) = hit_test_poll(state, rect.right - rect.left, mx, my) {
                    let chosen = state.prompt.lock().ok().and_then(|p| {
                        p.options
                            .get(idx)
                            .map(|o| (p.id.clone(), o.id.clone(), o.label.clone()))
                    });
                    if let Some((poll_id, opt_id, opt_label)) = chosen {
                        if let Ok(mut g) = state.voted_label.lock() {
                            *g = Some(opt_label);
                        }
                        if let Ok(mut tx_g) = state.vote_tx.lock() {
                            if let Some(ref tx) = *tx_g {
                                let _ = tx.send((poll_id, opt_id));
                            } else {
                                *tx_g = None;
                            }
                        }
                        let _ = SetTimer(hwnd, TIMER_ID_POLL_AUTO_HIDE, 1200, None);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID_POLL_AUTO_HIDE {
                let _ = KillTimer(hwnd, TIMER_ID_POLL_AUTO_HIDE);
                if let Some(state) = GLOBAL_POLL_STATE.get() {
                    if let Ok(mut g) = state.prompt.lock() {
                        g.active = false;
                    }
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_poll(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_poll_rect_and_colors() {
        let (x, y, w, h) = compute_poll_rect(1920, 1080, 3);
        assert_eq!(w, POLL_WIN_W);
        assert!(x > 1500 && x + w <= 1920);
        assert!(y > 500 && y + h <= 1080);
        assert_eq!(parse_hex_color_colorref("#16a34a").0, 0x004A_A316);
    }
}
