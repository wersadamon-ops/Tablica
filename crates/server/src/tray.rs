use anyhow::{anyhow, Result};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    LoadIconW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, SetMenuDefaultItem, SetWindowLongPtrW, TrackPopupMenu, TranslateMessage,
    GWLP_USERDATA, HICON, ICONINFO, IDI_APPLICATION, MB_ICONERROR, MB_OK, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOW_EX_STYLE, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION, WM_LBUTTONUP,
    WM_NCDESTROY, WM_NULL, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_USER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

const WM_TRAY_CALLBACK: u32 = WM_USER + 1;
const TRAY_ICON_ID: u32 = 1;
const IDM_OPEN_APP: u32 = 1001;
const IDM_OPEN_BROWSER: u32 = 1002;
const IDM_OPEN_FOLDER: u32 = 1003;
const IDM_EXIT: u32 = 1004;
const IDM_TOGGLE_AUTOSTART: u32 = 1005;
const OPEN_CLICK_DEBOUNCE: Duration = Duration::from_millis(700);

pub struct TrayCallbacks {
    pub ui_url: String,
    pub data_dir: PathBuf,
    pub open_app_window: Arc<dyn Fn(&str) + Send + Sync>,
    pub open_browser_tab: Arc<dyn Fn(&str) + Send + Sync>,
}

pub struct TrayHandle {
    hwnd: Arc<AtomicIsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct TrayWndState {
    callbacks: TrayCallbacks,
    shutdown_tx: watch::Sender<bool>,
    shared_hwnd: Arc<AtomicIsize>,
    icon: Option<HICON>,
    icon_owned: bool,
    icon_registered: bool,
    taskbar_created_msg: u32,
    last_open_at: Option<Instant>,
}

impl TrayHandle {
    pub fn start(callbacks: TrayCallbacks, shutdown_tx: watch::Sender<bool>) -> Result<Self> {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let thread_hwnd = Arc::clone(&hwnd);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);

