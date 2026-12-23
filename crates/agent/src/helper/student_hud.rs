use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tablica_protocol::auth::now_epoch_ms;
use tablica_protocol::model::LessonStepsConfig;
use tokio::sync::Notify;
use tracing::{info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetDC, InvalidateRect, ReleaseDC, RoundRect, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, SetWindowRgn, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SetFocus, TrackMouseEvent, UnregisterHotKey, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadCursorW,
    PostMessageW, PostQuitMessage, PostThreadMessageW, RegisterClassExW, SendMessageW, SetCursor,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, HMENU, HWND_TOPMOST, IDC_ARROW, IDC_HAND, LWA_ALPHA, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_PAINT, WM_QUIT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SETFONT, WM_TIMER,
    WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

const TIMER_ID_HUD: usize = 2;
const HOTKEY_ID_TOGGLE_HAND: i32 = 101;
const VK_H_U32: u32 = 0x48;
const WM_APP_HUD_SYNC: u32 = 0x8002;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const PILL_WIDTH: i32 = 48;
const PILL_HEIGHT: i32 = 48;
const PILL_ALPHA_IDLE: u8 = 195;
const PILL_ALPHA_HOVER: u8 = 242;
const PILL_ALPHA_RAISED: u8 = 248;

const HAND_NOTE_WIDTH: i32 = 324;
const HAND_NOTE_HEIGHT: i32 = 168;
const MAX_HAND_NOTE_CHARS: usize = 180;
const ID_NOTE_EDIT: usize = 1001;
const ID_NOTE_SEND: usize = 1002;
const ID_NOTE_LOWER: usize = 1003;
const ID_NOTE_CLOSE: usize = 1004;

const ES_AUTOHSCROLL_U32: u32 = 0x0080;
const BS_OWNERDRAW_U32: u32 = 0x0000_000B;
const EM_SETLIMITTEXT_MSG: u32 = 0x00C5;
const EM_SETSEL_MSG: u32 = 0x00B1;

const TOAST_WIDTH: i32 = 520;
const TOAST_HEIGHT: i32 = 124;
const MAX_TOAST_CHARS: usize = 280;

const STEPS_PANEL_WIDTH: i32 = 348;
const STEPS_COLLAPSED_WIDTH: i32 = 46;
const STEPS_COLLAPSED_HEIGHT: i32 = 152;
const STEPS_TOP_MARGIN: i32 = 56;
const STEPS_RIGHT_MARGIN: i32 = 14;
const STEPS_HEADER_HEIGHT: i32 = 58;
const STEPS_PROGRESS_HEIGHT: i32 = 4;
const STEPS_FOOTER_HEIGHT: i32 = 28;
const STEPS_ROW_GAP: i32 = 8;

static GLOBAL_HUD_STATE: OnceLock<Arc<HudSharedState>> = OnceLock::new();

struct HudSharedState {
    hand_raised: AtomicBool,
    pill_hovered: AtomicBool,
    hand_queue_pos: AtomicU32,
    hand_queue_total: AtomicU32,
    hand_note: Mutex<String>,
    toast_dirty: AtomicBool,
    toast_expires_ms: AtomicI64,
    toast_message: Mutex<String>,
    steps_dirty: AtomicBool,
    steps_version: AtomicU64,
    steps_collapsed: AtomicBool,
    steps_config: Mutex<LessonStepsConfig>,
    steps_checked: Mutex<Vec<bool>>,
    steps_hover_idx: AtomicIsize,
    pill_hwnd: Mutex<Option<isize>>,
    hand_note_hwnd: Mutex<Option<isize>>,
    hand_note_edit_hwnd: Mutex<Option<isize>>,
    chat_pill_hwnd: Mutex<Option<isize>>,
    mod_pill_hwnd: Mutex<Option<isize>>,
    guide_pill_hwnd: Mutex<Option<isize>>,
    submit_pill_hwnd: Mutex<Option<isize>>,
    timer_hwnd: Mutex<Option<isize>>,
    toast_hwnd: Mutex<Option<isize>>,
    steps_hwnd: Mutex<Option<isize>>,
    sidebar_hwnd: Mutex<Option<isize>>,
    sidebar_collapsed: AtomicBool,
    sidebar_hovered: Mutex<Option<crate::helper::student_sidebar::SidebarSlotId>>,
    sidebar_pressed: Mutex<Option<crate::helper::student_sidebar::SidebarSlotId>>,
    telemetry_notify: Mutex<Option<Arc<Notify>>>,
    is_moderator: AtomicBool,
    moderator_url: Mutex<Option<String>>,
    chat_available: AtomicBool,
    chat_unread: AtomicU32,
    chat_open_cb: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    guide_open_cb: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    submit_open_cb: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    timer_active: AtomicBool,
    timer_paused: AtomicBool,
    timer_ends_at_ms: AtomicI64,
    timer_remaining_secs: AtomicU32,
    timer_total_secs: AtomicU32,
    timer_user_moved: AtomicBool,
    timer_label: Mutex<String>,
    timer_dirty: AtomicBool,
}

impl HudSharedState {
    fn new() -> Self {
        Self {
            hand_raised: AtomicBool::new(false),
            pill_hovered: AtomicBool::new(false),
            hand_queue_pos: AtomicU32::new(0),
            hand_queue_total: AtomicU32::new(0),
            hand_note: Mutex::new(String::new()),
            toast_dirty: AtomicBool::new(false),
            toast_expires_ms: AtomicI64::new(0),
            toast_message: Mutex::new(String::new()),
            steps_dirty: AtomicBool::new(false),
            steps_version: AtomicU64::new(1),
            steps_collapsed: AtomicBool::new(true),
            steps_config: Mutex::new(LessonStepsConfig::default()),
            steps_checked: Mutex::new(Vec::new()),
            steps_hover_idx: AtomicIsize::new(-1),
            pill_hwnd: Mutex::new(None),
            hand_note_hwnd: Mutex::new(None),
            hand_note_edit_hwnd: Mutex::new(None),
            chat_pill_hwnd: Mutex::new(None),
            mod_pill_hwnd: Mutex::new(None),
            guide_pill_hwnd: Mutex::new(None),
            submit_pill_hwnd: Mutex::new(None),
            timer_hwnd: Mutex::new(None),
            toast_hwnd: Mutex::new(None),
            steps_hwnd: Mutex::new(None),
            sidebar_hwnd: Mutex::new(None),
            sidebar_collapsed: AtomicBool::new(false),
            sidebar_hovered: Mutex::new(None),
            sidebar_pressed: Mutex::new(None),
            telemetry_notify: Mutex::new(None),
            is_moderator: AtomicBool::new(false),
            moderator_url: Mutex::new(None),
            chat_available: AtomicBool::new(false),
            chat_unread: AtomicU32::new(0),
            chat_open_cb: Mutex::new(None),
            guide_open_cb: Mutex::new(None),
            submit_open_cb: Mutex::new(None),
            timer_active: AtomicBool::new(false),
            timer_paused: AtomicBool::new(false),
            timer_ends_at_ms: AtomicI64::new(0),
            timer_remaining_secs: AtomicU32::new(0),
            timer_total_secs: AtomicU32::new(0),
            timer_user_moved: AtomicBool::new(false),
            timer_label: Mutex::new(String::new()),
            timer_dirty: AtomicBool::new(false),
        }
    }

    fn toggle_checked_step(&self, idx: usize) -> bool {
        let mut next = false;
        if let Ok(mut guard) = self.steps_checked.lock() {
            if idx < guard.len() {
                guard[idx] = !guard[idx];
                next = guard[idx];
            }
        }
        self.notify_telemetry();
        next
    }

    fn toggle_hand(&self) -> bool {
        let prev = self.hand_raised.fetch_xor(true, Ordering::SeqCst);
        let next = !prev;
        if !next {
            self.clear_hand_metadata();
        }
        info!(
            hand_raised = next,
            "Uczeń przełączył stan 'Podnieś rękę' na pulpicie"
        );
        self.notify_telemetry();
        next
    }

    fn clear_hand_metadata(&self) {
        self.hand_queue_pos.store(0, Ordering::SeqCst);
        self.hand_queue_total.store(0, Ordering::SeqCst);
        if let Ok(mut guard) = self.hand_note.lock() {
            guard.clear();
        }
    }

    fn notify_telemetry(&self) {
        if let Ok(guard) = self.telemetry_notify.lock() {
            if let Some(ref notify) = *guard {
                notify.notify_one();
            }
        }
    }
}

#[derive(Default)]
struct HudFontPack {
    pill_normal: HFONT,
    pill_bold: HFONT,
    pill_badge: HFONT,
    toast_header: HFONT,
    toast_body: HFONT,
    toast_footer: HFONT,
    steps_title: HFONT,
    steps_subtitle: HFONT,
    steps_badge: HFONT,
    steps_item: HFONT,
    steps_item_bold: HFONT,
    steps_item_strike: HFONT,
    steps_footer: HFONT,
    steps_mem_dc: HDC,
    steps_back_bmp: HBITMAP,
    steps_old_bmp: HGDIOBJ,
    steps_buf_w: i32,
    steps_buf_h: i32,
    cached_steps_layout: Option<((u64, i32, i32), StepsLayout)>,
}

impl HudFontPack {
    unsafe fn make_font(face: &[u16], height: i32, weight: i32) -> HFONT {
        Self::make_font_styled(face, height, weight, false)
    }

    unsafe fn make_font_styled(face: &[u16], height: i32, weight: i32, strikeout: bool) -> HFONT {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            u32::from(strikeout),
            1,
            0,
            0,
            5,
            0,
            PCWSTR(face.as_ptr()),
        )
    }

    unsafe fn ensure_fonts(&mut self) {
        if !self.pill_normal.is_invalid() {
            return;
        }
        let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        let emoji_face: Vec<u16> = "Segoe UI Emoji\0".encode_utf16().collect();
        self.pill_normal = Self::make_font(&emoji_face, 24, 400);
        self.pill_bold = Self::make_font(&emoji_face, 24, 600);
        self.pill_badge = Self::make_font(&face, 12, 700);
        self.toast_header = Self::make_font(&face, 14, 700);
        self.toast_body = Self::make_font(&face, 19, 600);
        self.toast_footer = Self::make_font(&face, 12, 400);
        self.steps_title = Self::make_font(&face, 16, 700);
        self.steps_subtitle = Self::make_font(&face, 12, 600);
        self.steps_badge = Self::make_font(&face, 13, 700);
        self.steps_item = Self::make_font(&face, 15, 400);
        self.steps_item_bold = Self::make_font(&face, 15, 700);
        self.steps_item_strike = Self::make_font_styled(&face, 15, 400, true);
        self.steps_footer = Self::make_font(&face, 12, 500);
    }

    unsafe fn ensure_steps_back_buffer(&mut self, hdc: HDC, w: i32, h: i32) -> bool {
        if !self.steps_mem_dc.is_invalid()
            && !self.steps_back_bmp.is_invalid()
            && self.steps_buf_w == w
            && self.steps_buf_h == h
        {
            return true;
        }
        self.release_steps_back_buffer();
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
        self.steps_mem_dc = mem_dc;
        self.steps_back_bmp = bmp;
        self.steps_old_bmp = old_bmp;
        self.steps_buf_w = w;
        self.steps_buf_h = h;
        true
    }

    unsafe fn release_steps_back_buffer(&mut self) {
        if !self.steps_mem_dc.is_invalid() {
            if !self.steps_old_bmp.is_invalid() {
                let _ = SelectObject(self.steps_mem_dc, self.steps_old_bmp);
            }
            if !self.steps_back_bmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.steps_back_bmp.0));
            }
            let _ = DeleteDC(self.steps_mem_dc);
        } else if !self.steps_back_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(self.steps_back_bmp.0));
        }
        self.steps_mem_dc = HDC::default();
        self.steps_back_bmp = HBITMAP::default();
        self.steps_old_bmp = HGDIOBJ::default();
        self.steps_buf_w = 0;
        self.steps_buf_h = 0;
        self.cached_steps_layout = None;
    }

    unsafe fn release_all(&mut self) {
        self.release_steps_back_buffer();
        for font in [
            &mut self.pill_normal,
            &mut self.pill_bold,
            &mut self.pill_badge,
            &mut self.toast_header,
            &mut self.toast_body,
            &mut self.toast_footer,
            &mut self.steps_title,
            &mut self.steps_subtitle,
            &mut self.steps_badge,
            &mut self.steps_item,
            &mut self.steps_item_bold,
            &mut self.steps_item_strike,
            &mut self.steps_footer,
        ] {
            if !font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(font.0));
                *font = HFONT::default();
            }
        }
    }
}

thread_local! {
    static HUD_GDI_CACHE: RefCell<HudFontPack> = RefCell::new(HudFontPack::default());
}

/// Oblicza pozycję pływającej miniaturki „Podnieś rękę” w prawym dolnym rogu nad paskiem zadań.
pub fn compute_pill_rect(screen_w: i32, screen_h: i32) -> (i32, i32, i32, i32) {
    let w = PILL_WIDTH;
    let h = PILL_HEIGHT;
    let x = (screen_w - w - 16).max(8);
    let y = (screen_h - h - 96).max(8);
    (x, y, w, h)
}

/// Oblicza pozycję minimalistycznego okienka opisu problemu tuż nad miniaturką „Podnieś rękę”.
pub fn compute_hand_note_rect(screen_w: i32, screen_h: i32) -> (i32, i32, i32, i32) {
    let w = HAND_NOTE_WIDTH.min((screen_w - 24).max(240));
    let h = HAND_NOTE_HEIGHT;
    let (_px, py, _pw, _ph) = compute_pill_rect(screen_w, screen_h);
    let x = (screen_w - w - 16).max(8);
    let y = (py - h - 10).max(8);
    (x, y, w, h)
}

unsafe fn apply_pill_opacity(hwnd: HWND, raised: bool, hovered: bool) {
    let alpha = if raised {
        PILL_ALPHA_RAISED
    } else if hovered {
        PILL_ALPHA_HOVER
    } else {
        PILL_ALPHA_IDLE
    };
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
}

/// Oblicza pozycję dyskretnego banera wiadomości od nauczyciela na górze ekranu.
pub fn compute_toast_rect(screen_w: i32, _screen_h: i32) -> (i32, i32, i32, i32) {
    let w = TOAST_WIDTH.min((screen_w - 32).max(260));
    let h = TOAST_HEIGHT;
    let x = ((screen_w - w) / 2).max(8);
    let y = 24;
    (x, y, w, h)
}

/// Oblicza pozycję i wymiary pływającego minutnika lekcyjnego na górnym środku ekranu.
pub fn compute_timer_rect(screen_w: i32, _screen_h: i32) -> (i32, i32, i32, i32) {
    let w = 244.min((screen_w - 24).max(160));
    let h = 46;
    let x = ((screen_w - w) / 2).max(8);
    let y = 12;
    (x, y, w, h)
}

/// Formatuje sekundy jako `MM:SS` dla wyświetlacza minutnika w HUD.
pub fn format_timer_mmss(secs: u32) -> String {
    let clamped = secs.min(5999);
    let mins = clamped / 60;
    let rem = clamped % 60;
    format!("{mins:02}:{rem:02}")
}

