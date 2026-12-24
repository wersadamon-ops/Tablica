//! Natywny dokowany pasek boczny ucznia (Windows AppBar `ABE_RIGHT`)
//! w stylu Japanese Tactile UI (Nintendo Switch 2026) z wektorowym
//! renderowaniem `tiny-skia`.
//!
//! Pasek rezerwuje obszar roboczy przez `SHAppBarMessage`, dzięki czemu
//! zmaksymalizowane okna aplikacji kończą się równo na jego krawędzi i nic
//! nie jest zasłaniane.

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, Rect as SkRect, Shader, SpreadMode, Stroke, Transform,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetMonitorInfoW, MonitorFromWindow, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HDC, HFONT,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_RIGHT, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, SetWindowPos, ShowWindow,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
    OBJID_WINDOW, SM_CXSCREEN, SM_CYSCREEN, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_THICKFRAME,
};

/// Komunikat zwrotny `AppBar` wysyłany przez powłokę Windows (`ABN_FULLSCREENAPP`, `ABN_POSCHANGED`).
pub const WM_APP_APPBAR_CB: u32 = 0x8040;
/// Stałe powiadomień `AppBar` (z `shellapi.h`).
pub const ABN_POSCHANGED_CODE: usize = 0x0000_0001;
pub const ABN_FULLSCREENAPP_CODE: usize = 0x0000_0002;

/// Bazowa szerokość rozwiniętego sidebara (96 DPI).
pub const SIDEBAR_WIDTH_EXPANDED: i32 = 68;
/// Bazowa szerokość zwiniętego uchwytu sidebara (96 DPI).
pub const SIDEBAR_WIDTH_COLLAPSED: i32 = 16;

/// Identyfikatory interaktywnych slotów na sidebarze.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarSlotId {
    Brand,
    Timer,
    Steps,
    Submit,
    Guide,
    Chat,
    Moderator,
    Hand,
    ToggleCollapse,
}

/// Czysty, testowalny migawkowy stan sidebara (bez uchwytów Win32).
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct SidebarSnapshot {
    pub dark_mode: bool,
    pub collapsed: bool,
    pub hovered_slot: Option<SidebarSlotId>,
    pub pressed_slot: Option<SidebarSlotId>,
    pub anim_phase: u32,
    pub timer_active: bool,
    pub timer_paused: bool,
    pub timer_remaining_secs: u32,
    pub timer_total_secs: u32,
    pub timer_label: String,
    pub steps_visible: bool,
    pub steps_done: usize,
    pub steps_total: usize,
    pub steps_expanded: bool,
    pub has_submit: bool,
    pub has_guide: bool,
    pub has_chat: bool,
    pub chat_unread: u32,
    pub is_moderator: bool,
    pub hand_raised: bool,
    pub hand_queue_pos: u32,
    pub caps_lock_on: bool,
}

/// Zwraca skalowaną szerokość sidebara w pikselach fizycznych na podstawie DPI okna.
pub fn scaled_sidebar_width(hwnd: HWND, collapsed: bool) -> i32 {
    let base = if collapsed {
        SIDEBAR_WIDTH_COLLAPSED
    } else {
        SIDEBAR_WIDTH_EXPANDED
    };
    let dpi = get_window_dpi(hwnd);
    ((base * dpi) + 48) / 96
}

/// Pobiera DPI dla podanego okna (fallback: 96).
fn get_window_dpi(hwnd: HWND) -> i32 {
    use windows::core::PCSTR;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    if hwnd.is_invalid() {
        return 96;
    }
    let user32: Vec<u16> = "user32.dll\0".encode_utf16().collect();
    // SAFETY: `user32.dll` jest załadowana w procesie desktopowym.
    unsafe {
        if let Ok(hmod) = GetModuleHandleW(PCWSTR(user32.as_ptr())) {
            if let Some(proc_ptr) = GetProcAddress(hmod, PCSTR(c"GetDpiForWindow".as_ptr().cast()))
            {
                let func: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(proc_ptr);
                let val = func(hwnd) as i32;
                if (72..=384).contains(&val) {
                    return val;
                }
            }
        }
    }
    96
}

static SIDEBAR_GUARD_HWND: AtomicIsize = AtomicIsize::new(0);
static SIDEBAR_GUARD_LEFT: AtomicI32 = AtomicI32::new(0);
static ACTIVE_MOVESIZE_HWND: AtomicIsize = AtomicIsize::new(0);

fn guard_hooks() -> &'static Mutex<Vec<isize>> {
    static HOOKS: OnceLock<Mutex<Vec<isize>>> = OnceLock::new();
    HOOKS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Oblicza nową pozycję okna tak, aby nie wchodziło pod dokowany sidebar przy prawej krawędzi
/// ani pod pasek zadań Windows (dolna/górna krawędź `work_rc`).
/// Zwraca `None`, jeśli okno już mieści się w obszarze roboczym.
pub fn compute_clamped_window_rect(
    win_rc: RECT,
    work_rc: RECT,
    sidebar_left: i32,
    resizable: bool,
) -> Option<RECT> {
    const SHADOW_PAD: i32 = 7;
    let shadow = if resizable { SHADOW_PAD } else { 0 };
    let w = (win_rc.right - win_rc.left).max(1);
    let h = (win_rc.bottom - win_rc.top).max(1);

    let mut new_left = win_rc.left;
    let mut new_w = w;
    let target_left = work_rc.left - shadow;
    let target_right = work_rc.right.min(sidebar_left) + shadow;
    let avail_w = (target_right - target_left).max(200);
    if w > avail_w {
        new_left = target_left;
        if resizable {
            new_w = avail_w;
        }
    } else {
        if new_left < target_left - 1 {
            new_left = target_left;
        }
        if new_left + new_w > target_right + 1 {
            new_left = (target_right - new_w).max(target_left);
        }
    }

    let mut new_top = win_rc.top;
    let mut new_h = h;
    let target_bottom = work_rc.bottom + shadow;
    if win_rc.bottom > target_bottom + 1 {
        let avail_h = (target_bottom - work_rc.top).max(160);
        if h <= avail_h {
            new_top = (target_bottom - h).max(work_rc.top);
        } else {
            new_top = work_rc.top;
            if resizable {
                new_h = avail_h;
            }
        }
    }
    if new_top < work_rc.top {
        new_top = work_rc.top;
    }

    if new_left == win_rc.left && new_top == win_rc.top && new_w == w && new_h == h {
        None
    } else {
        Some(RECT {
            left: new_left,
            top: new_top,
            right: new_left + new_w,
            bottom: new_top + new_h,
        })
    }
}

