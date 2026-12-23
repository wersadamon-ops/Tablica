use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tablica_protocol::model::ScreenArrow;
use tracing::warn;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, SetBkColor, SetBkMode, SetTextColor, HBRUSH, HDC,
    HFONT, HGDIOBJ, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowTextW, KillTimer, PostMessageW, PostThreadMessageW, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, ES_AUTOHSCROLL, HWND_TOPMOST, LBS_NOTIFY, MSG, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_QUIT, WM_SETFONT, WM_TIMER, WNDCLASSEXW,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::helper::screen_pointer::ScreenPointerController;
use crate::helper::ui_locator::{
    detect_foreground_app, fallback_center_arrow_for_rect, get_screen_size, locate_ui_element,
};

const GUIDE_WIN_W: i32 = 380;
const GUIDE_WIN_H: i32 = 430;
const WM_APP_GUIDE_OPEN: u32 = 0x8031;
const TIMER_ID_GUIDE_TRACK: usize = 21;

const IDC_GUIDE_SEARCH: isize = 3001;
const IDC_GUIDE_LIST: isize = 3002;
const IDC_GUIDE_START_BTN: isize = 3003;
const IDC_GUIDE_PREV_BTN: isize = 3004;
const IDC_GUIDE_NEXT_BTN: isize = 3005;
const IDC_GUIDE_POINT_BTN: isize = 3006;
const IDC_GUIDE_STOP_BTN: isize = 3007;
const IDC_GUIDE_STEP_LABEL: isize = 3008;
const IDC_GUIDE_HINT_LABEL: isize = 3009;
const BS_OWNERDRAW_STYLE: u32 = 0x000B;
const WM_DRAWITEM_MSG: u32 = 0x002B;
static GUIDE_UI_FONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static GUIDE_BOLD_FONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

const EN_CHANGE: u16 = 0x0300;
const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;

#[derive(Debug, Clone, Copy)]
pub struct GuideStep {
    pub instruction: &'static str,
    pub shortcut: Option<&'static str>,
    pub ui_candidates: &'static [&'static str],
    pub search_desktop_root: bool,
    pub arrow_label: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct GuideTopic {
    pub id: &'static str,
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    pub steps: &'static [GuideStep],
}

