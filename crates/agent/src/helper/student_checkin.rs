use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::model::sanitize_student_name;
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, GetStockObject, SetBkColor, SetBkMode,
    SetTextColor, HBRUSH, HDC, HGDIOBJ, TRANSPARENT, WHITE_BRUSH,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW,
    PostMessageW, PostThreadMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, GWLP_WNDPROC,
    HWND_TOPMOST, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_KEYDOWN, WM_QUIT, WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const WM_APP_CHECKIN_OPEN: u32 = 0x8042;
const WM_APP_CHECKIN_CLEAR: u32 = 0x8043;
const WM_SETFONT_MSG: u32 = 0x0030;
const EM_SETLIMITTEXT_MSG: u32 = 0x00C5;
const ES_AUTOHSCROLL_STYLE: u32 = 0x0080;
const BN_CLICKED_CODE: u32 = 0;

const CTRL_ID_PROMPT: isize = 2001;
const CTRL_ID_NAME_EDIT: isize = 2002;
const CTRL_ID_SUBMIT: isize = 2003;

static GLOBAL_CHECKIN_STATE: OnceLock<Arc<CheckinSharedState>> = OnceLock::new();
static ORIG_CHECKIN_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);
static CHECKIN_UI_FONT: AtomicIsize = AtomicIsize::new(0);
const BS_OWNERDRAW_STYLE: u32 = 0x000B;
const WM_DRAWITEM_MSG: u32 = 0x002B;

struct CheckinSharedState {
    prompt_text: Mutex<String>,
    main_hwnd: Mutex<Option<isize>>,
    prompt_hwnd: Mutex<Option<isize>>,
    edit_hwnd: Mutex<Option<isize>>,
    submit_tx: Mutex<Option<UnboundedSender<String>>>,
}

impl CheckinSharedState {
    fn new() -> Self {
        Self {
            prompt_text: Mutex::new(
                "Wpisz swoje imię i nazwisko na dzisiejszą lekcję:".to_string(),
            ),
            main_hwnd: Mutex::new(None),
            prompt_hwnd: Mutex::new(None),
            edit_hwnd: Mutex::new(None),
            submit_tx: Mutex::new(None),
        }
    }
}