fn is_shell_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Progman"
            | "WorkerW"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

fn clamp_window_if_overlapping(target: HWND) {
    let sidebar_raw = SIDEBAR_GUARD_HWND.load(Ordering::Acquire);
    let sidebar_left = SIDEBAR_GUARD_LEFT.load(Ordering::Acquire);
    if sidebar_raw == 0 || sidebar_left <= 0 || target.is_invalid() {
        return;
    }
    let sidebar_hwnd = HWND(sidebar_raw as *mut c_void);
    if target == sidebar_hwnd {
        return;
    }
    unsafe {
        if !IsWindowVisible(sidebar_hwnd).as_bool()
            || !IsWindowVisible(target).as_bool()
            || IsIconic(target).as_bool()
            || IsZoomed(target).as_bool()
        {
            return;
        }
        let style = GetWindowLongPtrW(target, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(target, GWL_EXSTYLE) as u32;
        if (style & WS_CHILD.0) != 0 || (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return;
        }
        let mut cls_buf = [0u16; 128];
        let cls_len = GetClassNameW(target, &mut cls_buf);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if is_shell_window_class(&cls) {
                return;
            }
        }
        let mon_target = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
        let mon_sidebar = MonitorFromWindow(sidebar_hwnd, MONITOR_DEFAULTTONEAREST);
        if mon_target != mon_sidebar {
            return;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon_sidebar, &mut mi).as_bool() {
            return;
        }
        let mut rc = RECT::default();
        if GetWindowRect(target, &mut rc).is_err() {
            return;
        }
        if rc.left <= mi.rcMonitor.left
            && rc.top <= mi.rcMonitor.top
            && rc.right >= mi.rcMonitor.right
            && rc.bottom >= mi.rcMonitor.bottom
        {
            return;
        }
        let resizable = (style & WS_THICKFRAME.0) != 0;
        if let Some(new_rc) = compute_clamped_window_rect(rc, mi.rcWork, sidebar_left, resizable) {
            let _ = SetWindowPos(
                target,
                HWND::default(),
                new_rc.left,
                new_rc.top,
                new_rc.right - new_rc.left,
                new_rc.bottom - new_rc.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

unsafe extern "system" fn enum_windows_clamp_proc(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    clamp_window_if_overlapping(hwnd);
    BOOL(1)
}

fn clamp_all_windows_for_sidebar() {
    unsafe {
        let _ = EnumWindows(Some(enum_windows_clamp_proc), LPARAM(0));
    }
}

unsafe extern "system" fn sidebar_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    if hwnd.is_invalid() {
        return;
    }
    match event {
        EVENT_SYSTEM_MOVESIZESTART => {
            ACTIVE_MOVESIZE_HWND.store(hwnd.0 as isize, Ordering::Release);
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            ACTIVE_MOVESIZE_HWND.store(0, Ordering::Release);
            clamp_window_if_overlapping(hwnd);
        }
        EVENT_SYSTEM_FOREGROUND => {
            clamp_window_if_overlapping(hwnd);
        }
        EVENT_OBJECT_SHOW if id_object == OBJID_WINDOW.0 && id_child == 0 => {
            clamp_window_if_overlapping(hwnd);
        }
        EVENT_OBJECT_LOCATIONCHANGE
            if id_object == OBJID_WINDOW.0
                && id_child == 0
                && hwnd.0 as isize != ACTIVE_MOVESIZE_HWND.load(Ordering::Acquire) =>
        {
            clamp_window_if_overlapping(hwnd);
        }
        _ => {}
    }
}

fn install_guard_hooks() {
    let mut hooks = match guard_hooks().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if !hooks.is_empty() {
        return;
    }
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let ranges = [
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ];
    unsafe {
        for (min_ev, max_ev) in ranges {
            let h = SetWinEventHook(
                min_ev,
                max_ev,
                None,
                Some(sidebar_win_event_proc),
                0,
                0,
                flags,
            );
            if !h.is_invalid() {
                hooks.push(h.0 as isize);
            }
        }
    }
}

fn uninstall_guard_hooks() {
    let mut hooks = match guard_hooks().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    unsafe {
        for raw in hooks.drain(..) {
            let _ = UnhookWinEvent(HWINEVENTHOOK(raw as *mut c_void));
        }
    }
    SIDEBAR_GUARD_HWND.store(0, Ordering::Release);
    SIDEBAR_GUARD_LEFT.store(0, Ordering::Release);
    ACTIVE_MOVESIZE_HWND.store(0, Ordering::Release);
}

/// Rejestruje okno jako natywny Windows `AppBar` przy prawej krawędzi ekranu (`ABE_RIGHT`).
pub fn register_appbar(hwnd: HWND, width: i32) {
    if hwnd.is_invalid() {
        return;
    }
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APP_APPBAR_CB,
        uEdge: ABE_RIGHT,
        ..Default::default()
    };
    // SAFETY: Prawidłowa struktura APPBARDATA z zainicjowanym `cbSize` i ważnym `HWND`.
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut abd);
    }
    SIDEBAR_GUARD_HWND.store(hwnd.0 as isize, Ordering::Release);
    install_guard_hooks();
    position_appbar(hwnd, width);
}

