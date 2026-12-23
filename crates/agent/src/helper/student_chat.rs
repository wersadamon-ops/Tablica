use chrono::{DateTime, Local};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::auth::now_epoch_ms;
use tablica_protocol::model::{sanitize_chat_text, ChatMessage};
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, HGDIOBJ};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW,
    PostMessageW, PostQuitMessage, PostThreadMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, GWLP_WNDPROC, HWND_TOPMOST, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_QUIT, WM_SIZE, WNDCLASSEXW, WNDPROC,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const WM_APP_CHAT_SYNC: u32 = 0x8012;
const WM_APP_CHAT_OPEN: u32 = 0x8013;
const WM_SETFONT_MSG: u32 = 0x0030;
const EM_SETSEL_MSG: u32 = 0x00B1;
const EM_SCROLLCARET_MSG: u32 = 0x00B7;
const EM_REPLACESEL_MSG: u32 = 0x00C2;

const ES_MULTILINE_STYLE: u32 = 0x0004;
const ES_AUTOVSCROLL_STYLE: u32 = 0x0040;
const ES_AUTOHSCROLL_STYLE: u32 = 0x0080;
const ES_READONLY_STYLE: u32 = 0x0800;
const BS_OWNERDRAW_STYLE: u32 = 0x000B;
const WM_DRAWITEM_MSG: u32 = 0x002B;
const WM_CTLCOLOREDIT_MSG: u32 = 0x0133;
const WM_CTLCOLORSTATIC_MSG: u32 = 0x0138;

const CTRL_ID_HISTORY: isize = 1001;
const CTRL_ID_INPUT: isize = 1002;
const CTRL_ID_SEND: isize = 1003;
const BN_CLICKED_CODE: u32 = 0;

static GLOBAL_CHAT_STATE: OnceLock<Arc<ChatSharedState>> = OnceLock::new();
static ORIG_INPUT_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static CHAT_UI_FONT: AtomicIsize = AtomicIsize::new(0);

struct ChatSharedState {
    history_lines: Mutex<Vec<String>>,
    pending_open: AtomicBool,
    pending_show_noactivate: AtomicBool,
    history_dirty: AtomicBool,
    has_messages: AtomicBool,
    unread_count: AtomicU32,
    main_hwnd: Mutex<Option<isize>>,
    history_hwnd: Mutex<Option<isize>>,
    input_hwnd: Mutex<Option<isize>>,
    send_hwnd: Mutex<Option<isize>>,
    outgoing_tx: Mutex<Option<UnboundedSender<String>>>,
}

impl ChatSharedState {
    fn new() -> Self {
        Self {
            history_lines: Mutex::new(Vec::new()),
            pending_open: AtomicBool::new(false),
            pending_show_noactivate: AtomicBool::new(false),
            history_dirty: AtomicBool::new(false),
            has_messages: AtomicBool::new(false),
            unread_count: AtomicU32::new(0),
            main_hwnd: Mutex::new(None),
            history_hwnd: Mutex::new(None),
            input_hwnd: Mutex::new(None),
            send_hwnd: Mutex::new(None),
            outgoing_tx: Mutex::new(None),
        }
    }
}

