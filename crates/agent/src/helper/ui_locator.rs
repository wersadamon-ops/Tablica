use std::collections::VecDeque;
use tracing::debug;
use windows::Win32::Foundation::{HWND, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
};

const MAX_UIA_NODES_VISITED: usize = 700;
const MAX_UIA_DEPTH: usize = 12;

type UiMatch = (u8, String, (i32, i32, i32, i32));

#[derive(Debug, Clone, Default)]
pub struct ForegroundContext {
    pub hwnd_raw: isize,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Debug, Clone)]
pub struct LocatedTarget {
    pub matched_name: String,
    pub from_x: f32,
    pub from_y: f32,
    pub to_x: f32,
    pub to_y: f32,
}

pub fn get_screen_size() -> (i32, i32) {
    // SAFETY: Bezpieczne odczytanie wymiarów głównego monitora.
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let h = GetSystemMetrics(SM_CYSCREEN).max(480);
        (w, h)
    }
}

pub fn detect_foreground_app() -> ForegroundContext {
    // SAFETY: Bezpieczne odczytanie uchwytu i prostokąta aktywnego okna.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return ForegroundContext::default();
        }
        let mut rc = RECT::default();
        let rect = if GetWindowRect(hwnd, &mut rc).is_ok() {
            (rc.left, rc.top, rc.right, rc.bottom)
        } else {
            (0, 0, 0, 0)
        };

        ForegroundContext {
            hwnd_raw: hwnd.0 as isize,
            rect,
        }
    }
}

pub fn locate_ui_element(
    candidates: &[&str],
    foreground_hwnd_raw: Option<isize>,
    search_desktop_root: bool,
) -> Option<LocatedTarget> {
    if candidates.is_empty() {
        return None;
    }
    let (sw, sh) = get_screen_size();

    // SAFETY: Inicjalizacja COM i przejście drzewa UI Automation po aktywnym oknie lub pulpicie.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            debug!(?hr, "CoInitializeEx nie powiodło się w ui_locator");
            return None;
        }

        let result =
            locate_ui_element_inner(candidates, foreground_hwnd_raw, search_desktop_root, sw, sh);

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