/// Aktualizuje pozycję i zarezerwowany pas roboczy `AppBar` przy prawej krawędzi.
pub fn position_appbar(hwnd: HWND, width: i32) {
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: Standardowe zapytanie o wymiary głównego ekranu i negocjacja pozycji AppBar.
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(640);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(480);
        let w = width.clamp(12, sw / 4);

        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uEdge: ABE_RIGHT,
            rc: RECT {
                left: sw - w,
                top: 0,
                right: sw,
                bottom: sh,
            },
            ..Default::default()
        };
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.left = abd.rc.right - w;
        SHAppBarMessage(ABM_SETPOS, &mut abd);

        SIDEBAR_GUARD_HWND.store(hwnd.0 as isize, Ordering::Release);
        SIDEBAR_GUARD_LEFT.store(abd.rc.left, Ordering::Release);

        let final_h = (abd.rc.bottom - abd.rc.top).max(120);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            abd.rc.left,
            abd.rc.top,
            w,
            final_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        clamp_all_windows_for_sidebar();
    }
}

/// Wyrejestrowuje `AppBar`, przywracając systemowi pełny obszar roboczy pulpitu.
pub fn unregister_appbar(hwnd: HWND) {
    uninstall_guard_hooks();
    if hwnd.is_invalid() {
        return;
    }
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    // SAFETY: Bezpieczne wyrejestrowanie okna z powłoki Windows.
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

/// Obsługuje powiadomienia `WM_APP_APPBAR_CB` (fullscreen oraz zmianę rozdzielczości/paska zadań).
pub fn handle_appbar_callback(hwnd: HWND, event_code: usize, lparam: LPARAM, width: i32) {
    match event_code {
        ABN_FULLSCREENAPP_CODE => unsafe {
            if lparam.0 != 0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | SWP_NOACTIVATE
                        | SWP_SHOWWINDOW,
                );
            }
        },
        ABN_POSCHANGED_CODE => position_appbar(hwnd, width),
        _ => {}
    }
}

/// Wylicza prostokąty wszystkich widocznych slotów na sidebarze (czysta funkcja do testów).
pub fn compute_sidebar_slots(
    height: i32,
    width: i32,
    snap: &SidebarSnapshot,
) -> Vec<(SidebarSlotId, RECT)> {
    let mut slots = Vec::new();
    let w = width.max(12);
    let h = height.max(120);

    if snap.collapsed {
        slots.push((
            SidebarSlotId::ToggleCollapse,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
        ));
        return slots;
    }

    let cx = w / 2;
    let gap = 10;

    // Sekcja górna: Brand -> Timer -> Steps
    let mut top_y = 12;
    let brand_s = 40.min(w - 16);
    slots.push((
        SidebarSlotId::Brand,
        RECT {
            left: cx - brand_s / 2,
            top: top_y,
            right: cx + brand_s / 2,
            bottom: top_y + brand_s,
        },
    ));
    top_y += brand_s + gap + 4;

    if snap.timer_active {
        let tw = 52.min(w - 12);
        let th = 58;
        slots.push((
            SidebarSlotId::Timer,
            RECT {
                left: cx - tw / 2,
                top: top_y,
                right: cx + tw / 2,
                bottom: top_y + th,
            },
        ));
        top_y += th + gap;
    }

    if snap.steps_visible && snap.steps_total > 0 {
        let sw = 52.min(w - 12);
        let sh = 56;
        slots.push((
            SidebarSlotId::Steps,
            RECT {
                left: cx - sw / 2,
                top: top_y,
                right: cx + sw / 2,
                bottom: top_y + sh,
            },
        ));
    }

    // Sekcja dolna (układana od dołu w górę)
    let mut bot_y = h - 10;
    let toggle_h = 28;
    let toggle_w = 40.min(w - 16);
    slots.push((
        SidebarSlotId::ToggleCollapse,
        RECT {
            left: cx - toggle_w / 2,
            top: bot_y - toggle_h,
            right: cx + toggle_w / 2,
            bottom: bot_y,
        },
    ));
    bot_y -= toggle_h + gap;

    let hand_s = 52.min(w - 12);
    slots.push((
        SidebarSlotId::Hand,
        RECT {
            left: cx - hand_s / 2,
            top: bot_y - hand_s,
            right: cx + hand_s / 2,
            bottom: bot_y,
        },
    ));
    bot_y -= hand_s + gap;

    let btn_s = 50.min(w - 14);
    let bottom_optional: [(bool, SidebarSlotId); 4] = [
        (snap.is_moderator, SidebarSlotId::Moderator),
        (snap.has_chat, SidebarSlotId::Chat),
        (snap.has_guide, SidebarSlotId::Guide),
        (snap.has_submit, SidebarSlotId::Submit),
    ];
    for (visible, id) in bottom_optional {
        if !visible {
            continue;
        }
        slots.push((
            id,
            RECT {
                left: cx - btn_s / 2,
                top: bot_y - btn_s,
                right: cx + btn_s / 2,
                bottom: bot_y,
            },
        ));
        bot_y -= btn_s + gap;
    }

    slots
}

/// Sprawdza, w który slot trafiło kliknięcie lub kursor.
pub fn hit_test_slot(slots: &[(SidebarSlotId, RECT)], x: i32, y: i32) -> Option<SidebarSlotId> {
    slots
        .iter()
        .find(|(_, rc)| x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom)
        .map(|(id, _)| *id)
}

