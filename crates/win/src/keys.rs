use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

/// Whether one key or mouse button is held, given by its Windows code. The key
/// goes on working in other programs. No other key is ever looked at.
pub fn is_key_down(key: u16) -> bool {
    // SAFETY: only takes a number. The sign says whether the key is down now.
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}
