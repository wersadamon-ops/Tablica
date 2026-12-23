use anyhow::anyhow;
use tablica_protocol::protocol::{InputEvent, MouseBtn};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};

/// Przelicza znormalizowaną współrzędną `0.0..=1.0` na zakres wirtualnego pulpitu Win32 (`0..=65535`).
pub fn norm_to_absolute(norm: f32) -> i32 {
    let clamped = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (clamped * 65535.0).round() as i32
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 // PageUp, PageDown, End, Home, Left, Up, Right, Down
            | 0x2D..=0x2E // Insert, Delete
            | 0x5B..=0x5D // LWin, RWin, Apps
            | 0x6F // Divide
            | 0x90 // NumLock
            | 0xA3 // RControl
            | 0xA5 // RMenu (AltGr)
    )
}

/// Wstrzykuje zdarzenie myszy lub klawiatury do aktywnej sesji pulpitu ucznia przez Win32 `SendInput`.
pub fn inject_input(event: &InputEvent) -> anyhow::Result<()> {
    let inputs = build_win32_inputs(event);
    if inputs.is_empty() {
        return Ok(());
    }

    // SAFETY: `inputs` jest ważnym, ciągłym wycinkiem zainicjalizowanych struktur `INPUT`
    // przekazanym zgodnie z kontraktem `SendInput`.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        return Err(anyhow!(
            "SendInput nie wstrzyknął żadnego zdarzenia: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Buduje wektor struktur Win32 `INPUT` dla podanego zdarzenia wejściowego.
pub fn build_win32_inputs(event: &InputEvent) -> Vec<INPUT> {
    match event {
        InputEvent::MouseMove { x_norm, y_norm } => {
            vec![make_mouse_input(
                norm_to_absolute(*x_norm),
                norm_to_absolute(*y_norm),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            )]
        }
        InputEvent::MouseButton {
            button,
            down,
            x_norm,
            y_norm,
        } => {
            let btn_flag = match (button, *down) {
                (MouseBtn::Left, true) => MOUSEEVENTF_LEFTDOWN,
                (MouseBtn::Left, false) => MOUSEEVENTF_LEFTUP,
                (MouseBtn::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                (MouseBtn::Right, false) => MOUSEEVENTF_RIGHTUP,
                (MouseBtn::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                (MouseBtn::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            };
            vec![make_mouse_input(
                norm_to_absolute(*x_norm),
                norm_to_absolute(*y_norm),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | btn_flag,
            )]
        }
        InputEvent::MouseWheel { delta_y } => {
            vec![make_mouse_input(0, 0, (*delta_y) as u32, MOUSEEVENTF_WHEEL)]
        }
        InputEvent::KeyEvent { vk, down } => {
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if !*down {
                flags |= KEYEVENTF_KEYUP;
            }
            if is_extended_vk(*vk) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            vec![make_key_input(VIRTUAL_KEY(*vk), 0, flags)]
        }
        InputEvent::TextInput { ch } => {
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let mut out = Vec::with_capacity(units.len() * 2);
            for &unit in units.iter() {
                out.push(make_key_input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                out.push(make_key_input(
                    VIRTUAL_KEY(0),
                    unit,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                ));
            }
            out
        }
    }
}

fn make_mouse_input(
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_normalized_coords_and_polish_unicode_text() {
        assert_eq!(norm_to_absolute(0.0), 0);
        assert_eq!(norm_to_absolute(0.5), 32768);
        assert_eq!(norm_to_absolute(1.0), 65535);
        assert_eq!(norm_to_absolute(-3.0), 0);
        assert_eq!(norm_to_absolute(f32::NAN), 0);

        let inputs = build_win32_inputs(&InputEvent::TextInput { ch: 'ł' });
        assert_eq!(inputs.len(), 2);
        // SAFETY: Pole `Anonymous.ki` było właśnie zainicjalizowane w `make_key_input`.
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wScan, 'ł' as u16);
            assert_eq!(
                inputs[1].Anonymous.ki.dwFlags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
        }
    }
}
