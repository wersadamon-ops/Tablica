//! Wspólny system wizualny Windows 11 Fluent dla natywnych okien aplikacji ucznia.
//! Paleta `COLORREF` (format BGR) odpowiada 1:1 tokenom OKLCH z Web UI Tablica v7.0.

use std::ffi::c_void;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, LineTo, MoveToEx, RoundRect,
    SelectObject, SetBkMode, SetTextColor, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};

/// Tworzy `COLORREF` z kanałów `(R, G, B)` (Windows GDI przechowuje kolor jako `0x00BBGGRR`).
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(((b as u32) << 16) | ((g as u32) << 8) | (r as u32))
}

// Paleta Tablica v7.0 (spójna z web/src/styles/tokens.css)
pub const BG_WINDOW: COLORREF = rgb(244, 246, 250); // #F4F6FA
pub const SURFACE: COLORREF = rgb(255, 255, 255); // #FFFFFF
pub const SURFACE_SOFT: COLORREF = rgb(248, 250, 252); // #F8FAFC
pub const SURFACE_HOVER: COLORREF = rgb(241, 245, 249); // #F1F5F9
pub const BORDER: COLORREF = rgb(203, 213, 225); // #CBD5E1
pub const BORDER_SUBTLE: COLORREF = rgb(226, 232, 240); // #E2E8F0
pub const BORDER_STRONG: COLORREF = rgb(148, 163, 184); // #94A3B8

pub const TEXT_PRIMARY: COLORREF = rgb(15, 23, 42); // #0F172A
pub const TEXT_SECONDARY: COLORREF = rgb(51, 65, 85); // #334155
pub const TEXT_MUTED: COLORREF = rgb(100, 116, 139); // #64748B

pub const PRIMARY: COLORREF = rgb(37, 99, 235); // #2563EB
pub const PRIMARY_HOVER: COLORREF = rgb(29, 78, 216); // #1D4ED8
pub const PRIMARY_SOFT: COLORREF = rgb(239, 246, 255); // #EFF6FF
pub const INDIGO: COLORREF = rgb(67, 56, 202); // #4338CA

pub const SUCCESS: COLORREF = rgb(22, 163, 74); // #16A34A
pub const SUCCESS_SOFT: COLORREF = rgb(240, 253, 244); // #F0FDF4
pub const SUCCESS_BORDER: COLORREF = rgb(134, 239, 172); // #86EFAC
pub const SUCCESS_TEXT: COLORREF = rgb(21, 122, 45); // #157A2D

pub const WARN: COLORREF = rgb(217, 119, 6); // #D97706
pub const WARN_SOFT: COLORREF = rgb(255, 251, 235); // #FFFBEB
pub const WARN_BORDER: COLORREF = rgb(253, 230, 138); // #FDE68A
pub const WARN_TEXT: COLORREF = rgb(146, 64, 14); // #92400E

pub const DANGER: COLORREF = rgb(220, 38, 38); // #DC2626
pub const DANGER_SOFT: COLORREF = rgb(254, 242, 242); // #FEF2F2
pub const DANGER_BORDER: COLORREF = rgb(252, 165, 165); // #FCA5A5
pub const DANGER_TEXT: COLORREF = rgb(153, 27, 27); // #991B1B

// Ciemna paleta (Windows 11 Dark Mode)
pub const DARK_SURFACE: COLORREF = rgb(15, 23, 42); // #0F172A
pub const DARK_SURFACE_SOFT: COLORREF = rgb(30, 41, 59); // #1E293B
pub const DARK_BORDER: COLORREF = rgb(51, 65, 85); // #334155
pub const DARK_TEXT: COLORREF = rgb(248, 250, 252); // #F8FAFC
pub const DARK_TEXT_MUTED: COLORREF = rgb(148, 163, 184); // #94A3B8

/// Wykrywa, czy użytkownik Windows korzysta z ciemnego motywu aplikacji (`AppsUseLightTheme == 0`).
pub fn is_windows_dark_mode() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let value_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut data: u32 = 1;
    let mut data_size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: Bezpieczny odczyt DWORD z rejestru HKCU (brak modyfikacji, znany rozmiar bufora).
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut data_size),
        )
    };
    status.is_ok() && data == 0
}

/// Stały odstęp między pływającymi pigułkami HUD ucznia (naprawia sklejony układ).
pub const HUD_DOCK_GAP: i32 = 8;

/// Zaokrąglenie rogów pigułek HUD (squircle zgodny z Windows 11).
pub const HUD_PILL_RADIUS: i32 = 16;

/// Wylicza pozycje `x` pigułek HUD od prawej do lewej ze stałym odstępem `HUD_DOCK_GAP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudDockPositions {
    pub hand_x: i32,
    pub chat_x: Option<i32>,
    pub mod_x: Option<i32>,
    pub guide_x: Option<i32>,
    pub submit_x: Option<i32>,
}

