//! Natywny dokowany pasek boczny nauczyciela (Windows AppBar `ABE_RIGHT`)
//! w stylu Japanese Tactile UI z wektorowym renderowaniem `tiny-skia`.
//!
//! Pasek rezerwuje obszar roboczy przez `SHAppBarMessage`, dzięki czemu
//! zmaksymalizowane okna kończą się równo na jego krawędzi.

use anyhow::{anyhow, Result};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, Rect as SkRect, Shader, SpreadMode, Stroke, Transform,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SelectObject,
    SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER,
    DT_SINGLELINE, DT_VCENTER, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_RIGHT, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
    GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetCursor, SetWindowPos, ShowWindow,
    TranslateMessage, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, MSG, OBJID_WINDOW, SM_CXSCREEN, SM_CYSCREEN, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
};

pub const WM_APP_APPBAR_CB: u32 = 0x8041;
pub const WM_APP_TEACHER_SIDEBAR_SYNC: u32 = 0x8042;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const ABN_POSCHANGED_CODE: usize = 0x0000_0001;
const ABN_FULLSCREENAPP_CODE: usize = 0x0000_0002;

pub const SIDEBAR_WIDTH_EXPANDED: i32 = 68;
pub const SIDEBAR_WIDTH_COLLAPSED: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TeacherSidebarSlotId {
    OpenPanel,
    HandsQueue,
    LockAll,
    Demo,
    OpenBrowser,
    ToggleCollapse,
}

#[derive(Debug, Clone, Default)]
pub struct TeacherSidebarSnapshot {
    pub dark_mode: bool,
    pub collapsed: bool,
    pub hovered_slot: Option<TeacherSidebarSlotId>,
    pub online_count: usize,
    pub raised_hands_count: usize,
    pub all_locked: bool,
    pub demo_active: bool,
}

pub struct TeacherSidebarCallbacks {
    pub open_app_window: Arc<dyn Fn() + Send + Sync>,
    pub open_browser_tab: Arc<dyn Fn() + Send + Sync>,
    pub toggle_lock_all: Arc<dyn Fn() + Send + Sync>,
}

struct SharedTeacherSidebar {
    snap: Mutex<TeacherSidebarSnapshot>,
    callbacks: TeacherSidebarCallbacks,
    hwnd: AtomicIsize,
}

static GLOBAL_TEACHER_SIDEBAR: OnceLock<Arc<SharedTeacherSidebar>> = OnceLock::new();

pub struct TeacherSidebarHandle {
    shared: Arc<SharedTeacherSidebar>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TeacherSidebarHandle {
    pub fn start(
        initial: TeacherSidebarSnapshot,
        callbacks: TeacherSidebarCallbacks,
    ) -> Result<Self> {
        let shared = Arc::new(SharedTeacherSidebar {
            snap: Mutex::new(initial),
            callbacks,
            hwnd: AtomicIsize::new(0),
        });
        let _ = GLOBAL_TEACHER_SIDEBAR.set(Arc::clone(&shared));

        let thread_shared = Arc::clone(&shared);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);
        let thread = std::thread::Builder::new()
            .name("tablica-teacher-sidebar".to_string())
            .spawn(move || run_sidebar_thread(thread_shared, ready_tx))
            .map_err(|err| anyhow!("Nie udało się uruchomić wątku sidebara nauczyciela: {err}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!(
                    "Wątek sidebara nauczyciela zakończył się przed inicjalizacją"
                ))
            }
        }
    }

    pub fn update_snapshot(&self, next: TeacherSidebarSnapshot) {
        if let Ok(mut g) = self.shared.snap.lock() {
            g.dark_mode = next.dark_mode;
            g.online_count = next.online_count;
            g.raised_hands_count = next.raised_hands_count;
            g.all_locked = next.all_locked;
            g.demo_active = next.demo_active;
        }
        let raw = self.shared.hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_TEACHER_SIDEBAR_SYNC, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn shutdown(&mut self) {
        let raw = self.shared.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(join) = self.thread.take() {
            let _ = join.join();
        }
    }
}