        let thread = std::thread::Builder::new()
            .name("tablica-system-tray".to_string())
            .spawn(move || {
                run_tray_thread(callbacks, shutdown_tx, thread_hwnd, ready_tx);
            })
            .map_err(|err| anyhow!("Nie udało się utworzyć wątku System Tray: {err}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                hwnd,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!(
                    "Wątek System Tray zakończył się przed inicjalizacją"
                ))
            }
        }
    }

    pub fn shutdown(&mut self) {
        let raw_hwnd = self.hwnd.swap(0, Ordering::AcqRel);
        if raw_hwnd != 0 {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(join_handle) = self.thread.take() {
            let _ = join_handle.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn show_error_dialog(title: &str, message: &str) {
    let title_w = to_wide_null(title);
    let msg_w = to_wide_null(message);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    let _ = Command::new("explorer.exe").arg(dir).spawn();
}

pub(crate) fn should_signal_server_shutdown_on_destroy(icon_registered: bool) -> bool {
    icon_registered
}

pub(crate) fn encode_utf16_fixed<const N: usize>(text: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    if N == 0 {
        return buf;
    }
    for (slot, unit) in buf[..N - 1].iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
    buf[N - 1] = 0;
    buf
}

pub(crate) fn should_trigger_open(
    last_open_at: &mut Option<Instant>,
    now: Instant,
    cooldown: Duration,
) -> bool {
    if let Some(prev) = *last_open_at {
        if now.saturating_duration_since(prev) < cooldown {
            return false;
        }
    }
    *last_open_at = Some(now);
    true
}

fn to_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn in_rounded_rect(x: f32, y: f32, left: f32, top: f32, width: f32, height: f32, r: f32) -> bool {
    let right = left + width;
    let bottom = top + height;
    if x < left || x > right || y < top || y > bottom {
        return false;
    }
    let cx = if x < left + r {
        left + r
    } else if x > right - r {
        right - r
    } else {
        return true;
    };
    let cy = if y < top + r {
        top + r
    } else if y > bottom - r {
        bottom - r
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn sample_icon_svg_rgba(sx: f32, sy: f32) -> [u8; 4] {
    if !in_rounded_rect(sx, sy, 4.0, 4.0, 56.0, 56.0, 16.0) {
        return [0, 0, 0, 0];
    }

    let t = ((sx + sy) / 128.0).clamp(0.0, 1.0);
    let bg_r = 37.0 + (26.0 - 37.0) * t;
    let bg_g = 99.0 + (86.0 - 99.0) * t;
    let bg_b = 235.0 + (219.0 - 235.0) * t;

    let in_monitor_outer = in_rounded_rect(sx, sy, 12.6, 14.6, 38.8, 26.8, 5.4);
    let in_monitor_inner = in_rounded_rect(sx, sy, 15.4, 17.4, 33.2, 21.2, 2.6);
    let on_frame = in_monitor_outer && !in_monitor_inner;

    let in_solid_tile = in_rounded_rect(sx, sy, 19.0, 21.0, 11.0, 6.0, 1.5)
        || in_rounded_rect(sx, sy, 34.0, 30.0, 11.0, 6.0, 1.5);
    let in_soft_tile = in_rounded_rect(sx, sy, 34.0, 21.0, 11.0, 6.0, 1.5)
        || in_rounded_rect(sx, sy, 19.0, 30.0, 11.0, 6.0, 1.5);

    let on_stand_stem = (30.6..=33.4).contains(&sx) && (40.0..=48.0).contains(&sy);
    let on_stand_base = (24.0..=40.0).contains(&sx) && (45.6..=48.4).contains(&sy);

    if on_frame || in_solid_tile || on_stand_stem || on_stand_base {
        [255, 255, 255, 255]
    } else if in_soft_tile {
        let blend = |c: f32| (c * 0.45 + 255.0 * 0.55).round().clamp(0.0, 255.0) as u8;
        [blend(bg_r), blend(bg_g), blend(bg_b), 255]
    } else {
        [
            bg_r.round().clamp(0.0, 255.0) as u8,
            bg_g.round().clamp(0.0, 255.0) as u8,
            bg_b.round().clamp(0.0, 255.0) as u8,
            255,
        ]
    }
}

pub(crate) fn render_tray_icon_bgra(size: usize) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let scale = 64.0 / (size as f32);
    let offsets = [0.25_f32, 0.75_f32];
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;
            let mut opaque_samples = 0.0_f32;
            for &oy in &offsets {
                for &ox in &offsets {
                    let sx = (x as f32 + ox) * scale;
                    let sy = (y as f32 + oy) * scale;
                    let [r, g, b, a] = sample_icon_svg_rgba(sx, sy);
                    if a > 0 {
                        sum_r += r as f32;
                        sum_g += g as f32;
                        sum_b += b as f32;
                        sum_a += a as f32;
                        opaque_samples += 1.0;
                    }
                }
            }
            if opaque_samples > 0.0 {
                let b = (sum_b / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let g = (sum_g / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let r = (sum_r / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let a = (sum_a / 4.0).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[b, g, r, a]);
            } else {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    out
}

fn fallback_default_hicon() -> Option<(HICON, bool)> {
    unsafe { LoadIconW(None, IDI_APPLICATION).ok() }.map(|h| (h, false))
}

fn create_tray_hicon() -> Option<(HICON, bool)> {
    const SIZE: usize = 32;
    let bgra = render_tray_icon_bgra(SIZE);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE as i32,
            biHeight: -(SIZE as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbm_color: HBITMAP =
        match unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) } {
            Ok(bmp) if !bmp.is_invalid() => bmp,
            _ => return fallback_default_hicon(),
        };

    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(hbm_color);
        }
        return fallback_default_hicon();
    }

    unsafe {
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr.cast::<u8>(), bgra.len());
    }

    let stride = SIZE / 8;
    let mut and_mask = vec![0u8; SIZE * stride];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let alpha = bgra[(y * SIZE + x) * 4 + 3];
            if alpha == 0 {
                and_mask[y * stride + (x / 8)] |= 1 << (7 - (x % 8));
            }
        }
    }

    let hbm_mask: HBITMAP = unsafe {
        CreateBitmap(
            SIZE as i32,
            SIZE as i32,
            1,
            1,
            Some(and_mask.as_ptr().cast()),
        )
    };
    if hbm_mask.is_invalid() {
        unsafe {
            let _ = DeleteObject(hbm_color);
        }
        return fallback_default_hicon();
    }

    let icon_info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let icon_res = unsafe { CreateIconIndirect(&icon_info) };
    unsafe {
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
    }

    match icon_res {
        Ok(hicon) if !hicon.is_invalid() => Some((hicon, true)),
        _ => fallback_default_hicon(),
    }
}

fn build_notify_icon_data(hwnd: HWND, icon: Option<HICON>) -> NOTIFYICONDATAW {
    let mut flags = NIF_MESSAGE | NIF_TIP;
    if icon.is_some() {
        flags |= NIF_ICON;
    }
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: flags,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon.unwrap_or_default(),
        szTip: encode_utf16_fixed::<128>("Tablica Nauczyciel — kliknij, aby otworzyć panel"),
        ..Default::default()
    }
}

