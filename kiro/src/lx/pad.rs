//! Gamepads for Linux programs: `/dev/input/eventN` (`kiro::usb::pad`).

/// A gamepad has something new, or is gone.
pub fn changed() {
    super::io::changed();
}