impl Drop for TeacherSidebarHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn slot_label(id: TeacherSidebarSlotId) -> Option<&'static str> {
    match id {
        TeacherSidebarSlotId::OpenPanel => Some("Panel"),
        TeacherSidebarSlotId::HandsQueue => Some("Ręce"),
        TeacherSidebarSlotId::LockAll => Some("Blokada"),
        TeacherSidebarSlotId::Demo => Some("Demo"),
        TeacherSidebarSlotId::OpenBrowser => Some("WWW"),
        TeacherSidebarSlotId::ToggleCollapse => None,
    }
}

pub fn compute_sidebar_slots(
    height: i32,
    width: i32,
    snap: &TeacherSidebarSnapshot,
) -> Vec<(TeacherSidebarSlotId, RECT)> {
    let mut slots = Vec::new();
    let w = width.max(12);
    let h = height.max(120);

    if snap.collapsed {
        slots.push((
            TeacherSidebarSlotId::ToggleCollapse,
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
    let btn_s = 52.min(w - 12);
    let mut top_y = 12;

    for id in [
        TeacherSidebarSlotId::OpenPanel,
        TeacherSidebarSlotId::HandsQueue,
        TeacherSidebarSlotId::LockAll,
        TeacherSidebarSlotId::Demo,
    ] {
        slots.push((
            id,
            RECT {
                left: cx - btn_s / 2,
                top: top_y,
                right: cx + btn_s / 2,
                bottom: top_y + btn_s,
            },
        ));
        top_y += btn_s + gap;
    }

    let mut bot_y = h - 10;
    let toggle_h = 28;
    let toggle_w = 40.min(w - 16);
    slots.push((
        TeacherSidebarSlotId::ToggleCollapse,
        RECT {
            left: cx - toggle_w / 2,
            top: bot_y - toggle_h,
            right: cx + toggle_w / 2,
            bottom: bot_y,
        },
    ));
    bot_y -= toggle_h + gap;

    slots.push((
        TeacherSidebarSlotId::OpenBrowser,
        RECT {
            left: cx - btn_s / 2,
            top: bot_y - btn_s,
            right: cx + btn_s / 2,
            bottom: bot_y,
        },
    ));

    slots
}

pub fn hit_test_slot(
    slots: &[(TeacherSidebarSlotId, RECT)],
    x: i32,
    y: i32,
) -> Option<TeacherSidebarSlotId> {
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

fn draw_active_indicator(pixmap: &mut Pixmap, rc: &RECT, color: Color) {
    let h = ((rc.bottom - rc.top) as f32 * 0.56).clamp(16.0, 32.0);
    let y = (rc.top + rc.bottom) as f32 * 0.5 - h * 0.5;
    fill_round_rect(pixmap, 1.5, y, 3.5, h, 2.0, color);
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

fn draw_tile(
    pixmap: &mut Pixmap,
    rc: &RECT,
    dark: bool,
    hovered: bool,
    accent: Option<(Color, Color)>,
) {
    let x = rc.left as f32;
    let y = rc.top as f32;
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let r = 14.0;

    // Miękki cień pod kafelkiem (Kyoto Tactile)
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

    if let Some((c0, c1)) = accent {
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w, y + h),
            vec![GradientStop::new(0.0, c0), GradientStop::new(1.0, c1)],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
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

fn draw_teacher_icon(
    pixmap: &mut Pixmap,
    id: TeacherSidebarSlotId,
    rc: &RECT,
    color: Color,
    snap: &TeacherSidebarSnapshot,
) {
    let cx = (rc.left + rc.right) as f32 * 0.5;
    let cy = rc.top as f32 + 18.0;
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
        TeacherSidebarSlotId::OpenPanel => {
            // 4 konturowe zaokrąglone kwadraty (lekka siatka klasy)
            let s = 6.0;
            let g = 3.0;
            for dx in [-1.0_f32, 0.0] {
                for dy in [-1.0_f32, 0.0] {
                    stroke_round_rect(
                        pixmap,
                        cx + dx * (s + g) + g * 0.5,
                        cy + dy * (s + g) + g * 0.5,
                        s,
                        s,
                        1.8,
                        1.45,
                        Shader::SolidColor(color),
                    );
                }
            }
        }
        TeacherSidebarSlotId::HandsQueue => {
            // Większa, lekka konturowa dłoń (spójna z uczniem)
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy + 2.0);
            pb.line_to(cx - 5.5, cy - 5.0);
            pb.move_to(cx - 2.0, cy - 0.5);
            pb.line_to(cx - 2.0, cy - 8.5);
            pb.move_to(cx + 1.5, cy - 0.5);
            pb.line_to(cx + 1.5, cy - 7.5);
            pb.move_to(cx + 5.0, cy + 1.5);
            pb.line_to(cx + 5.0, cy - 4.5);
            pb.move_to(cx - 8.5, cy + 1.5);
            pb.line_to(cx - 5.5, cy + 5.5);
            pb.line_to(cx - 2.5, cy + 8.0);
            pb.line_to(cx + 2.5, cy + 8.0);
            pb.line_to(cx + 5.0, cy + 5.0);
            pb.line_to(cx + 5.0, cy + 1.5);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        TeacherSidebarSlotId::LockAll => {
            // Konturowa kłódka (zamknięta gdy all_locked, otwarta gdy nie)
            stroke_round_rect(
                pixmap,
                cx - 6.5,
                cy - 0.5,
                13.0,
                9.5,
                2.5,
                1.45,
                Shader::SolidColor(color),
            );
            let mut pb = PathBuilder::new();
            if snap.all_locked {
                pb.move_to(cx - 3.8, cy - 0.5);
                pb.line_to(cx - 3.8, cy - 4.5);
                pb.cubic_to(cx - 3.8, cy - 7.8, cx + 3.8, cy - 7.8, cx + 3.8, cy - 4.5);
                pb.line_to(cx + 3.8, cy - 0.5);
            } else {
                pb.move_to(cx - 3.8, cy - 0.5);
                pb.line_to(cx - 3.8, cy - 5.0);
                pb.cubic_to(cx - 3.8, cy - 8.3, cx + 3.8, cy - 8.3, cx + 3.8, cy - 5.0);
            }
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        TeacherSidebarSlotId::Demo => {
            // Większy ekran z lekkim konturowym trójkątem play
            stroke_round_rect(
                pixmap,
                cx - 9.0,
                cy - 6.0,
                18.0,
                12.0,
                2.6,
                1.45,
                Shader::SolidColor(color),
            );
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 2.4, cy - 3.2);
            pb.line_to(cx + 3.8, cy);
            pb.line_to(cx - 2.4, cy + 3.2);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        TeacherSidebarSlotId::OpenBrowser => {
            // Większa, czysta ikona external link
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 6.0, cy - 2.0);
            pb.line_to(cx - 6.0, cy + 6.0);
            pb.line_to(cx + 2.5, cy + 6.0);
            pb.move_to(cx - 0.5, cy + 0.5);
            pb.line_to(cx + 6.0, cy - 6.0);
            pb.move_to(cx + 1.5, cy - 6.0);
            pb.line_to(cx + 6.0, cy - 6.0);
            pb.line_to(cx + 6.0, cy - 1.5);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        TeacherSidebarSlotId::ToggleCollapse => {}
    }
}

pub fn render_teacher_sidebar_pixmap(
    width: u32,
    height: u32,
    snap: &TeacherSidebarSnapshot,
) -> Option<Pixmap> {
    let w = width.max(12);
    let h = height.max(120);
    let mut pixmap = Pixmap::new(w, h)?;

    pixmap.fill(if snap.dark_mode {
        rgba_u8(29, 31, 36, 255)
    } else {
        rgba_u8(245, 245, 247, 255)
    });

    if let Some(sep) = SkRect::from_xywh(0.0, 0.0, 1.0, h as f32) {
        let mut paint = Paint::default();
        paint.set_color(if snap.dark_mode {
            rgba_u8(56, 60, 71, 255)
        } else {
            rgba_u8(226, 229, 236, 255)
        });
        pixmap.fill_rect(sep, &paint, Transform::identity(), None);
    }

    let icon_fg = if snap.dark_mode {
        rgba_u8(244, 245, 248, 255)
    } else {
        rgba_u8(28, 30, 38, 255)
    };
    let white = rgba_u8(255, 255, 255, 255);

    let slots = compute_sidebar_slots(h as i32, w as i32, snap);
    for (id, rc) in slots {
        let hovered = snap.hovered_slot == Some(id);
        match id {
            TeacherSidebarSlotId::OpenPanel => {
                draw_tile(
                    &mut pixmap,
                    &rc,
                    snap.dark_mode,
                    hovered,
                    Some((rgba_u8(0, 153, 255, 255), rgba_u8(0, 119, 230, 255))),
                );
                draw_teacher_icon(&mut pixmap, id, &rc, white, snap);
            }
            TeacherSidebarSlotId::HandsQueue => {
                let active = snap.raised_hands_count > 0;
                let accent =
                    active.then_some((rgba_u8(255, 107, 53, 255), rgba_u8(245, 158, 11, 255)));
                draw_tile(&mut pixmap, &rc, snap.dark_mode, hovered, accent);
                if active {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(255, 107, 53, 255));
                }
                draw_teacher_icon(
                    &mut pixmap,
                    id,
                    &rc,
                    if active { white } else { icon_fg },
                    snap,
                );
            }
            TeacherSidebarSlotId::LockAll => {
                let accent = snap
                    .all_locked
                    .then_some((rgba_u8(230, 57, 70, 255), rgba_u8(220, 38, 38, 255)));
                draw_tile(&mut pixmap, &rc, snap.dark_mode, hovered, accent);
                if snap.all_locked {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(230, 57, 70, 255));
                }
                draw_teacher_icon(
                    &mut pixmap,
                    id,
                    &rc,
                    if snap.all_locked { white } else { icon_fg },
                    snap,
                );
            }
            TeacherSidebarSlotId::Demo => {
                let accent = snap
                    .demo_active
                    .then_some((rgba_u8(0, 184, 124, 255), rgba_u8(5, 150, 105, 255)));
                draw_tile(&mut pixmap, &rc, snap.dark_mode, hovered, accent);
                if snap.demo_active {
                    draw_active_indicator(&mut pixmap, &rc, rgba_u8(0, 184, 124, 255));
                }
                draw_teacher_icon(
                    &mut pixmap,
                    id,
                    &rc,
                    if snap.demo_active { white } else { icon_fg },
                    snap,
                );
            }
            TeacherSidebarSlotId::OpenBrowser => {
                draw_tile(&mut pixmap, &rc, snap.dark_mode, hovered, None);
                draw_teacher_icon(&mut pixmap, id, &rc, rgba_u8(0, 119, 230, 255), snap);
            }
            TeacherSidebarSlotId::ToggleCollapse => {
                let col = if hovered {
                    rgba_u8(0, 119, 230, 255)
                } else {
                    rgba_u8(100, 106, 120, 255)
                };
                let cx = (rc.left + rc.right) as f32 * 0.5;
                let cy = (rc.top + rc.bottom) as f32 * 0.5;
                let dir = if snap.collapsed { -1.0 } else { 1.0 };
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 3.0 * dir, cy - 5.0);
                pb.line_to(cx + 3.0 * dir, cy);
                pb.line_to(cx - 3.0 * dir, cy + 5.0);
                if let Some(path) = pb.finish() {
                    let mut paint = Paint::default();
                    paint.set_color(col);
                    paint.anti_alias = true;
                    let stroke = Stroke {
                        width: 2.2,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    };
                    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                }
            }
        }
    }

    Some(pixmap)
}

unsafe fn make_font(height: i32, weight: i32) -> HFONT {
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

unsafe fn paint_teacher_sidebar_hdc(
    target_hdc: HDC,
    width: i32,
    height: i32,
    snap: &TeacherSidebarSnapshot,
) {
    let Some(pixmap) =
        render_teacher_sidebar_pixmap(width.max(12) as u32, height.max(120) as u32, snap)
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
            biHeight: -h,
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
    let f_val = make_font(14, 400);
    let f_lbl = make_font(12, 400);

    if !snap.collapsed {
        let text_primary = if snap.dark_mode {
            COLORREF(0x00F8_F5F4)
        } else {
            COLORREF(0x0026_1E1C)
        };
        let text_white = COLORREF(0x00FF_FFFF);
        for (id, rc) in compute_sidebar_slots(h, w, snap) {
            let (badge_opt, is_light_text) = match id {
                TeacherSidebarSlotId::OpenPanel => (Some(snap.online_count.to_string()), true),
                TeacherSidebarSlotId::HandsQueue => (
                    (snap.raised_hands_count > 0).then(|| snap.raised_hands_count.to_string()),
                    snap.raised_hands_count > 0,
                ),
                TeacherSidebarSlotId::LockAll => (None, snap.all_locked),
                TeacherSidebarSlotId::Demo => (None, snap.demo_active),
                TeacherSidebarSlotId::OpenBrowser => (None, false),
                TeacherSidebarSlotId::ToggleCollapse => continue,
            };
            let color = if is_light_text {
                text_white
            } else {
                text_primary
            };
            SetTextColor(mem_dc, color);
            let old_f = SelectObject(mem_dc, HGDIOBJ(f_val.0));
            if let Some(badge) = badge_opt {
                let mut v_rc = RECT {
                    left: rc.right - 22,
                    top: rc.top + 3,
                    right: rc.right - 3,
                    bottom: rc.top + 19,
                };
                let mut v_buf: Vec<u16> = badge.encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    &mut v_buf,
                    &mut v_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            SelectObject(mem_dc, HGDIOBJ(f_lbl.0));
            if let Some(lbl) = slot_label(id) {
                let mut l_rc = RECT {
                    left: rc.left,
                    top: rc.bottom - 18,
                    right: rc.right,
                    bottom: rc.bottom - 2,
                };
                let mut l_buf: Vec<u16> = lbl.encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    &mut l_buf,
                    &mut l_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            SelectObject(mem_dc, old_f);
        }
    }

    let _ = DeleteObject(HGDIOBJ(f_val.0));
    let _ = DeleteObject(HGDIOBJ(f_lbl.0));
    let _ = BitBlt(target_hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(mem_dc);
}

static SIDEBAR_GUARD_HWND: AtomicIsize = AtomicIsize::new(0);
static SIDEBAR_GUARD_LEFT: AtomicI32 = AtomicI32::new(0);
static ACTIVE_MOVESIZE_HWND: AtomicIsize = AtomicIsize::new(0);
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn guard_hooks() -> &'static Mutex<Vec<isize>> {
    static HOOKS: OnceLock<Mutex<Vec<isize>>> = OnceLock::new();
    HOOKS.get_or_init(|| Mutex::new(Vec::new()))
}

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

fn register_appbar(hwnd: HWND, width: i32) {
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
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut abd);
    }
    SIDEBAR_GUARD_HWND.store(hwnd.0 as isize, Ordering::Release);
    install_guard_hooks();
    position_appbar(hwnd, width);
}

fn position_appbar(hwnd: HWND, width: i32) {
    if hwnd.is_invalid() {
        return;
    }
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

fn unregister_appbar(hwnd: HWND) {
    uninstall_guard_hooks();
    if hwnd.is_invalid() {
        return;
    }
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

fn run_sidebar_thread(shared: Arc<SharedTeacherSidebar>, ready_tx: mpsc::SyncSender<Result<()>>) {
    let class_name: Vec<u16> = "TablicaTeacherSidebar\0".encode_utf16().collect();
    let title: Vec<u16> = "Tablica Nauczyciel Sidebar\0".encode_utf16().collect();
    let hwnd = unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(teacher_sidebar_wnd_proc),
            hInstance: HINSTANCE::default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let sw = GetSystemMetrics(SM_CXSCREEN).max(640);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(480);
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            sw - SIDEBAR_WIDTH_EXPANDED,
            0,
            SIDEBAR_WIDTH_EXPANDED,
            sh,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) if !h.is_invalid() => h,
            Ok(_) => {
                let _ = ready_tx.send(Err(anyhow!("Nieprawidłowy uchwyt okna sidebara")));
                return;
            }
            Err(err) => {
                let _ = ready_tx.send(Err(anyhow!("Błąd tworzenia sidebara: {err}")));
                return;
            }
        }
    };

    shared.hwnd.store(hwnd.0 as isize, Ordering::Release);
    let taskbar_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    WM_TASKBAR_CREATED.store(taskbar_msg, Ordering::Release);
    register_appbar(hwnd, SIDEBAR_WIDTH_EXPANDED);
    let _ = ready_tx.send(Ok(()));

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    shared.hwnd.store(0, Ordering::Release);
}

unsafe extern "system" fn teacher_sidebar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = WM_TASKBAR_CREATED.load(Ordering::Acquire);
    if taskbar_created != 0 && msg == taskbar_created {
        let collapsed = GLOBAL_TEACHER_SIDEBAR
            .get()
            .and_then(|s| s.snap.lock().ok().map(|g| g.collapsed))
            .unwrap_or(false);
        let w = if collapsed {
            SIDEBAR_WIDTH_COLLAPSED
        } else {
            SIDEBAR_WIDTH_EXPANDED
        };
        register_appbar(hwnd, w);
        return LRESULT(0);
    }
    match msg {
        WM_APP_TEACHER_SIDEBAR_SYNC => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_APP_APPBAR_CB => {
            match wparam.0 {
                ABN_FULLSCREENAPP_CODE => {
                    if lparam.0 != 0 {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                }
                ABN_POSCHANGED_CODE => {
                    let collapsed = GLOBAL_TEACHER_SIDEBAR
                        .get()
                        .and_then(|s| s.snap.lock().ok().map(|g| g.collapsed))
                        .unwrap_or(false);
                    let w = if collapsed {
                        SIDEBAR_WIDTH_COLLAPSED
                    } else {
                        SIDEBAR_WIDTH_EXPANDED
                    };
                    position_appbar(hwnd, w);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some(shared) = GLOBAL_TEACHER_SIDEBAR.get() {
                let mut changed = false;
                if let Ok(mut g) = shared.snap.lock() {
                    let slots = compute_sidebar_slots(rc.bottom - rc.top, rc.right - rc.left, &g);
                    let next = hit_test_slot(&slots, x, y);
                    if g.hovered_slot != next {
                        g.hovered_slot = next;
                        changed = true;
                    }
                }
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Some(shared) = GLOBAL_TEACHER_SIDEBAR.get() {
                if let Ok(mut g) = shared.snap.lock() {
                    if g.hovered_slot.is_some() {
                        g.hovered_slot = None;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(shared) = GLOBAL_TEACHER_SIDEBAR.get() {
                let hover = shared
                    .snap
                    .lock()
                    .ok()
                    .and_then(|g| g.hovered_slot)
                    .is_some();
                if let Ok(cur) = LoadCursorW(None, if hover { IDC_HAND } else { IDC_ARROW }) {
                    let _ = SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some(shared) = GLOBAL_TEACHER_SIDEBAR.get() {
                let slot = shared.snap.lock().ok().and_then(|g| {
                    let slots = compute_sidebar_slots(rc.bottom - rc.top, rc.right - rc.left, &g);
                    hit_test_slot(&slots, x, y)
                });
                if let Some(id) = slot {
                    match id {
                        TeacherSidebarSlotId::OpenPanel
                        | TeacherSidebarSlotId::HandsQueue
                        | TeacherSidebarSlotId::Demo => (shared.callbacks.open_app_window)(),
                        TeacherSidebarSlotId::OpenBrowser => (shared.callbacks.open_browser_tab)(),
                        TeacherSidebarSlotId::LockAll => (shared.callbacks.toggle_lock_all)(),
                        TeacherSidebarSlotId::ToggleCollapse => {
                            let collapsed = shared
                                .snap
                                .lock()
                                .ok()
                                .map(|mut g| {
                                    g.collapsed = !g.collapsed;
                                    g.collapsed
                                })
                                .unwrap_or(false);
                            let w = if collapsed {
                                SIDEBAR_WIDTH_COLLAPSED
                            } else {
                                SIDEBAR_WIDTH_EXPANDED
                            };
                            position_appbar(hwnd, w);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                if let Some(shared) = GLOBAL_TEACHER_SIDEBAR.get() {
                    if let Ok(g) = shared.snap.lock() {
                        paint_teacher_sidebar_hdc(hdc, rc.right - rc.left, rc.bottom - rc.top, &g);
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
            unregister_appbar(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snap(collapsed: bool) -> TeacherSidebarSnapshot {
        TeacherSidebarSnapshot {
            dark_mode: false,
            collapsed,
            online_count: 12,
            raised_hands_count: 2,
            all_locked: false,
            demo_active: true,
            ..Default::default()
        }
    }

    #[test]
    fn compute_teacher_sidebar_slots_expanded_and_collapsed() {
        let collapsed = compute_sidebar_slots(768, 16, &sample_snap(true));
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].0, TeacherSidebarSlotId::ToggleCollapse);

        let slots = compute_sidebar_slots(768, 68, &sample_snap(false));
        assert_eq!(slots.len(), 6);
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
                    "Nakładające się sloty: {:?}",
                    (slots[i].0, slots[j].0)
                );
            }
        }
    }

    #[test]
    fn hit_test_teacher_sidebar_matches_lock_all() {
        let slots = compute_sidebar_slots(768, 68, &sample_snap(false));
        let (_, rc) = slots
            .iter()
            .find(|(id, _)| *id == TeacherSidebarSlotId::LockAll)
            .expect("LockAll slot");
        assert_eq!(
            hit_test_slot(&slots, (rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2),
            Some(TeacherSidebarSlotId::LockAll)
        );
        assert_eq!(hit_test_slot(&slots, 1, 1), None);
    }

    #[test]
    fn render_teacher_sidebar_pixmap_non_empty() {
        for dark in [false, true] {
            let mut snap = sample_snap(false);
            snap.dark_mode = dark;
            snap.hovered_slot = Some(TeacherSidebarSlotId::LockAll);
            let pm = render_teacher_sidebar_pixmap(68, 768, &snap).expect("pixmap");
            assert_eq!(pm.width(), 68);
            assert_eq!(pm.height(), 768);
            assert!(pm.data().iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn compute_clamped_window_rect_blocks_teacher_sidebar_overlap() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1212,
            bottom: 720,
        };
        let ok = RECT {
            left: 50,
            top: 50,
            right: 900,
            bottom: 700,
        };
        assert_eq!(compute_clamped_window_rect(ok, work, 1212, true), None);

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

        let overlap = RECT {
            left: 600,
            top: 80,
            right: 1280,
            bottom: 760,
        };
        let clamped = compute_clamped_window_rect(overlap, work, 1212, true).expect("clamped");
        assert_eq!(clamped.right, 1219);
        assert_eq!(clamped.left, 1219 - 680);
        assert_eq!(clamped.bottom, 727);
        assert_eq!(clamped.top, 727 - 680);
    }
}
