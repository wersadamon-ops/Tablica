use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, DT_END_ELLIPSIS, DT_LEFT, DT_RIGHT,
    DT_SINGLELINE, HBRUSH, HFONT, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassExW, ShowWindow,
    TranslateMessage, CW_USEDEFAULT, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_PAINT, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_EX_TOPMOST, WS_POPUP,
};

fn encode_utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Blokada pojedynczej instancji (Win32 named mutex) zapobiegająca nakładaniu się instalacji po wielokrotnym kliknięciu.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

// SAFETY: Uchwyty Win32 Mutex mogą zostać bezpiecznie zwolnione (`CloseHandle`) po zakończeniu instalacji.
unsafe impl Send for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Uchwyt pochodzi z `CreateMutexW` i jest zwalniany dokładnie raz.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

impl SingleInstanceGuard {
    /// Zwraca strażnika blokady albo `None`, jeśli inna instancja już utrzymuje ten sam nazwany mutex.
    pub fn try_acquire(mutex_name: &str) -> Option<Self> {
        let name_w = encode_utf16_nul(mutex_name);
        // SAFETY: `name_w` to poprawny łańcuch UTF-16 zakończony znakiem NUL.
        let Ok(handle) = (unsafe { CreateMutexW(None, false, PCWSTR(name_w.as_ptr())) }) else {
            return None;
        };
        if handle.is_invalid() {
            return None;
        }
        // SAFETY: Sprawdzenie natychmiast po `CreateMutexW` na tym samym wątku.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: Zwalniamy uchwyt, ponieważ poprzednia instancja już posiada blokadę.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle })
    }
}