unsafe fn locate_ui_element_inner(
    candidates: &[&str],
    foreground_hwnd_raw: Option<isize>,
    search_desktop_root: bool,
    sw: i32,
    sh: i32,
) -> Option<LocatedTarget> {
    let automation: IUIAutomation =
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
    let walker: IUIAutomationTreeWalker = automation.ControlViewWalker().ok()?;

    let root: IUIAutomationElement = if !search_desktop_root {
        if let Some(raw) = foreground_hwnd_raw.filter(|&v| v != 0) {
            automation
                .ElementFromHandle(HWND(raw as *mut _))
                .or_else(|_| automation.GetRootElement())
                .ok()?
        } else {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() {
                automation
                    .ElementFromHandle(fg)
                    .or_else(|_| automation.GetRootElement())
                    .ok()?
            } else {
                automation.GetRootElement().ok()?
            }
        }
    } else {
        automation.GetRootElement().ok()?
    };

    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut visited = 0usize;

    let mut best_match: Option<UiMatch> = None;

    while let Some((elem, depth)) = queue.pop_front() {
        if visited >= MAX_UIA_NODES_VISITED {
            break;
        }
        visited += 1;

        if depth > 0 {
            if let Some((score, name, rect)) = inspect_element(&elem, candidates, sw, sh) {
                if score == 2 {
                    let (from_x, from_y, to_x, to_y) = compute_arrow_for_rect(rect, sw, sh);
                    return Some(LocatedTarget {
                        matched_name: name,
                        from_x,
                        from_y,
                        to_x,
                        to_y,
                    });
                }
                if best_match.is_none() {
                    best_match = Some((score, name, rect));
                }
            }
        }

        if depth >= MAX_UIA_DEPTH {
            continue;
        }

        if let Ok(mut child) = walker.GetFirstChildElement(&elem) {
            loop {
                queue.push_back((child.clone(), depth + 1));
                match walker.GetNextSiblingElement(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }
    }

    best_match.map(|(_, name, rect)| {
        let (from_x, from_y, to_x, to_y) = compute_arrow_for_rect(rect, sw, sh);
        LocatedTarget {
            matched_name: name,
            from_x,
            from_y,
            to_x,
            to_y,
        }
    })
}

unsafe fn inspect_element(
    elem: &IUIAutomationElement,
    candidates: &[&str],
    sw: i32,
    sh: i32,
) -> Option<UiMatch> {
    if let Ok(offscreen) = elem.CurrentIsOffscreen() {
        if offscreen.as_bool() {
            return None;
        }
    }
    let name_bstr = elem.CurrentName().ok()?;
    let raw_name = name_bstr.to_string();
    if raw_name.trim().is_empty() {
        return None;
    }

    let score = match_ui_candidate_score(&raw_name, candidates)?;

    let rc = elem.CurrentBoundingRectangle().ok()?;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 2 || h <= 2 || rc.right <= 0 || rc.bottom <= 0 || rc.left >= sw || rc.top >= sh {
        return None;
    }
    // Pomijamy gigantyczne kontenery obejmujące prawie cały ekran (szukamy przycisków/menu).
    if w > (sw * 85) / 100 && h > (sh * 85) / 100 {
        return None;
    }

    Some((score, raw_name, (rc.left, rc.top, rc.right, rc.bottom)))
}

pub fn normalize_ui_label(raw: &str) -> String {
    let without_tab = raw.split('\t').next().unwrap_or(raw);
    let without_paren = without_tab.split(" (").next().unwrap_or(without_tab);
    without_paren
        .replace('&', "")
        .trim()
        .to_lowercase()
        .replace("...", "")
        .replace('…', "")
        .trim()
        .to_string()
}

pub fn match_ui_candidate_score(raw_name: &str, candidates: &[&str]) -> Option<u8> {
    let norm = normalize_ui_label(raw_name);
    if norm.is_empty() {
        return None;
    }
    for cand in candidates {
        let c = normalize_ui_label(cand);
        if c.is_empty() {
            continue;
        }
        if norm == c {
            return Some(2);
        }
    }
    for cand in candidates {
        let c = normalize_ui_label(cand);
        if c.len() >= 3 && (norm.starts_with(&c) || norm.contains(&format!(" {c}"))) {
            return Some(1);
        }
    }
    None
}

pub fn compute_arrow_for_rect(
    rect: (i32, i32, i32, i32),
    screen_w: i32,
    screen_h: i32,
) -> (f32, f32, f32, f32) {
    let sw = screen_w.max(1) as f32;
    let sh = screen_h.max(1) as f32;
    let cx = ((rect.0 + rect.2) as f32 * 0.5 / sw).clamp(0.02, 0.98);
    let cy = ((rect.1 + rect.3) as f32 * 0.5 / sh).clamp(0.02, 0.98);

    // Ogon strzałki kierujemy w stronę środka ekranu, aby był dobrze widoczny.
    let dx = if cx < 0.5 { 0.09 } else { -0.09 };
    let dy = if cy < 0.5 { 0.11 } else { -0.11 };

    let from_x = (cx + dx).clamp(0.04, 0.96);
    let from_y = (cy + dy).clamp(0.04, 0.96);
    (from_x, from_y, cx, cy)
}

pub fn fallback_center_arrow_for_rect(
    rect: (i32, i32, i32, i32),
    screen_w: i32,
    screen_h: i32,
) -> (f32, f32, f32, f32) {
    let (l, t, r, b) = rect;
    if r - l > 100 && b - t > 100 {
        compute_arrow_for_rect(rect, screen_w, screen_h)
    } else {
        (0.38, 0.36, 0.50, 0.48)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_windows_menu_labels_and_accelerators() {
        assert_eq!(
            normalize_ui_label("&Zapisz jako...\tCtrl+Shift+S"),
            "zapisz jako"
        );
        assert_eq!(normalize_ui_label("Plik (Alt+F)"), "plik");
        assert_eq!(normalize_ui_label("Nowy folder…"), "nowy folder");
    }

    #[test]
    fn scores_exact_and_prefix_matches_correctly() {
        assert_eq!(
            match_ui_candidate_score("&Zapisz\tCtrl+S", &["Zapisz", "Save"]),
            Some(2)
        );
        assert_eq!(
            match_ui_candidate_score("Zapisz jako", &["Zapisz"]),
            Some(1)
        );
        assert_eq!(
            match_ui_candidate_score("Otwórz plik", &["Zapisz", "Folder"]),
            None
        );
    }

    #[test]
    fn arrow_endpoints_stay_within_screen_bounds() {
        let (fx, fy, tx, ty) = compute_arrow_for_rect((0, 0, 60, 30), 1920, 1080);
        assert!((0.02..=0.98).contains(&tx));
        assert!((0.02..=0.98).contains(&ty));
        assert!((0.04..=0.96).contains(&fx));
        assert!((0.04..=0.96).contains(&fy));
    }
}