pub const OFFLINE_GUIDES: &[GuideTopic] = &[
    GuideTopic {
        id: "save_file",
        title: "Jak zapisać plik?",
        keywords: &[
            "zapisac", "zapisz", "plik", "dokument", "obrazek", "rysunek", "prace", "save",
        ],
        steps: &[
            GuideStep {
                instruction: "Kliknij menu \"Plik\" w lewym górnym rogu programu (albo naciśnij Ctrl + S).",
                shortcut: Some("Ctrl + S"),
                ui_candidates: &["Plik", "File", "Zapisz", "Save"],
                search_desktop_root: false,
                arrow_label: "1. Kliknij Plik",
            },
            GuideStep {
                instruction: "Wybierz \"Zapisz jako\" (albo \"Zapisz\"), aby wskazać miejsce i nazwę pliku.",
                shortcut: Some("Ctrl + Shift + S"),
                ui_candidates: &["Zapisz jako", "Save as", "Save As", "Zapisz", "Save"],
                search_desktop_root: true,
                arrow_label: "2. Wybierz Zapisz",
            },
            GuideStep {
                instruction: "Wpisz nazwę pliku w polu \"Nazwa pliku\", a potem kliknij przycisk \"Zapisz\".",
                shortcut: Some("Enter"),
                ui_candidates: &["Zapisz", "Save", "Nazwa pliku:", "File name:"],
                search_desktop_root: true,
                arrow_label: "3. Kliknij Zapisz",
            },
        ],
    },
    GuideTopic {
        id: "create_folder",
        title: "Jak utworzyć nowy folder?",
        keywords: &[
            "folder", "katalog", "utworzyc", "stworzyc", "zrobic", "nowy", "new folder",
        ],
        steps: &[
            GuideStep {
                instruction: "Otwórz Eksplorator plików (lub Pulpit) i kliknij przycisk \"Nowy\" na górnym pasku (albo kliknij prawym przyciskiem myszy na pustym miejscu).",
                shortcut: Some("Ctrl + Shift + N"),
                ui_candidates: &["Nowy", "New", "Nowy folder", "New folder"],
                search_desktop_root: true,
                arrow_label: "1. Kliknij Nowy",
            },
            GuideStep {
                instruction: "Z rozwiniętej listy wybierz \"Folder\".",
                shortcut: None,
                ui_candidates: &["Folder", "Nowy folder", "New folder"],
                search_desktop_root: true,
                arrow_label: "2. Wybierz Folder",
            },
            GuideStep {
                instruction: "Wpisz nazwę nowego folderu na klawiaturze i zatwierdź klawiszem Enter.",
                shortcut: Some("Enter"),
                ui_candidates: &["Edycja nazwy", "Name", "Nowy folder"],
                search_desktop_root: true,
                arrow_label: "3. Wpisz nazwę + Enter",
            },
        ],
    },
    GuideTopic {
        id: "save_on_desktop",
        title: "Jak zapisać plik na Pulpicie lub w Dokumentach?",
        keywords: &[
            "pulpit", "pulpicie", "dokumenty", "dokumentach", "gdzie", "znalezc", "miejsce",
        ],
        steps: &[
            GuideStep {
                instruction: "W oknie zapisywania spójrz na panel po lewej stronie i kliknij \"Pulpit\" (lub \"Dokumenty\").",
                shortcut: None,
                ui_candidates: &["Pulpit", "Desktop", "Dokumenty", "Documents"],
                search_desktop_root: true,
                arrow_label: "1. Wybierz Pulpit",
            },
            GuideStep {
                instruction: "Teraz wpisz nazwę pliku i kliknij przycisk \"Zapisz\" w prawym dolnym rogu okna.",
                shortcut: Some("Enter"),
                ui_candidates: &["Zapisz", "Save"],
                search_desktop_root: true,
                arrow_label: "2. Kliknij Zapisz",
            },
        ],
    },
    GuideTopic {
        id: "copy_paste",
        title: "Jak skopiować i wkleić tekst lub plik?",
        keywords: &[
            "kopiowac", "skopiowac", "kopiuj", "wkleic", "wklej", "copy", "paste", "duplikowac",
        ],
        steps: &[
            GuideStep {
                instruction: "Zaznacz tekst lub plik, a następnie kliknij \"Kopiuj\" (albo naciśnij Ctrl + C).",
                shortcut: Some("Ctrl + C"),
                ui_candidates: &["Kopiuj", "Copy"],
                search_desktop_root: false,
                arrow_label: "1. Kopiuj (Ctrl+C)",
            },
            GuideStep {
                instruction: "Kliknij w miejsce, gdzie chcesz wkleić, i wybierz \"Wklej\" (albo naciśnij Ctrl + V).",
                shortcut: Some("Ctrl + V"),
                ui_candidates: &["Wklej", "Paste"],
                search_desktop_root: false,
                arrow_label: "2. Wklej (Ctrl+V)",
            },
        ],
    },
    GuideTopic {
        id: "rename_item",
        title: "Jak zmienić nazwę pliku lub folderu?",
        keywords: &[
            "zmienic", "zmiana", "nazwe", "nazwy", "przemianowac", "rename", "f2",
        ],
        steps: &[
            GuideStep {
                instruction: "Kliknij raz na plik lub folder, a potem kliknij \"Zmień nazwę\" (albo naciśnij klawisz F2).",
                shortcut: Some("F2"),
                ui_candidates: &["Zmień nazwę", "Rename"],
                search_desktop_root: true,
                arrow_label: "1. Zmień nazwę (F2)",
            },
            GuideStep {
                instruction: "Wpisz nową nazwę i naciśnij Enter.",
                shortcut: Some("Enter"),
                ui_candidates: &["Nowy folder", "Name"],
                search_desktop_root: true,
                arrow_label: "2. Wpisz nazwę + Enter",
            },
        ],
    },
    GuideTopic {
        id: "undo_mistake",
        title: "Jak cofnąć pomyłkę?",
        keywords: &[
            "cofnac", "cofnij", "pomylka", "blad", "zniknelo", "przywrocic", "undo",
        ],
        steps: &[
            GuideStep {
                instruction: "Kliknij strzałkę \"Cofnij\" na górnym pasku programu albo naciśnij razem Ctrl + Z.",
                shortcut: Some("Ctrl + Z"),
                ui_candidates: &["Cofnij", "Undo"],
                search_desktop_root: false,
                arrow_label: "Kliknij Cofnij (Ctrl+Z)",
            },
        ],
    },
    GuideTopic {
        id: "screenshot",
        title: "Jak zrobić zrzut ekranu (wycinek)?",
        keywords: &[
            "zrzut", "ekranu", "screen", "screenshot", "wycinek", "zdjecie", "wycinanie",
        ],
        steps: &[
            GuideStep {
                instruction: "Naciśnij jednocześnie trzy klawisze: Windows + Shift + S, a następnie zaznacz myszką fragment ekranu.",
                shortcut: Some("Win + Shift + S"),
                ui_candidates: &["Nowy", "New", "Narzędzie Wycinanie", "Snipping Tool"],
                search_desktop_root: true,
                arrow_label: "Win + Shift + S",
            },
        ],
    },
    GuideTopic {
        id: "delete_file",
        title: "Jak usunąć plik lub folder?",
        keywords: &[
            "usunac", "usun", "skasowac", "kosz", "kosza", "delete",
        ],
        steps: &[
            GuideStep {
                instruction: "Kliknij plik lub folder, a potem kliknij ikonę \"Usuń\" (Kosz) lub naciśnij klawisz Delete.",
                shortcut: Some("Delete"),
                ui_candidates: &["Usuń", "Delete"],
                search_desktop_root: true,
                arrow_label: "Kliknij Usuń (Delete)",
            },
        ],
    },
];

