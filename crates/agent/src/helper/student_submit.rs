use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::model::sanitize_file_name;
use tablica_protocol::MAX_STUDENT_SUBMIT_BYTES;
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    GetStockObject, InvalidateRect, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    HBRUSH, HDC, HGDIOBJ, HPEN, PAINTSTRUCT, PS_SOLID, TRANSPARENT, WHITE_BRUSH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog, IShellItem,
    FOS_FILEMUSTEXIST, FOS_PATHMUSTEXIST, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, PostMessageW, PostThreadMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, HWND_TOPMOST,
    MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DROPFILES,
    WM_ERASEBKGND, WM_PAINT, WM_QUIT, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const WM_APP_SUBMIT_OPEN: u32 = 0x8044;
const WM_APP_SUBMIT_RESET: u32 = 0x8045;
const WM_SETFONT_MSG: u32 = 0x0030;
const BS_OWNERDRAW_STYLE: u32 = 0x000B;
const WM_DRAWITEM_MSG: u32 = 0x002B;
const BN_CLICKED_CODE: u32 = 0;

const CTRL_ID_BROWSE: isize = 2101;
const CTRL_ID_SEND: isize = 2102;
const CTRL_ID_STATUS: isize = 2103;

type SubmitWorkSender = UnboundedSender<(String, Vec<u8>)>;

static GLOBAL_SUBMIT_STATE: OnceLock<Arc<SubmitSharedState>> = OnceLock::new();
static SUBMIT_UI_FONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

struct SubmitSharedState {
    selected_path: Mutex<Option<PathBuf>>,
    status_text: Mutex<String>,
    main_hwnd: Mutex<Option<isize>>,
    status_hwnd: Mutex<Option<isize>>,
    send_hwnd: Mutex<Option<isize>>,
    submit_tx: Mutex<Option<SubmitWorkSender>>,
}

impl SubmitSharedState {
    fn new() -> Self {
        Self {
            selected_path: Mutex::new(None),
            status_text: Mutex::new(
                "Przeciągnij gotowy plik tutaj albo kliknij „Wybierz plik…”.".to_string(),
            ),
            main_hwnd: Mutex::new(None),
            status_hwnd: Mutex::new(None),
            send_hwnd: Mutex::new(None),
            submit_tx: Mutex::new(None),
        }
    }
}