/// Oblicza pozycję i wymiary pływającego panelu instrukcji „krok po kroku” po prawej stronie ekranu ucznia.
pub fn compute_steps_panel_rect(
    screen_w: i32,
    screen_h: i32,
    desired_height: i32,
    collapsed: bool,
) -> (i32, i32, i32, i32) {
    if collapsed {
        let w = STEPS_COLLAPSED_WIDTH;
        let h = STEPS_COLLAPSED_HEIGHT.min((screen_h - 140).max(96));
        let x = (screen_w - w).max(0);
        let y = 112.min((screen_h - h - 72).max(16));
        return (x, y, w, h);
    }
    let max_h = (screen_h - STEPS_TOP_MARGIN - 96).max(160);
    let w = STEPS_PANEL_WIDTH.min((screen_w - 32).max(240));
    let h = desired_height.clamp(140, max_h);
    let x = (screen_w - w - STEPS_RIGHT_MARGIN).max(8);
    let y = STEPS_TOP_MARGIN.min((screen_h - h - 72).max(12));
    (x, y, w, h)
}

/// Normalizuje treść i czas wyświetlania wiadomości od nauczyciela.
pub fn sanitize_toast_input(message: &str, duration_secs: u32) -> (String, u32) {
    let filtered: String = message.chars().filter(|c| *c != '\0').collect();
    let clean: String = filtered.trim().chars().take(MAX_TOAST_CHARS).collect();
    let clamped_secs = if duration_secs == 0 {
        10
    } else {
        duration_secs.clamp(3, 120)
    };
    (clean, clamped_secs)
}

/// Kontroler lekkiego HUD-u ucznia: pływająca pastylka „✋ Podnieś rękę” (`Ctrl+Alt+H`),
/// dyskretny baner wiadomości oraz panel kroków po prawej stronie ekranu (`WS_EX_NOACTIVATE`).
pub struct StudentHudController {
    state: Arc<HudSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentHudController {
    pub fn spawn(telemetry_notify: Arc<Notify>) -> Self {
        let state = GLOBAL_HUD_STATE
            .get_or_init(|| Arc::new(HudSharedState::new()))
            .clone();

        if let Ok(mut guard) = state.telemetry_notify.lock() {
            *guard = Some(telemetry_notify);
        }

        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
        let thread_state = state.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-student-hud".to_string())
            .spawn(move || {
                run_win32_hud_loop(thread_state, tid_tx);
            })
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    pub fn is_hand_raised(&self) -> bool {
        self.state.hand_raised.load(Ordering::SeqCst)
    }

    pub fn hand_note(&self) -> String {
        self.state
            .hand_note
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_hand_raised(&self, raised: bool) {
        let prev = self.state.hand_raised.swap(raised, Ordering::SeqCst);
        if !raised {
            self.state.clear_hand_metadata();
        }
        if prev != raised {
            self.state.notify_telemetry();
        }
        self.notify_windows_sync();
    }

    pub fn set_hand_queue_status(&self, position: Option<u32>, total: u32) {
        self.state
            .hand_queue_pos
            .store(position.unwrap_or(0), Ordering::SeqCst);
        self.state.hand_queue_total.store(total, Ordering::SeqCst);
        self.notify_windows_sync();
    }

    pub fn set_chat_open_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.state.chat_open_cb.lock() {
            *guard = Some(cb);
        }
    }

    pub fn set_guide_open_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.state.guide_open_cb.lock() {
            *guard = Some(cb);
        }
    }

    pub fn set_submit_open_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.state.submit_open_cb.lock() {
            *guard = Some(cb);
        }
    }

    /// Ustawia lub zatrzymuje minutnik lekcyjny na ekranie ucznia (odliczany względem lokalnego zegara).
    pub fn set_lesson_timer(&self, active: bool, label: String, remaining_secs: u32, paused: bool) {
        let clamped_secs = remaining_secs.min(5400);
        let was_active = self.state.timer_active.load(Ordering::SeqCst);
        let clean_label: String = label
            .chars()
            .filter(|c| !c.is_control() && *c != '\0')
            .take(64)
            .collect::<String>()
            .trim()
            .to_string();
        if let Ok(mut g) = self.state.timer_label.lock() {
            *g = clean_label;
        }
        if !active {
            self.state.timer_total_secs.store(0, Ordering::SeqCst);
            self.state.timer_user_moved.store(false, Ordering::SeqCst);
        } else {
            let prev_total = self.state.timer_total_secs.load(Ordering::SeqCst);
            if !was_active || clamped_secs > prev_total {
                self.state
                    .timer_total_secs
                    .store(clamped_secs.max(1), Ordering::SeqCst);
            }
        }
        self.state
            .timer_remaining_secs
            .store(clamped_secs, Ordering::SeqCst);
        self.state.timer_paused.store(paused, Ordering::SeqCst);
        let ends_at = if active && !paused {
            now_epoch_ms().saturating_add(i64::from(clamped_secs) * 1000)
        } else {
            0
        };
        self.state.timer_ends_at_ms.store(ends_at, Ordering::SeqCst);
        self.state
            .timer_active
            .store(active && (paused || clamped_secs > 0), Ordering::SeqCst);
        self.state.timer_dirty.store(true, Ordering::SeqCst);
        self.notify_windows_sync();
    }

    pub fn set_chat_status(&self, available: bool, unread: u32) {
        self.state.chat_available.store(available, Ordering::SeqCst);
        self.state.chat_unread.store(unread, Ordering::SeqCst);
        self.notify_windows_sync();
    }