/// Kontroler natywnego okna „Czat pomocy — Tablica” w sesji ucznia.
pub struct StudentChatController {
    state: Arc<ChatSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentChatController {
    pub fn spawn(outgoing_tx: UnboundedSender<String>) -> Self {
        let state = GLOBAL_CHAT_STATE
            .get_or_init(|| Arc::new(ChatSharedState::new()))
            .clone();

        if let Ok(mut guard) = state.outgoing_tx.lock() {
            *guard = Some(outgoing_tx);
        }
        if let Ok(mut guard) = state.history_lines.lock() {
            guard.clear();
        }
        state.has_messages.store(false, Ordering::SeqCst);
        state.unread_count.store(0, Ordering::SeqCst);

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-student-chat".to_string())
            .spawn(move || run_chat_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    /// Rejestruje wiadomość przychodzącą od Nauczyciela lub Moderatora i pokazuje okno czatu.
    pub fn deliver_message(&self, msg: &ChatMessage) {
        let formatted = format_chat_line(&msg.sender_name, &msg.text, msg.timestamp_ms);
        if let Ok(mut guard) = self.state.history_lines.lock() {
            guard.push(formatted);
            if guard.len() > 150 {
                let excess = guard.len() - 150;
                guard.drain(0..excess);
            }
        }
        self.state.has_messages.store(true, Ordering::SeqCst);
        self.state.unread_count.fetch_add(1, Ordering::SeqCst);
        self.state.history_dirty.store(true, Ordering::SeqCst);
        self.state
            .pending_show_noactivate
            .store(true, Ordering::SeqCst);
        self.post_msg(WM_APP_CHAT_SYNC);
    }

    /// Otwiera okno czatu i przenosi je na pierwszy plan (np. po kliknięciu w ikonę na HUD).
    pub fn open_window(&self) {
        self.state.unread_count.store(0, Ordering::SeqCst);
        self.state.pending_open.store(true, Ordering::SeqCst);
        self.state.history_dirty.store(true, Ordering::SeqCst);
        self.post_msg(WM_APP_CHAT_OPEN);
    }

    pub fn has_messages(&self) -> bool {
        self.state.has_messages.load(Ordering::SeqCst)
    }

    pub fn unread_count(&self) -> u32 {
        self.state.unread_count.load(Ordering::SeqCst)
    }

    fn post_msg(&self, msg: u32) {
        if let Ok(guard) = self.state.main_hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` jest aktywnym uchwytem okna czatu.
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentChatController {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: Zamykamy pętlę komunikatów Win32 wątku czatu.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

/// Formatuje pojedynczy wpis rozmowy w formacie `[HH:MM] Nadawca: treść`.
pub fn format_chat_line(sender_name: &str, text: &str, timestamp_ms: i64) -> String {
    let time_str = DateTime::from_timestamp_millis(timestamp_ms)
        .map(|dt| {
            let local: DateTime<Local> = dt.into();
            local.format("%H:%M").to_string()
        })
        .unwrap_or_else(|| "--:--".to_string());
    let clean_sender = sender_name.trim();
    let clean_body = text.replace("\r\n", "\n").replace('\n', "\r\n");
    format!("[{time_str}] {clean_sender}: {clean_body}")
}

fn run_chat_loop(state: Arc<ChatSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: Pobieramy ID wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaStudentChatClass\0".encode_utf16().collect();
    let title: Vec<u16> = "Czat pomocy — Tablica\0".encode_utf16().collect();
    let edit_cls: Vec<u16> = "EDIT\0".encode_utf16().collect();
    let btn_cls: Vec<u16> = "BUTTON\0".encode_utf16().collect();
    let send_label: Vec<u16> = "Wyślij\0".encode_utf16().collect();
    let empty_text: Vec<u16> = "\0".encode_utf16().collect();
    let font_face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(chat_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: Tworzenie okna czatu i kontrolek potomnych Win32.
    let (main_hwnd, hist_hwnd, inp_hwnd, btn_hwnd, ui_font) = unsafe {
        RegisterClassExW(&wc);
        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let win_w = 390;
        let win_h = 440;
        let wx = (sw - win_w - 20).max(12);
        let wy = (sh - win_h - 104).max(12);

        let main = match CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            wx,
            wy,
            win_w,
            win_h,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => {
                crate::helper::ui_theme::apply_modern_window_chrome(h, true);
                h
            }
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna czatu pomocy");
                return;
            }
        };

        let mut cr = RECT::default();
        let _ = GetClientRect(main, &mut cr);
        let cw = (cr.right - cr.left).max(280);
        let ch = (cr.bottom - cr.top).max(240);

        let hist = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(empty_text.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0
                    | WS_VISIBLE.0
                    | WS_BORDER.0
                    | WS_VSCROLL.0
                    | ES_MULTILINE_STYLE
                    | ES_AUTOVSCROLL_STYLE
                    | ES_READONLY_STYLE,
            ),
            10,
            10,
            cw - 20,
            ch - 62,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_HISTORY as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let inp = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(empty_text.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL_STYLE,
            ),
            10,
            ch - 42,
            cw - 106,
            32,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_INPUT as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(send_label.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_STYLE,
            ),
            cw - 88,
            ch - 42,
            78,
            32,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_SEND as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let font = CreateFontW(
            18,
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
        if !font.is_invalid() {
            CHAT_UI_FONT.store(font.0 as isize, Ordering::SeqCst);
            for h in [hist, inp, btn] {
                if !h.is_invalid() {
                    let _ = SendMessageW(h, WM_SETFONT_MSG, WPARAM(font.0 as usize), LPARAM(1));
                }
            }
        }

        if !inp.is_invalid() {
            let prev =
                SetWindowLongPtrW(inp, GWLP_WNDPROC, input_subclass_proc as *const () as isize);
            ORIG_INPUT_WNDPROC.store(prev, Ordering::SeqCst);
        }

        (main, hist, inp, btn, font)
    };

    if let Ok(mut guard) = state.main_hwnd.lock() {
        *guard = Some(main_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.history_hwnd.lock() {
        *guard = Some(hist_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.input_hwnd.lock() {
        *guard = Some(inp_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.send_hwnd.lock() {
        *guard = Some(btn_hwnd.0 as isize);
    }

    let mut msg = MSG::default();
    // SAFETY: Pętla komunikatów Win32 okna czatu.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP_CHAT_SYNC || msg.message == WM_APP_CHAT_OPEN {
                sync_chat_window(&state, main_hwnd, hist_hwnd);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !ui_font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ui_font.0));
        }
        let _ = DestroyWindow(main_hwnd);
    }

    if let Ok(mut guard) = state.main_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.history_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.input_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.send_hwnd.lock() {
        *guard = None;
    }
}

fn sync_chat_window(state: &Arc<ChatSharedState>, main_hwnd: HWND, hist_hwnd: HWND) {
    if state.history_dirty.swap(false, Ordering::SeqCst) && !hist_hwnd.is_invalid() {
        let full_text = state
            .history_lines
            .lock()
            .map(|g| g.join("\r\n"))
            .unwrap_or_default();
        let wide: Vec<u16> = full_text.encode_utf16().chain(Some(0)).collect();
        // SAFETY: Aktualizacja zawartości kontrolki `EDIT` i przewinięcie na sam dół.
        unsafe {
            let _ = SetWindowTextW(hist_hwnd, PCWSTR(wide.as_ptr()));
            let len = GetWindowTextLengthW(hist_hwnd).max(0) as usize;
            let _ = SendMessageW(hist_hwnd, EM_SETSEL_MSG, WPARAM(len), LPARAM(len as isize));
            let _ = SendMessageW(hist_hwnd, EM_SCROLLCARET_MSG, WPARAM(0), LPARAM(0));
            let _ = SendMessageW(hist_hwnd, EM_REPLACESEL_MSG, WPARAM(0), LPARAM(0));
        }
    }

    if state.pending_open.swap(false, Ordering::SeqCst) {
        state.pending_show_noactivate.store(false, Ordering::SeqCst);
        // SAFETY: Pokazanie okna czatu i ustawienie fokusu na polu wpisywania.
        unsafe {
            let _ = ShowWindow(main_hwnd, SW_SHOW);
            let _ = SetWindowPos(
                main_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = SetForegroundWindow(main_hwnd);
        }
    } else if state.pending_show_noactivate.swap(false, Ordering::SeqCst) {
        // SAFETY: Pokazanie okna bez przerywania pisania w innym oknie.
        unsafe {
            let _ = ShowWindow(main_hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                main_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
}

fn submit_current_input(state: &Arc<ChatSharedState>) {
    let inp_hwnd = state
        .input_hwnd
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|raw| HWND(raw as *mut _))
        .unwrap_or_default();
    if inp_hwnd.is_invalid() {
        return;
    }

    // SAFETY: Pobranie tekstu z kontrolki `EDIT` i wyczyszczenie pola po wysłaniu.
    let raw_text = unsafe {
        let len = GetWindowTextLengthW(inp_hwnd);
        if len <= 0 {
            return;
        }
        let mut buf = vec![0u16; (len as usize) + 2];
        let copied = GetWindowTextW(inp_hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    };

    let clean = sanitize_chat_text(&raw_text);
    if clean.is_empty() {
        return;
    }

    let empty_w: Vec<u16> = "\0".encode_utf16().collect();
    // SAFETY: Czyszczenie pola wpisu.
    unsafe {
        let _ = SetWindowTextW(inp_hwnd, PCWSTR(empty_w.as_ptr()));
    }

    let formatted = format_chat_line("Ty", &clean, now_epoch_ms());
    if let Ok(mut guard) = state.history_lines.lock() {
        guard.push(formatted);
        if guard.len() > 150 {
            let excess = guard.len() - 150;
            guard.drain(0..excess);
        }
    }
    state.has_messages.store(true, Ordering::SeqCst);
    state.unread_count.store(0, Ordering::SeqCst);
    state.history_dirty.store(true, Ordering::SeqCst);

    if let Ok(guard) = state.outgoing_tx.lock() {
        if let Some(ref tx) = *guard {
            let _ = tx.send(clean);
        }
    }

    if let Ok(guard) = state.main_hwnd.lock() {
        if let Some(raw) = *guard {
            // SAFETY: Odświeżenie widoku historii natychmiast po wysłaniu.
            unsafe {
                let _ = PostMessageW(HWND(raw as *mut _), WM_APP_CHAT_SYNC, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe extern "system" fn input_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == usize::from(VK_RETURN.0) {
        if let Some(state) = GLOBAL_CHAT_STATE.get() {
            submit_current_input(state);
        }
        return LRESULT(0);
    }
    if msg == WM_CHAR && wparam.0 == 0x0D {
        return LRESULT(0);
    }
    let orig = ORIG_INPUT_WNDPROC.load(Ordering::SeqCst);
    if orig != 0 {
        let orig_fn: WNDPROC = std::mem::transmute::<isize, WNDPROC>(orig);
        return CallWindowProcW(orig_fn, hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn chat_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLORSTATIC_MSG | WM_CTLCOLOREDIT_MSG => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            let _ =
                windows::Win32::Graphics::Gdi::SetBkColor(hdc, crate::helper::ui_theme::SURFACE);
            let _ = windows::Win32::Graphics::Gdi::SetTextColor(
                hdc,
                crate::helper::ui_theme::TEXT_PRIMARY,
            );
            LRESULT(
                windows::Win32::Graphics::Gdi::GetStockObject(
                    windows::Win32::Graphics::Gdi::WHITE_BRUSH,
                )
                .0 as isize,
            )
        }
        WM_DRAWITEM_MSG => {
            let dis = &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT);
            if dis.CtlID as isize == CTRL_ID_SEND {
                let raw_font = CHAT_UI_FONT.load(Ordering::SeqCst);
                let font = windows::Win32::Graphics::Gdi::HFONT(raw_font as *mut _);
                crate::helper::ui_theme::draw_fluent_button(
                    dis,
                    "Wyślij",
                    crate::helper::ui_theme::FluentBtnStyle::Primary,
                    font,
                );
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let ctrl_id = (wparam.0 & 0xFFFF) as isize;
            let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if ctrl_id == CTRL_ID_SEND && notify_code == BN_CLICKED_CODE {
                if let Some(state) = GLOBAL_CHAT_STATE.get() {
                    submit_current_input(state);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            if let Some(state) = GLOBAL_CHAT_STATE.get() {
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let cw = (cr.right - cr.left).max(200);
                let ch = (cr.bottom - cr.top).max(160);
                if let Ok(g) = state.history_hwnd.lock() {
                    if let Some(raw) = *g {
                        let _ = SetWindowPos(
                            HWND(raw as *mut _),
                            None,
                            10,
                            10,
                            cw - 20,
                            ch - 62,
                            SWP_NOZORDER,
                        );
                    }
                }
                if let Ok(g) = state.input_hwnd.lock() {
                    if let Some(raw) = *g {
                        let _ = SetWindowPos(
                            HWND(raw as *mut _),
                            None,
                            10,
                            ch - 42,
                            cw - 106,
                            32,
                            SWP_NOZORDER,
                        );
                    }
                }
                if let Ok(g) = state.send_hwnd.lock() {
                    if let Some(raw) = *g {
                        let _ = SetWindowPos(
                            HWND(raw as *mut _),
                            None,
                            cw - 88,
                            ch - 42,
                            78,
                            32,
                            SWP_NOZORDER,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Ukrywamy okno zamiast je niszczyć, aby zachować historię rozmowy.
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_chat_lines_with_time_and_crlf() {
        let line = format_chat_line("Moderator (PC-03)", "Linia 1\nLinia 2", 1_700_000_000_000);
        assert!(line.starts_with('['));
        assert!(line.contains("Moderator (PC-03): Linia 1\r\nLinia 2"));
    }
}