/// Kontroler natywnego okna „Meldunek ucznia — Tablica”.
pub struct StudentCheckinController {
    state: Arc<CheckinSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentCheckinController {
    pub fn spawn(submit_tx: UnboundedSender<String>) -> Self {
        let state = GLOBAL_CHECKIN_STATE
            .get_or_init(|| Arc::new(CheckinSharedState::new()))
            .clone();
        if let Ok(mut g) = state.submit_tx.lock() {
            *g = Some(submit_tx);
        }

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-student-checkin".to_string())
            .spawn(move || run_checkin_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    /// Otwiera okno wpisania imienia i nazwiska ucznia z podanym komunikatem.
    pub fn open(&self, prompt: &str) {
        let clean = prompt.trim();
        let msg = if clean.is_empty() {
            "Wpisz swoje imię i nazwisko na dzisiejszą lekcję:".to_string()
        } else {
            clean.chars().take(140).collect()
        };
        if let Ok(mut g) = self.state.prompt_text.lock() {
            *g = msg;
        }
        self.post_msg(WM_APP_CHECKIN_OPEN);
    }

    /// Czyści pole tekstowe i chowa okno meldunku (np. przy resecie sali).
    pub fn clear(&self) {
        self.post_msg(WM_APP_CHECKIN_CLEAR);
    }

    fn post_msg(&self, msg: u32) {
        if let Ok(guard) = self.state.main_hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` jest uchwytem okna meldunku.
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentCheckinController {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: Zamykamy pętlę komunikatów Win32.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_checkin_loop(state: Arc<CheckinSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: Pobieramy ID wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaStudentCheckinWnd\0".encode_utf16().collect();
    let title: Vec<u16> = "Przedstaw się — Tablica\0".encode_utf16().collect();
    let static_cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let edit_cls: Vec<u16> = "EDIT\0".encode_utf16().collect();
    let btn_cls: Vec<u16> = "BUTTON\0".encode_utf16().collect();
    let submit_label: Vec<u16> = "Zatwierdź\0".encode_utf16().collect();
    let empty_text: Vec<u16> = "\0".encode_utf16().collect();
    let font_face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();

    // SAFETY: Tworzenie białego okna meldunku ucznia i kontrolek potomnych.
    let (main_hwnd, prompt_hwnd, edit_hwnd, ui_font, white_brush) = unsafe {
        let white_brush: HBRUSH = CreateSolidBrush(COLORREF(0x00FF_FFFF));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(checkin_wnd_proc),
            hInstance: HINSTANCE::default(),
            hbrBackground: white_brush,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let win_w = 430;
        let win_h = 190;
        let wx = ((sw - win_w) / 2).max(12);
        let wy = ((sh - win_h) / 2 - 40).max(12);

        let main = match CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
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
                warn!(error = %err, "Nie udało się utworzyć okna meldunku ucznia");
                let _ = DeleteObject(HGDIOBJ(white_brush.0));
                return;
            }
        };

        let mut cr = RECT::default();
        let _ = GetClientRect(main, &mut cr);
        let cw = (cr.right - cr.left).max(280);

        let prompt_init: Vec<u16> = state
            .prompt_text
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(prompt_init.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            16,
            14,
            cw - 32,
            38,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_PROMPT as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(empty_text.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL_STYLE,
            ),
            16,
            60,
            cw - 32,
            30,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_NAME_EDIT as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(submit_label.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_STYLE,
            ),
            cw - 136,
            104,
            120,
            32,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_SUBMIT as *mut _),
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
            CHECKIN_UI_FONT.store(font.0 as isize, Ordering::SeqCst);
            for h in [lbl, edit, btn] {
                if !h.is_invalid() {
                    let _ = SendMessageW(h, WM_SETFONT_MSG, WPARAM(font.0 as usize), LPARAM(1));
                }
            }
        }
        if !edit.is_invalid() {
            let _ = SendMessageW(edit, EM_SETLIMITTEXT_MSG, WPARAM(64), LPARAM(0));
            let prev = SetWindowLongPtrW(
                edit,
                GWLP_WNDPROC,
                checkin_edit_subclass_proc as *const () as isize,
            );
            ORIG_CHECKIN_EDIT_PROC.store(prev, Ordering::SeqCst);
        }

        (main, lbl, edit, font, white_brush)
    };

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = Some(main_hwnd.0 as isize);
    }
    if let Ok(mut g) = state.prompt_hwnd.lock() {
        *g = (!prompt_hwnd.is_invalid()).then_some(prompt_hwnd.0 as isize);
    }
    if let Ok(mut g) = state.edit_hwnd.lock() {
        *g = (!edit_hwnd.is_invalid()).then_some(edit_hwnd.0 as isize);
    }

    let mut msg = MSG::default();
    // SAFETY: Pętla komunikatów Win32.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_APP_CHECKIN_OPEN => {
                    if let Ok(pg) = state.prompt_text.lock() {
                        if !prompt_hwnd.is_invalid() {
                            let u16: Vec<u16> =
                                pg.encode_utf16().chain(std::iter::once(0)).collect();
                            let _ = SetWindowTextW(prompt_hwnd, PCWSTR(u16.as_ptr()));
                        }
                    }
                    let _ = ShowWindow(main_hwnd, SW_SHOW);
                    let _ = SetWindowPos(
                        main_hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                    );
                    let _ = SetForegroundWindow(main_hwnd);
                    if !edit_hwnd.is_invalid() {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(edit_hwnd);
                    }
                }
                WM_APP_CHECKIN_CLEAR => {
                    if !edit_hwnd.is_invalid() {
                        let empty: [u16; 1] = [0];
                        let _ = SetWindowTextW(edit_hwnd, PCWSTR(empty.as_ptr()));
                    }
                    let _ = ShowWindow(main_hwnd, SW_HIDE);
                }
                _ => {}
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !ui_font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ui_font.0));
        }
        let _ = DestroyWindow(main_hwnd);
        let _ = DeleteObject(HGDIOBJ(white_brush.0));
    }

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = state.prompt_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = state.edit_hwnd.lock() {
        *g = None;
    }
}

unsafe fn try_submit_checkin(main_hwnd: HWND) {
    let Some(state) = GLOBAL_CHECKIN_STATE.get() else {
        return;
    };
    let edit_hwnd = match state.edit_hwnd.lock().ok().and_then(|g| *g) {
        Some(raw) => HWND(raw as *mut _),
        None => return,
    };
    let len = GetWindowTextLengthW(edit_hwnd);
    if len <= 0 {
        return;
    }
    let mut buf = vec![0u16; (len as usize) + 2];
    let read = GetWindowTextW(edit_hwnd, &mut buf);
    if read <= 0 {
        return;
    }
    let raw = String::from_utf16_lossy(&buf[..read as usize]);
    let clean = sanitize_student_name(&raw);
    if clean.is_empty() {
        return;
    }
    if let Ok(tx_g) = state.submit_tx.lock() {
        if let Some(ref tx) = *tx_g {
            let _ = tx.send(clean);
        }
    }
    let _ = ShowWindow(main_hwnd, SW_HIDE);
}

unsafe extern "system" fn checkin_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == usize::from(VK_RETURN.0) {
        if let Some(state) = GLOBAL_CHECKIN_STATE.get() {
            if let Ok(g) = state.main_hwnd.lock() {
                if let Some(main_raw) = *g {
                    let _ = PostMessageW(
                        HWND(main_raw as *mut _),
                        WM_COMMAND,
                        WPARAM(CTRL_ID_SUBMIT as usize),
                        LPARAM(0),
                    );
                    return LRESULT(0);
                }
            }
        }
    }
    if msg == WM_CHAR && wparam.0 == 0x0D {
        return LRESULT(0);
    }
    let orig = ORIG_CHECKIN_EDIT_PROC.load(Ordering::SeqCst);
    if orig != 0 {
        let proc_fn: WNDPROC = Some(std::mem::transmute::<
            isize,
            unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        >(orig));
        return CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn checkin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DRAWITEM_MSG => {
            let dis = &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT);
            if dis.CtlID as isize == CTRL_ID_SUBMIT {
                let raw_font = CHECKIN_UI_FONT.load(Ordering::SeqCst);
                let font = windows::Win32::Graphics::Gdi::HFONT(raw_font as *mut _);
                crate::helper::ui_theme::draw_fluent_button(
                    dis,
                    "Zatwierdź",
                    crate::helper::ui_theme::FluentBtnStyle::Primary,
                    font,
                );
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetBkColor(hdc, COLORREF(0x00FF_FFFF));
            let _ = SetTextColor(hdc, COLORREF(0x002A_170F));
            LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
        }
        WM_COMMAND => {
            let ctrl_id = (wparam.0 & 0xFFFF) as isize;
            let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if ctrl_id == CTRL_ID_SUBMIT && notify_code == BN_CLICKED_CODE {
                try_submit_checkin(hwnd);
            }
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