    pub fn set_moderator_status(&self, active: bool, panel_url: Option<String>, open_now: bool) {
        let was_active = self.state.is_moderator.swap(active, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.moderator_url.lock() {
            *guard = if active { panel_url.clone() } else { None };
        }
        if active && (!was_active || open_now) {
            self.show_message(
                "Masz rolę Moderatora — kliknij niebieski przycisk MOD, aby pomóc innym uczniom.",
                10,
            );
            if open_now {
                if let Some(url) = panel_url {
                    tokio::task::spawn_blocking(move || {
                        if let Err(err) = crate::helper::user_ops::launch_user_target("url", &url) {
                            warn!(error = %err, "Nie udało się automatycznie otworzyć panelu Moderatora");
                        }
                    });
                }
            }
        } else if !active && was_active {
            self.show_message("Rola Moderatora została zakończona przez nauczyciela.", 6);
        }
        self.notify_windows_sync();
    }

    pub fn show_message(&self, message: &str, duration_secs: u32) {
        let (clean, secs) = sanitize_toast_input(message, duration_secs);
        if clean.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.state.toast_message.lock() {
            *guard = clean;
        }
        let expires = now_epoch_ms().saturating_add(i64::from(secs) * 1000);
        self.state.toast_expires_ms.store(expires, Ordering::SeqCst);
        self.state.toast_dirty.store(true, Ordering::SeqCst);
        self.notify_windows_sync();
    }

    pub fn set_lesson_steps(&self, config: LessonStepsConfig) {
        let clean = config.sanitized();
        let (was_active, prev_steps) = self
            .state
            .steps_config
            .lock()
            .map(|g| (g.active, g.steps.clone()))
            .unwrap_or((false, Vec::new()));
        if !was_active || !clean.active {
            self.state.steps_collapsed.store(false, Ordering::SeqCst);
        }
        if let Ok(mut checked_guard) = self.state.steps_checked.lock() {
            *checked_guard = sync_checked_steps_for_update(&prev_steps, &checked_guard, &clean);
        }
        self.state.steps_hover_idx.store(-1, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.steps_config.lock() {
            *guard = clean;
        }
        self.state.steps_version.fetch_add(1, Ordering::SeqCst);
        self.state.steps_dirty.store(true, Ordering::SeqCst);
        self.state.notify_telemetry();
        self.notify_windows_sync();
    }

    /// Zwraca bieżący postęp odhaczonych kroków `(ukończone, wszystkie, maska_bitowa)` lub `(0, 0, 0)` gdy instrukcja jest ukryta.
    pub fn steps_progress_with_mask(&self) -> (u16, u16, u32) {
        let total = self
            .state
            .steps_config
            .lock()
            .map(|g| if g.active { g.steps.len() } else { 0 })
            .unwrap_or(0);
        if total == 0 {
            return (0, 0, 0);
        }
        let mut done = 0usize;
        let mut mask = 0u32;
        if let Ok(g) = self.state.steps_checked.lock() {
            for (idx, &checked) in g.iter().take(total).enumerate() {
                if checked {
                    done += 1;
                    if idx < 20 {
                        mask |= 1u32 << idx;
                    }
                }
            }
        }
        (
            u16::try_from(done).unwrap_or(u16::MAX),
            u16::try_from(total).unwrap_or(u16::MAX),
            mask,
        )
    }

    /// Zwraca bieżący postęp odhaczonych kroków `(ukończone, wszystkie)` lub `(0, 0)` gdy instrukcja jest ukryta.
    #[cfg(test)]
    pub fn steps_progress(&self) -> (u16, u16) {
        let (done, total, _) = self.steps_progress_with_mask();
        (done, total)
    }

    fn notify_windows_sync(&self) {
        if let Ok(guard) = self.state.pill_hwnd.lock() {
            if let Some(raw) = *guard {
                let hwnd = HWND(raw as *mut _);
                // SAFETY: `hwnd` należy do naszego wątku HUD i obsługuje `WM_APP_HUD_SYNC`.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_APP_HUD_SYNC, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentHudController {
    fn drop(&mut self) {
        self.state.hand_raised.store(false, Ordering::SeqCst);
        self.state.clear_hand_metadata();
        self.state.toast_expires_ms.store(0, Ordering::SeqCst);
        self.state.toast_dirty.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.steps_config.lock() {
            *guard = LessonStepsConfig::default();
        }
        self.state.steps_dirty.store(false, Ordering::SeqCst);
        if self.thread_id != 0 {
            // SAFETY: Wysyła `WM_QUIT` do wątku HUD w celu czystego wyrejestrowania skrótu i zamknięcia okien.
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
    // SAFETY: `GetSystemMetrics` zwraca wymiary głównego ekranu.
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let h = GetSystemMetrics(SM_CYSCREEN).max(480);
        (w, h)
    }
}

fn run_win32_hud_loop(state: Arc<HudSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    // SAFETY: `GetCurrentThreadId` zwraca identyfikator bieżącego wątku Win32.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let pill_class: Vec<u16> = "TablicaHandPillWnd\0".encode_utf16().collect();
    let pill_title: Vec<u16> = "Tablica Podnieś Rękę\0".encode_utf16().collect();
    let toast_class: Vec<u16> = "TablicaMessageToastWnd\0".encode_utf16().collect();
    let toast_title: Vec<u16> = "Tablica Wiadomość\0".encode_utf16().collect();
    let steps_class: Vec<u16> = "TablicaStepsPanelWnd\0".encode_utf16().collect();
    let steps_title: Vec<u16> = "Tablica Zadanie Krok po Kroku\0".encode_utf16().collect();
    let chat_pill_class: Vec<u16> = "TablicaChatPillWnd\0".encode_utf16().collect();
    let chat_pill_title: Vec<u16> = "Tablica Czat Pomocy\0".encode_utf16().collect();
    let mod_pill_class: Vec<u16> = "TablicaModPillWnd\0".encode_utf16().collect();
    let mod_pill_title: Vec<u16> = "Tablica Panel Moderatora\0".encode_utf16().collect();
    let guide_pill_class: Vec<u16> = "TablicaGuidePillWnd\0".encode_utf16().collect();
    let guide_pill_title: Vec<u16> = "Tablica Pomocnik Ucznia\0".encode_utf16().collect();
    let submit_pill_class: Vec<u16> = "TablicaSubmitPillWnd\0".encode_utf16().collect();
    let submit_pill_title: Vec<u16> = "Tablica Oddaj Pracę\0".encode_utf16().collect();
    let timer_class: Vec<u16> = "TablicaLessonTimerWnd\0".encode_utf16().collect();
    let timer_title: Vec<u16> = "Tablica Minutnik\0".encode_utf16().collect();
    let hand_note_class: Vec<u16> = "TablicaHandNoteWnd\0".encode_utf16().collect();
    let hand_note_title: Vec<u16> = "Tablica Opis Problemu\0".encode_utf16().collect();

    let wc_pill = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(pill_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(pill_class.as_ptr()),
        ..Default::default()
    };

    let wc_hand_note = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(hand_note_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(hand_note_class.as_ptr()),
        ..Default::default()
    };

    let wc_chat_pill = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(chat_pill_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(chat_pill_class.as_ptr()),
        ..Default::default()
    };

    let wc_mod_pill = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(mod_pill_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(mod_pill_class.as_ptr()),
        ..Default::default()
    };

    let wc_guide_pill = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(guide_pill_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(guide_pill_class.as_ptr()),
        ..Default::default()
    };

    let wc_submit_pill = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(submit_pill_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(submit_pill_class.as_ptr()),
        ..Default::default()
    };

    let wc_timer = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(timer_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(timer_class.as_ptr()),
        ..Default::default()
    };

    let wc_toast = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(toast_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(toast_class.as_ptr()),
        ..Default::default()
    };

    let wc_steps = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(steps_wnd_proc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(steps_class.as_ptr()),
        ..Default::default()
    };

    let (sw, sh) = get_primary_screen_size();
    let (px, py, pw, ph) = compute_pill_rect(sw, sh);
    let (nx, ny, nw, nh) = compute_hand_note_rect(sw, sh);
    let (tx, ty, tw, th) = compute_toast_rect(sw, sh);
    let (tm_x, tm_y, tm_w, tm_h) = compute_timer_rect(sw, sh);
    let (sx, sy, sw_panel, sh_panel) = compute_steps_panel_rect(sw, sh, 280, false);

    // SAFETY: Rejestrujemy klasy okien i tworzymy okna `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
    let (
        pill_hwnd,
        note_hwnd,
        note_edit_hwnd,
        chat_pill_hwnd,
        mod_pill_hwnd,
        guide_pill_hwnd,
        submit_pill_hwnd,
        timer_hwnd,
        toast_hwnd,
        steps_hwnd,
    ) = unsafe {
        HUD_GDI_CACHE.with(|cell| cell.borrow_mut().ensure_fonts());
        RegisterClassExW(&wc_pill);
        RegisterClassExW(&wc_hand_note);
        RegisterClassExW(&wc_chat_pill);
        RegisterClassExW(&wc_mod_pill);
        RegisterClassExW(&wc_guide_pill);
        RegisterClassExW(&wc_submit_pill);
        RegisterClassExW(&wc_timer);
        RegisterClassExW(&wc_toast);
        RegisterClassExW(&wc_steps);

        let p_hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(pill_class.as_ptr()),
            PCWSTR(pill_title.as_ptr()),
            WS_POPUP,
            px,
            py,
            pw,
            ph,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna pastylki 'Podnieś rękę'");
                return;
            }
        };

        let rgn = CreateRoundRectRgn(
            0,
            0,
            pw + 1,
            ph + 1,
            crate::helper::ui_theme::HUD_PILL_RADIUS,
            crate::helper::ui_theme::HUD_PILL_RADIUS,
        );
        if !rgn.is_invalid() && SetWindowRgn(p_hwnd, rgn, true) == 0 {
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
        apply_pill_opacity(
            p_hwnd,
            state.hand_raised.load(Ordering::SeqCst),
            state.pill_hovered.load(Ordering::SeqCst),
        );

        let t_hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(toast_class.as_ptr()),
            PCWSTR(toast_title.as_ptr()),
            WS_POPUP,
            tx,
            ty,
            tw,
            th,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna powiadomień nauczyciela");
                let _ = DestroyWindow(p_hwnd);
                return;
            }
        };

        let s_hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(steps_class.as_ptr()),
            PCWSTR(steps_title.as_ptr()),
            WS_POPUP,
            sx,
            sy,
            sw_panel,
            sh_panel,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć panelu kroków lekcji");
                let _ = DestroyWindow(t_hwnd);
                let _ = DestroyWindow(p_hwnd);
                return;
            }
        };

        let cp_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(chat_pill_class.as_ptr()),
            PCWSTR(chat_pill_title.as_ptr()),
            WS_POPUP,
            (px - 56).max(8),
            py,
            PILL_WIDTH,
            PILL_HEIGHT,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !cp_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(
                0,
                0,
                PILL_WIDTH + 1,
                PILL_HEIGHT + 1,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
            );
            if !rgn.is_invalid() && SetWindowRgn(cp_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
            let _ = SetLayeredWindowAttributes(cp_hwnd, COLORREF(0), PILL_ALPHA_HOVER, LWA_ALPHA);
        }

        let mp_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(mod_pill_class.as_ptr()),
            PCWSTR(mod_pill_title.as_ptr()),
            WS_POPUP,
            (px - 118).max(8),
            py,
            54,
            PILL_HEIGHT,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !mp_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(
                0,
                0,
                55,
                PILL_HEIGHT + 1,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
            );
            if !rgn.is_invalid() && SetWindowRgn(mp_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
            let _ = SetLayeredWindowAttributes(mp_hwnd, COLORREF(0), PILL_ALPHA_RAISED, LWA_ALPHA);
        }

        let gp_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(guide_pill_class.as_ptr()),
            PCWSTR(guide_pill_title.as_ptr()),
            WS_POPUP,
            (px - 52).max(8),
            py,
            PILL_WIDTH,
            PILL_HEIGHT,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !gp_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(
                0,
                0,
                PILL_WIDTH + 1,
                PILL_HEIGHT + 1,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
            );
            if !rgn.is_invalid() && SetWindowRgn(gp_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
            let _ = SetLayeredWindowAttributes(gp_hwnd, COLORREF(0), PILL_ALPHA_HOVER, LWA_ALPHA);
        }

        let sp_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(submit_pill_class.as_ptr()),
            PCWSTR(submit_pill_title.as_ptr()),
            WS_POPUP,
            (px - 104).max(8),
            py,
            PILL_WIDTH,
            PILL_HEIGHT,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !sp_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(
                0,
                0,
                PILL_WIDTH + 1,
                PILL_HEIGHT + 1,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
                crate::helper::ui_theme::HUD_PILL_RADIUS,
            );
            if !rgn.is_invalid() && SetWindowRgn(sp_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
            let _ = SetLayeredWindowAttributes(sp_hwnd, COLORREF(0), PILL_ALPHA_HOVER, LWA_ALPHA);
        }

        let tm_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(timer_class.as_ptr()),
            PCWSTR(timer_title.as_ptr()),
            WS_POPUP,
            tm_x,
            tm_y,
            tm_w,
            tm_h,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !tm_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(0, 0, tm_w + 1, tm_h + 1, 16, 16);
            if !rgn.is_invalid() && SetWindowRgn(tm_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
        }

        let hn_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(hand_note_class.as_ptr()),
            PCWSTR(hand_note_title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            nx,
            ny,
            nw,
            nh,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();

        let mut hn_edit = HWND::default();
        if !hn_hwnd.is_invalid() {
            let rgn = CreateRoundRectRgn(0, 0, nw + 1, nh + 1, 14, 14);
            if !rgn.is_invalid() && SetWindowRgn(hn_hwnd, rgn, true) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
            let ui_font = HUD_GDI_CACHE.with(|cell| {
                let mut c = cell.borrow_mut();
                c.ensure_fonts();
                c.steps_item
            });
            let edit_cls: Vec<u16> = "EDIT\0".encode_utf16().collect();
            let empty_txt: Vec<u16> = "\0".encode_utf16().collect();
            let btn_cls: Vec<u16> = "BUTTON\0".encode_utf16().collect();
            let send_txt: Vec<u16> = "Wyślij\0".encode_utf16().collect();
            let lower_txt: Vec<u16> = "Opuść rękę\0".encode_utf16().collect();
            let close_txt: Vec<u16> = "×\0".encode_utf16().collect();

            hn_edit = CreateWindowExW(
                Default::default(),
                PCWSTR(edit_cls.as_ptr()),
                PCWSTR(empty_txt.as_ptr()),
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL_U32,
                ),
                12,
                78,
                nw - 24,
                28,
                hn_hwnd,
                HMENU(ID_NOTE_EDIT as *mut _),
                None,
                None,
            )
            .unwrap_or_default();

            if !hn_edit.is_invalid() {
                let _ = SendMessageW(hn_edit, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
                let _ = SendMessageW(
                    hn_edit,
                    EM_SETLIMITTEXT_MSG,
                    WPARAM(MAX_HAND_NOTE_CHARS),
                    LPARAM(0),
                );
            }

            let btn_send = CreateWindowExW(
                Default::default(),
                PCWSTR(btn_cls.as_ptr()),
                PCWSTR(send_txt.as_ptr()),
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_U32,
                ),
                nw - 102,
                118,
                90,
                32,
                hn_hwnd,
                HMENU(ID_NOTE_SEND as *mut _),
                None,
                None,
            )
            .unwrap_or_default();
            if !btn_send.is_invalid() {
                let _ = SendMessageW(btn_send, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
            }

            let btn_lower = CreateWindowExW(
                Default::default(),
                PCWSTR(btn_cls.as_ptr()),
                PCWSTR(lower_txt.as_ptr()),
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_OWNERDRAW_U32,
                ),
                12,
                118,
                104,
                32,
                hn_hwnd,
                HMENU(ID_NOTE_LOWER as *mut _),
                None,
                None,
            )
            .unwrap_or_default();
            if !btn_lower.is_invalid() {
                let _ = SendMessageW(btn_lower, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
            }

            let btn_close = CreateWindowExW(
                Default::default(),
                PCWSTR(btn_cls.as_ptr()),
                PCWSTR(close_txt.as_ptr()),
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | BS_OWNERDRAW_U32,
                ),
                nw - 30,
                8,
                22,
                22,
                hn_hwnd,
                HMENU(ID_NOTE_CLOSE as *mut _),
                None,
                None,
            )
            .unwrap_or_default();
            if !btn_close.is_invalid() {
                let _ = SendMessageW(btn_close, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
            }
        }

        (
            p_hwnd, hn_hwnd, hn_edit, cp_hwnd, mp_hwnd, gp_hwnd, sp_hwnd, tm_hwnd, t_hwnd, s_hwnd,
        )
    };

    if let Ok(mut guard) = state.pill_hwnd.lock() {
        *guard = Some(pill_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.hand_note_hwnd.lock() {
        *guard = (!note_hwnd.is_invalid()).then_some(note_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.hand_note_edit_hwnd.lock() {
        *guard = (!note_edit_hwnd.is_invalid()).then_some(note_edit_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.chat_pill_hwnd.lock() {
        *guard = (!chat_pill_hwnd.is_invalid()).then_some(chat_pill_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.mod_pill_hwnd.lock() {
        *guard = (!mod_pill_hwnd.is_invalid()).then_some(mod_pill_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.guide_pill_hwnd.lock() {
        *guard = (!guide_pill_hwnd.is_invalid()).then_some(guide_pill_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.submit_pill_hwnd.lock() {
        *guard = (!submit_pill_hwnd.is_invalid()).then_some(submit_pill_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.timer_hwnd.lock() {
        *guard = (!timer_hwnd.is_invalid()).then_some(timer_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.toast_hwnd.lock() {
        *guard = Some(toast_hwnd.0 as isize);
    }
    if let Ok(mut guard) = state.steps_hwnd.lock() {
        *guard = Some(steps_hwnd.0 as isize);
    }

    let sidebar_hwnd = create_sidebar_window();
    if let Ok(mut guard) = state.sidebar_hwnd.lock() {
        *guard = (!sidebar_hwnd.is_invalid()).then_some(sidebar_hwnd.0 as isize);
    }

    // SAFETY: Zarejestruj natywny dokowany AppBar po prawej stronie i skrót `Ctrl+Alt+H`.
    // Starsze pływające pigułki pozostają ukryte (zastępuje je sidebar).
    unsafe {
        if !sidebar_hwnd.is_invalid() {
            let w = crate::helper::student_sidebar::scaled_sidebar_width(
                sidebar_hwnd,
                state.sidebar_collapsed.load(Ordering::SeqCst),
            );
            crate::helper::student_sidebar::register_appbar(sidebar_hwnd, w);
            let _ = InvalidateRect(sidebar_hwnd, None, false);
        }
        let _ = ShowWindow(pill_hwnd, SW_HIDE);
        if !guide_pill_hwnd.is_invalid() {
            let _ = ShowWindow(guide_pill_hwnd, SW_HIDE);
        }
        if !submit_pill_hwnd.is_invalid() {
            let _ = ShowWindow(submit_pill_hwnd, SW_HIDE);
        }
        let hotkey_hwnd = if !sidebar_hwnd.is_invalid() {
            sidebar_hwnd
        } else {
            pill_hwnd
        };
        let _ = RegisterHotKey(
            hotkey_hwnd,
            HOTKEY_ID_TOGGLE_HAND,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_H_U32,
        );
    }

    let mut loop_state = HudLoopState {
        last_hand: state.hand_raised.load(Ordering::SeqCst),
        last_queue_pos: state.hand_queue_pos.load(Ordering::SeqCst),
        last_queue_total: state.hand_queue_total.load(Ordering::SeqCst),
        toast_visible: false,
        hud_tick_active: false,
        timer_visible: false,
        steps_visible: false,
        chat_pill_visible: false,
        mod_pill_visible: false,
    };
    let mut msg = MSG::default();

    // SAFETY: Pętla komunikatów Win32 działa do otrzymania `WM_QUIT`.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN
                && !note_edit_hwnd.is_invalid()
                && msg.hwnd == note_edit_hwnd
            {
                if msg.wParam.0 == 0x0D {
                    let _ = PostMessageW(note_hwnd, WM_COMMAND, WPARAM(ID_NOTE_SEND), LPARAM(0));
                    continue;
                }
                if msg.wParam.0 == 0x1B {
                    let _ = PostMessageW(note_hwnd, WM_COMMAND, WPARAM(ID_NOTE_CLOSE), LPARAM(0));
                    continue;
                }
            }
            if msg.message == WM_APP_HUD_SYNC || msg.message == WM_TIMER {
                let handles = HudWindowHandles {
                    pill: pill_hwnd,
                    chat_pill: chat_pill_hwnd,
                    mod_pill: mod_pill_hwnd,
                    guide_pill: guide_pill_hwnd,
                    submit_pill: submit_pill_hwnd,
                    timer_win: timer_hwnd,
                    toast: toast_hwnd,
                    steps: steps_hwnd,
                };
                sync_hud_windows(&state, &handles, &mut loop_state);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let hotkey_hwnd = if !sidebar_hwnd.is_invalid() {
            sidebar_hwnd
        } else {
            pill_hwnd
        };
        let _ = UnregisterHotKey(hotkey_hwnd, HOTKEY_ID_TOGGLE_HAND);
        if loop_state.hud_tick_active {
            let _ = KillTimer(hotkey_hwnd, TIMER_ID_HUD);
        }
        HUD_GDI_CACHE.with(|cell| {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                cache.release_all();
            }
        });
        if !sidebar_hwnd.is_invalid() {
            crate::helper::student_sidebar::unregister_appbar(sidebar_hwnd);
            let _ = DestroyWindow(sidebar_hwnd);
        }
        let _ = DestroyWindow(steps_hwnd);
        let _ = DestroyWindow(toast_hwnd);
        if !timer_hwnd.is_invalid() {
            let _ = DestroyWindow(timer_hwnd);
        }
        if !submit_pill_hwnd.is_invalid() {
            let _ = DestroyWindow(submit_pill_hwnd);
        }
        if !mod_pill_hwnd.is_invalid() {
            let _ = DestroyWindow(mod_pill_hwnd);
        }
        if !guide_pill_hwnd.is_invalid() {
            let _ = DestroyWindow(guide_pill_hwnd);
        }
        if !chat_pill_hwnd.is_invalid() {
            let _ = DestroyWindow(chat_pill_hwnd);
        }
        if !note_hwnd.is_invalid() {
            let _ = DestroyWindow(note_hwnd);
        }
        let _ = DestroyWindow(pill_hwnd);
    }

    if let Ok(mut guard) = state.pill_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.chat_pill_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.mod_pill_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.guide_pill_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.submit_pill_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.timer_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.toast_hwnd.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = state.steps_hwnd.lock() {
        *guard = None;
    }
}

#[derive(Clone)]
struct StepsLayout {
    desired_height: i32,
    start_idx: usize,
    item_heights: Vec<i32>,
}

struct HudLoopState {
    last_hand: bool,
    last_queue_pos: u32,
    last_queue_total: u32,
    toast_visible: bool,
    hud_tick_active: bool,
    timer_visible: bool,
    steps_visible: bool,
    chat_pill_visible: bool,
    mod_pill_visible: bool,
}

fn sync_checked_steps_for_update(
    prev_steps: &[String],
    prev_checked: &[bool],
    next_cfg: &LessonStepsConfig,
) -> Vec<bool> {
    if !next_cfg.active || next_cfg.steps.is_empty() {
        return Vec::new();
    }
    if prev_steps == next_cfg.steps.as_slice() && prev_checked.len() == next_cfg.steps.len() {
        prev_checked.to_vec()
    } else {
        vec![false; next_cfg.steps.len()]
    }
}

fn compute_steps_visible_rows(
    layout: &StepsLayout,
    panel_w: i32,
    panel_h: i32,
) -> Vec<(usize, RECT)> {
    let mut rows = Vec::new();
    let mut y_cursor = STEPS_HEADER_HEIGHT + STEPS_PROGRESS_HEIGHT + 12;
    let max_y = panel_h - STEPS_FOOTER_HEIGHT - 8;

    for (idx, item_h) in layout
        .item_heights
        .iter()
        .enumerate()
        .skip(layout.start_idx)
    {
        if y_cursor + *item_h > max_y && idx > layout.start_idx {
            break;
        }
        let draw_h = (*item_h).min((max_y - y_cursor).max(26));
        rows.push((
            idx,
            RECT {
                left: 12,
                top: y_cursor,
                right: (panel_w - 12).max(24),
                bottom: y_cursor + draw_h,
            },
        ));
        y_cursor += draw_h + STEPS_ROW_GAP;
    }

    rows
}

fn point_in_rect(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn measure_steps_layout(cfg: &LessonStepsConfig, panel_w: i32, screen_h: i32) -> StepsLayout {
    let max_total_h = (screen_h - STEPS_TOP_MARGIN - 96).max(200);
    let chrome_h = STEPS_HEADER_HEIGHT + STEPS_PROGRESS_HEIGHT + STEPS_FOOTER_HEIGHT;
    let max_body_h = (max_total_h - chrome_h - 20).max(60);
    let text_w = (panel_w - 76).max(120);

    let mut item_heights = Vec::with_capacity(cfg.steps.len());

    // SAFETY: Pobieramy DC ekranu z zbuforowaną czcionką wyłącznie na czas pomiaru wysokości kroków (`DT_CALCRECT`).
    unsafe {
        let hdc = GetDC(None);
        let font = HUD_GDI_CACHE.with(|cell| {
            let mut c = cell.borrow_mut();
            c.ensure_fonts();
            c.steps_item_bold
        });
        let old = if !hdc.is_invalid() {
            Some(SelectObject(hdc, HGDIOBJ(font.0)))
        } else {
            None
        };

        for (idx, step) in cfg.steps.iter().enumerate() {
            let numbered = format!("{}. {}", idx + 1, step);
            let text_h = if !hdc.is_invalid() {
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: text_w,
                    bottom: 0,
                };
                let mut u16_txt: Vec<u16> = numbered.encode_utf16().collect();
                DrawTextW(
                    hdc,
                    &mut u16_txt,
                    &mut rc,
                    DT_LEFT | DT_WORDBREAK | DT_CALCRECT,
                );
                (rc.bottom - rc.top).max(22)
            } else {
                24
            };
            item_heights.push((text_h + 20).max(40));
        }

        if let Some(prev) = old {
            SelectObject(hdc, prev);
        }
        if !hdc.is_invalid() {
            let _ = ReleaseDC(None, hdc);
        }
    }

    let total_items_h: i32 = item_heights.iter().sum::<i32>()
        + (item_heights.len().saturating_sub(1) as i32) * STEPS_ROW_GAP;
    let desired_height = (chrome_h + 12 + total_items_h + 10).min(max_total_h);

    // Jeśli lista jest dłuższa niż ekran, przewiń okno tak, aby aktywny krok był w pełni widoczny.
    let mut start_idx = 0usize;
    if total_items_h > max_body_h && !item_heights.is_empty() {
        let focus = cfg.current_step.unwrap_or(0).min(item_heights.len() - 1);
        let mut acc = 0i32;
        start_idx = focus;
        while start_idx > 0 {
            let next_h = item_heights[start_idx - 1] + STEPS_ROW_GAP;
            if acc + item_heights[focus] + next_h <= max_body_h {
                acc += next_h;
                start_idx -= 1;
            } else {
                break;
            }
        }
    }

    StepsLayout {
        desired_height,
        start_idx,
        item_heights,
    }
}

fn measure_steps_layout_cached(
    version: u64,
    cfg: &LessonStepsConfig,
    panel_w: i32,
    screen_h: i32,
) -> StepsLayout {
    let key = (version, panel_w, screen_h);
    if let Some(hit) = HUD_GDI_CACHE.with(|cell| {
        cell.try_borrow().ok().and_then(|c| {
            c.cached_steps_layout
                .as_ref()
                .and_then(|(k, v)| (*k == key).then(|| v.clone()))
        })
    }) {
        return hit;
    }
    let measured = measure_steps_layout(cfg, panel_w, screen_h);
    HUD_GDI_CACHE.with(|cell| {
        if let Ok(mut c) = cell.try_borrow_mut() {
            c.cached_steps_layout = Some((key, measured.clone()));
        }
    });
    measured
}

struct HudWindowHandles {
    pill: HWND,
    chat_pill: HWND,
    mod_pill: HWND,
    guide_pill: HWND,
    submit_pill: HWND,
    timer_win: HWND,
    toast: HWND,
    steps: HWND,
}

fn sync_hud_windows(
    state: &Arc<HudSharedState>,
    handles: &HudWindowHandles,
    loop_state: &mut HudLoopState,
) {
    let pill_hwnd = handles.pill;
    let chat_pill_hwnd = handles.chat_pill;
    let mod_pill_hwnd = handles.mod_pill;
    let guide_pill_hwnd = handles.guide_pill;
    let submit_pill_hwnd = handles.submit_pill;
    let timer_hwnd = handles.timer_win;
    let toast_hwnd = handles.toast;
    let steps_hwnd = handles.steps;
    let current_hand = state.hand_raised.load(Ordering::SeqCst);
    let current_pos = state.hand_queue_pos.load(Ordering::SeqCst);
    let current_total = state.hand_queue_total.load(Ordering::SeqCst);
    if current_hand != loop_state.last_hand
        || current_pos != loop_state.last_queue_pos
        || current_total != loop_state.last_queue_total
    {
        loop_state.last_hand = current_hand;
        loop_state.last_queue_pos = current_pos;
        loop_state.last_queue_total = current_total;
        let hovered = state.pill_hovered.load(Ordering::SeqCst);
        // SAFETY: Odświeżenie wyglądu i przezroczystości miniaturki po zmianie stanu ręki lub pozycji w kolejce.
        unsafe {
            apply_pill_opacity(pill_hwnd, current_hand, hovered);
            let _ = InvalidateRect(pill_hwnd, None, false);
            if !current_hand {
                hide_hand_note_popup(state, true);
            } else if let Ok(guard) = state.hand_note_hwnd.lock() {
                if let Some(raw) = *guard {
                    let _ = InvalidateRect(HWND(raw as *mut _), None, false);
                }
            }
        }
    }

    let expires = state.toast_expires_ms.load(Ordering::SeqCst);
    let should_show_toast = expires > now_epoch_ms();
    let timer_active = state.timer_active.load(Ordering::SeqCst);
    let timer_paused = state.timer_paused.load(Ordering::SeqCst);
    let should_tick_hud = should_show_toast || (timer_active && !timer_paused);

    if should_tick_hud {
        if !loop_state.hud_tick_active {
            // SAFETY: Włączamy timer wygaszania / odliczania wyłącznie gdy jest aktywny toast lub minutnik.
            unsafe {
                let _ = SetTimer(pill_hwnd, TIMER_ID_HUD, 1000, None);
            }
            loop_state.hud_tick_active = true;
        }
    } else if loop_state.hud_tick_active {
        // SAFETY: Zatrzymujemy timer w spoczynku (0 wybudzeń wątku HUD na minutę).
        unsafe {
            let _ = KillTimer(pill_hwnd, TIMER_ID_HUD);
        }
        loop_state.hud_tick_active = false;
    }

    if should_show_toast {
        let dirty = state.toast_dirty.swap(false, Ordering::SeqCst);
        if !loop_state.toast_visible || dirty {
            let (sw, sh) = get_primary_screen_size();
            let (tx, ty, tw, th) = compute_toast_rect(sw, sh);
            // SAFETY: Pokazujemy baner wiadomości ponad innymi oknami bez zabierania aktywnego fokusu.
            unsafe {
                let _ = SetWindowPos(
                    toast_hwnd,
                    HWND_TOPMOST,
                    tx,
                    ty,
                    tw,
                    th,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                let rgn = CreateRoundRectRgn(0, 0, tw + 1, th + 1, 18, 18);
                if !rgn.is_invalid() && SetWindowRgn(toast_hwnd, rgn, true) == 0 {
                    let _ = DeleteObject(HGDIOBJ(rgn.0));
                }
                if !loop_state.toast_visible {
                    let _ = ShowWindow(toast_hwnd, SW_SHOWNOACTIVATE);
                    loop_state.toast_visible = true;
                }
                let _ = InvalidateRect(toast_hwnd, None, false);
            }
        }
    } else if loop_state.toast_visible {
        // SAFETY: Ukrywamy baner po upływie czasu lub zamknięciu przez ucznia.
        unsafe {
            let _ = ShowWindow(toast_hwnd, SW_HIDE);
        }
        loop_state.toast_visible = false;
    }

    if !timer_hwnd.is_invalid() {
        let timer_dirty = state.timer_dirty.swap(false, Ordering::SeqCst);
        if timer_active && timer_dirty {
            // Timer jest renderowany na dokowanym sidebarze; ukryte okno legacy nie jest pokazywane.
            unsafe {
                let _ = ShowWindow(timer_hwnd, SW_HIDE);
            }
            loop_state.timer_visible = false;
        }
    }
    if let Ok(guard) = state.sidebar_hwnd.lock() {
        if let Some(raw) = *guard {
            unsafe {
                let _ = InvalidateRect(HWND(raw as *mut _), None, false);
            }
        }
    }

    if !timer_hwnd.is_invalid() && false {
        let timer_dirty = false;
        if timer_active {
            if !loop_state.timer_visible || timer_dirty {
                let (sw, sh) = get_primary_screen_size();
                let (tx, ty, tw, th) = compute_timer_rect(sw, sh);
                let keep_pos =
                    loop_state.timer_visible && state.timer_user_moved.load(Ordering::SeqCst);
                let flags = if keep_pos {
                    SWP_SHOWWINDOW
                        | SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                } else {
                    SWP_SHOWWINDOW | SWP_NOACTIVATE
                };
                // SAFETY: Pozycjonujemy i pokazujemy pływający minutnik bez zabierania fokusu.
                unsafe {
                    let _ = SetWindowPos(timer_hwnd, HWND_TOPMOST, tx, ty, tw, th, flags);
                    if !keep_pos {
                        let rgn = CreateRoundRectRgn(0, 0, tw + 1, th + 1, 18, 18);
                        if !rgn.is_invalid() && SetWindowRgn(timer_hwnd, rgn, true) == 0 {
                            let _ = DeleteObject(HGDIOBJ(rgn.0));
                        }
                    }
                    if !loop_state.timer_visible {
                        let _ = ShowWindow(timer_hwnd, SW_SHOWNOACTIVATE);
                        loop_state.timer_visible = true;
                    }
                }
            }
            // SAFETY: Przerysowujemy minutnik przy tyknięciu co sekundę lub po aktualizacji stanu.
            unsafe {
                let _ = InvalidateRect(timer_hwnd, None, false);
            }
        } else if loop_state.timer_visible {
            // SAFETY: Ukrywamy okno minutnika po zatrzymaniu/wygaśnięciu.
            unsafe {
                let _ = ShowWindow(timer_hwnd, SW_HIDE);
            }
            loop_state.timer_visible = false;
        }
    }

    let should_show_steps = state
        .steps_config
        .lock()
        .map(|g| g.active && !g.steps.is_empty())
        .unwrap_or(false);

    if should_show_steps {
        let dirty = state.steps_dirty.swap(false, Ordering::SeqCst);
        if !loop_state.steps_visible || dirty {
            let steps_cfg = state
                .steps_config
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let steps_ver = state.steps_version.load(Ordering::SeqCst);
            let collapsed = state.steps_collapsed.load(Ordering::SeqCst);
            let (sw, sh) = get_primary_screen_size();
            let panel_w = STEPS_PANEL_WIDTH.min((sw - 32).max(240));
            let desired_h = if collapsed {
                STEPS_COLLAPSED_HEIGHT
            } else {
                measure_steps_layout_cached(steps_ver, &steps_cfg, panel_w, sh).desired_height
            };
            let (sx, sy, sw_rect, sh_rect) = compute_steps_panel_rect(sw, sh, desired_h, collapsed);
            // SAFETY: Ustawiamy panel kroków po prawej stronie ekranu bez zabierania fokusu z okna ucznia.
            unsafe {
                let _ = SetWindowPos(
                    steps_hwnd,
                    HWND_TOPMOST,
                    sx,
                    sy,
                    sw_rect,
                    sh_rect,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                let radius = if collapsed { 12 } else { 18 };
                let rgn = CreateRoundRectRgn(0, 0, sw_rect + 1, sh_rect + 1, radius, radius);
                if !rgn.is_invalid() && SetWindowRgn(steps_hwnd, rgn, true) == 0 {
                    let _ = DeleteObject(HGDIOBJ(rgn.0));
                }
                if !loop_state.steps_visible {
                    let _ = ShowWindow(steps_hwnd, SW_SHOWNOACTIVATE);
                    loop_state.steps_visible = true;
                }
                let _ = InvalidateRect(steps_hwnd, None, false);
            }
        }
    } else if loop_state.steps_visible {
        // SAFETY: Ukrywamy panel kroków oraz zwalniamy jego bufor bitmapy.
        unsafe {
            let _ = ShowWindow(steps_hwnd, SW_HIDE);
            HUD_GDI_CACHE.with(|cell| {
                if let Ok(mut cache) = cell.try_borrow_mut() {
                    cache.release_steps_back_buffer();
                }
            });
        }
        loop_state.steps_visible = false;
    }

    let (sw, sh) = get_primary_screen_size();
    let (_px, py, _pw, _ph) = compute_pill_rect(sw, sh);
    let is_mod = state.is_moderator.load(Ordering::SeqCst);
    let chat_avail = state.chat_available.load(Ordering::SeqCst);
    if !chat_pill_hwnd.is_invalid() || !mod_pill_hwnd.is_invalid() || !guide_pill_hwnd.is_invalid()
    {
        let dock = crate::helper::ui_theme::compute_hud_dock_positions(
            sw,
            PILL_WIDTH,
            chat_avail,
            is_mod,
            !guide_pill_hwnd.is_invalid(),
            !submit_pill_hwnd.is_invalid(),
        );
        if !chat_pill_hwnd.is_invalid() {
            if let Some(cx) = dock.chat_x {
                unsafe {
                    let _ = SetWindowPos(
                        chat_pill_hwnd,
                        HWND_TOPMOST,
                        cx,
                        py,
                        PILL_WIDTH,
                        PILL_HEIGHT,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    if !loop_state.chat_pill_visible {
                        let _ = ShowWindow(chat_pill_hwnd, SW_SHOWNOACTIVATE);
                        loop_state.chat_pill_visible = true;
                    }
                    let _ = InvalidateRect(chat_pill_hwnd, None, false);
                }
            } else if loop_state.chat_pill_visible {
                unsafe {
                    let _ = ShowWindow(chat_pill_hwnd, SW_HIDE);
                }
                loop_state.chat_pill_visible = false;
            }
        }
        if !mod_pill_hwnd.is_invalid() {
            if let Some(mx) = dock.mod_x {
                unsafe {
                    let _ = SetWindowPos(
                        mod_pill_hwnd,
                        HWND_TOPMOST,
                        mx,
                        py,
                        54,
                        PILL_HEIGHT,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    if !loop_state.mod_pill_visible {
                        let _ = ShowWindow(mod_pill_hwnd, SW_SHOWNOACTIVATE);
                        loop_state.mod_pill_visible = true;
                    }
                    let _ = InvalidateRect(mod_pill_hwnd, None, false);
                }
            } else if loop_state.mod_pill_visible {
                unsafe {
                    let _ = ShowWindow(mod_pill_hwnd, SW_HIDE);
                }
                loop_state.mod_pill_visible = false;
            }
        }
        if !guide_pill_hwnd.is_invalid() {
            if let Some(gx) = dock.guide_x {
                unsafe {
                    let _ = SetWindowPos(
                        guide_pill_hwnd,
                        HWND_TOPMOST,
                        gx,
                        py,
                        PILL_WIDTH,
                        PILL_HEIGHT,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(guide_pill_hwnd, None, false);
                }
            }
        }
        if !submit_pill_hwnd.is_invalid() {
            if let Some(sx) = dock.submit_x {
                unsafe {
                    let _ = SetWindowPos(
                        submit_pill_hwnd,
                        HWND_TOPMOST,
                        sx,
                        py,
                        PILL_WIDTH,
                        PILL_HEIGHT,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(submit_pill_hwnd, None, false);
                }
            }
        }
    }
}

unsafe fn show_hand_note_popup(state: &Arc<HudSharedState>) {
    let note_hwnd = match state.hand_note_hwnd.lock().ok().and_then(|g| *g) {
        Some(raw) => HWND(raw as *mut _),
        None => return,
    };
    let (sw, sh) = get_primary_screen_size();
    let (nx, ny, nw, nh) = compute_hand_note_rect(sw, sh);
    let _ = SetWindowPos(note_hwnd, HWND_TOPMOST, nx, ny, nw, nh, SWP_SHOWWINDOW);
    let _ = ShowWindow(note_hwnd, SW_SHOW);
    let _ = SetForegroundWindow(note_hwnd);
    let _ = InvalidateRect(note_hwnd, None, false);

    if let Ok(guard) = state.hand_note_edit_hwnd.lock() {
        if let Some(edit_raw) = *guard {
            let edit_hwnd = HWND(edit_raw as *mut _);
            let existing = state
                .hand_note
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let mut text_u16: Vec<u16> = existing.encode_utf16().collect();
            text_u16.push(0);
            let _ = SetWindowTextW(edit_hwnd, PCWSTR(text_u16.as_ptr()));
            let _ = SetFocus(edit_hwnd);
            let len = existing.encode_utf16().count();
            let _ = SendMessageW(edit_hwnd, EM_SETSEL_MSG, WPARAM(len), LPARAM(len as isize));
        }
    }
}

unsafe fn hide_hand_note_popup(state: &Arc<HudSharedState>, clear_edit: bool) {
    if let Ok(guard) = state.hand_note_hwnd.lock() {
        if let Some(raw) = *guard {
            let _ = ShowWindow(HWND(raw as *mut _), SW_HIDE);
        }
    }
    if clear_edit {
        if let Ok(guard) = state.hand_note_edit_hwnd.lock() {
            if let Some(edit_raw) = *guard {
                let empty: [u16; 1] = [0];
                let _ = SetWindowTextW(HWND(edit_raw as *mut _), PCWSTR(empty.as_ptr()));
            }
        }
    }
}

unsafe fn is_hand_note_visible(state: &Arc<HudSharedState>) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    if let Ok(guard) = state.hand_note_hwnd.lock() {
        if let Some(raw) = *guard {
            return IsWindowVisible(HWND(raw as *mut _)).as_bool();
        }
    }
    false
}

// SAFETY: Procedura okna Win32 dla miniaturki „Podnieś rękę”.
unsafe extern "system" fn pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                if !state.pill_hovered.swap(true, Ordering::SeqCst) {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    let raised = state.hand_raised.load(Ordering::SeqCst);
                    apply_pill_opacity(hwnd, raised, true);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                state.pill_hovered.store(false, Ordering::SeqCst);
                let raised = state.hand_raised.load(Ordering::SeqCst);
                apply_pill_opacity(hwnd, raised, false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let was_raised = state.hand_raised.load(Ordering::SeqCst);
                if !was_raised {
                    state.hand_raised.store(true, Ordering::SeqCst);
                    info!(hand_raised = true, "Uczeń podniósł rękę na pulpicie");
                    state.notify_telemetry();
                    let hovered = state.pill_hovered.load(Ordering::SeqCst);
                    apply_pill_opacity(hwnd, true, hovered);
                    let _ = InvalidateRect(hwnd, None, false);
                    show_hand_note_popup(state);
                } else if is_hand_note_visible(state) {
                    hide_hand_note_popup(state, false);
                } else {
                    show_hand_note_popup(state);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_HOTKEY => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let next = state.toggle_hand();
                let hovered = state.pill_hovered.load(Ordering::SeqCst);
                apply_pill_opacity(hwnd, next, hovered);
                let _ = InvalidateRect(hwnd, None, false);
                if next {
                    show_hand_note_popup(state);
                } else {
                    hide_hand_note_popup(state, true);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_pill(hwnd);
            LRESULT(0)
        }
        WM_APP_HUD_SYNC => LRESULT(0),
        WM_CLOSE => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn hand_note_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        windows::Win32::UI::WindowsAndMessaging::WM_DRAWITEM => {
            let dis = &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT);
            let font = HUD_GDI_CACHE.with(|cell| {
                let mut c = cell.borrow_mut();
                c.ensure_fonts();
                c.steps_badge
            });
            match dis.CtlID as usize {
                ID_NOTE_SEND => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Wyślij",
                        crate::helper::ui_theme::FluentBtnStyle::Primary,
                        font,
                    );
                    LRESULT(1)
                }
                ID_NOTE_LOWER => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Opuść rękę",
                        crate::helper::ui_theme::FluentBtnStyle::Secondary,
                        font,
                    );
                    LRESULT(1)
                }
                ID_NOTE_CLOSE => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "×",
                        crate::helper::ui_theme::FluentBtnStyle::Ghost,
                        font,
                    );
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                match cmd_id {
                    ID_NOTE_SEND => {
                        let mut text = String::new();
                        if let Ok(guard) = state.hand_note_edit_hwnd.lock() {
                            if let Some(edit_raw) = *guard {
                                let edit_hwnd = HWND(edit_raw as *mut _);
                                let len = GetWindowTextLengthW(edit_hwnd);
                                if len > 0 {
                                    let mut buf = vec![0u16; (len as usize) + 1];
                                    let copied = GetWindowTextW(edit_hwnd, &mut buf);
                                    if copied > 0 {
                                        text = String::from_utf16_lossy(&buf[..copied as usize]);
                                    }
                                }
                            }
                        }
                        let clean: String = text
                            .trim()
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(MAX_HAND_NOTE_CHARS)
                            .collect();
                        if let Ok(mut guard) = state.hand_note.lock() {
                            *guard = clean.clone();
                        }
                        info!(has_note = !clean.is_empty(), "Uczeń zapisał opis problemu");
                        state.notify_telemetry();
                        hide_hand_note_popup(state, false);
                    }
                    ID_NOTE_LOWER => {
                        state.hand_raised.store(false, Ordering::SeqCst);
                        state.clear_hand_metadata();
                        state.notify_telemetry();
                        hide_hand_note_popup(state, true);
                        if let Ok(guard) = state.pill_hwnd.lock() {
                            if let Some(raw) = *guard {
                                let p_hwnd = HWND(raw as *mut _);
                                let hovered = state.pill_hovered.load(Ordering::SeqCst);
                                apply_pill_opacity(p_hwnd, false, hovered);
                                let _ = InvalidateRect(p_hwnd, None, false);
                            }
                        }
                    }
                    ID_NOTE_CLOSE => {
                        hide_hand_note_popup(state, false);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_hand_note(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn chat_pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                state.chat_unread.store(0, Ordering::SeqCst);
                let cb = state.chat_open_cb.lock().ok().and_then(|g| g.clone());
                if let Some(func) = cb {
                    func();
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_chat_pill(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn mod_pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let maybe_url = state.moderator_url.lock().ok().and_then(|g| g.clone());
                if let Some(url) = maybe_url {
                    std::thread::spawn(move || {
                        if let Err(err) = crate::helper::user_ops::launch_user_target("url", &url) {
                            warn!(error = %err, "Nie udało się otworzyć panelu Moderatora");
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_mod_pill(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn guide_pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let cb = state.guide_open_cb.lock().ok().and_then(|g| g.clone());
                if let Some(func) = cb {
                    func();
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_guide_pill(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_guide_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    draw_round_rect(
        hdc,
        rect,
        crate::helper::ui_theme::HUD_PILL_RADIUS,
        COLORREF(0x00FF_FFFF),
        COLORREF(0x00E1_D5CB),
        1,
    );

    let _ = SetBkMode(hdc, TRANSPARENT);
    let font = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        c.pill_bold
    });
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, COLORREF(0x00EB_6325)); // #2563EB w BGR
    let mut icon_u16: Vec<u16> = "?".encode_utf16().collect();
    let mut text_rect = RECT {
        left: rect.left,
        top: rect.top - 1,
        right: rect.right,
        bottom: rect.bottom,
    };
    DrawTextW(
        hdc,
        &mut icon_u16,
        &mut text_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn submit_pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let cb = state.submit_open_cb.lock().ok().and_then(|g| g.clone());
                if let Some(func) = cb {
                    func();
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_submit_pill(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_submit_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    draw_round_rect(
        hdc,
        rect,
        crate::helper::ui_theme::HUD_PILL_RADIUS,
        COLORREF(0x00FF_FFFF),
        crate::helper::ui_theme::SUCCESS_BORDER,
        2,
    );

    crate::helper::ui_theme::draw_icon_upload(
        hdc,
        (rect.left + rect.right) / 2,
        (rect.top + rect.bottom) / 2,
        crate::helper::ui_theme::SUCCESS_TEXT,
    );
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn timer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const WM_NCHITTEST_MSG: u32 = 0x0084;
    const WM_EXITSIZEMOVE_MSG: u32 = 0x0232;
    const HTCAPTION_VAL: isize = 2;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST_MSG => LRESULT(HTCAPTION_VAL),
        WM_EXITSIZEMOVE_MSG => {
            if let Some(s) = GLOBAL_HUD_STATE.get() {
                s.timer_user_moved.store(true, Ordering::SeqCst);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_timer_pill(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_timer_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);

    let (active, paused, rem_secs, total_secs, label) = GLOBAL_HUD_STATE
        .get()
        .map(|s| {
            let active = s.timer_active.load(Ordering::SeqCst);
            let paused = s.timer_paused.load(Ordering::SeqCst);
            let rem = if !active {
                0
            } else if paused {
                s.timer_remaining_secs.load(Ordering::SeqCst)
            } else {
                let diff = s
                    .timer_ends_at_ms
                    .load(Ordering::SeqCst)
                    .saturating_sub(now_epoch_ms());
                if diff <= 0 {
                    0
                } else {
                    u32::try_from((diff as u64).div_ceil(1000)).unwrap_or(5400)
                }
            };
            let total = s.timer_total_secs.load(Ordering::SeqCst).max(rem).max(1);
            let lbl = s.timer_label.lock().map(|g| g.clone()).unwrap_or_default();
            (active, paused, rem, total, lbl)
        })
        .unwrap_or((false, false, 0, 1, String::new()));

    let dark = crate::helper::ui_theme::is_windows_dark_mode();
    let (bg, border, text_c, sub_c, track_c, fill_c) = if active && !paused && rem_secs <= 10 {
        (
            if dark {
                crate::helper::ui_theme::rgb(69, 10, 10)
            } else {
                crate::helper::ui_theme::DANGER_SOFT
            },
            crate::helper::ui_theme::DANGER,
            if dark {
                crate::helper::ui_theme::rgb(254, 202, 202)
            } else {
                crate::helper::ui_theme::DANGER_TEXT
            },
            if dark {
                crate::helper::ui_theme::rgb(252, 165, 165)
            } else {
                crate::helper::ui_theme::DANGER_TEXT
            },
            crate::helper::ui_theme::rgb(254, 202, 202),
            crate::helper::ui_theme::DANGER,
        )
    } else if active && !paused && rem_secs <= 60 {
        (
            if dark {
                crate::helper::ui_theme::rgb(69, 26, 3)
            } else {
                crate::helper::ui_theme::WARN_SOFT
            },
            crate::helper::ui_theme::WARN,
            if dark {
                crate::helper::ui_theme::rgb(253, 230, 138)
            } else {
                crate::helper::ui_theme::WARN_TEXT
            },
            if dark {
                crate::helper::ui_theme::rgb(252, 211, 77)
            } else {
                crate::helper::ui_theme::WARN_TEXT
            },
            crate::helper::ui_theme::rgb(253, 230, 138),
            crate::helper::ui_theme::WARN,
        )
    } else {
        (
            if dark {
                crate::helper::ui_theme::DARK_SURFACE
            } else {
                crate::helper::ui_theme::SURFACE
            },
            if dark {
                crate::helper::ui_theme::DARK_BORDER
            } else {
                crate::helper::ui_theme::BORDER
            },
            if dark {
                crate::helper::ui_theme::DARK_TEXT
            } else {
                crate::helper::ui_theme::TEXT_PRIMARY
            },
            if dark {
                crate::helper::ui_theme::DARK_TEXT_MUTED
            } else {
                crate::helper::ui_theme::TEXT_SECONDARY
            },
            if dark {
                crate::helper::ui_theme::DARK_SURFACE_SOFT
            } else {
                crate::helper::ui_theme::BORDER_SUBTLE
            },
            crate::helper::ui_theme::PRIMARY,
        )
    };
    draw_round_rect(hdc, rect, 18, bg, border, 2);

    // Żywy pasek postępu u dołu pigułki minutnika
    let pad_x = 14;
    let bar_w = (rect.right - rect.left - pad_x * 2).max(20);
    let track_rc = RECT {
        left: rect.left + pad_x,
        top: rect.bottom - 9,
        right: rect.left + pad_x + bar_w,
        bottom: rect.bottom - 5,
    };
    draw_round_rect(hdc, track_rc, 4, track_c, track_c, 1);
    let frac = (rem_secs as f32 / total_secs as f32).clamp(0.0, 1.0);
    let fill_w = (bar_w as f32 * frac).round() as i32;
    if fill_w > 2 {
        let fill_rc = RECT {
            left: track_rc.left,
            top: track_rc.top,
            right: (track_rc.left + fill_w).min(track_rc.right),
            bottom: track_rc.bottom,
        };
        draw_round_rect(hdc, fill_rc, 4, fill_c, fill_c, 1);
    }

    let _ = SetBkMode(hdc, TRANSPARENT);
    let (time_font, sub_font) = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        (c.steps_title, c.steps_subtitle)
    });

    let old_font = SelectObject(hdc, HGDIOBJ(time_font.0));
    SetTextColor(hdc, text_c);
    let cx = rect.left + 22;
    let cy = (rect.top + rect.bottom - 8) / 2;
    crate::helper::ui_theme::draw_icon_clock(hdc, cx, cy, 7, fill_c);
    let prefix = if paused { "Pauza " } else { "" };
    let time_text = format!("{prefix}{}", format_timer_mmss(rem_secs));
    let mut time_u16: Vec<u16> = time_text.encode_utf16().collect();
    let mut time_rc = RECT {
        left: 36,
        top: 2,
        right: if label.is_empty() {
            rect.right - 12
        } else {
            116
        },
        bottom: rect.bottom - 10,
    };
    DrawTextW(
        hdc,
        &mut time_u16,
        &mut time_rc,
        if label.is_empty() {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE
        } else {
            DT_LEFT | DT_VCENTER | DT_SINGLELINE
        },
    );

    if !label.is_empty() {
        SelectObject(hdc, HGDIOBJ(sub_font.0));
        SetTextColor(hdc, sub_c);
        let mut lbl_u16: Vec<u16> = label.encode_utf16().collect();
        let mut lbl_rc = RECT {
            left: 112,
            top: 2,
            right: (rect.right - 12).max(116),
            bottom: rect.bottom - 10,
        };
        DrawTextW(
            hdc,
            &mut lbl_u16,
            &mut lbl_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_chat_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let unread = GLOBAL_HUD_STATE
        .get()
        .map(|s| s.chat_unread.load(Ordering::SeqCst))
        .unwrap_or(0);

    let (bg, border, bw) = if unread > 0 {
        (
            COLORREF(0x00FF_F7ED),
            COLORREF(0x00EB_6325), // #2563EB w BGR
            2,
        )
    } else {
        (COLORREF(0x00FF_FFFF), COLORREF(0x00E1_D5CB), 1)
    };
    draw_round_rect(
        hdc,
        rect,
        crate::helper::ui_theme::HUD_PILL_RADIUS,
        bg,
        border,
        bw,
    );

    crate::helper::ui_theme::draw_icon_chat(
        hdc,
        (rect.left + rect.right) / 2,
        (rect.top + rect.bottom) / 2,
        crate::helper::ui_theme::PRIMARY,
    );

    if unread > 0 {
        let dot = RECT {
            left: rect.right - 13,
            top: 3,
            right: rect.right - 3,
            bottom: 13,
        };
        draw_round_rect(
            hdc,
            dot,
            10,
            COLORREF(0x0044_44EF), // #EF4444
            COLORREF(0x00FF_FFFF),
            1,
        );
    }

    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_mod_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    draw_round_rect(
        hdc,
        rect,
        20,
        COLORREF(0x00FF_F6EF), // #EFF6FF
        COLORREF(0x00EB_6325), // #2563EB
        2,
    );
    let _ = SetBkMode(hdc, TRANSPARENT);
    let font = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        c.steps_badge
    });
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, COLORREF(0x00AF_401E)); // #1E40AF
    let mut lbl: Vec<u16> = "MOD".encode_utf16().collect();
    let mut text_rect = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    DrawTextW(
        hdc,
        &mut lbl,
        &mut text_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

// SAFETY: Procedura okna Win32 dla banera wiadomości od nauczyciela.
unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                state.toast_expires_ms.store(0, Ordering::SeqCst);
                if let Ok(guard) = state.pill_hwnd.lock() {
                    if let Some(raw) = *guard {
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_HUD_SYNC,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_PAINT => {
            paint_toast(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepsHitTarget {
    None,
    ToggleCollapse,
    StepRow(usize),
    SubmitFooter,
}

fn hit_test_steps_panel(
    state: &Arc<HudSharedState>,
    panel_w: i32,
    panel_h: i32,
    x: i32,
    y: i32,
) -> StepsHitTarget {
    if state.steps_collapsed.load(Ordering::SeqCst) {
        return StepsHitTarget::ToggleCollapse;
    }
    if y <= STEPS_HEADER_HEIGHT && x >= panel_w - 92 {
        return StepsHitTarget::ToggleCollapse;
    }
    let cfg = state
        .steps_config
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    if !cfg.active || cfg.steps.is_empty() {
        return StepsHitTarget::None;
    }
    let total = cfg.steps.len();
    let done = state
        .steps_checked
        .lock()
        .map(|g| g.iter().take(total).filter(|&&v| v).count())
        .unwrap_or(0);
    if total > 0 && done == total && y >= panel_h - STEPS_FOOTER_HEIGHT - 4 {
        return StepsHitTarget::SubmitFooter;
    }
    let (_sw, sh) = get_primary_screen_size();
    let steps_ver = state.steps_version.load(Ordering::SeqCst);
    let layout = measure_steps_layout_cached(steps_ver, &cfg, panel_w, sh);
    for (idx, row_rc) in compute_steps_visible_rows(&layout, panel_w, panel_h) {
        if point_in_rect(&row_rc, x, y) {
            return StepsHitTarget::StepRow(idx);
        }
    }
    StepsHitTarget::None
}

// SAFETY: Procedura okna Win32 dla panelu instrukcji „krok po kroku” po prawej stronie ekranu.
unsafe extern "system" fn steps_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let mut pt = POINT::default();
                let mut rect = RECT::default();
                if GetCursorPos(&mut pt).is_ok()
                    && ScreenToClient(hwnd, &mut pt).as_bool()
                    && GetClientRect(hwnd, &mut rect).is_ok()
                {
                    let target = hit_test_steps_panel(
                        state,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        pt.x,
                        pt.y,
                    );
                    let cursor_id = match target {
                        StepsHitTarget::ToggleCollapse
                        | StepsHitTarget::StepRow(_)
                        | StepsHitTarget::SubmitFooter => IDC_HAND,
                        StepsHitTarget::None => IDC_ARROW,
                    };
                    if let Ok(hcur) = LoadCursorW(None, cursor_id) {
                        SetCursor(hcur);
                        return LRESULT(1);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let mx = (lparam.0 & 0xFFFF) as i16 as i32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next_hover = match hit_test_steps_panel(
                    state,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    mx,
                    my,
                ) {
                    StepsHitTarget::StepRow(idx) => idx as isize,
                    _ => -1,
                };
                if state.steps_hover_idx.swap(next_hover, Ordering::SeqCst) != next_hover {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                let click_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let click_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                match hit_test_steps_panel(state, width, height, click_x, click_y) {
                    StepsHitTarget::ToggleCollapse => {
                        let was_collapsed = state.steps_collapsed.load(Ordering::SeqCst);
                        state
                            .steps_collapsed
                            .store(!was_collapsed, Ordering::SeqCst);
                        state.steps_dirty.store(true, Ordering::SeqCst);
                        if let Ok(guard) = state.pill_hwnd.lock() {
                            if let Some(raw) = *guard {
                                let _ = PostMessageW(
                                    HWND(raw as *mut _),
                                    WM_APP_HUD_SYNC,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    StepsHitTarget::StepRow(idx) => {
                        let checked = state.toggle_checked_step(idx);
                        info!(step = idx + 1, checked, "Uczeń przełączył stan kroku");
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    StepsHitTarget::SubmitFooter => {
                        let cb = state.submit_open_cb.lock().ok().and_then(|g| g.clone());
                        if let Some(func) = cb {
                            func();
                        }
                    }
                    StepsHitTarget::None => {}
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_steps_panel(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// SAFETY: Wywoływana wyłącznie w `WM_PAINT` dla `pill_hwnd`.
unsafe fn paint_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);

    let (raised, hovered, queue_pos) = GLOBAL_HUD_STATE
        .get()
        .map(|s| {
            (
                s.hand_raised.load(Ordering::SeqCst),
                s.pill_hovered.load(Ordering::SeqCst),
                s.hand_queue_pos.load(Ordering::SeqCst),
            )
        })
        .unwrap_or((false, false, 0));

    let (bg_color, border_color, border_width, icon_color) = if raised {
        (
            COLORREF(0x00EB_FBFF), // #FFFBEB (ciepła biel)
            COLORREF(0x000B_9EF5), // #F59E0B (bursztyn)
            2,
            COLORREF(0x0006_77D9), // #D97706
        )
    } else if hovered {
        (
            COLORREF(0x00FF_FFFF), // #FFFFFF
            COLORREF(0x0069_5547), // #475569 (wyraźna ramka hover)
            2,
            COLORREF(0x002A_170F), // #0F172A
        )
    } else {
        (
            COLORREF(0x00FF_FFFF), // #FFFFFF
            COLORREF(0x00B8_A394), // #94A3B8 (czytelna ramka spoczynku)
            2,
            COLORREF(0x003B_291E), // #1E293B
        )
    };

    let radius = crate::helper::ui_theme::HUD_PILL_RADIUS;
    draw_round_rect(hdc, rect, radius, bg_color, border_color, border_width);

    let _ = SetBkMode(hdc, TRANSPARENT);
    let (font, badge_font) = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        let main = if raised { c.pill_bold } else { c.pill_normal };
        (main, c.pill_badge)
    });
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, icon_color);

    let mut icon_u16: Vec<u16> = "✋".encode_utf16().collect();
    let mut text_rect = RECT {
        left: rect.left,
        top: rect.top - 1,
        right: rect.right,
        bottom: rect.bottom,
    };
    DrawTextW(
        hdc,
        &mut icon_u16,
        &mut text_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    if raised && queue_pos > 0 {
        let badge_rect = RECT {
            left: (rect.right - 22).max(rect.left),
            top: rect.top + 1,
            right: rect.right - 1,
            bottom: (rect.top + 17).min(rect.bottom),
        };
        draw_round_rect(
            hdc,
            badge_rect,
            10,
            COLORREF(0x0006_77D9), // #D97706
            COLORREF(0x00FF_FFFF),
            1,
        );
        let _ = SelectObject(hdc, HGDIOBJ(badge_font.0));
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut q_u16: Vec<u16> = format!("#{queue_pos}").encode_utf16().collect();
        let mut q_rc = badge_rect;
        DrawTextW(
            hdc,
            &mut q_u16,
            &mut q_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

// SAFETY: Wywoływana wyłącznie w `WM_PAINT` dla `hand_note_hwnd`.
unsafe fn paint_hand_note(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);

    let dark = crate::helper::ui_theme::is_windows_dark_mode();
    let (card_bg, card_border, title_fg, sub_fg, queue_bg, queue_border, queue_fg) = if dark {
        (
            COLORREF(0x003B_291E), // #1E293B
            COLORREF(0x0055_4133), // #334155
            COLORREF(0x00FC_FAF8), // #F8FAFC
            COLORREF(0x00B8_A394), // #94A3B8
            COLORREF(0x0012_2B45), // ciemny bursztyn
            COLORREF(0x000A_67B4), // bursztynowa ramka
            COLORREF(0x008A_E6FD), // #FDE68A
        )
    } else {
        (
            COLORREF(0x00FF_FFFF), // #FFFFFF
            COLORREF(0x00E1_D5CB), // #CBD5E1
            COLORREF(0x003B_291E), // #1E293B
            COLORREF(0x0069_5547), // #475569
            COLORREF(0x00C7_F3FE), // #FEF3C7
            COLORREF(0x008A_E6FD), // #FDE68A
            COLORREF(0x000E_4092), // #92400E
        )
    };

    draw_round_rect(hdc, rect, 14, card_bg, card_border, 1);

    let (queue_pos, queue_total) = GLOBAL_HUD_STATE
        .get()
        .map(|s| {
            (
                s.hand_queue_pos.load(Ordering::SeqCst),
                s.hand_queue_total.load(Ordering::SeqCst),
            )
        })
        .unwrap_or((0, 0));

    let _ = SetBkMode(hdc, TRANSPARENT);
    let (title_font, sub_font, badge_font) = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        (c.steps_title, c.steps_subtitle, c.steps_badge)
    });
    let old_font = SelectObject(hdc, HGDIOBJ(title_font.0));
    SetTextColor(hdc, title_fg);

    let mut title_u16: Vec<u16> = "✋ Ręka w górze".encode_utf16().collect();
    let mut title_rc = RECT {
        left: 12,
        top: 6,
        right: (rect.right - 36).max(100),
        bottom: 28,
    };
    DrawTextW(
        hdc,
        &mut title_u16,
        &mut title_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let queue_rc = RECT {
        left: 12,
        top: 32,
        right: rect.right - 12,
        bottom: 54,
    };
    draw_round_rect(hdc, queue_rc, 8, queue_bg, queue_border, 1);
    let _ = SelectObject(hdc, HGDIOBJ(badge_font.0));
    SetTextColor(hdc, queue_fg);
    let q_text = if queue_pos > 0 {
        if queue_total > 1 {
            format!("Jesteś #{queue_pos} w kolejce do pomocy (łącznie: {queue_total})")
        } else {
            format!("Jesteś #{queue_pos} w kolejce do pomocy Nauczyciela")
        }
    } else {
        "Łączenie z kolejką pomocy Nauczyciela...".to_string()
    };
    let mut q_u16: Vec<u16> = q_text.encode_utf16().collect();
    let mut q_draw_rc = RECT {
        left: queue_rc.left + 8,
        top: queue_rc.top,
        right: queue_rc.right - 8,
        bottom: queue_rc.bottom,
    };
    DrawTextW(
        hdc,
        &mut q_u16,
        &mut q_draw_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let _ = SelectObject(hdc, HGDIOBJ(sub_font.0));
    SetTextColor(hdc, sub_fg);
    let mut prompt_u16: Vec<u16> = "Co Ci nie działa? (wiadomość do Nauczyciela):"
        .encode_utf16()
        .collect();
    let mut prompt_rc = RECT {
        left: 12,
        top: 58,
        right: rect.right - 12,
        bottom: 76,
    };
    DrawTextW(
        hdc,
        &mut prompt_u16,
        &mut prompt_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

// SAFETY: Wywoływana wyłącznie w `WM_PAINT` dla `toast_hwnd`.
unsafe fn paint_toast(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);

    draw_round_rect(
        hdc,
        rect,
        18,
        COLORREF(0x00FF_FFFF), // #FFFFFF
        COLORREF(0x00E1_D5CB), // #CBD5E1
        1,
    );

    let top_bar = RECT {
        left: rect.left + 18,
        top: rect.top + 2,
        right: (rect.right - 18).max(rect.left + 22),
        bottom: (rect.top + 5).min(rect.bottom),
    };
    draw_round_rect(
        hdc,
        top_bar,
        3,
        COLORREF(0x00EB_6325), // #2563EB
        COLORREF(0x00EB_6325), // #2563EB
        1,
    );

    let _ = SetBkMode(hdc, TRANSPARENT);
    let (header_font, body_font, footer_font) = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        (c.toast_header, c.toast_body, c.toast_footer)
    });

    let message_text = GLOBAL_HUD_STATE
        .get()
        .and_then(|s| s.toast_message.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();

    let old_font = SelectObject(hdc, HGDIOBJ(header_font.0));
    SetTextColor(hdc, COLORREF(0x00EB_6325)); // #2563EB
    let mut header_rect = RECT {
        left: rect.left + 20,
        top: rect.top + 14,
        right: rect.right - 20,
        bottom: rect.top + 34,
    };
    let mut header_u16: Vec<u16> = "Wiadomość od nauczyciela".encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut header_u16,
        &mut header_rect,
        DT_CENTER | DT_SINGLELINE,
    );

    SelectObject(hdc, HGDIOBJ(body_font.0));
    SetTextColor(hdc, COLORREF(0x002A_170F)); // #0F172A
    let mut body_rect = RECT {
        left: rect.left + 24,
        top: rect.top + 38,
        right: rect.right - 24,
        bottom: rect.bottom - 28,
    };
    let mut body_u16: Vec<u16> = message_text.encode_utf16().collect();
    DrawTextW(hdc, &mut body_u16, &mut body_rect, DT_CENTER | DT_WORDBREAK);

    SelectObject(hdc, HGDIOBJ(footer_font.0));
    SetTextColor(hdc, COLORREF(0x008B_7464)); // #64748B
    let mut footer_rect = RECT {
        left: rect.left + 20,
        top: rect.bottom - 24,
        right: rect.right - 20,
        bottom: rect.bottom - 8,
    };
    let mut footer_u16: Vec<u16> = "Kliknij, aby zamknąć".encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut footer_u16,
        &mut footer_rect,
        DT_CENTER | DT_SINGLELINE,
    );

    SelectObject(hdc, old_font);
    let _ = EndPaint(hwnd, &ps);
}

// SAFETY: Rysuje zaokrąglony prostokąt GDI z bezpiecznym przywróceniem pióra i pędzla.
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

// SAFETY: Wywoływana wyłącznie w `WM_PAINT` dla `steps_hwnd`.
unsafe fn paint_steps_panel(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);

    let (
        target_dc,
        use_back,
        title_font,
        subtitle_font,
        badge_font,
        item_font,
        item_bold_font,
        item_strike_font,
        footer_font,
    ) = HUD_GDI_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.ensure_fonts();
        let has_buf = c.ensure_steps_back_buffer(hdc, w, h);
        let dc = if has_buf { c.steps_mem_dc } else { hdc };
        (
            dc,
            has_buf,
            c.steps_title,
            c.steps_subtitle,
            c.steps_badge,
            c.steps_item,
            c.steps_item_bold,
            c.steps_item_strike,
            c.steps_footer,
        )
    });

    let collapsed = GLOBAL_HUD_STATE
        .get()
        .map(|s| s.steps_collapsed.load(Ordering::SeqCst))
        .unwrap_or(false);
    let hover_idx = GLOBAL_HUD_STATE
        .get()
        .map(|s| s.steps_hover_idx.load(Ordering::SeqCst))
        .unwrap_or(-1);
    let cfg = GLOBAL_HUD_STATE
        .get()
        .and_then(|s| s.steps_config.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();
    let checked = GLOBAL_HUD_STATE
        .get()
        .and_then(|s| s.steps_checked.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();
    let total_steps = cfg.steps.len();
    let done_count = checked.iter().take(total_steps).filter(|&&v| v).count();

    let _ = SetBkMode(target_dc, TRANSPARENT);
    let old_font = SelectObject(target_dc, HGDIOBJ(title_font.0));

    let steps_dark = crate::helper::ui_theme::is_windows_dark_mode();
    let (steps_bg, steps_hdr_bg, steps_border, steps_title_fg) = if steps_dark {
        (
            COLORREF(0x003B_291E), // #1E293B
            COLORREF(0x002A_170F), // #0F172A
            COLORREF(0x0055_4133), // #334155
            COLORREF(0x00FC_FAF8), // #F8FAFC
        )
    } else {
        (
            COLORREF(0x00FC_FAF8), // #F8FAFC
            COLORREF(0x00FF_FFFF), // #FFFFFF
            COLORREF(0x00E1_D5CB), // #CBD5E1
            COLORREF(0x002A_170F), // #0F172A
        )
    };

    if collapsed {
        // Wąska zakładka przy prawej krawędzi ekranu
        draw_round_rect(target_dc, rect, 12, steps_hdr_bg, steps_border, 1);

        let bar = RECT {
            left: 1,
            top: 1,
            right: 5.min(w),
            bottom: (h - 1).max(1),
        };
        let accent_color = if total_steps > 0 && done_count == total_steps {
            COLORREF(0x004A_A316) // #16A34A
        } else {
            COLORREF(0x00EB_6325) // #2563EB
        };
        let accent = CreateSolidBrush(accent_color);
        let _ = FillRect(target_dc, &bar, accent);
        let _ = DeleteObject(HGDIOBJ(accent.0));

        SetTextColor(target_dc, steps_title_fg);
        let mut arrow_rect = RECT {
            left: 4,
            top: 16,
            right: w,
            bottom: 48,
        };
        let mut arrow_u16: Vec<u16> = "«".encode_utf16().collect();
        DrawTextW(
            target_dc,
            &mut arrow_u16,
            &mut arrow_rect,
            DT_CENTER | DT_SINGLELINE,
        );

        SelectObject(target_dc, HGDIOBJ(badge_font.0));
        let progress = format!("KROKI\n{done_count}/{total_steps}\n✓");
        let mut text_rect = RECT {
            left: 2,
            top: 52,
            right: w - 2,
            bottom: h - 10,
        };
        let mut prog_u16: Vec<u16> = progress.encode_utf16().collect();
        DrawTextW(
            target_dc,
            &mut prog_u16,
            &mut text_rect,
            DT_CENTER | DT_WORDBREAK,
        );
    } else {
        // Zewnętrzne tło karty z subtelną ramką
        draw_round_rect(target_dc, rect, 16, steps_bg, steps_border, 1);

        // Czysty nagłówek
        let hdr_rect = RECT {
            left: 1,
            top: 1,
            right: (w - 1).max(1),
            bottom: STEPS_HEADER_HEIGHT.min(h),
        };
        let hdr_bg = CreateSolidBrush(steps_hdr_bg);
        let _ = FillRect(target_dc, &hdr_rect, hdr_bg);
        let _ = DeleteObject(HGDIOBJ(hdr_bg.0));

        // Cienki pasek postępu pod nagłówkiem karty kroków
        let prog_y = (STEPS_HEADER_HEIGHT - 3).max(1);
        let track_rc = RECT {
            left: 1,
            top: prog_y,
            right: (w - 1).max(1),
            bottom: STEPS_HEADER_HEIGHT.min(h),
        };
        let track_br = CreateSolidBrush(steps_border);
        let _ = FillRect(target_dc, &track_rc, track_br);
        let _ = DeleteObject(HGDIOBJ(track_br.0));
        if total_steps > 0 && done_count > 0 {
            let fill_w = ((w - 2) as usize * done_count / total_steps) as i32;
            let fill_rc = RECT {
                left: 1,
                top: prog_y,
                right: (1 + fill_w).min(w - 1),
                bottom: STEPS_HEADER_HEIGHT.min(h),
            };
            let fill_color = if done_count == total_steps {
                COLORREF(0x004A_A316) // #16A34A
            } else {
                COLORREF(0x00EB_6325) // #2563EB
            };
            let fill_br = CreateSolidBrush(fill_color);
            let _ = FillRect(target_dc, &fill_rc, fill_br);
            let _ = DeleteObject(HGDIOBJ(fill_br.0));
        }

        SetTextColor(target_dc, steps_title_fg);
        let mut title_rect = RECT {
            left: 14,
            top: 7,
            right: (w - 90).max(60),
            bottom: 31,
        };
        let title_str = if cfg.title.trim().is_empty() {
            "Kroki do wykonania".to_string()
        } else {
            cfg.title.trim().to_string()
        };
        let mut title_u16: Vec<u16> = title_str.encode_utf16().collect();
        DrawTextW(
            target_dc,
            &mut title_u16,
            &mut title_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Podtytuł z licznikiem postępu
        SelectObject(target_dc, HGDIOBJ(subtitle_font.0));
        let all_done = total_steps > 0 && done_count == total_steps;
        SetTextColor(
            target_dc,
            if all_done {
                COLORREF(0x004A_A316) // #16A34A
            } else {
                COLORREF(0x008B_7464) // #64748B
            },
        );
        let sub_str = format!("Ukończono {done_count} z {total_steps} kroków");
        let mut sub_rect = RECT {
            left: 14,
            top: 30,
            right: (w - 90).max(60),
            bottom: STEPS_HEADER_HEIGHT - 6,
        };
        let mut sub_u16: Vec<u16> = sub_str.encode_utf16().collect();
        DrawTextW(
            target_dc,
            &mut sub_u16,
            &mut sub_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Zaokrąglony przycisk "Zwiń »"
        let collapse_btn = RECT {
            left: (w - 80).max(40),
            top: 14,
            right: (w - 12).max(44),
            bottom: STEPS_HEADER_HEIGHT - 14,
        };
        draw_round_rect(
            target_dc,
            collapse_btn,
            10,
            COLORREF(0x00FC_FAF8), // #F8FAFC
            COLORREF(0x00E1_D5CB), // #CBD5E1
            1,
        );

        SelectObject(target_dc, HGDIOBJ(badge_font.0));
        SetTextColor(target_dc, COLORREF(0x0055_4133)); // #334155
        let mut btn_u16: Vec<u16> = "Zwiń »".encode_utf16().collect();
        let mut btn_tr = collapse_btn;
        DrawTextW(
            target_dc,
            &mut btn_u16,
            &mut btn_tr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Pasek postępu pod nagłówkiem
        let track_rect = RECT {
            left: 1,
            top: STEPS_HEADER_HEIGHT,
            right: (w - 1).max(2),
            bottom: STEPS_HEADER_HEIGHT + STEPS_PROGRESS_HEIGHT,
        };
        let track_brush = CreateSolidBrush(COLORREF(0x00F0_E8E2)); // #E2E8F0
        let _ = FillRect(target_dc, &track_rect, track_brush);
        let _ = DeleteObject(HGDIOBJ(track_brush.0));

        if total_steps > 0 && done_count > 0 {
            let fill_w = (((w - 2) as usize * done_count) / total_steps).max(6) as i32;
            let prog_rect = RECT {
                left: 1,
                top: STEPS_HEADER_HEIGHT,
                right: (1 + fill_w).min((w - 1).max(2)),
                bottom: STEPS_HEADER_HEIGHT + STEPS_PROGRESS_HEIGHT,
            };
            let prog_color = if all_done {
                COLORREF(0x004A_A316) // #16A34A
            } else {
                COLORREF(0x00EB_6325) // #2563EB
            };
            let prog_brush = CreateSolidBrush(prog_color);
            let _ = FillRect(target_dc, &prog_rect, prog_brush);
            let _ = DeleteObject(HGDIOBJ(prog_brush.0));
        }

        let (_sw, sh) = get_primary_screen_size();
        let steps_ver = GLOBAL_HUD_STATE
            .get()
            .map(|s| s.steps_version.load(Ordering::SeqCst))
            .unwrap_or(1);
        let layout = measure_steps_layout_cached(steps_ver, &cfg, w, sh);
        let visible_rows = compute_steps_visible_rows(&layout, w, h);

        for (idx, row_rect) in visible_rows {
            let step_txt = &cfg.steps[idx];
            let is_checked = checked.get(idx).copied().unwrap_or(false);
            let is_current = cfg.current_step == Some(idx);
            let is_hovered = hover_idx == idx as isize;

            let (card_fill, card_border, border_w) = if is_checked {
                (
                    COLORREF(0x00F4_FDF0), // #F0FDF4
                    if is_hovered {
                        COLORREF(0x004A_A316) // #16A34A
                    } else {
                        COLORREF(0x00AC_EF86) // #86EFAC
                    },
                    1,
                )
            } else if is_current {
                (
                    COLORREF(0x00FF_F6EF), // #EFF6FF
                    COLORREF(0x00EB_6325), // #2563EB
                    2,
                )
            } else {
                (
                    COLORREF(0x00FF_FFFF),
                    if is_hovered {
                        COLORREF(0x00FA_A560) // #60A5FA
                    } else {
                        COLORREF(0x00E1_D5CB) // #CBD5E1
                    },
                    1,
                )
            };

            draw_round_rect(target_dc, row_rect, 10, card_fill, card_border, border_w);

            // Zaokrąglony checkbox po lewej
            let cb_top = row_rect.top + ((row_rect.bottom - row_rect.top - 22) / 2).max(8);
            let cb_rect = RECT {
                left: row_rect.left + 11,
                top: cb_top,
                right: row_rect.left + 33,
                bottom: (cb_top + 22).min(row_rect.bottom - 6),
            };
            let (cb_fill, cb_border) = if is_checked {
                (COLORREF(0x004A_A316), COLORREF(0x004A_A316)) // #16A34A
            } else if is_current {
                (COLORREF(0x00FF_FFFF), COLORREF(0x00EB_6325)) // #2563EB
            } else {
                (COLORREF(0x00FF_FFFF), COLORREF(0x00B8_A394)) // #94A3B8
            };
            draw_round_rect(target_dc, cb_rect, 6, cb_fill, cb_border, 2);

            if is_checked {
                SelectObject(target_dc, HGDIOBJ(badge_font.0));
                SetTextColor(target_dc, COLORREF(0x00FF_FFFF));
                let mut chk_u16: Vec<u16> = "✓".encode_utf16().collect();
                let mut chk_tr = cb_rect;
                DrawTextW(
                    target_dc,
                    &mut chk_u16,
                    &mut chk_tr,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            // Treść kroku z numerem porządkowym
            SelectObject(
                target_dc,
                HGDIOBJ(if is_checked {
                    item_strike_font.0
                } else if is_current {
                    item_bold_font.0
                } else {
                    item_font.0
                }),
            );
            SetTextColor(
                target_dc,
                if is_checked {
                    COLORREF(0x008B_7464) // #64748B
                } else if is_current {
                    COLORREF(0x002A_170F) // #0F172A
                } else {
                    COLORREF(0x003B_291E) // #1E293B
                },
            );
            let numbered = format!("{}. {}", idx + 1, step_txt);
            let mut step_rect = RECT {
                left: row_rect.left + 44,
                top: row_rect.top + 9,
                right: (row_rect.right - 12).max(row_rect.left + 50),
                bottom: (row_rect.bottom - 8).max(row_rect.top + 22),
            };
            let mut step_u16: Vec<u16> = numbered.encode_utf16().collect();
            DrawTextW(
                target_dc,
                &mut step_u16,
                &mut step_rect,
                DT_LEFT | DT_WORDBREAK,
            );
        }

        // Stopka z podpowiedzią lub przyciskiem oddania pracy po ukończeniu wszystkich kroków
        if all_done {
            let btn_rc = RECT {
                left: 12,
                top: h - STEPS_FOOTER_HEIGHT - 2,
                right: (w - 12).max(24),
                bottom: h - 4,
            };
            draw_round_rect(
                target_dc,
                btn_rc,
                8,
                COLORREF(0x00F4_FDF0), // #F0FDF4
                COLORREF(0x004A_A316), // #16A34A
                1,
            );
            SelectObject(target_dc, HGDIOBJ(badge_font.0));
            SetTextColor(target_dc, COLORREF(0x002D_7A15));
            let mut f_u16: Vec<u16> = "Wszystkie kroki gotowe — kliknij, aby oddać pracę"
                .encode_utf16()
                .collect();
            let mut f_rc = btn_rc;
            DrawTextW(
                target_dc,
                &mut f_u16,
                &mut f_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            SelectObject(target_dc, HGDIOBJ(footer_font.0));
            SetTextColor(target_dc, COLORREF(0x008B_7464)); // #64748B
            let mut f_rect = RECT {
                left: 14,
                top: h - STEPS_FOOTER_HEIGHT,
                right: (w - 14).max(24),
                bottom: h - 5,
            };
            let mut f_u16: Vec<u16> = "Kliknij krok na liście, aby go odhaczyć"
                .encode_utf16()
                .collect();
            DrawTextW(
                target_dc,
                &mut f_u16,
                &mut f_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    SelectObject(target_dc, old_font);
    if use_back {
        let _ = BitBlt(hdc, 0, 0, w, h, target_dc, 0, 0, SRCCOPY);
    }
    let _ = EndPaint(hwnd, &ps);
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_pill_and_toast_positions_within_screen_bounds() {
        let (px, py, pw, ph) = compute_pill_rect(1920, 1080);
        assert_eq!(pw, PILL_WIDTH);
        assert_eq!(ph, PILL_HEIGHT);
        assert!(px > 1600 && px + pw <= 1920);
        assert!(py >= 900 && py + ph <= 1080);

        let (tx, ty, tw, th) = compute_toast_rect(1920, 1080);
        assert_eq!(tw, TOAST_WIDTH);
        assert_eq!(th, TOAST_HEIGHT);
        assert_eq!(tx, (1920 - TOAST_WIDTH) / 2);
        assert_eq!(ty, 24);
    }

    #[test]
    fn computes_right_docked_steps_panel_positions_expanded_and_collapsed() {
        let (sx, sy, sw, sh) = compute_steps_panel_rect(1920, 1080, 320, false);
        assert_eq!(sw, STEPS_PANEL_WIDTH);
        assert_eq!(sh, 320);
        assert_eq!(sx, 1920 - STEPS_PANEL_WIDTH - STEPS_RIGHT_MARGIN);
        assert_eq!(sy, STEPS_TOP_MARGIN);

        let (cx, cy, cw, ch) = compute_steps_panel_rect(1920, 1080, 320, true);
        assert_eq!(cw, STEPS_COLLAPSED_WIDTH);
        assert_eq!(ch, STEPS_COLLAPSED_HEIGHT);
        assert_eq!(cx, 1920 - STEPS_COLLAPSED_WIDTH);
        assert!(cy >= 56);
    }

    #[test]
    fn sanitizes_toast_message_and_clamps_duration() {
        let (msg, secs) = sanitize_toast_input("  Proszę zapisać plik! \0 ", 0);
        assert_eq!(msg, "Proszę zapisać plik!");
        assert_eq!(secs, 10);

        let (_, min_secs) = sanitize_toast_input("Test", 1);
        assert_eq!(min_secs, 3);

        let (_, max_secs) = sanitize_toast_input("Test", 999);
        assert_eq!(max_secs, 120);
    }

    #[test]
    fn syncs_and_toggles_checked_steps_with_hit_testing() {
        let cfg = LessonStepsConfig {
            active: true,
            title: "Zadanie".to_string(),
            steps: vec!["Krok 1".to_string(), "Krok 2".to_string()],
            current_step: Some(0),
        };
        let initial = sync_checked_steps_for_update(&[], &[], &cfg);
        assert_eq!(initial, vec![false, false]);

        let updated_same = LessonStepsConfig {
            current_step: Some(1),
            ..cfg.clone()
        };
        let preserved = sync_checked_steps_for_update(&cfg.steps, &[true, false], &updated_same);
        assert_eq!(preserved, vec![true, false]);

        let changed = LessonStepsConfig {
            steps: vec!["Inny krok".to_string()],
            ..cfg.clone()
        };
        let reset = sync_checked_steps_for_update(&cfg.steps, &[true, false], &changed);
        assert_eq!(reset, vec![false]);

        let state = Arc::new(HudSharedState::new());
        if let Ok(mut g) = state.steps_config.lock() {
            *g = cfg;
        }
        if let Ok(mut cg) = state.steps_checked.lock() {
            *cg = vec![false, false];
        }
        assert!(state.toggle_checked_step(1));
        assert!(!state.toggle_checked_step(1));

        let layout = StepsLayout {
            desired_height: 240,
            start_idx: 0,
            item_heights: vec![44, 44],
        };
        let rows = compute_steps_visible_rows(&layout, STEPS_PANEL_WIDTH, 240);
        assert_eq!(rows.len(), 2);
        state.steps_collapsed.store(false, Ordering::SeqCst);
        let first_rc = rows[0].1;
        assert!(matches!(
            hit_test_steps_panel(
                &state,
                STEPS_PANEL_WIDTH,
                240,
                first_rc.left + 10,
                first_rc.top + 10
            ),
            StepsHitTarget::StepRow(0)
        ));
        assert!(matches!(
            hit_test_steps_panel(&state, STEPS_PANEL_WIDTH, 240, STEPS_PANEL_WIDTH - 20, 20),
            StepsHitTarget::ToggleCollapse
        ));
    }

    #[test]
    fn computes_timer_rect_mmss_and_steps_mask() {
        let (tx, ty, tw, th) = compute_timer_rect(1920, 1080);
        assert_eq!(tw, 244);
        assert_eq!(th, 46);
        assert_eq!(ty, 12);
        assert_eq!(tx, (1920 - 244) / 2);

        assert_eq!(format_timer_mmss(0), "00:00");
        assert_eq!(format_timer_mmss(65), "01:05");
        assert_eq!(format_timer_mmss(900), "15:00");

        let state = Arc::new(HudSharedState::new());
        if let Ok(mut g) = state.steps_config.lock() {
            *g = LessonStepsConfig {
                active: true,
                title: "Test".to_string(),
                steps: vec!["A".into(), "B".into(), "C".into()],
                current_step: None,
            };
        }
        if let Ok(mut cg) = state.steps_checked.lock() {
            *cg = vec![true, false, true];
        }
        let ctrl = StudentHudController {
            state,
            thread_id: 0,
            join_handle: None,
        };
        assert_eq!(ctrl.steps_progress(), (2, 3));
        assert_eq!(ctrl.steps_progress_with_mask(), (2, 3, 0b101));
    }
}

// =========================================================================
// Dokowany Sidebar ucznia (Windows AppBar ABE_RIGHT + tiny-skia Tactile UI)
// =========================================================================

fn build_sidebar_snapshot(
    state: &HudSharedState,
) -> crate::helper::student_sidebar::SidebarSnapshot {
    let steps_cfg = state
        .steps_config
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let steps_checked = state
        .steps_checked
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let steps_total = steps_cfg.steps.len();
    let steps_done = steps_checked
        .iter()
        .take(steps_total)
        .filter(|&&b| b)
        .count();
    let timer_active = state.timer_active.load(Ordering::SeqCst);
    let timer_paused = state.timer_paused.load(Ordering::SeqCst);
    let timer_remaining = if timer_active && !timer_paused {
        let ends = state.timer_ends_at_ms.load(Ordering::SeqCst);
        let diff_ms = ends.saturating_sub(now_epoch_ms()).max(0);
        (diff_ms / 1000) as u32
    } else {
        state.timer_remaining_secs.load(Ordering::SeqCst)
    };
    let has_submit = state
        .submit_open_cb
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false);
    let has_guide = state
        .guide_open_cb
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false);
    let has_chat = state.chat_available.load(Ordering::SeqCst);

    crate::helper::student_sidebar::SidebarSnapshot {
        dark_mode: crate::helper::ui_theme::is_windows_dark_mode(),
        collapsed: state.sidebar_collapsed.load(Ordering::SeqCst),
        hovered_slot: state.sidebar_hovered.lock().ok().and_then(|g| *g),
        pressed_slot: state.sidebar_pressed.lock().ok().and_then(|g| *g),
        anim_phase: 0,
        timer_active,
        timer_paused,
        timer_remaining_secs: timer_remaining,
        timer_total_secs: state.timer_total_secs.load(Ordering::SeqCst),
        timer_label: state
            .timer_label
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default(),
        steps_visible: steps_cfg.active && steps_total > 0,
        steps_done,
        steps_total,
        steps_expanded: !state.steps_collapsed.load(Ordering::SeqCst),
        has_submit,
        has_guide,
        has_chat,
        chat_unread: state.chat_unread.load(Ordering::SeqCst),
        is_moderator: state.is_moderator.load(Ordering::SeqCst),
        hand_raised: state.hand_raised.load(Ordering::SeqCst),
        hand_queue_pos: state.hand_queue_pos.load(Ordering::SeqCst),
    }
}

fn create_sidebar_window() -> HWND {
    let class_name: Vec<u16> = "TablicaStudentSidebar\0".encode_utf16().collect();
    let title: Vec<u16> = "Tablica Sidebar\0".encode_utf16().collect();
    // SAFETY: Standardowa rejestracja klasy i utworzenie okna `WS_POPUP` dla AppBar.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(sidebar_wnd_proc),
            hInstance: HINSTANCE::default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let sw = GetSystemMetrics(SM_CXSCREEN).max(640);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(480);
        let w = crate::helper::student_sidebar::SIDEBAR_WIDTH_EXPANDED;
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            sw - w,
            0,
            w,
            sh,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default()
    }
}

fn handle_sidebar_click(
    state: &Arc<HudSharedState>,
    slot: crate::helper::student_sidebar::SidebarSlotId,
    hwnd: HWND,
) {
    use crate::helper::student_sidebar::{position_appbar, scaled_sidebar_width, SidebarSlotId};
    match slot {
        SidebarSlotId::Hand => {
            let raised = state.toggle_hand();
            unsafe {
                if raised {
                    show_hand_note_popup(state);
                } else {
                    hide_hand_note_popup(state, true);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        SidebarSlotId::Steps => {
            let prev = state.steps_collapsed.fetch_xor(true, Ordering::SeqCst);
            let now_collapsed = !prev;
            if let Ok(guard) = state.steps_hwnd.lock() {
                if let Some(raw) = *guard {
                    let shwnd = HWND(raw as *mut _);
                    let (sw, sh) = get_primary_screen_size();
                    let sb_w =
                        scaled_sidebar_width(hwnd, state.sidebar_collapsed.load(Ordering::SeqCst));
                    unsafe {
                        if now_collapsed {
                            let _ = ShowWindow(shwnd, SW_HIDE);
                        } else {
                            let panel_w = STEPS_PANEL_WIDTH;
                            let panel_h = (sh - 120).clamp(240, 520);
                            let px = (sw - sb_w - panel_w - 12).max(8);
                            let py = 60;
                            let _ = SetWindowPos(
                                shwnd,
                                HWND_TOPMOST,
                                px,
                                py,
                                panel_w,
                                panel_h,
                                SWP_SHOWWINDOW | SWP_NOACTIVATE,
                            );
                            let _ = InvalidateRect(shwnd, None, false);
                        }
                    }
                }
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        SidebarSlotId::Submit => {
            if let Ok(guard) = state.submit_open_cb.lock() {
                if let Some(ref cb) = *guard {
                    cb();
                }
            }
        }
        SidebarSlotId::Guide => {
            if let Ok(guard) = state.guide_open_cb.lock() {
                if let Some(ref cb) = *guard {
                    cb();
                }
            }
        }
        SidebarSlotId::Chat => {
            if let Ok(guard) = state.chat_open_cb.lock() {
                if let Some(ref cb) = *guard {
                    cb();
                }
            }
        }
        SidebarSlotId::Moderator => {
            if let Ok(guard) = state.moderator_url.lock() {
                if let Some(ref url) = *guard {
                    let _ = crate::helper::user_ops::launch_user_target("url", url);
                }
            }
        }
        SidebarSlotId::ToggleCollapse => {
            let prev = state.sidebar_collapsed.fetch_xor(true, Ordering::SeqCst);
            let now_collapsed = !prev;
            let w = scaled_sidebar_width(hwnd, now_collapsed);
            position_appbar(hwnd, w);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        SidebarSlotId::Brand | SidebarSlotId::Timer => {}
    }
}

unsafe extern "system" fn sidebar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use crate::helper::student_sidebar::{
        compute_sidebar_slots, handle_appbar_callback, hit_test_slot, make_sidebar_font,
        paint_sidebar_hdc, position_appbar, scaled_sidebar_width, unregister_appbar,
        WM_APP_APPBAR_CB,
    };

    match msg {
        WM_APP_APPBAR_CB => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let w = scaled_sidebar_width(hwnd, state.sidebar_collapsed.load(Ordering::SeqCst));
                handle_appbar_callback(hwnd, wparam.0, lparam, w);
            }
            LRESULT(0)
        }
        0x007E /* WM_DISPLAYCHANGE */ | 0x02E0 /* WM_DPICHANGED */ => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let w = scaled_sidebar_width(hwnd, state.sidebar_collapsed.load(Ordering::SeqCst));
                position_appbar(hwnd, w);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 == HOTKEY_ID_TOGGLE_HAND as usize {
                if let Some(state) = GLOBAL_HUD_STATE.get() {
                    let raised = state.toggle_hand();
                    if raised {
                        show_hand_note_popup(state);
                    } else {
                        hide_hand_note_popup(state, true);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let snap = build_sidebar_snapshot(state);
                let slots = compute_sidebar_slots(rc.bottom - rc.top, rc.right - rc.left, &snap);
                let next_hover = hit_test_slot(&slots, x, y);
                let mut changed = false;
                if let Ok(mut g) = state.sidebar_hovered.lock() {
                    if *g != next_hover {
                        *g = next_hover;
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
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                if let Ok(mut g) = state.sidebar_hovered.lock() {
                    if g.is_some() {
                        *g = None;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                if let Ok(mut g) = state.sidebar_pressed.lock() {
                    *g = None;
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let has_hover = state.sidebar_hovered.lock().ok().and_then(|g| *g).is_some();
                let cursor_id = if has_hover { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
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
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let snap = build_sidebar_snapshot(state);
                let slots = compute_sidebar_slots(rc.bottom - rc.top, rc.right - rc.left, &snap);
                if let Some(slot) = hit_test_slot(&slots, x, y) {
                    handle_sidebar_click(state, slot, hwnd);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some(state) = GLOBAL_HUD_STATE.get() {
                let snap = build_sidebar_snapshot(state);
                let slots = compute_sidebar_slots(rc.bottom - rc.top, rc.right - rc.left, &snap);
                if hit_test_slot(&slots, x, y) == Some(crate::helper::student_sidebar::SidebarSlotId::Hand) {
                    show_hand_note_popup(state);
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
                if let Some(state) = GLOBAL_HUD_STATE.get() {
                    let snap = build_sidebar_snapshot(state);
                    let f_small = make_sidebar_font(12, 700);
                    let f_badge = make_sidebar_font(11, 700);
                    paint_sidebar_hdc(hdc, rc.right - rc.left, rc.bottom - rc.top, &snap, f_small, f_badge);
                    let _ = DeleteObject(HGDIOBJ(f_small.0));
                    let _ = DeleteObject(HGDIOBJ(f_badge.0));
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            unregister_appbar(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
