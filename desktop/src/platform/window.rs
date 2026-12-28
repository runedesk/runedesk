//! How large the window is when it opens and where, how the system finds it, and what
//! happens when there is none.

use egui::{
    Context, Rect, UserAttentionType, Vec2, ViewportBuilder, ViewportCommand, ViewportId, vec2,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent};
use winit::window::WindowId;

/// The window a dialog of the system belongs to, so it opens in front of it.
/// Zero where the system does not need to know.
#[derive(Clone, Copy, Debug)]
pub struct ParentWindow(pub isize);

impl ParentWindow {
    pub fn of(window: &impl HasWindowHandle) -> Self {
        match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(window)) => Self(window.hwnd.get()),
            _ => Self(0),
        }
    }
}

/// On Wayland a window cannot take the front by itself. There the system
/// only marks it. Everywhere else the last command undoes the mark.
pub fn raise(ctx: &Context, window: ViewportId) {
    let attention = ViewportCommand::RequestUserAttention(UserAttentionType::Critical);
    for command in [ViewportCommand::Minimized(false), attention, ViewportCommand::Focus] {
        ctx.send_viewport_cmd_to(window, command);
    }
}

/// winit still reports motion outside the window during a drag. But after
/// CursorLeft, egui-winit forgets the position and can miss the button going up.
/// Let it hear of the release first, even when no more motion comes.
#[derive(Default)]
pub(super) struct Pointer {
    pressed: Option<WindowId>,
    left: Option<DeviceId>,
}

impl Pointer {
    pub fn forward(&mut self, id: WindowId, event: WindowEvent, mut send: impl FnMut(WindowEvent)) {
        use ElementState::{Pressed, Released};
        use MouseButton::Left;
        use WindowEvent::{CursorEntered, CursorLeft, Focused, MouseInput};

        match event {
            MouseInput { button: Left, state: Pressed, .. } => {
                self.pressed = Some(id);
                self.left = None;
            }
            CursorLeft { device_id } if self.pressed == Some(id) => {
                self.left = Some(device_id);
                return;
            }
            CursorEntered { .. } if self.pressed == Some(id) => self.left = None,
            MouseInput { button: Left, state: Released, .. } | Focused(false)
                if self.pressed == Some(id) =>
            {
                self.pressed = None;
                send(event);
                if let Some(device_id) = self.left.take() {
                    send(CursorLeft { device_id });
                }
                return;
            }
            _ => {}
        }
        send(event);
    }
}

/// Left free on each axis, so the title bar and borders fit as well.
const MARGIN: f32 = 40.0;
/// What Windows adds around the contents: the borders and the title bar.
const FRAME: Vec2 = vec2(16.0, 39.0);

/// Fits the first window to the space beside the taskbar of the primary
/// screen. A system that does not tell how much that is keeps the size asked
/// for, and its window manager decides. Call this once the program is marked
/// as aware of display scaling.
pub fn fit_to_screen(window: ViewportBuilder) -> ViewportBuilder {
    match work_area() {
        Some(area) => fit(window, area),
        None => window,
    }
}

fn fit(window: ViewportBuilder, area: Rect) -> ViewportBuilder {
    let largest = (area.size() - Vec2::splat(MARGIN)).max(Vec2::splat(1.0));
    let size = window.inner_size.unwrap_or(largest).min(largest);
    let smallest = window.min_inner_size.unwrap_or(size).min(size);
    let free = area.size() - size - FRAME;
    window
        .with_inner_size(size)
        .with_min_inner_size(smallest)
        .with_position(area.min + free.max(Vec2::ZERO) / 2.0)
}

/// The primary screen without the taskbar, in points.
#[cfg(windows)]
fn work_area() -> Option<Rect> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    let mut info =
        MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..MONITORINFO::default() };
    let (mut dpi, mut same) = (0, 0);
    // SAFETY: the calls only fill in the values passed to them, and `info`
    // says how large it is.
    unsafe {
        // The primary screen is the one that starts at zero.
        let screen = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(screen, &mut info).ok().ok()?;
        GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).ok()?;
    }
    let area = info.rcWork;
    let points = |pixels: i32| pixels as f32 * 96.0 / dpi as f32;
    let area = Rect::from_min_max(
        egui::pos2(points(area.left), points(area.top)),
        egui::pos2(points(area.right), points(area.bottom)),
    );
    (area.is_finite() && area.is_positive()).then_some(area)
}

#[cfg(not(windows))]
fn work_area() -> Option<Rect> {
    None
}

/// Says why RuneDesk did not start or had to stop, and waits until the person has read it.
/// On Linux it needs `zenity`, and says nothing without it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn show_failure(reason: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("RuneDesk has a problem")
        .set_description(reason)
        .show();
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, pos2};

    use super::*;

    #[test]
    fn a_button_can_go_up_outside_the_window() {
        let mut pointer = Pointer::default();
        let window = WindowId::dummy();
        let device_id = DeviceId::dummy();
        let button =
            |state| WindowEvent::MouseInput { device_id, state, button: MouseButton::Left };
        let down = button(ElementState::Pressed);
        let up = button(ElementState::Released);
        let left = WindowEvent::CursorLeft { device_id };
        let back = WindowEvent::CursorEntered { device_id };
        let mut heard = Vec::new();
        for event in [down.clone(), left.clone(), up.clone()] {
            pointer.forward(window, event, |event| heard.push(event));
        }
        assert_eq!(heard, [down.clone(), up.clone(), left.clone()]);
        heard.clear();
        for event in [down.clone(), left, back.clone(), up.clone()] {
            pointer.forward(window, event, |event| heard.push(event));
        }
        assert_eq!(heard, [down, back, up]);
    }

    /// The size, the smallest size and the position of a window that asks for
    /// what RuneDesk 0.1 did.
    fn fitted(area: Rect) -> (Vec2, Vec2, Pos2) {
        let window = ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1100.0, 700.0]);
        let window = fit(window, area);
        (window.inner_size.unwrap(), window.min_inner_size.unwrap(), window.position.unwrap())
    }

    fn area(left: f32, top: f32, width: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(left, top), vec2(width, height))
    }

    #[test]
    fn a_large_screen_gives_the_size_asked_for_in_the_middle() {
        let (size, smallest, position) = fitted(area(0.0, 0.0, 1920.0, 1040.0));
        assert_eq!((size, smallest), (vec2(1440.0, 900.0), vec2(1100.0, 700.0)));
        assert_eq!(position, pos2(232.0, 50.5));
    }

    #[test]
    fn a_small_screen_limits_the_size_and_the_smallest_size() {
        let (size, smallest, _) = fitted(area(0.0, 0.0, 1024.0, 728.0));
        assert_eq!((size, smallest), (vec2(984.0, 688.0), vec2(984.0, 688.0)));
    }

    #[test]
    fn the_whole_window_stays_beside_the_taskbar() {
        for area in [
            area(0.0, 0.0, 1366.0, 728.0),
            area(0.0, 48.0, 960.0, 492.0),
            area(62.0, 0.0, 849.0, 512.0),
            area(0.0, 0.0, 911.0, 472.0),
        ] {
            let (size, smallest, position) = fitted(area);
            let window = Rect::from_min_size(position, size + FRAME);
            assert!(area.contains_rect(window), "{window} leaves {area}");
            assert!(smallest.x <= size.x && smallest.y <= size.y);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_tells_how_much_space_there_is() {
        let area = work_area().unwrap();
        assert!(area.width() > 100.0 && area.height() > 100.0, "{area}");
    }
}