fn show_tray_context_menu(hwnd: HWND, state: &TrayWndState) {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };

    let open_app_w = to_wide_null("Otwórz panel Tablica");
    let open_browser_w = to_wide_null("Otwórz w przeglądarce (karta)");
    let open_folder_w = to_wide_null("Otwórz folder Tablicy");
    let autostart_w = to_wide_null("Autostart z systemem Windows");
    let autostart_flags = MF_STRING
        | if crate::autostart::is_autostart_registered() {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
    let exit_w = to_wide_null("Zakończ serwer Tablica");

    unsafe {
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            IDM_OPEN_APP as usize,
            PCWSTR(open_app_w.as_ptr()),
        );
        let _ = SetMenuDefaultItem(menu, 0, 1);
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            IDM_OPEN_BROWSER as usize,
            PCWSTR(open_browser_w.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            IDM_OPEN_FOLDER as usize,
            PCWSTR(open_folder_w.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            autostart_flags,
            IDM_TOGGLE_AUTOSTART as usize,
            PCWSTR(autostart_w.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT as usize, PCWSTR(exit_w.as_ptr()));

        let _ = SetForegroundWindow(hwnd);
    }

    let selected: BOOL = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        )
    };

    unsafe {
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }

    match selected.0 as u32 {
        IDM_OPEN_APP => (state.callbacks.open_app_window)(&state.callbacks.ui_url),
        IDM_OPEN_BROWSER => (state.callbacks.open_browser_tab)(&state.callbacks.ui_url),
        IDM_OPEN_FOLDER => open_folder_in_explorer(&state.callbacks.data_dir),
        IDM_TOGGLE_AUTOSTART => {
            let next = !crate::autostart::is_autostart_registered();
            let _ = crate::autostart::set_autostart_enabled(
                &state.callbacks.data_dir.join("data"),
                next,
            );
        }
        IDM_EXIT => {
            let _ = state.shutdown_tx.send(true);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWndState;
    if raw_ptr.is_null() {
        return match msg {
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        };
    }

    let state = &mut *raw_ptr;

    if msg == WM_TRAY_CALLBACK {
        let event = (lparam.0 & 0xFFFF) as u32;
        match event {
            WM_LBUTTONUP => {
                if should_trigger_open(&mut state.last_open_at, Instant::now(), OPEN_CLICK_DEBOUNCE)
                {
                    (state.callbacks.open_app_window)(&state.callbacks.ui_url);
                }
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                show_tray_context_menu(hwnd, state);
            }
            _ => {}
        }
        return LRESULT(0);
    }

    if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
        let nid = build_notify_icon_data(hwnd, state.icon);
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            state.icon_registered = true;
        }
        return LRESULT(0);
    }

    match msg {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let _ = state.shutdown_tx.send(true);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            state.shared_hwnd.store(0, Ordering::Release);
            if state.icon_registered {
                let nid = build_notify_icon_data(hwnd, None);
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if let Some(icon) = state.icon.take() {
                if state.icon_owned {
                    let _ = DestroyIcon(icon);
                }
            }
            if should_signal_server_shutdown_on_destroy(state.icon_registered) {
                let _ = state.shutdown_tx.send(true);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(raw_ptr));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run_tray_thread(
    callbacks: TrayCallbacks,
    shutdown_tx: watch::Sender<bool>,
    shared_hwnd: Arc<AtomicIsize>,
    ready_tx: mpsc::SyncSender<Result<()>>,
) {
    let class_name = to_wide_null("TablicaTeacherTrayClass");
    let window_title = to_wide_null("Tablica Nauczyciel");
    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(hmod) => HINSTANCE(hmod.0),
        Err(err) => {
            let _ = ready_tx.send(Err(anyhow!("GetModuleHandleW nie powiodło się: {err}")));
            return;
        }
    };

    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    // Niewidoczne okno najwyższego poziomu (bez WS_VISIBLE, NIE HWND_MESSAGE),
    // aby odbierać broadcast TaskbarCreated po ewentualnym restarcie explorer.exe.
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
    } {
        Ok(h) if !h.is_invalid() => h,
        Ok(_) => {
            let _ = ready_tx.send(Err(anyhow!("CreateWindowExW zwróciło pusty uchwyt HWND")));
            return;
        }
        Err(err) => {
            let _ = ready_tx.send(Err(anyhow!("CreateWindowExW nie powiodło się: {err}")));
            return;
        }
    };

    let taskbar_created_w = to_wide_null("TaskbarCreated");
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_created_w.as_ptr())) };
    let (icon, icon_owned) = match create_tray_hicon() {
        Some((hicon, owned)) => (Some(hicon), owned),
        None => (None, false),
    };

    let state = Box::new(TrayWndState {
        callbacks,
        shutdown_tx,
        shared_hwnd: Arc::clone(&shared_hwnd),
        icon,
        icon_owned,
        icon_registered: false,
        taskbar_created_msg,
        last_open_at: None,
    });
    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }

    let nid = build_notify_icon_data(hwnd, icon);
    let mut added = false;
    for delay_ms in [0_u64, 150, 300] {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            added = true;
            break;
        }
    }

    if !added {
        tracing::warn!("Shell_NotifyIconW(NIM_ADD) zwróciło FALSE — brak ikony w zasobniku");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = ready_tx.send(Err(anyhow!(
            "Shell_NotifyIconW(NIM_ADD) zwróciło FALSE (brak paska zadań Shell_TrayWnd w tej sesji)"
        )));
        return;
    }

    unsafe {
        (*state_ptr).icon_registered = true;
    }
    shared_hwnd.store(hwnd.0 as isize, Ordering::Release);
    tracing::info!("Dodano ikonę Tablica Nauczyciel do zasobnika systemowego (System Tray)");
    let _ = ready_tx.send(Ok(()));

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_utf16_fixed_truncates_and_null_terminates() {
        let small: [u16; 8] = encode_utf16_fixed("Tablicaąęćłńóśźż");
        assert_eq!(small[7], 0);
        let decoded = String::from_utf16_lossy(&small[..7]);
        assert_eq!(decoded, "Tablica");

        let exact: [u16; 12] = encode_utf16_fixed("Zażółć gęślą");
        assert_eq!(exact[11], 0);
        assert_eq!(String::from_utf16_lossy(&exact[..11]), "Zażółć gęśl");
    }

    #[test]
    fn render_tray_icon_bgra_has_transparent_corners_and_blue_white_pixels() {
        let bgra = render_tray_icon_bgra(32);
        assert_eq!(bgra.len(), 32 * 32 * 4);

        // Lewy górny róg poza zaokrąglonym kwadratem musi być przezroczysty
        assert_eq!(&bgra[0..4], &[0, 0, 0, 0]);

        let mut has_blue_pixel = false;
        let mut has_white_pixel = false;
        for &px in bgra.as_chunks::<4>().0 {
            let [b, g, r, a] = px;
            if a == 255 && b > 180 && r < 80 && g < 130 {
                has_blue_pixel = true;
            }
            if px == [255, 255, 255, 255] {
                has_white_pixel = true;
            }
        }
        assert!(has_blue_pixel, "Ikona powinna mieć niebieskie tło");
        assert!(
            has_white_pixel,
            "Ikona powinna mieć białe elementy monitora"
        );
    }

    #[test]
    fn debounce_allows_first_click_and_blocks_immediate_duplicate() {
        let start = Instant::now();
        let mut last = None;
        assert!(should_trigger_open(&mut last, start, OPEN_CLICK_DEBOUNCE));
        assert!(!should_trigger_open(
            &mut last,
            start + Duration::from_millis(200),
            OPEN_CLICK_DEBOUNCE
        ));
        assert!(!should_trigger_open(
            &mut last,
            start + Duration::from_millis(699),
            OPEN_CLICK_DEBOUNCE
        ));
        assert!(should_trigger_open(
            &mut last,
            start + Duration::from_millis(700),
            OPEN_CLICK_DEBOUNCE
        ));
    }

    #[test]
    fn destroy_only_signals_shutdown_when_tray_was_registered() {
        assert!(!should_signal_server_shutdown_on_destroy(false));
        assert!(should_signal_server_shutdown_on_destroy(true));
    }

    #[test]
    fn failed_tray_start_does_not_signal_server_shutdown() {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let callbacks = TrayCallbacks {
            ui_url: "http://127.0.0.1:4501".to_string(),
            data_dir: PathBuf::from("."),
            open_app_window: Arc::new(|_| {}),
            open_browser_tab: Arc::new(|_| {}),
        };

        match TrayHandle::start(callbacks, shutdown_tx) {
            Err(_) => {
                assert!(
                    !*shutdown_rx.borrow(),
                    "Nieudane dodanie ikony tray nie może wysyłać sygnału zamknięcia serwera"
                );
            }
            Ok(mut handle) => {
                handle.shutdown();
                assert!(*shutdown_rx.borrow());
            }
        }
    }
}