pub fn normalize_polish_query(input: &str) -> String {
    input
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'ą' => 'a',
            'ć' => 'c',
            'ę' => 'e',
            'ł' => 'l',
            'ń' => 'n',
            'ó' => 'o',
            'ś' => 's',
            'ź' | 'ż' => 'z',
            other => other,
        })
        .collect()
}

pub fn match_guides(query: &str) -> Vec<&'static GuideTopic> {
    let norm = normalize_polish_query(query);
    let tokens: Vec<&str> = norm
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .collect();

    if tokens.is_empty() {
        return OFFLINE_GUIDES.iter().collect();
    }

    let mut scored: Vec<(usize, &'static GuideTopic)> = OFFLINE_GUIDES
        .iter()
        .filter_map(|topic| {
            let title_norm = normalize_polish_query(topic.title);
            let mut score = 0usize;
            for tok in &tokens {
                if title_norm.contains(tok) {
                    score += 3;
                }
                for kw in topic.keywords {
                    let kw_norm = normalize_polish_query(kw);
                    if kw_norm == *tok {
                        score += 4;
                    } else if kw_norm.contains(tok) || tok.contains(kw_norm.as_str()) {
                        score += 2;
                    }
                }
            }
            (score > 0).then_some((score, topic))
        })
        .collect();

    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    if scored.is_empty() {
        OFFLINE_GUIDES.iter().collect()
    } else {
        scored.into_iter().map(|(_, t)| t).collect()
    }
}

struct GuideSharedState {
    pointer: Arc<ScreenPointerController>,
    hwnd: Mutex<Option<isize>>,
    search_hwnd: Mutex<Option<isize>>,
    list_hwnd: Mutex<Option<isize>>,
    step_label_hwnd: Mutex<Option<isize>>,
    hint_label_hwnd: Mutex<Option<isize>>,
    filtered_indices: Mutex<Vec<usize>>,
    active_topic_idx: Mutex<Option<usize>>,
    active_step_idx: Mutex<usize>,
    last_external_hwnd: Mutex<Option<isize>>,
    last_arrow_sig: Mutex<Option<String>>,
    guide_running: AtomicBool,
}