fn commit_temp_file_resilient(
    tmp_path: &Path,
    target: &Path,
    old_path: &Path,
) -> Result<(), String> {
    let _ = std::fs::remove_file(old_path);

    if target.exists() {
        let mut renamed_old = false;
        for attempt in 0..10 {
            if std::fs::rename(target, old_path).is_ok() {
                renamed_old = true;
                break;
            }
            if attempt < 9 {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        if !renamed_old && target.exists() {
            // Fallback: gdy rename pliku docelowego się nie powiedzie, spróbuj bezpośredniej podmiany przed błędem.
            if std::fs::copy(tmp_path, target).is_ok() {
                let _ = std::fs::remove_file(tmp_path);
                return Ok(());
            }
            let _ = std::fs::remove_file(tmp_path);
            return Err(format!(
                "Plik {} jest zablokowany przez inny proces. Zamknij program i spróbuj ponownie.",
                target.display()
            ));
        }
    }

    let mut installed = false;
    let mut last_err = String::new();
    for attempt in 0..10 {
        match std::fs::rename(tmp_path, target) {
            Ok(()) => {
                installed = true;
                break;
            }
            Err(err) => {
                last_err = err.to_string();
                if attempt < 9 {
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
    }

    if !installed {
        if old_path.exists() && !target.exists() {
            let _ = std::fs::rename(old_path, target);
        }
        let _ = std::fs::remove_file(tmp_path);
        return Err(format!(
            "Nie można zapisać pliku {}: {last_err}",
            target.display()
        ));
    }

    let _ = std::fs::remove_file(old_path);
    Ok(())
}

/// Bezpiecznie zapisuje nowe bajty do `target` przez plik `.tmp` + przemianowanie `.old` z ponawianiem (odporne na Defender/blokady).
pub fn replace_file_resilient(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Nie można utworzyć katalogu {}: {e}", parent.display()))?;
    }
    let tmp_path = PathBuf::from(format!("{}.tmp", target.display()));
    let old_path = PathBuf::from(format!("{}.old", target.display()));
    let _ = std::fs::remove_file(&tmp_path);

    std::fs::write(&tmp_path, bytes).map_err(|e| {
        format!(
            "Nie można zapisać bufora tymczasowego {}: {e}",
            tmp_path.display()
        )
    })?;

    commit_temp_file_resilient(&tmp_path, target, &old_path)
}

/// Bezpiecznie kopiuje plik `src` do `target` przez `.tmp` + przemianowanie `.old` z ponawianiem (odporne na Defender/blokady).
pub fn copy_file_resilient(src: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Nie można utworzyć katalogu {}: {e}", parent.display()))?;
    }
    let tmp_path = PathBuf::from(format!("{}.tmp", target.display()));
    let old_path = PathBuf::from(format!("{}.old", target.display()));
    let _ = std::fs::remove_file(&tmp_path);

    std::fs::copy(src, &tmp_path).map_err(|e| {
        format!(
            "Nie można skopiować {} do {}: {e}",
            src.display(),
            tmp_path.display()
        )
    })?;

    commit_temp_file_resilient(&tmp_path, target, &old_path)
}

struct ProgressState {
    heading: String,
    percent: u8,
    step_text: String,
    accent_bgr: u32,
}

struct WindowUserData {
    state: Arc<Mutex<ProgressState>>,
}

/// Lekkie natywne okno Win32 z paskiem postępu pokazujące status instalacji krok po kroku.
pub struct InstallerProgressWindow {
    state: Arc<Mutex<ProgressState>>,
    hwnd_raw: Arc<Mutex<Option<isize>>>,
    closed: Arc<AtomicBool>,
    ui_thread: Option<JoinHandle<()>>,
}

impl InstallerProgressWindow {
    /// Otwiera okno postępu na osobnym wątku Win32; nie przerywa instalacji w środowisku bez GUI.
    pub fn start(title: &str, initial_step: &str, accent_bgr: u32) -> Self {
        let state = Arc::new(Mutex::new(ProgressState {
            heading: title.to_string(),
            percent: 5,
            step_text: initial_step.to_string(),
            accent_bgr,
        }));
        let hwnd_raw = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));

        let title_owned = title.to_string();
        let st_clone = state.clone();
        let hwnd_clone = hwnd_raw.clone();
        let closed_clone = closed.clone();

        let ui_thread = std::thread::Builder::new()
            .name("tablica-inst-ui".to_string())
            .spawn(move || {
                run_progress_window_thread(title_owned, st_clone, hwnd_clone, closed_clone);
            })
            .ok();

        Self {
            state,
            hwnd_raw,
            closed,
            ui_thread,
        }
    }

    /// Aktualizuje procent oraz komunikat bieżącego etapu i odświeża okno postępu.
    pub fn set_step(&self, percent: u8, step_text: &str) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut g) = self.state.lock() {
            g.percent = percent.min(100);
            g.step_text = step_text.to_string();
        }
        if let Ok(g) = self.hwnd_raw.lock() {
            if let Some(raw) = *g {
                // SAFETY: `raw` jest ważnym uchwytem `HWND` utworzonym przez wątek UI i jeszcze niezniszczonym.
                unsafe {
                    let _ = InvalidateRect(HWND(raw as *mut c_void), None, false);
                }
            }
        }
    }

    /// Zamyka okno postępu i czeka na czyste zakończenie wątku Win32.
    pub fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let maybe_hwnd = if let Ok(mut g) = self.hwnd_raw.lock() {
            g.take()
        } else {
            None
        };
        if let Some(raw) = maybe_hwnd {
            // SAFETY: Wysyła asynchroniczne `WM_CLOSE`, aby wątek UI zamknął okno i opuścił `GetMessageW`.
            unsafe {
                let _ = PostMessageW(HWND(raw as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.ui_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for InstallerProgressWindow {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_progress_window_thread(
    title: String,
    state: Arc<Mutex<ProgressState>>,
    hwnd_slot: Arc<Mutex<Option<isize>>>,
    closed: Arc<AtomicBool>,
) {
    if closed.load(Ordering::SeqCst) {
        return;
    }

    let class_name = encode_utf16_nul("TablicaInstallerProgressWnd");
    let title_w = encode_utf16_nul(&title);

    // SAFETY: Standardowa rejestracja klasy i utworzenie prostego okna GDI w bieżącym module.
    unsafe {
        let hmodule = GetModuleHandleW(None).unwrap_or_default();
        let hinstance: HINSTANCE = hmodule.into();
        let wc = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(80),
            lpfnWndProc: Some(progress_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let win_w = 460i32;
        let win_h = 165i32;
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let pos_x = if scr_w > win_w {
            (scr_w - win_w) / 2
        } else {
            CW_USEDEFAULT
        };
        let pos_y = if scr_h > win_h {
            (scr_h - win_h) / 2
        } else {
            CW_USEDEFAULT
        };

        let user_data = Box::into_raw(Box::new(WindowUserData { state }));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_POPUP | WS_BORDER | WS_CAPTION,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            Some(&hinstance),
            Some(user_data.cast()),
        ) else {
            drop(Box::from_raw(user_data));
            return;
        };

        if hwnd.is_invalid() {
            drop(Box::from_raw(user_data));
            return;
        }

        if closed.load(Ordering::SeqCst) {
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(user_data));
            return;
        }

        if let Ok(mut g) = hwnd_slot.lock() {
            *g = Some(hwnd.0 as isize);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);

        if closed.load(Ordering::SeqCst) {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Ok(mut g) = hwnd_slot.lock() {
            *g = None;
        }
        drop(Box::from_raw(user_data));
    }
}

unsafe extern "system" fn progress_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, CREATESTRUCTW, GWLP_USERDATA, WM_CREATE,
    };

    match msg {
        WM_CREATE => {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            if !cs.lpCreateParams.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let white_brush: HBRUSH = CreateSolidBrush(COLORREF(0x00FF_FFFF));
                if !white_brush.is_invalid() {
                    let _ = FillRect(hdc, &rc, white_brush);
                    let _ = DeleteObject(HGDIOBJ(white_brush.0));
                }

                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowUserData;
                if !ptr.is_null() {
                    let ud = &*ptr;
                    let (heading, pct, step_text, accent_bgr) = if let Ok(g) = ud.state.lock() {
                        (
                            g.heading.clone(),
                            g.percent,
                            g.step_text.clone(),
                            g.accent_bgr,
                        )
                    } else {
                        ("Instalacja".to_string(), 0, String::new(), 0x00EB_6325)
                    };

                    let font_face = encode_utf16_nul("Segoe UI");
                    let title_font: HFONT = CreateFontW(
                        -17,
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
                    let body_font: HFONT = CreateFontW(
                        -14,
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

                    let _ = SetBkMode(hdc, TRANSPARENT);

                    if !title_font.is_invalid() {
                        let old_f = SelectObject(hdc, HGDIOBJ(title_font.0));
                        let _ = SetTextColor(hdc, COLORREF(0x002A_170F));
                        let mut head_rc = RECT {
                            left: 22,
                            top: 16,
                            right: rc.right - 84,
                            bottom: 44,
                        };
                        let mut head_w: Vec<u16> = heading.encode_utf16().collect();
                        let _ = DrawTextW(
                            hdc,
                            &mut head_w,
                            &mut head_rc,
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );

                        let _ = SetTextColor(hdc, COLORREF(accent_bgr));
                        let mut pct_rc = RECT {
                            left: rc.right - 80,
                            top: 16,
                            right: rc.right - 22,
                            bottom: 44,
                        };
                        let mut pct_w: Vec<u16> = format!("{pct}%").encode_utf16().collect();
                        let _ = DrawTextW(hdc, &mut pct_w, &mut pct_rc, DT_RIGHT | DT_SINGLELINE);

                        if !old_f.is_invalid() {
                            SelectObject(hdc, old_f);
                        }
                        let _ = DeleteObject(HGDIOBJ(title_font.0));
                    }

                    // Tło i wypełnienie paska postępu
                    let bar_rc = RECT {
                        left: 22,
                        top: 56,
                        right: rc.right - 22,
                        bottom: 74,
                    };
                    let track_brush: HBRUSH = CreateSolidBrush(COLORREF(0x00F0_E8E2));
                    if !track_brush.is_invalid() {
                        let _ = FillRect(hdc, &bar_rc, track_brush);
                        let _ = DeleteObject(HGDIOBJ(track_brush.0));
                    }

                    let total_w = (bar_rc.right - bar_rc.left).max(1);
                    let fill_w = (total_w * (pct as i32)) / 100;
                    if fill_w > 0 {
                        let fill_rc = RECT {
                            left: bar_rc.left,
                            top: bar_rc.top,
                            right: (bar_rc.left + fill_w).min(bar_rc.right),
                            bottom: bar_rc.bottom,
                        };
                        let fill_brush: HBRUSH = CreateSolidBrush(COLORREF(accent_bgr));
                        if !fill_brush.is_invalid() {
                            let _ = FillRect(hdc, &fill_rc, fill_brush);
                            let _ = DeleteObject(HGDIOBJ(fill_brush.0));
                        }
                    }

                    if !body_font.is_invalid() {
                        let old_f = SelectObject(hdc, HGDIOBJ(body_font.0));
                        let _ = SetTextColor(hdc, COLORREF(0x0069_5547));
                        let mut step_rc = RECT {
                            left: 22,
                            top: 88,
                            right: rc.right - 22,
                            bottom: rc.bottom - 14,
                        };
                        let mut step_w: Vec<u16> = step_text.encode_utf16().collect();
                        let _ = DrawTextW(
                            hdc,
                            &mut step_w,
                            &mut step_rc,
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );
                        if !old_f.is_invalid() {
                            SelectObject(hdc, old_f);
                        }
                        let _ = DeleteObject(HGDIOBJ(body_font.0));
                    }
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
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
    fn single_instance_guard_blocks_second_acquire_until_drop() {
        let name = format!("Local\\TablicaTestMutex_{}", std::process::id());
        let first = SingleInstanceGuard::try_acquire(&name).expect("first acquire");
        assert!(SingleInstanceGuard::try_acquire(&name).is_none());
        drop(first);
        let reacquired = SingleInstanceGuard::try_acquire(&name).expect("reacquire after drop");
        drop(reacquired);
    }

    #[test]
    fn replace_file_resilient_updates_existing_file_and_cleans_tmp() {
        let dir = std::env::temp_dir().join(format!("tablica_resilient_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("app.exe");

        replace_file_resilient(&target, b"old-version-v1").expect("initial write");
        assert_eq!(std::fs::read(&target).expect("read v1"), b"old-version-v1");

        replace_file_resilient(&target, b"new-version-v2").expect("resilient overwrite");
        assert_eq!(std::fs::read(&target).expect("read v2"), b"new-version-v2");
        assert!(!PathBuf::from(format!("{}.tmp", target.display())).exists());
        assert!(!PathBuf::from(format!("{}.old", target.display())).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