/// Kontroler natywnego okna „Oddaj pracę — Tablica” (Drag & Drop + wybór pliku Windows).
pub struct StudentSubmitController {
    state: Arc<SubmitSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentSubmitController {
    pub fn spawn(submit_tx: UnboundedSender<(String, Vec<u8>)>) -> Self {
        let state = GLOBAL_SUBMIT_STATE
            .get_or_init(|| Arc::new(SubmitSharedState::new()))
            .clone();
        if let Ok(mut g) = state.submit_tx.lock() {
            *g = Some(submit_tx);
        }

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-student-submit".to_string())
            .spawn(move || run_submit_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    /// Otwiera okno oddawania pracy i przenosi je na pierwszy plan.
    pub fn open_window(&self) {
        self.post_msg(WM_APP_SUBMIT_OPEN);
    }

    /// Resetuje wybrany plik i chowa okno po resecie sali.
    pub fn reset_session(&self) {
        self.post_msg(WM_APP_SUBMIT_RESET);
    }

    fn post_msg(&self, msg: u32) {
        if let Ok(guard) = self.state.main_hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` jest uchwytem okna oddawania pracy.
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentSubmitController {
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

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

fn validate_candidate_file(path: &Path) -> Result<(String, u64), String> {
    let meta =
        std::fs::metadata(path).map_err(|_| "Nie można odczytać wybranego pliku.".to_string())?;
    if !meta.is_file() {
        return Err("Możesz oddać wyłącznie pojedynczy plik (nie folder).".to_string());
    }
    let len = meta.len();
    if len == 0 {
        return Err("Wybrany plik jest pusty (0 B).".to_string());
    }
    if len > MAX_STUDENT_SUBMIT_BYTES as u64 {
        return Err("Plik przekracza maksymalny rozmiar 25 MB.".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("praca.bin");
    Ok((sanitize_file_name(file_name, "praca.bin"), len))
}

fn run_submit_loop(state: Arc<SubmitSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: Inicjalizacja STA COM na wątku UI jest wymagana dla `IFileOpenDialog`.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    // SAFETY: Pobieramy ID wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name: Vec<u16> = "TablicaStudentSubmitWnd\0".encode_utf16().collect();
    let title: Vec<u16> = "Oddaj pracę — Tablica\0".encode_utf16().collect();
    let static_cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let btn_cls: Vec<u16> = "BUTTON\0".encode_utf16().collect();
    let browse_txt: Vec<u16> = "Wybierz plik…\0".encode_utf16().collect();
    let send_txt: Vec<u16> = "Wyślij pracę\0".encode_utf16().collect();
    let font_face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();

    // SAFETY: Tworzenie białego okna oddawania prac z obsługą Drag & Drop.
    let (main_hwnd, status_hwnd, send_hwnd, ui_font, white_brush) = unsafe {
        let white_brush: HBRUSH = CreateSolidBrush(COLORREF(0x00FF_FFFF));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(submit_wnd_proc),
            hInstance: HINSTANCE::default(),
            hbrBackground: white_brush,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let win_w = 468;
        let win_h = 286;
        let wx = ((sw - win_w) / 2).max(12);
        let wy = ((sh - win_h) / 2 - 30).max(12);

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
                warn!(error = %err, "Nie udało się utworzyć okna oddawania pracy");
                let _ = DeleteObject(HGDIOBJ(white_brush.0));
                if com_ok {
                    CoUninitialize();
                }
                return;
            }
        };

        DragAcceptFiles(main, true);

        let mut cr = RECT::default();
        let _ = GetClientRect(main, &mut cr);
        let cw = (cr.right - cr.left).max(320);

        let init_status: Vec<u16> = state
            .status_text
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let status = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(init_status.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            18,
            156,
            cw - 36,
            38,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_STATUS as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let browse_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(browse_txt.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_STYLE,
            ),
            18,
            202,
            148,
            34,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_BROWSE as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let send_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(send_txt.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_STYLE,
            ),
            cw - 166,
            202,
            148,
            34,
            main,
            windows::Win32::UI::WindowsAndMessaging::HMENU(CTRL_ID_SEND as *mut _),
            None,
            None,
        )
        .unwrap_or_default();

        let font = CreateFontW(
            17,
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
            SUBMIT_UI_FONT.store(font.0 as isize, std::sync::atomic::Ordering::SeqCst);
            for h in [status, browse_btn, send_btn] {
                if !h.is_invalid() {
                    let _ = SendMessageW(h, WM_SETFONT_MSG, WPARAM(font.0 as usize), LPARAM(1));
                }
            }
        }
        if !send_btn.is_invalid() {
            let _ = EnableWindow(send_btn, false);
        }

        (main, status, send_btn, font, white_brush)
    };

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = Some(main_hwnd.0 as isize);
    }
    if let Ok(mut g) = state.status_hwnd.lock() {
        *g = (!status_hwnd.is_invalid()).then_some(status_hwnd.0 as isize);
    }
    if let Ok(mut g) = state.send_hwnd.lock() {
        *g = (!send_hwnd.is_invalid()).then_some(send_hwnd.0 as isize);
    }

    let mut msg = MSG::default();
    // SAFETY: Pętla komunikatów Win32.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_APP_SUBMIT_OPEN => {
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
                    let _ = InvalidateRect(main_hwnd, None, false);
                }
                WM_APP_SUBMIT_RESET => {
                    update_selected_file(
                        &state,
                        None,
                        "Przeciągnij gotowy plik tutaj albo kliknij „Wybierz plik…”.",
                    );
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
        if com_ok {
            CoUninitialize();
        }
    }

    if let Ok(mut g) = state.main_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = state.status_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = state.send_hwnd.lock() {
        *g = None;
    }
}

unsafe fn update_selected_file(
    state: &Arc<SubmitSharedState>,
    next_path: Option<PathBuf>,
    status_msg: &str,
) {
    let has_file = next_path.is_some();
    if let Ok(mut g) = state.selected_path.lock() {
        *g = next_path;
    }
    if let Ok(mut g) = state.status_text.lock() {
        *g = status_msg.to_string();
    }
    if let Ok(g) = state.status_hwnd.lock() {
        if let Some(raw) = *g {
            let u16: Vec<u16> = status_msg
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let _ = SetWindowTextW(HWND(raw as *mut _), PCWSTR(u16.as_ptr()));
        }
    }
    if let Ok(g) = state.send_hwnd.lock() {
        if let Some(raw) = *g {
            let _ = EnableWindow(HWND(raw as *mut _), has_file);
        }
    }
    if let Ok(g) = state.main_hwnd.lock() {
        if let Some(raw) = *g {
            let _ = InvalidateRect(HWND(raw as *mut _), None, false);
        }
    }
}

unsafe fn apply_candidate_path(state: &Arc<SubmitSharedState>, path: PathBuf) {
    match validate_candidate_file(&path) {
        Ok((safe_name, len)) => {
            let msg = format!(
                "Gotowy do wysłania: {safe_name} ({})",
                format_file_size(len)
            );
            update_selected_file(state, Some(path), &msg);
        }
        Err(err_msg) => {
            update_selected_file(state, None, &err_msg);
        }
    }
}

unsafe fn open_file_picker(owner: HWND) -> Option<PathBuf> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
    if let Ok(opts) = dialog.GetOptions() {
        let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST);
    }
    let title: Vec<u16> = "Wybierz plik pracy do oddania\0".encode_utf16().collect();
    let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
    if dialog.Show(owner).is_err() {
        return None;
    }
    let item: IShellItem = dialog.GetResult().ok()?;
    let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let path_str = pwstr.to_string().ok();
    CoTaskMemFree(Some(pwstr.0 as *const _));
    path_str.map(PathBuf::from)
}

unsafe fn handle_send_clicked(hwnd: HWND) {
    let Some(state) = GLOBAL_SUBMIT_STATE.get() else {
        return;
    };
    let path = match state.selected_path.lock().ok().and_then(|g| g.clone()) {
        Some(p) => p,
        None => return,
    };
    let (safe_name, _) = match validate_candidate_file(&path) {
        Ok(v) => v,
        Err(err_msg) => {
            update_selected_file(state, None, &err_msg);
            return;
        }
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) if !b.is_empty() && b.len() <= MAX_STUDENT_SUBMIT_BYTES => b,
        Ok(_) => {
            update_selected_file(state, None, "Plik przekracza limit 25 MB lub jest pusty.");
            return;
        }
        Err(_) => {
            update_selected_file(state, None, "Nie udało się odczytać pliku z dysku.");
            return;
        }
    };

    if let Ok(tx_g) = state.submit_tx.lock() {
        if let Some(ref tx) = *tx_g {
            let _ = tx.send((safe_name.clone(), bytes));
        }
    }

    let ok_msg = format!("Wysłano: {safe_name}! Możesz zamknąć okno lub wybrać kolejny plik.");
    update_selected_file(state, None, &ok_msg);
    let _ = ShowWindow(hwnd, SW_HIDE);
}

unsafe fn paint_submit_window(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let cw = (rect.right - rect.left).max(240);

    let bg = CreateSolidBrush(COLORREF(0x00FF_FFFF));
    let _ = windows::Win32::Graphics::Gdi::FillRect(hdc, &rect, bg);
    let _ = DeleteObject(HGDIOBJ(bg.0));

    let has_selected = GLOBAL_SUBMIT_STATE
        .get()
        .and_then(|s| s.selected_path.lock().ok().map(|g| g.is_some()))
        .unwrap_or(false);

    let drop_rc = RECT {
        left: 18,
        top: 16,
        right: cw - 18,
        bottom: 142,
    };
    let (fill_c, border_c) = if has_selected {
        (COLORREF(0x00F4_FDF0), COLORREF(0x004A_A316))
    } else {
        (COLORREF(0x00FC_FAF8), COLORREF(0x00EB_6325))
    };
    let pen: HPEN = CreatePen(PS_SOLID, 2, border_c);
    let brush: HBRUSH = CreateSolidBrush(fill_c);
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
    let _ = RoundRect(
        hdc,
        drop_rc.left,
        drop_rc.top,
        drop_rc.right,
        drop_rc.bottom,
        14,
        14,
    );
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));

    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let font = CreateFontW(
        18,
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
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    let _ = SetBkMode(hdc, TRANSPARENT);
    SetTextColor(
        hdc,
        if has_selected {
            COLORREF(0x002D_7A15)
        } else {
            COLORREF(0x003B_291E)
        },
    );

    let label = if has_selected {
        "Plik gotowy do oddania!"
    } else {
        "Upuść tutaj gotowy plik pracy\n(albo użyj przycisku „Wybierz plik…”)"
    };
    let mut lbl_u16: Vec<u16> = label.encode_utf16().collect();
    let mut tr = RECT {
        left: drop_rc.left + 12,
        top: drop_rc.top + 38,
        right: drop_rc.right - 12,
        bottom: drop_rc.bottom - 12,
    };
    DrawTextW(
        hdc,
        &mut lbl_u16,
        &mut tr,
        windows::Win32::Graphics::Gdi::DT_CENTER | windows::Win32::Graphics::Gdi::DT_WORDBREAK,
    );

    SelectObject(hdc, old_font);
    if !font.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn submit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_submit_window(hwnd);
            LRESULT(0)
        }
        WM_DRAWITEM_MSG => {
            let dis = &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT);
            let raw_font = SUBMIT_UI_FONT.load(std::sync::atomic::Ordering::SeqCst);
            let font = windows::Win32::Graphics::Gdi::HFONT(raw_font as *mut _);
            match dis.CtlID as isize {
                CTRL_ID_BROWSE => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Wybierz plik…",
                        crate::helper::ui_theme::FluentBtnStyle::Secondary,
                        font,
                    );
                    LRESULT(1)
                }
                CTRL_ID_SEND => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Wyślij pracę",
                        crate::helper::ui_theme::FluentBtnStyle::Primary,
                        font,
                    );
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetBkColor(hdc, COLORREF(0x00FF_FFFF));
            let _ = SetTextColor(hdc, COLORREF(0x003B_291E));
            LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            if count > 0 {
                let needed = DragQueryFileW(hdrop, 0, None) as usize;
                if needed > 0 {
                    let mut buf = vec![0u16; needed + 2];
                    let copied = DragQueryFileW(hdrop, 0, Some(&mut buf));
                    if copied > 0 {
                        let path_str = String::from_utf16_lossy(&buf[..copied as usize]);
                        if let Some(state) = GLOBAL_SUBMIT_STATE.get() {
                            apply_candidate_path(state, PathBuf::from(path_str));
                        }
                    }
                }
            }
            DragFinish(hdrop);
            LRESULT(0)
        }
        WM_COMMAND => {
            let ctrl_id = (wparam.0 & 0xFFFF) as isize;
            let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if notify_code == BN_CLICKED_CODE {
                if ctrl_id == CTRL_ID_BROWSE {
                    if let Some(picked) = open_file_picker(hwnd) {
                        if let Some(state) = GLOBAL_SUBMIT_STATE.get() {
                            apply_candidate_path(state, picked);
                        }
                    }
                } else if ctrl_id == CTRL_ID_SEND {
                    handle_send_clicked(hwnd);
                }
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
