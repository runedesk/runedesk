//! One running copy for each library. A second start shows the window of the first.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Context, UserAttentionType, ViewportCommand, ViewportId};
use fastframe_instance::{Claim, Guard, Slot};
use parking_lot::Mutex;

use super::paths::AppPaths;
use crate::identity;

/// How long a copy that is closing may take to save and to say goodbye to servers.
const CLOSING: Duration = Duration::from_secs(6);
const SHOW: &str = "show";

/// The window that a second start brings to the front.
#[derive(Clone, Default)]
pub struct Front(Arc<Mutex<State>>);

#[derive(Default)]
enum State {
    #[default]
    Opening,
    Open(Context),
    Closed,
}

impl Front {
    pub fn opened(&self, ctx: Context) {
        *self.0.lock() = State::Open(ctx);
    }

    pub fn closed(&self) {
        *self.0.lock() = State::Closed;
    }

    /// Returns whether there is a window to show, now or in a moment.
    fn show(&self) -> bool {
        match &*self.0.lock() {
            State::Opening => true,
            State::Open(ctx) => {
                // On Wayland a window cannot take the front by itself. There the system
                // only marks it. Everywhere else the last command undoes the mark.
                let attention = ViewportCommand::RequestUserAttention(UserAttentionType::Critical);
                for command in
                    [ViewportCommand::Minimized(false), attention, ViewportCommand::Focus]
                {
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
                }
                true
            }
            State::Closed => false,
        }
    }
}

/// What a start of RuneDesk turned into.
#[derive(Debug)]
pub enum Start {
    /// This is the running copy, for as long as the guard exists. Without a guard, the
    /// other copy neither answers nor ends, and the library will say that it is open.
    First(Option<Guard>),
    /// Another copy has shown its window.
    Shown,
}

pub fn start(paths: &AppPaths, front: &Front) -> Start {
    let slot = Slot::at(paths.instance(), identity::NAME);
    let deadline = Instant::now() + CLOSING;
    loop {
        let front = front.clone();
        let answer =
            move |request: &str| (request == SHOW && front.show()).then(|| "ok".to_owned());
        match slot.claim(SHOW, answer) {
            Claim::First(guard) => return Start::First(Some(guard)),
            Claim::Running(_) => return Start::Shown,
            _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => return Start::First(None),
        }
    }
}

/// The installer looks for this and asks the person to close RuneDesk first. It would
/// end their sessions otherwise.
#[cfg(windows)]
pub fn mark_running() {
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::HSTRING;

    // It goes away with the process, because nobody closes the handle. Without it the
    // installer only finds out later that it cannot replace the program.
    // SAFETY: the name is valid for the call.
    let _ = unsafe { CreateMutexW(None, false, &HSTRING::from(crate::identity::NAME)) };
}

/// Other systems can replace a program while it runs.
#[cfg(not(windows))]
pub fn mark_running() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> (tempfile::TempDir, AppPaths) {
        let folder = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(folder.path().join("native"));
        (folder, paths)
    }

    fn first(paths: &AppPaths, front: &Front) -> Guard {
        match start(paths, front) {
            Start::First(Some(guard)) => guard,
            other => panic!("{other:?}"),
        }
    }

    /// What the window is told to do, besides what egui always says.
    fn commands(ctx: &Context) -> Vec<ViewportCommand> {
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let mut commands = output.viewport_output.remove(&ViewportId::ROOT).unwrap().commands;
        commands.retain(|command| !matches!(command, ViewportCommand::SetTheme(_)));
        commands
    }

    #[test]
    fn a_second_start_shows_the_window_of_the_first() {
        let (_folder, paths) = place();
        let front = Front::default();
        let _guard = first(&paths, &front);
        assert!(matches!(start(&paths, &Front::default()), Start::Shown), "it opens in a moment");

        let ctx = Context::default();
        front.opened(ctx.clone());
        assert_eq!(commands(&ctx), []);
        assert!(matches!(start(&paths, &Front::default()), Start::Shown));
        let asked = commands(&ctx);
        assert_eq!(asked.first(), Some(&ViewportCommand::Minimized(false)));
        assert_eq!(asked.last(), Some(&ViewportCommand::Focus));
    }

    #[test]
    fn another_library_can_be_open_at_the_same_time() {
        let ((_one, one), (_other, other)) = (place(), place());
        let _guard = first(&one, &Front::default());
        let _other = first(&other, &Front::default());
    }

    #[test]
    fn a_start_during_the_last_save_waits_and_opens_a_window_of_its_own() {
        let (_folder, paths) = place();
        let front = Front::default();
        let guard = first(&paths, &front);
        front.closed();
        let saving = Duration::from_millis(400);
        let closing = std::thread::spawn(move || {
            std::thread::sleep(saving);
            drop(guard);
        });
        let asked = Instant::now();
        let _second = first(&paths, &Front::default());
        assert!(asked.elapsed() >= saving);
        closing.join().unwrap();
    }
}