pub fn compute_hud_dock_positions(
    screen_w: i32,
    pill_size: i32,
    has_chat: bool,
    is_mod: bool,
    has_guide: bool,
    has_submit: bool,
) -> HudDockPositions {
    let right_margin = 16;
    let hand_x = (screen_w - pill_size - right_margin).max(8);
    let mut cursor = hand_x;

    let chat_x = if has_chat {
        cursor = (cursor - HUD_DOCK_GAP - pill_size).max(8);
        Some(cursor)
    } else {
        None
    };

    let mod_w = 54;
    let mod_x = if is_mod {
        cursor = (cursor - HUD_DOCK_GAP - mod_w).max(8);
        Some(cursor)
    } else {
        None
    };

    let guide_x = if has_guide {
        cursor = (cursor - HUD_DOCK_GAP - pill_size).max(8);
        Some(cursor)
    } else {
        None
    };

    let submit_x = if has_submit {
        cursor = (cursor - HUD_DOCK_GAP - pill_size).max(8);
        Some(cursor)
    } else {
        None
    };

    HudDockPositions {
        hand_x,
        chat_x,
        mod_x,
        guide_x,
        submit_x,
    }
}

/// Bezpiecznie włącza zaokrąglone rogi Windows 11 (`DWMWA_WINDOW_CORNER_PREFERENCE = 2`)
/// oraz opcjonalnie jasny pasek tytułu (`#FFFFFF`, tekst `#0F172A`, ramka `#CBD5E1`).
/// Na Windows 10 lub przy braku `dwmapi.dll` kończy się bez błędu.
pub fn apply_modern_window_chrome(hwnd: HWND, apply_caption: bool) {
    type DwmSetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWCP_ROUND: u32 = 2;
    let dark_mode = is_windows_dark_mode();

    let dll_name: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
    // SAFETY: Dynamiczne ładowanie standardowej biblioteki systemowej `dwmapi.dll`.
    unsafe {
        let Ok(hmod) = LoadLibraryW(PCWSTR(dll_name.as_ptr())) else {
            return;
        };
        let proc_name = b"DwmSetWindowAttribute\0";
        let Some(proc_addr) = GetProcAddress(hmod, PCSTR(proc_name.as_ptr())) else {
            let _ = FreeLibrary(hmod);
            return;
        };
        let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(proc_addr);

        let dark_val: u32 = if dark_mode { 1 } else { 0 };
        let _ = set_attr(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        let corner_pref: u32 = DWMWCP_ROUND;
        let _ = set_attr(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner_pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        if apply_caption {
            let border = if dark_mode { DARK_BORDER.0 } else { BORDER.0 };
            let caption = if dark_mode { DARK_SURFACE.0 } else { SURFACE.0 };
            let text = if dark_mode {
                DARK_TEXT.0
            } else {
                TEXT_PRIMARY.0
            };
            let _ = set_attr(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = set_attr(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = set_attr(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&text as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }

        let _ = FreeLibrary(hmod);
    }
}

/// Rysuje zaokrąglony prostokąt GDI z bezpiecznym przywróceniem pióra i pędzla.
///
/// # Safety
/// Wymaga ważnego uchwytu `HDC`.
pub unsafe fn draw_round_rect(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluentBtnStyle {
    Primary,
    Secondary,
    Success,
    Danger,
    Ghost,
}

/// Rysuje nowoczesny przycisk `BS_OWNERDRAW` w stylu Windows 11 Fluent.
///
/// # Safety
/// Wywoływana z obsługi `WM_DRAWITEM` dla ważnego `DRAWITEMSTRUCT`.
pub unsafe fn draw_fluent_button(
    dis: &DRAWITEMSTRUCT,
    label: &str,
    style: FluentBtnStyle,
    font: HFONT,
) {
    let hdc = dis.hDC;
    if hdc.is_invalid() {
        return;
    }
    let rc = dis.rcItem;
    let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
    let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0;

    let (fill, border, text_c) = if disabled {
        (SURFACE_SOFT, BORDER_SUBTLE, TEXT_MUTED)
    } else {
        match style {
            FluentBtnStyle::Primary => (
                if selected { PRIMARY_HOVER } else { PRIMARY },
                if selected { PRIMARY_HOVER } else { PRIMARY },
                SURFACE,
            ),
            FluentBtnStyle::Secondary => (
                if selected {
                    SURFACE_HOVER
                } else {
                    SURFACE_SOFT
                },
                if focused { PRIMARY } else { BORDER },
                TEXT_PRIMARY,
            ),
            FluentBtnStyle::Success => (
                if selected { rgb(21, 128, 61) } else { SUCCESS },
                if selected { rgb(21, 128, 61) } else { SUCCESS },
                SURFACE,
            ),
            FluentBtnStyle::Danger => (
                if selected {
                    rgb(185, 28, 28)
                } else {
                    DANGER_SOFT
                },
                if selected {
                    rgb(185, 28, 28)
                } else {
                    DANGER_BORDER
                },
                if selected { SURFACE } else { DANGER_TEXT },
            ),
            FluentBtnStyle::Ghost => (
                if selected { SURFACE_HOVER } else { SURFACE },
                if focused { BORDER } else { SURFACE },
                TEXT_MUTED,
            ),
        }
    };

    // Wyczyść narożniki poza zaokrąglonym przyciskiem
    let bg_brush = CreateSolidBrush(SURFACE);
    let _ = windows::Win32::Graphics::Gdi::FillRect(hdc, &rc, bg_brush);
    let _ = DeleteObject(HGDIOBJ(bg_brush.0));

    let border_w = if focused && !disabled { 2 } else { 1 };
    draw_round_rect(hdc, rc, 10, fill, border, border_w);

    let old_font = if !font.is_invalid() {
        SelectObject(hdc, HGDIOBJ(font.0))
    } else {
        HGDIOBJ::default()
    };
    let _ = SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_c);

    let mut text_u16: Vec<u16> = label.encode_utf16().collect();
    let mut draw_rc = rc;
    DrawTextW(
        hdc,
        &mut text_u16,
        &mut draw_rc,
        windows::Win32::Graphics::Gdi::DT_CENTER
            | windows::Win32::Graphics::Gdi::DT_VCENTER
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
    );

    if !old_font.is_invalid() {
        SelectObject(hdc, old_font);
    }
}

/// Rysuje ostrą wektorową ikonę zegara w zadanym kwadracie `(cx, cy, r)`.
///
/// # Safety
/// Wymaga ważnego `HDC`.
pub unsafe fn draw_icon_clock(hdc: HDC, cx: i32, cy: i32, r: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 2, color);
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(
        hdc,
        windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH),
    );
    let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    let _ = MoveToEx(hdc, cx, cy, None);
    let _ = LineTo(hdc, cx, cy - (r * 6) / 10);
    let _ = MoveToEx(hdc, cx, cy, None);
    let _ = LineTo(hdc, cx + (r * 5) / 10, cy + (r * 2) / 10);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

/// Rysuje ostrą wektorową ikonę dymka czatu.
///
/// # Safety
/// Wymaga ważnego `HDC`.
pub unsafe fn draw_icon_chat(hdc: HDC, cx: i32, cy: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 2, color);
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(
        hdc,
        windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH),
    );
    let _ = RoundRect(hdc, cx - 10, cy - 8, cx + 10, cy + 5, 6, 6);
    let _ = MoveToEx(hdc, cx - 4, cy + 5, None);
    let _ = LineTo(hdc, cx - 7, cy + 9);
    let _ = LineTo(hdc, cx + 1, cy + 5);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

/// Rysuje ostrą wektorową ikonę wysyłania pliku (strzałka w górę + tacka).
///
/// # Safety
/// Wymaga ważnego `HDC`.
pub unsafe fn draw_icon_upload(hdc: HDC, cx: i32, cy: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 2, color);
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    // Strzałka w górę
    let _ = MoveToEx(hdc, cx, cy + 4, None);
    let _ = LineTo(hdc, cx, cy - 8);
    let _ = MoveToEx(hdc, cx - 5, cy - 3, None);
    let _ = LineTo(hdc, cx, cy - 8);
    let _ = LineTo(hdc, cx + 5, cy - 3);
    // Tacka u dołu
    let _ = MoveToEx(hdc, cx - 9, cy + 4, None);
    let _ = LineTo(hdc, cx - 9, cy + 8);
    let _ = LineTo(hdc, cx + 9, cy + 8);
    let _ = LineTo(hdc, cx + 9, cy + 4);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_dock_positions_have_consistent_8px_gap_and_no_overlap() {
        let p = compute_hud_dock_positions(1920, 48, true, true, true, true);
        assert_eq!(p.hand_x, 1920 - 48 - 16);
        assert_eq!(p.chat_x, Some(p.hand_x - 48 - HUD_DOCK_GAP));
        let chat_x = p.chat_x.expect("chat_x");
        assert_eq!(p.mod_x, Some(chat_x - 54 - HUD_DOCK_GAP));
        let mod_x = p.mod_x.expect("mod_x");
        assert_eq!(p.guide_x, Some(mod_x - 48 - HUD_DOCK_GAP));
        let guide_x = p.guide_x.expect("guide_x");
        assert_eq!(p.submit_x, Some(guide_x - 48 - HUD_DOCK_GAP));

        let p_min = compute_hud_dock_positions(1366, 48, false, false, true, true);
        assert_eq!(p_min.chat_x, None);
        assert_eq!(p_min.mod_x, None);
        assert_eq!(p_min.guide_x, Some(p_min.hand_x - 48 - HUD_DOCK_GAP));
        let g = p_min.guide_x.expect("guide_x");
        assert_eq!(p_min.submit_x, Some(g - 48 - HUD_DOCK_GAP));
    }

    #[test]
    fn colorref_rgb_packs_bgr_correctly() {
        assert_eq!(PRIMARY.0, 0x00EB_6325);
        assert_eq!(SUCCESS.0, 0x004A_A316);
        assert_eq!(TEXT_PRIMARY.0, 0x002A_170F);
    }

    #[test]
    fn windows_dark_mode_probe_does_not_panic() {
        let _ = is_windows_dark_mode();
    }
}