fn rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = 0.552_284_8 * rad;
    let mut pb = PathBuilder::new();
    pb.move_to(x + rad, y);
    pb.line_to(x + w - rad, y);
    pb.cubic_to(x + w - rad + k, y, x + w, y + rad - k, x + w, y + rad);
    pb.line_to(x + w, y + h - rad);
    pb.cubic_to(
        x + w,
        y + h - rad + k,
        x + w - rad + k,
        y + h,
        x + w - rad,
        y + h,
    );
    pb.line_to(x + rad, y + h);
    pb.cubic_to(x + rad - k, y + h, x, y + h - rad + k, x, y + h - rad);
    pb.line_to(x, y + rad);
    pb.cubic_to(x, y + rad - k, x + rad - k, y, x + rad, y);
    pb.close();
    pb.finish()
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    stroke_w: f32,
    shader: Shader,
) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        let stroke = Stroke {
            width: stroke_w,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_arc(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    start_deg: f32,
    sweep_deg: f32,
    stroke_w: f32,
    color: Color,
) {
    let clamped = sweep_deg.clamp(0.0, 360.0);
    if clamped < 1.0 {
        return;
    }
    let steps = ((clamped / 6.0).ceil() as usize).max(4);
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let rad = (start_deg + clamped * t).to_radians();
        let px = cx + rad.cos() * radius;
        let py = cy + rad.sin() * radius;
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: stroke_w,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_focus_ring(pixmap: &mut Pixmap, rc: &RECT, radius: f32) {
    let x = rc.left as f32 - 1.5;
    let y = rc.top as f32 - 1.5;
    let w = (rc.right - rc.left) as f32 + 3.0;
    let h = (rc.bottom - rc.top) as f32 + 3.0;
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x + w, y + h),
        vec![
            GradientStop::new(0.0, rgba_u8(0, 194, 255, 255)),
            GradientStop::new(1.0, rgba_u8(0, 119, 230, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        stroke_round_rect(pixmap, x, y, w, h, radius + 1.5, 2.5, shader);
    }
}

fn draw_tactile_tile(
    pixmap: &mut Pixmap,
    rc: &RECT,
    dark: bool,
    hovered: bool,
    pressed: bool,
    fill_override: Option<Shader>,
) {
    let x = rc.left as f32;
    let y = rc.top as f32 + if pressed { 1.0 } else { 0.0 };
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let r = 14.0;

    // Miękki cień pod kafelkiem
    if !pressed {
        let shadow_alpha = if dark { 75 } else { 22 };
        fill_round_rect(
            pixmap,
            x,
            y + 2.5,
            w,
            h,
            r,
            rgba_u8(15, 23, 42, shadow_alpha),
        );
    }

    if let Some(shader) = fill_override {
        if let Some(path) = rounded_rect_path(x, y, w, h, r) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    } else {
        let bg = if dark {
            if hovered {
                rgba_u8(50, 54, 64, 255)
            } else {
                rgba_u8(40, 43, 51, 255)
            }
        } else {
            rgba_u8(255, 255, 255, 255)
        };
        fill_round_rect(pixmap, x, y, w, h, r, bg);
        let border = if dark {
            rgba_u8(56, 60, 71, 220)
        } else {
            rgba_u8(226, 229, 236, 255)
        };
        stroke_round_rect(
            pixmap,
            x + 0.5,
            y + 0.5,
            w - 1.0,
            h - 1.0,
            r,
            1.0,
            Shader::SolidColor(border),
        );
    }

    if hovered {
        draw_focus_ring(pixmap, rc, r);
    }
}

fn draw_vector_icon(
    pixmap: &mut Pixmap,
    id: SidebarSlotId,
    rc: &RECT,
    color: Color,
    snap: &SidebarSnapshot,
) {
    let cx = (rc.left + rc.right) as f32 * 0.5;
    let cy = (rc.top + rc.bottom) as f32 * 0.5;
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: 1.45,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };

    match id {
        SidebarSlotId::Brand => {
            // Squircle z monogramem „T” (Tablica) + zielona kropka online
            let x = rc.left as f32;
            let y = rc.top as f32;
            let w = (rc.right - rc.left) as f32;
            let h = (rc.bottom - rc.top) as f32;
            if let Some(grad) = LinearGradient::new(
                Point::from_xy(x, y),
                Point::from_xy(x + w, y + h),
                vec![
                    GradientStop::new(0.0, rgba_u8(16, 185, 129, 255)),
                    GradientStop::new(1.0, rgba_u8(4, 120, 87, 255)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                if let Some(path) = rounded_rect_path(x, y, w, h, 12.0) {
                    let p = Paint {
                        shader: grad,
                        anti_alias: true,
                        ..Default::default()
                    };
                    pixmap.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
                }
            }
            // Monogram „T”
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 8.0, cy - 6.0);
            pb.line_to(cx + 8.0, cy - 6.0);
            pb.move_to(cx, cy - 6.0);
            pb.line_to(cx, cy + 8.0);
            if let Some(path) = pb.finish() {
                let mut white = Paint::default();
                white.set_color(rgba_u8(255, 255, 255, 255));
                white.anti_alias = true;
                let s = Stroke {
                    width: 2.0,
                    line_cap: LineCap::Round,
                    ..Default::default()
                };
                pixmap.stroke_path(&path, &white, &s, Transform::identity(), None);
            }
            // Kropka statusu online
            fill_circle(
                pixmap,
                x + w - 4.0,
                y + h - 4.0,
                5.0,
                if snap.dark_mode {
                    rgba_u8(29, 31, 36, 255)
                } else {
                    rgba_u8(245, 245, 247, 255)
                },
            );
            fill_circle(
                pixmap,
                x + w - 4.0,
                y + h - 4.0,
                3.2,
                rgba_u8(0, 184, 124, 255),
            );
        }
        SidebarSlotId::Steps => {
            // Lekka ikona checklisty (wyżej, pod nią licznik done/total)
            let oy = cy - 8.0;
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 10.0, oy - 5.5);
            pb.line_to(cx + 10.0, oy - 5.5);
            pb.move_to(cx - 10.0, oy + 1.0);
            pb.line_to(cx + 10.0, oy + 1.0);
            pb.move_to(cx - 10.0, oy + 7.5);
            pb.line_to(cx + 4.0, oy + 7.5);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        SidebarSlotId::Submit => {
            // Większa, lekka tacka + strzałka w górę
            let oy = cy - 6.0;
            let mut pb = PathBuilder::new();
            pb.move_to(cx, oy + 4.5);
            pb.line_to(cx, oy - 9.5);
            pb.move_to(cx - 6.0, oy - 3.5);
            pb.line_to(cx, oy - 9.5);
            pb.line_to(cx + 6.0, oy - 3.5);
            pb.move_to(cx - 10.5, oy + 4.5);
            pb.line_to(cx - 10.5, oy + 9.0);
            pb.line_to(cx + 10.5, oy + 9.0);
            pb.line_to(cx + 10.5, oy + 4.5);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        SidebarSlotId::Guide => {
            // Większy okrąg z delikatnym znakiem ?
            let oy = cy - 6.0;
            stroke_arc(pixmap, cx, oy, 11.5, 0.0, 360.0, 1.45, color);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 3.5, oy - 3.8);
            pb.cubic_to(cx - 3.5, oy - 7.8, cx + 3.6, oy - 7.8, cx + 3.6, oy - 3.2);
            pb.cubic_to(cx + 3.6, oy - 0.4, cx, oy + 0.2, cx, oy + 2.8);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            fill_circle(pixmap, cx, oy + 6.5, 1.2, color);
        }
        SidebarSlotId::Chat => {
            // Większy, lekki dymek czatu
            let oy = cy - 6.0;
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 10.5, oy - 7.5);
            pb.line_to(cx + 10.5, oy - 7.5);
            pb.line_to(cx + 10.5, oy + 4.5);
            pb.line_to(cx - 1.5, oy + 4.5);
            pb.line_to(cx - 6.5, oy + 9.5);
            pb.line_to(cx - 6.5, oy + 4.5);
            pb.line_to(cx - 10.5, oy + 4.5);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            if snap.chat_unread > 0 {
                fill_circle(
                    pixmap,
                    rc.right as f32 - 8.0,
                    rc.top as f32 + 8.0,
                    5.5,
                    rgba_u8(230, 57, 70, 255),
                );
            }
        }
        SidebarSlotId::Moderator => {
            // Większa, lekka tarcza moderatora
            let oy = cy - 6.0;
            let mut pb = PathBuilder::new();
            pb.move_to(cx, oy - 10.5);
            pb.line_to(cx + 9.5, oy - 6.0);
            pb.line_to(cx + 8.5, oy + 2.5);
            pb.cubic_to(cx + 7.5, oy + 7.5, cx + 2.8, oy + 10.0, cx, oy + 11.2);
            pb.cubic_to(cx - 2.8, oy + 10.0, cx - 7.5, oy + 7.5, cx - 8.5, oy + 2.5);
            pb.line_to(cx - 9.5, oy - 6.0);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        SidebarSlotId::Hand => {
            // Czysta, lekka konturowa dłoń (bez ciężkiego wypełnienia)
            let oy = cy - 6.0;
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 7.0, oy + 2.5);
            pb.line_to(cx - 7.0, oy - 6.5);
            pb.move_to(cx - 2.5, oy - 0.5);
            pb.line_to(cx - 2.5, oy - 10.5);
            pb.move_to(cx + 2.0, oy - 0.5);
            pb.line_to(cx + 2.0, oy - 9.5);
            pb.move_to(cx + 6.5, oy + 1.5);
            pb.line_to(cx + 6.5, oy - 6.0);
            pb.move_to(cx - 10.5, oy + 2.0);
            pb.line_to(cx - 7.0, oy + 6.5);
            pb.line_to(cx - 3.5, oy + 9.5);
            pb.line_to(cx + 3.5, oy + 9.5);
            pb.line_to(cx + 6.5, oy + 6.0);
            pb.line_to(cx + 6.5, oy + 1.5);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        SidebarSlotId::ToggleCollapse => {
            // Chevron › lub ‹
            let dir = if snap.collapsed { -1.0 } else { 1.0 };
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 3.0 * dir, cy - 5.0);
            pb.line_to(cx + 3.0 * dir, cy);
            pb.line_to(cx - 3.0 * dir, cy + 5.0);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        SidebarSlotId::Timer => {}
    }
}

/// Rysuje pionowy wskaźnik aktywnego stanu przy lewej krawędzi paska.
fn draw_active_indicator(pixmap: &mut Pixmap, rc: &RECT, color: Color) {
    let h = ((rc.bottom - rc.top) as f32 * 0.56).clamp(16.0, 32.0);
    let y = (rc.top + rc.bottom) as f32 * 0.5 - h * 0.5;
    fill_round_rect(pixmap, 1.5, y, 3.5, h, 2.0, color);
}

/// Zwraca krótką etykietę tekstową dla przycisków sidebara ucznia.
pub fn slot_label(id: SidebarSlotId) -> Option<&'static str> {
    match id {
        SidebarSlotId::Hand => Some("Ręka"),
        SidebarSlotId::Chat => Some("Czat"),
        SidebarSlotId::Guide => Some("Pomoc"),
        SidebarSlotId::Submit => Some("Oddaj"),
        SidebarSlotId::Moderator => Some("Mod"),
        _ => None,
    }
}

/// Renderuje cały sidebar do `tiny_skia::Pixmap` (czyste, testowalne bez Win32).
pub fn render_sidebar_pixmap(width: u32, height: u32, snap: &SidebarSnapshot) -> Option<Pixmap> {
    let w = width.max(12);
    let h = height.max(120);
    let mut pixmap = Pixmap::new(w, h)?;

    // Tło Washi (Light) lub Sumi / Switch Dark (Dark)
    let bg = if snap.dark_mode {
        rgba_u8(29, 31, 36, 255)
    } else {
        rgba_u8(245, 245, 247, 255)
    };
    pixmap.fill(bg);

    // Pionowy separator po lewej krawędzi
    if let Some(sep) = SkRect::from_xywh(0.0, 0.0, 1.0, h as f32) {
        let mut paint = Paint::default();
        paint.set_color(if snap.dark_mode {
            rgba_u8(56, 60, 71, 255)
        } else {
            rgba_u8(226, 229, 236, 255)
        });
        pixmap.fill_rect(sep, &paint, Transform::identity(), None);
    }

    let slots = compute_sidebar_slots(h as i32, w as i32, snap);
    for &(id, rc) in &slots {
        let hovered = snap.hovered_slot == Some(id);
        let pressed = snap.pressed_slot == Some(id);
        match id {
            SidebarSlotId::Brand => {
                draw_vector_icon(&mut pixmap, id, &rc, rgba_u8(255, 255, 255, 255), snap);
            }
            SidebarSlotId::Timer => {
                draw_tactile_tile(&mut pixmap, &rc, snap.dark_mode, hovered, pressed, None);
                let cx = (rc.left + rc.right) as f32 * 0.5;
                let cy = rc.top as f32 + 22.0;
                let track = if snap.dark_mode {
                    rgba_u8(51, 65, 85, 255)
                } else {
                    rgba_u8(226, 232, 240, 255)
                };
                stroke_arc(&mut pixmap, cx, cy, 14.0, 0.0, 360.0, 3.0, track);
                let total = snap.timer_total_secs.max(1) as f32;
                let frac = (snap.timer_remaining_secs as f32 / total).clamp(0.0, 1.0);
                let ring_col = if snap.timer_remaining_secs <= 10 {
                    rgba_u8(230, 57, 70, 255)
                } else if snap.timer_remaining_secs <= 60 {
                    rgba_u8(245, 158, 11, 255)
                } else {
                    rgba_u8(0, 119, 230, 255)
                };
                stroke_arc(
                    &mut pixmap,
                    cx,
                    cy,
                    14.0,
                    -90.0,
                    360.0 * frac,
                    3.0,
                    ring_col,
                );
            }
            SidebarSlotId::Steps => {
                let all_done = snap.steps_total > 0 && snap.steps_done >= snap.steps_total;
                let fill = if all_done {
                    LinearGradient::new(
                        Point::from_xy(rc.left as f32, rc.top as f32),
                        Point::from_xy(rc.right as f32, rc.bottom as f32),
                        vec![
                            GradientStop::new(0.0, rgba_u8(0, 184, 124, 255)),
                            GradientStop::new(1.0, rgba_u8(5, 150, 105, 255)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    )
                } else {
                    None
                };
                draw_tactile_tile(
                    &mut pixmap,
                    &rc,
                    snap.dark_mode,
                    hovered || snap.steps_expanded,
                    pressed,
                    fill,
                );
                if snap.steps_expanded {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(0, 119, 230, 255));
                }
                let icon_col = if all_done {
                    rgba_u8(255, 255, 255, 255)
                } else if snap.dark_mode {
                    rgba_u8(244, 245, 248, 255)
                } else {
                    rgba_u8(0, 119, 230, 255)
                };
                draw_vector_icon(&mut pixmap, id, &rc, icon_col, snap);
            }
            SidebarSlotId::Hand => {
                let fill = if snap.hand_raised {
                    LinearGradient::new(
                        Point::from_xy(rc.left as f32, rc.top as f32),
                        Point::from_xy(rc.right as f32, rc.bottom as f32),
                        vec![
                            GradientStop::new(0.0, rgba_u8(255, 107, 53, 255)),
                            GradientStop::new(1.0, rgba_u8(245, 158, 11, 255)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    )
                } else {
                    None
                };
                draw_tactile_tile(&mut pixmap, &rc, snap.dark_mode, hovered, pressed, fill);
                if snap.hand_raised {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(255, 107, 53, 255));
                }
                let icon_col = if snap.hand_raised {
                    rgba_u8(255, 255, 255, 255)
                } else if snap.dark_mode {
                    rgba_u8(244, 245, 248, 255)
                } else {
                    rgba_u8(28, 30, 38, 255)
                };
                draw_vector_icon(&mut pixmap, id, &rc, icon_col, snap);
            }
            SidebarSlotId::ToggleCollapse => {
                let col = if hovered {
                    rgba_u8(0, 119, 230, 255)
                } else if snap.dark_mode {
                    rgba_u8(148, 163, 184, 255)
                } else {
                    rgba_u8(100, 106, 120, 255)
                };
                draw_vector_icon(&mut pixmap, id, &rc, col, snap);
            }
            SidebarSlotId::Submit
            | SidebarSlotId::Guide
            | SidebarSlotId::Chat
            | SidebarSlotId::Moderator => {
                draw_tactile_tile(&mut pixmap, &rc, snap.dark_mode, hovered, pressed, None);
                if id == SidebarSlotId::Chat && snap.chat_unread > 0 {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(230, 57, 70, 255));
                }
                let icon_col = match id {
                    SidebarSlotId::Submit => rgba_u8(0, 184, 124, 255),
                    SidebarSlotId::Guide => rgba_u8(0, 119, 230, 255),
                    SidebarSlotId::Moderator => rgba_u8(108, 92, 231, 255),
                    _ if snap.dark_mode => rgba_u8(244, 245, 248, 255),
                    _ => rgba_u8(28, 30, 38, 255),
                };
                draw_vector_icon(&mut pixmap, id, &rc, icon_col, snap);
            }
        }
    }

    if !snap.collapsed && snap.caps_lock_on {
        if let Some((_, brand_rc)) = slots.iter().find(|(id, _)| *id == SidebarSlotId::Brand) {
            let cap_rc = RECT {
                left: (brand_rc.left + 2).max(2),
                top: (brand_rc.bottom - 14).max(brand_rc.top),
                right: (brand_rc.right - 2).min(width as i32 - 2),
                bottom: brand_rc.bottom,
            };
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color(rgba_u8(245, 158, 11, 255));
            if let Some(p) = rounded_rect_path(
                cap_rc.left as f32,
                cap_rc.top as f32,
                (cap_rc.right - cap_rc.left) as f32,
                (cap_rc.bottom - cap_rc.top) as f32,
                4.0,
            ) {
                pixmap.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    Some(pixmap)
}

/// Rysuje `Pixmap` + ostre teksty ClearType na `HDC` okna w jednym `BitBlt` (zero migotania).
///
/// # Safety
/// Wymaga ważnego uchwytu `HDC` z `BeginPaint`.
pub unsafe fn paint_sidebar_hdc(
    target_hdc: HDC,
    width: i32,
    height: i32,
    snap: &SidebarSnapshot,
    font_small: HFONT,
    font_badge: HFONT,
) {
    let Some(pixmap) = render_sidebar_pixmap(width.max(12) as u32, height.max(120) as u32, snap)
    else {
        return;
    };
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;

    let mem_dc = CreateCompatibleDC(target_hdc);
    if mem_dc.is_invalid() {
        return;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
        let _ = DeleteDC(mem_dc);
        return;
    };
    if bits_ptr.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem_dc);
        return;
    }

    // Konwersja RGBA (tiny-skia) -> BGRA (Win32 DIBSection)
    let src = pixmap.data();
    let dst = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), src.len());
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }

    let old_bmp = SelectObject(mem_dc, HGDIOBJ(dib.0));
    let _ = SetBkMode(mem_dc, TRANSPARENT);

    if !snap.collapsed {
        let slots = compute_sidebar_slots(h, w, snap);
        let text_primary = if snap.dark_mode {
            COLORREF(0x00F8_F5F4)
        } else {
            COLORREF(0x0026_1E1C)
        };
        let text_white = COLORREF(0x00FF_FFFF);

        for (id, rc) in slots {
            match id {
                SidebarSlotId::Timer => {
                    let mins = snap.timer_remaining_secs / 60;
                    let secs = snap.timer_remaining_secs % 60;
                    let txt: Vec<u16> = format!("{mins:02}:{secs:02}").encode_utf16().collect();
                    let mut trc = RECT {
                        left: rc.left,
                        top: rc.bottom - 20,
                        right: rc.right,
                        bottom: rc.bottom - 3,
                    };
                    let old_f = SelectObject(mem_dc, HGDIOBJ(font_small.0));
                    SetTextColor(mem_dc, text_primary);
                    let mut buf = txt;
                    DrawTextW(
                        mem_dc,
                        &mut buf,
                        &mut trc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    SelectObject(mem_dc, old_f);
                }
                SidebarSlotId::Steps => {
                    let all_done = snap.steps_total > 0 && snap.steps_done >= snap.steps_total;
                    let txt: Vec<u16> = format!("{}/{}", snap.steps_done, snap.steps_total)
                        .encode_utf16()
                        .collect();
                    let mut trc = RECT {
                        left: rc.left,
                        top: rc.bottom - 22,
                        right: rc.right,
                        bottom: rc.bottom - 4,
                    };
                    let old_f = SelectObject(mem_dc, HGDIOBJ(font_small.0));
                    SetTextColor(mem_dc, if all_done { text_white } else { text_primary });
                    let mut buf = txt;
                    DrawTextW(
                        mem_dc,
                        &mut buf,
                        &mut trc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    SelectObject(mem_dc, old_f);
                }
                SidebarSlotId::Hand => {
                    if snap.hand_raised && snap.hand_queue_pos > 0 {
                        let txt: Vec<u16> =
                            format!("#{}", snap.hand_queue_pos).encode_utf16().collect();
                        let mut trc = RECT {
                            left: rc.right - 22,
                            top: rc.top + 1,
                            right: rc.right - 2,
                            bottom: rc.top + 15,
                        };
                        let old_f = SelectObject(mem_dc, HGDIOBJ(font_badge.0));
                        SetTextColor(mem_dc, text_white);
                        let mut buf = txt;
                        DrawTextW(
                            mem_dc,
                            &mut buf,
                            &mut trc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        SelectObject(mem_dc, old_f);
                    }
                    if let Some(label) = slot_label(id) {
                        let mut trc = RECT {
                            left: 2,
                            top: rc.bottom - 13,
                            right: w - 2,
                            bottom: rc.bottom - 1,
                        };
                        let old_f = SelectObject(mem_dc, HGDIOBJ(font_badge.0));
                        SetTextColor(
                            mem_dc,
                            if snap.hand_raised {
                                text_white
                            } else {
                                text_primary
                            },
                        );
                        let mut buf: Vec<u16> = label.encode_utf16().collect();
                        DrawTextW(
                            mem_dc,
                            &mut buf,
                            &mut trc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        SelectObject(mem_dc, old_f);
                    }
                }
                SidebarSlotId::Submit
                | SidebarSlotId::Guide
                | SidebarSlotId::Chat
                | SidebarSlotId::Moderator => {
                    if let Some(label) = slot_label(id) {
                        let mut trc = RECT {
                            left: 2,
                            top: rc.bottom - 13,
                            right: w - 2,
                            bottom: rc.bottom - 1,
                        };
                        let old_f = SelectObject(mem_dc, HGDIOBJ(font_badge.0));
                        SetTextColor(mem_dc, text_primary);
                        let mut buf: Vec<u16> = label.encode_utf16().collect();
                        DrawTextW(
                            mem_dc,
                            &mut buf,
                            &mut trc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        SelectObject(mem_dc, old_f);
                    }
                }
                _ => {}
            }
        }
    }

    if !snap.collapsed && snap.caps_lock_on {
        let slots = compute_sidebar_slots(h, w, snap);
        if let Some((_, brand_rc)) = slots.iter().find(|(id, _)| *id == SidebarSlotId::Brand) {
            let mut trc = RECT {
                left: (brand_rc.left + 2).max(2),
                top: (brand_rc.bottom - 14).max(brand_rc.top),
                right: (brand_rc.right - 2).min(w - 2),
                bottom: brand_rc.bottom,
            };
            let old_f = SelectObject(mem_dc, HGDIOBJ(font_badge.0));
            SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
            let mut buf: Vec<u16> = "CAPS".encode_utf16().collect();
            DrawTextW(
                mem_dc,
                &mut buf,
                &mut trc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            SelectObject(mem_dc, old_f);
        }
    }

    let _ = BitBlt(target_hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem_dc);
}

/// Tworzy lekką czcionkę ClearType dla napisów na sidebarze.
///
/// # Safety
/// Zwracany uchwyt `HFONT` należy zwolnić przez `DeleteObject`.
pub unsafe fn make_sidebar_font(height: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        PCWSTR(face.as_ptr()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(collapsed: bool) -> SidebarSnapshot {
        SidebarSnapshot {
            dark_mode: false,
            collapsed,
            timer_active: true,
            timer_remaining_secs: 185,
            timer_total_secs: 300,
            steps_visible: true,
            steps_done: 2,
            steps_total: 4,
            has_submit: true,
            has_guide: true,
            has_chat: true,
            chat_unread: 1,
            is_moderator: true,
            hand_raised: true,
            hand_queue_pos: 1,
            ..Default::default()
        }
    }

    #[test]
    fn compute_sidebar_slots_expanded_and_collapsed() {
        let collapsed_snap = sample_snapshot(true);
        let collapsed_slots = compute_sidebar_slots(768, 16, &collapsed_snap);
        assert_eq!(collapsed_slots.len(), 1);
        assert_eq!(collapsed_slots[0].0, SidebarSlotId::ToggleCollapse);

        let snap = sample_snapshot(false);
        let slots = compute_sidebar_slots(768, 68, &snap);
        assert!(slots.len() >= 8);
        for (_, rc) in &slots {
            assert!(rc.left >= 0 && rc.right <= 68);
            assert!(rc.top >= 0 && rc.bottom <= 768);
            assert!(rc.right > rc.left && rc.bottom > rc.top);
        }
        for i in 0..slots.len() {
            for j in (i + 1)..slots.len() {
                let a = slots[i].1;
                let b = slots[j].1;
                let overlap =
                    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
                assert!(
                    !overlap,
                    "Nakładające się sloty: {:?} i {:?}",
                    slots[i].0, slots[j].0
                );
            }
        }
    }

    #[test]
    fn hit_test_slot_matches_expected_buttons() {
        let snap = sample_snapshot(false);
        let slots = compute_sidebar_slots(768, 68, &snap);
        let (_, hand_rc) = slots
            .iter()
            .find(|(id, _)| *id == SidebarSlotId::Hand)
            .expect("slot Hand");
        assert_eq!(
            hit_test_slot(
                &slots,
                (hand_rc.left + hand_rc.right) / 2,
                (hand_rc.top + hand_rc.bottom) / 2
            ),
            Some(SidebarSlotId::Hand)
        );
        assert_eq!(hit_test_slot(&slots, 2, 2), None);
    }

    #[test]
    fn render_sidebar_pixmap_produces_non_empty_bgra() {
        for dark in [false, true] {
            let mut snap = sample_snapshot(false);
            snap.dark_mode = dark;
            snap.hovered_slot = Some(SidebarSlotId::Steps);
            let pm = render_sidebar_pixmap(68, 768, &snap).expect("pixmap");
            assert_eq!(pm.width(), 68);
            assert_eq!(pm.height(), 768);
            assert!(pm.data().iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn compute_clamped_window_rect_keeps_windows_clear_of_sidebar() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1212,
            bottom: 720,
        };
        let ok = RECT {
            left: 100,
            top: 50,
            right: 900,
            bottom: 700,
        };
        assert_eq!(compute_clamped_window_rect(ok, work, 1212, true), None);

        // Tolerancja cienia DWM (7 px) dla okna z WS_THICKFRAME.
        let shadow_edge = RECT {
            left: 400,
            top: 50,
            right: 1219,
            bottom: 727,
        };
        assert_eq!(
            compute_clamped_window_rect(shadow_edge, work, 1212, true),
            None
        );

        // Okno wystające za sidebar zostaje przesunięte w lewo bez zmiany rozmiaru.
        let overlap = RECT {
            left: 600,
            top: 80,
            right: 1280,
            bottom: 700,
        };
        let clamped = compute_clamped_window_rect(overlap, work, 1212, true).expect("clamped");
        assert_eq!(clamped.right, 1219);
        assert_eq!(clamped.left, 1219 - 680);
        assert_eq!(clamped.top, 80);
        assert_eq!(clamped.bottom, 700);

        // Okno wchodzące pod pasek zadań na dole zostaje przesunięte w górę.
        let under_taskbar = RECT {
            left: 100,
            top: 200,
            right: 900,
            bottom: 760,
        };
        let clamped_y =
            compute_clamped_window_rect(under_taskbar, work, 1212, true).expect("clamped_y");
        assert_eq!(clamped_y.bottom, 727);
        assert_eq!(clamped_y.top, 727 - 560);

        // Okno wchodzące jednocześnie za sidebar i pod pasek zadań.
        let both = RECT {
            left: 600,
            top: 200,
            right: 1280,
            bottom: 760,
        };
        let clamped_both =
            compute_clamped_window_rect(both, work, 1212, true).expect("clamped_both");
        assert_eq!(clamped_both.right, 1219);
        assert_eq!(clamped_both.bottom, 727);

        // Okno wystające poza lewą krawędź zostaje dosunięte do target_left (-7 px cień DWM).
        let off_left = RECT {
            left: -200,
            top: 80,
            right: 600,
            bottom: 700,
        };
        let clamped_left =
            compute_clamped_window_rect(off_left, work, 1212, true).expect("clamped_left");
        assert_eq!(clamped_left.left, -7);
        assert_eq!(clamped_left.right, 793);

        // Okno szersze i wyższe niż obszar roboczy -> zwężone do work_rc i sidebar_left.
        let too_big = RECT {
            left: 100,
            top: 40,
            right: 1400,
            bottom: 900,
        };
        let clamped_big = compute_clamped_window_rect(too_big, work, 1212, true).expect("big");
        assert_eq!(clamped_big.left, -7);
        assert_eq!(clamped_big.top, 0);
        assert_eq!(clamped_big.right, 1219);
        assert_eq!(clamped_big.bottom, 727);

        // Okno nierozszerzalne szersze niż obszar -> tylko przesunięte do work_rc.left.
        let fixed_wide = RECT {
            left: 100,
            top: 40,
            right: 1400,
            bottom: 700,
        };
        let clamped_fixed =
            compute_clamped_window_rect(fixed_wide, work, 1212, false).expect("fixed");
        assert_eq!(clamped_fixed.left, 0);
        assert_eq!(clamped_fixed.right, 1300);
    }

    #[test]
    fn render_sidebar_pixmap_shows_caps_lock_badge_difference() {
        let mut snap = sample_snapshot(false);
        snap.caps_lock_on = false;
        let pm_off = render_sidebar_pixmap(68, 768, &snap).expect("pixmap off");
        snap.caps_lock_on = true;
        let pm_on = render_sidebar_pixmap(68, 768, &snap).expect("pixmap on");
        assert_ne!(pm_off.data(), pm_on.data());
    }
}