impl GuideSharedState {
    fn new(pointer: Arc<ScreenPointerController>) -> Self {
        let all: Vec<usize> = (0..OFFLINE_GUIDES.len()).collect();
        Self {
            pointer,
            hwnd: Mutex::new(None),
            search_hwnd: Mutex::new(None),
            list_hwnd: Mutex::new(None),
            step_label_hwnd: Mutex::new(None),
            hint_label_hwnd: Mutex::new(None),
            filtered_indices: Mutex::new(all),
            active_topic_idx: Mutex::new(Some(0)),
            active_step_idx: Mutex::new(0),
            last_external_hwnd: Mutex::new(None),
            last_arrow_sig: Mutex::new(None),
            guide_running: AtomicBool::new(false),
        }
    }
}

pub struct StudentGuideController {
    state: Arc<GuideSharedState>,
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl StudentGuideController {
    pub fn spawn(pointer: Arc<ScreenPointerController>) -> Self {
        let state = Arc::new(GuideSharedState::new(pointer));
        let thread_state = Arc::clone(&state);
        let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();

        let join_handle = std::thread::Builder::new()
            .name("tablica-student-guide".to_string())
            .spawn(move || run_guide_loop(thread_state, tid_tx))
            .ok();

        let thread_id = tid_rx.recv().unwrap_or(0);
        Self {
            state,
            thread_id,
            join_handle,
        }
    }

    pub fn open_window(&self) {
        // Zapisujemy ostatnie okno ucznia przed otwarciem/aktywacją okna Pomocnika.
        let fg = detect_foreground_app();
        let own_hwnd = self.state.hwnd.lock().ok().and_then(|g| *g).unwrap_or(0);
        if fg.hwnd_raw != 0 && fg.hwnd_raw != own_hwnd {
            if let Ok(mut ext) = self.state.last_external_hwnd.lock() {
                *ext = Some(fg.hwnd_raw);
            }
        }
        if let Ok(guard) = self.state.hwnd.lock() {
            if let Some(raw) = *guard {
                // SAFETY: `raw` to aktywny uchwyt okna Pomocnika utworzonego w wątku UI.
                unsafe {
                    let _ =
                        PostMessageW(HWND(raw as *mut _), WM_APP_GUIDE_OPEN, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for StudentGuideController {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: Zamykamy pętlę komunikatów okna Pomocnika.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

static GLOBAL_GUIDE_STATE: std::sync::OnceLock<Arc<GuideSharedState>> = std::sync::OnceLock::new();
static GUIDE_BRUSH_WHITE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
static GUIDE_BRUSH_SOFT: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn white_brush() -> HBRUSH {
    let raw = *GUIDE_BRUSH_WHITE.get_or_init(|| {
        // SAFETY: Tworzymy statyczny pędzel tła #FFFFFF.
        unsafe { CreateSolidBrush(COLORREF(0x00FF_FFFF)).0 as isize }
    });
    HBRUSH(raw as *mut _)
}

fn soft_brush() -> HBRUSH {
    let raw = *GUIDE_BRUSH_SOFT.get_or_init(|| {
        // SAFETY: Tworzymy statyczny pędzel tła #F8FAFC.
        unsafe { CreateSolidBrush(COLORREF(0x00FC_FAF8)).0 as isize }
    });
    HBRUSH(raw as *mut _)
}

fn run_guide_loop(state: Arc<GuideSharedState>, tid_tx: std::sync::mpsc::Sender<u32>) {
    let _ = GLOBAL_GUIDE_STATE.set(Arc::clone(&state));
    // SAFETY: Pobranie ID wątku dla Drop.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = tid_tx.send(tid);

    let class_name = to_wide("TablicaStudentGuideWnd");
    let title = to_wide("Pomocnik ucznia (offline)");

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(guide_wnd_proc),
        hInstance: HINSTANCE::default(),
        hbrBackground: white_brush(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    let (sw, sh) = get_screen_size();
    let wx = (sw - GUIDE_WIN_W - 20).max(20);
    let wy = (sh - GUIDE_WIN_H - 90).max(20);

    // SAFETY: Rejestracja i utworzenie okna Pomocnika ucznia.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            wx,
            wy,
            GUIDE_WIN_W,
            GUIDE_WIN_H,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                warn!(error = %err, "Nie udało się utworzyć okna Pomocnika ucznia");
                return;
            }
        }
    };

    if let Ok(mut guard) = state.hwnd.lock() {
        *guard = Some(hwnd.0 as isize);
    }
    crate::helper::ui_theme::apply_modern_window_chrome(hwnd, true);

    // SAFETY: Tworzenie kontrolek potomnych okna Pomocnika.
    unsafe {
        let ui_font: HFONT = CreateFontW(
            16,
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
            PCWSTR(to_wide("Segoe UI").as_ptr()),
        );
        let bold_font: HFONT = CreateFontW(
            17,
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
            PCWSTR(to_wide("Segoe UI").as_ptr()),
        );
        GUIDE_UI_FONT.store(ui_font.0 as isize, Ordering::SeqCst);
        GUIDE_BOLD_FONT.store(bold_font.0 as isize, Ordering::SeqCst);

        let static_cls = to_wide("STATIC");
        let edit_cls = to_wide("EDIT");
        let list_cls = to_wide("LISTBOX");
        let btn_cls = to_wide("BUTTON");

        let hdr = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(to_wide("Wpisz pytanie lub wybierz temat:").as_ptr()),
            WS_CHILD | WS_VISIBLE,
            14,
            10,
            340,
            22,
            hwnd,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(hdr, WM_SETFONT, WPARAM(bold_font.0 as usize), LPARAM(1));

        let search = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(to_wide("").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            14,
            36,
            340,
            26,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_SEARCH as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(search, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
        if let Ok(mut g) = state.search_hwnd.lock() {
            *g = Some(search.0 as isize);
        }

        let list = CreateWindowExW(
            Default::default(),
            PCWSTR(list_cls.as_ptr()),
            PCWSTR(to_wide("").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(LBS_NOTIFY as u32),
            14,
            68,
            340,
            135,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_LIST as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(list, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
        if let Ok(mut g) = state.list_hwnd.lock() {
            *g = Some(list.0 as isize);
        }

        let start_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(to_wide("Pokaż krok po kroku na ekranie").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            14,
            208,
            340,
            30,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_START_BTN as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            start_btn,
            WM_SETFONT,
            WPARAM(bold_font.0 as usize),
            LPARAM(1),
        );

        let step_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(to_wide("Wybierz pytanie z listy powyżej.").as_ptr()),
            WS_CHILD | WS_VISIBLE,
            14,
            246,
            340,
            22,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_STEP_LABEL as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            step_lbl,
            WM_SETFONT,
            WPARAM(bold_font.0 as usize),
            LPARAM(1),
        );
        if let Ok(mut g) = state.step_label_hwnd.lock() {
            *g = Some(step_lbl.0 as isize);
        }

        let hint_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(
                to_wide("System sam znajdzie przycisk w aktywnym programie i wskaże go strzałką.")
                    .as_ptr(),
            ),
            WS_CHILD | WS_VISIBLE,
            14,
            270,
            340,
            78,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_HINT_LABEL as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(hint_lbl, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));
        if let Ok(mut g) = state.hint_label_hwnd.lock() {
            *g = Some(hint_lbl.0 as isize);
        }

        let prev_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(to_wide("<- Wstecz").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            14,
            354,
            80,
            30,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_PREV_BTN as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(prev_btn, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));

        let point_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(to_wide("Wskaż teraz").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            100,
            354,
            92,
            30,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_POINT_BTN as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(point_btn, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));

        let next_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(to_wide("Dalej ->").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            198,
            354,
            80,
            30,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_NEXT_BTN as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(next_btn, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));

        let stop_btn = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(to_wide("Zakończ").as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            284,
            354,
            70,
            30,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_GUIDE_STOP_BTN as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(stop_btn, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(1));

        populate_topics_listbox(&state, "");
        let _ = SetTimer(hwnd, TIMER_ID_GUIDE_TRACK, 700, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_ID_GUIDE_TRACK);
        let _ = DeleteObject(HGDIOBJ(ui_font.0));
        let _ = DeleteObject(HGDIOBJ(bold_font.0));
    }
}

unsafe fn populate_topics_listbox(state: &GuideSharedState, query: &str) {
    let Some(list_raw) = state.list_hwnd.lock().ok().and_then(|g| *g) else {
        return;
    };
    let list_hwnd = HWND(list_raw as *mut _);
    let _ = SendMessageW(list_hwnd, LB_RESETCONTENT, WPARAM(0), LPARAM(0));

    let matched = match_guides(query);
    let mut indices = Vec::with_capacity(matched.len());
    for topic in matched {
        if let Some(idx) = OFFLINE_GUIDES.iter().position(|t| t.id == topic.id) {
            indices.push(idx);
            let wide = to_wide(topic.title);
            let _ = SendMessageW(
                list_hwnd,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide.as_ptr() as isize),
            );
        }
    }
    if let Ok(mut guard) = state.filtered_indices.lock() {
        *guard = indices;
    }
    let _ = SendMessageW(list_hwnd, LB_SETCURSEL, WPARAM(0), LPARAM(0));
}

unsafe fn update_external_foreground(state: &GuideSharedState) {
    let own_hwnd = state.hwnd.lock().ok().and_then(|g| *g).unwrap_or(0);
    let fg = GetForegroundWindow();
    if !fg.is_invalid() && (fg.0 as isize) != own_hwnd {
        if let Ok(mut g) = state.last_external_hwnd.lock() {
            *g = Some(fg.0 as isize);
        }
    }
}

unsafe fn start_selected_topic(state: &GuideSharedState) {
    let Some(list_raw) = state.list_hwnd.lock().ok().and_then(|g| *g) else {
        return;
    };
    let sel = SendMessageW(HWND(list_raw as *mut _), LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let topic_idx = state
        .filtered_indices
        .lock()
        .ok()
        .and_then(|v| v.get(sel as usize).copied())
        .unwrap_or(0);

    if let Ok(mut g) = state.active_topic_idx.lock() {
        *g = Some(topic_idx);
    }
    if let Ok(mut g) = state.active_step_idx.lock() {
        *g = 0;
    }
    if let Ok(mut g) = state.last_arrow_sig.lock() {
        *g = None;
    }
    state.guide_running.store(true, Ordering::SeqCst);
    refresh_step_ui_and_arrow(state, true);
}

unsafe fn stop_guide(state: &GuideSharedState) {
    state.guide_running.store(false, Ordering::SeqCst);
    if let Ok(mut g) = state.last_arrow_sig.lock() {
        *g = None;
    }
    state.pointer.clear_arrows();
    if let Some(raw) = state.step_label_hwnd.lock().ok().and_then(|g| *g) {
        let _ = SetWindowTextW(
            HWND(raw as *mut _),
            PCWSTR(to_wide("Przewodnik zatrzymany.").as_ptr()),
        );
    }
    if let Some(raw) = state.hint_label_hwnd.lock().ok().and_then(|g| *g) {
        let _ = SetWindowTextW(
            HWND(raw as *mut _),
            PCWSTR(to_wide("Wybierz inne pytanie z listy, jeśli potrzebujesz pomocy.").as_ptr()),
        );
    }
}

unsafe fn refresh_step_ui_and_arrow(state: &GuideSharedState, force_draw: bool) {
    let topic_idx = match state.active_topic_idx.lock().ok().and_then(|g| *g) {
        Some(idx) if idx < OFFLINE_GUIDES.len() => idx,
        _ => return,
    };
    let topic = &OFFLINE_GUIDES[topic_idx];
    let step_idx = state
        .active_step_idx
        .lock()
        .map(|g| (*g).min(topic.steps.len().saturating_sub(1)))
        .unwrap_or(0);
    let step = &topic.steps[step_idx];

    if let Some(raw) = state.step_label_hwnd.lock().ok().and_then(|g| *g) {
        let sc = step
            .shortcut
            .map(|s| format!("  [{s}]"))
            .unwrap_or_default();
        let text = format!("Krok {} z {}{sc}", step_idx + 1, topic.steps.len());
        let _ = SetWindowTextW(HWND(raw as *mut _), PCWSTR(to_wide(&text).as_ptr()));
    }
    if let Some(raw) = state.hint_label_hwnd.lock().ok().and_then(|g| *g) {
        let _ = SetWindowTextW(
            HWND(raw as *mut _),
            PCWSTR(to_wide(step.instruction).as_ptr()),
        );
    }

    if !state.guide_running.load(Ordering::SeqCst) {
        return;
    }

    let ext_hwnd = state.last_external_hwnd.lock().ok().and_then(|g| *g);
    let (from_x, from_y, to_x, to_y, label) = if let Some(found) =
        locate_ui_element(step.ui_candidates, ext_hwnd, step.search_desktop_root)
    {
        (
            found.from_x,
            found.from_y,
            found.to_x,
            found.to_y,
            format!("{} ({})", step.arrow_label, found.matched_name),
        )
    } else {
        // Jeśli nie znaleziono elementu na ekranie, wskazujemy środek okna docelowego z etykietą kroku.
        let (sw, sh) = get_screen_size();
        let fg = detect_foreground_app();
        let own_hwnd = state.hwnd.lock().ok().and_then(|g| *g).unwrap_or(0);
        let target_rect = if fg.hwnd_raw != 0 && fg.hwnd_raw != own_hwnd {
            fg.rect
        } else {
            (sw / 5, sh / 5, (sw * 4) / 5, (sh * 4) / 5)
        };
        let (fx, fy, tx, ty) = fallback_center_arrow_for_rect(target_rect, sw, sh);
        (fx, fy, tx, ty, step.arrow_label.to_string())
    };

    let sig = format!("{step_idx}:{:.2}:{:.2}:{label}", to_x, to_y);
    let should_emit = if force_draw {
        true
    } else {
        state
            .last_arrow_sig
            .lock()
            .ok()
            .map(|g| g.as_deref() != Some(sig.as_str()))
            .unwrap_or(true)
    };

    if should_emit {
        if let Ok(mut g) = state.last_arrow_sig.lock() {
            *g = Some(sig);
        }
        state.pointer.clear_arrows();
        state.pointer.add_arrow(ScreenArrow {
            id: format!("guide-{}-{}", topic.id, step_idx),
            from_x,
            from_y,
            to_x,
            to_y,
            label,
            color: "#2563EB".to_string(),
            sender_name: "Pomocnik".to_string(),
            duration_secs: 10,
        });
    }
}

unsafe extern "system" fn guide_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_GUIDE_OPEN => {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW
                    | SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
            );
            let _ = SetForegroundWindow(hwnd);
            if let Some(state) = GLOBAL_GUIDE_STATE.get() {
                if let Some(s_raw) = state.search_hwnd.lock().ok().and_then(|g| *g) {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(HWND(
                        s_raw as *mut _,
                    ));
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID_GUIDE_TRACK {
                if let Some(state) = GLOBAL_GUIDE_STATE.get() {
                    update_external_foreground(state);
                    if state.guide_running.load(Ordering::SeqCst) {
                        refresh_step_ui_and_arrow(state, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as isize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            if let Some(state) = GLOBAL_GUIDE_STATE.get() {
                if id == IDC_GUIDE_SEARCH && code == EN_CHANGE {
                    if let Some(s_raw) = state.search_hwnd.lock().ok().and_then(|g| *g) {
                        let mut buf = [0u16; 128];
                        let len = GetWindowTextW(HWND(s_raw as *mut _), &mut buf);
                        let q = if len > 0 {
                            String::from_utf16_lossy(&buf[..len as usize])
                        } else {
                            String::new()
                        };
                        populate_topics_listbox(state, &q);
                    }
                } else if id == IDC_GUIDE_LIST && (code == LBN_DBLCLK || code == LBN_SELCHANGE) {
                    if code == LBN_DBLCLK {
                        start_selected_topic(state);
                    } else {
                        let sel = state
                            .list_hwnd
                            .lock()
                            .ok()
                            .and_then(|g| *g)
                            .map(|raw| {
                                SendMessageW(
                                    HWND(raw as *mut _),
                                    LB_GETCURSEL,
                                    WPARAM(0),
                                    LPARAM(0),
                                )
                                .0
                            })
                            .unwrap_or(0);
                        if let Some(tidx) = state
                            .filtered_indices
                            .lock()
                            .ok()
                            .and_then(|v| v.get(sel as usize).copied())
                        {
                            if let Ok(mut g) = state.active_topic_idx.lock() {
                                *g = Some(tidx);
                            }
                            if let Ok(mut g) = state.active_step_idx.lock() {
                                *g = 0;
                            }
                            refresh_step_ui_and_arrow(state, false);
                        }
                    }
                } else if id == IDC_GUIDE_START_BTN {
                    start_selected_topic(state);
                } else if id == IDC_GUIDE_POINT_BTN {
                    state.guide_running.store(true, Ordering::SeqCst);
                    refresh_step_ui_and_arrow(state, true);
                } else if id == IDC_GUIDE_NEXT_BTN {
                    if let Some(tidx) = state.active_topic_idx.lock().ok().and_then(|g| *g) {
                        let total = OFFLINE_GUIDES[tidx].steps.len();
                        if let Ok(mut s) = state.active_step_idx.lock() {
                            if *s + 1 < total {
                                *s += 1;
                            }
                        }
                        state.guide_running.store(true, Ordering::SeqCst);
                        refresh_step_ui_and_arrow(state, true);
                    }
                } else if id == IDC_GUIDE_PREV_BTN {
                    if let Ok(mut s) = state.active_step_idx.lock() {
                        *s = s.saturating_sub(1);
                    }
                    state.guide_running.store(true, Ordering::SeqCst);
                    refresh_step_ui_and_arrow(state, true);
                } else if id == IDC_GUIDE_STOP_BTN {
                    stop_guide(state);
                }
            }
            LRESULT(0)
        }
        WM_DRAWITEM_MSG => {
            let dis = &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT);
            let ui_font = HFONT(GUIDE_UI_FONT.load(Ordering::SeqCst) as *mut _);
            let bold_font = HFONT(GUIDE_BOLD_FONT.load(Ordering::SeqCst) as *mut _);
            match dis.CtlID as isize {
                IDC_GUIDE_START_BTN => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Pokaż krok po kroku na ekranie",
                        crate::helper::ui_theme::FluentBtnStyle::Primary,
                        bold_font,
                    );
                    LRESULT(1)
                }
                IDC_GUIDE_PREV_BTN => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "<- Wstecz",
                        crate::helper::ui_theme::FluentBtnStyle::Secondary,
                        ui_font,
                    );
                    LRESULT(1)
                }
                IDC_GUIDE_POINT_BTN => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Wskaż teraz",
                        crate::helper::ui_theme::FluentBtnStyle::Secondary,
                        ui_font,
                    );
                    LRESULT(1)
                }
                IDC_GUIDE_NEXT_BTN => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Dalej ->",
                        crate::helper::ui_theme::FluentBtnStyle::Secondary,
                        ui_font,
                    );
                    LRESULT(1)
                }
                IDC_GUIDE_STOP_BTN => {
                    crate::helper::ui_theme::draw_fluent_button(
                        dis,
                        "Zakończ",
                        crate::helper::ui_theme::FluentBtnStyle::Danger,
                        ui_font,
                    );
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, COLORREF(0x002A_170F));
            LRESULT(white_brush().0 as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wparam.0 as *mut _);
            let _ = SetBkColor(hdc, COLORREF(0x00FC_FAF8));
            let _ = SetTextColor(hdc, COLORREF(0x002A_170F));
            LRESULT(soft_brush().0 as isize)
        }
        WM_CLOSE => {
            if let Some(state) = GLOBAL_GUIDE_STATE.get() {
                stop_guide(state);
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_polish_queries_without_diacritics() {
        let res = match_guides("jak zrobic nowy folder");
        assert_eq!(res[0].id, "create_folder");

        let res_save = match_guides("jak zapisac rysunek");
        assert_eq!(res_save[0].id, "save_file");

        let res_copy = match_guides("skopiowac tekst");
        assert_eq!(res_copy[0].id, "copy_paste");
    }

    #[test]
    fn empty_query_returns_all_offline_guides() {
        let all = match_guides("   ");
        assert_eq!(all.len(), OFFLINE_GUIDES.len());
    }
}
