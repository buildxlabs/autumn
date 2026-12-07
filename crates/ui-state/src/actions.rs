//! Workspace actions and their key bindings. See ARCHITECTURE §5.

use gpui_kit::{App, KeyBinding, actions};

/// The key context of the main window's shell.
pub const WORKSPACE: &str = "Workspace";

/// The key context of the command palette.
pub const COMMAND_PALETTE: &str = "CommandPalette";

/// The key context of the playback HUD while it has focus.
pub const PLAYER: &str = "Player";

/// The shell's context while no text input has focus, so single-letter
/// shortcuts never eat typed text. Must name [`WORKSPACE`].
const WORKSPACE_NOT_TYPING: &str = "Workspace && !Input";

actions!(
    workspace,
    [
        /// Returns to the previous route.
        GoBack,
        /// Redoes the last [`GoBack`].
        GoForward,
        /// Opens the command palette with an empty query.
        OpenCommandPalette,
        /// Opens the command palette in `/search` mode.
        OpenSearch,
        /// Starts one manual library scan.
        ScanLibrary,
        /// Opens the Library Explorer sheet.
        OpenLibraryExplorer,
        /// Quits the application from any key context, including overlays.
        Quit
    ]
);

actions!(
    player,
    [
        /// Plays or pauses the active session.
        PlayPause,
        /// Seeks ten seconds back.
        SeekBack,
        /// Seeks ten seconds forward.
        SeekForward,
        /// Stops the active session.
        StopPlayback,
        /// Skips the opening or ending chapter currently playing.
        SkipChapter
    ]
);

#[cfg(debug_assertions)]
actions!(
    workspace,
    [
        /// Sends a slow loopback request to exercise the loader.
        DebugSlowFetch,
        /// Triggers a loopback 429 to exercise the countdown.
        DebugRateLimited,
        /// Triggers a loopback 403 to exercise section recovery.
        DebugAniListUnavailable
    ]
);

/// Back and forward: `cmd-[` / `cmd-]` on macOS, `ctrl-[` / `ctrl-]`
/// elsewhere. Windows and Linux also bind `alt-left` / `alt-right`.
#[cfg(target_os = "macos")]
const NAVIGATION_KEYS: (&str, &str) = ("cmd-[", "cmd-]");
#[cfg(not(target_os = "macos"))]
const NAVIGATION_KEYS: (&str, &str) = ("ctrl-[", "ctrl-]");

/// The command palette: `cmd-j` on macOS, `ctrl-j` elsewhere.
#[cfg(target_os = "macos")]
const PALETTE_KEY: &str = "cmd-j";
#[cfg(not(target_os = "macos"))]
const PALETTE_KEY: &str = "ctrl-j";

/// The search shortcuts: `cmd-k` and `cmd-p` on macOS, `ctrl-k` and
/// `ctrl-p` elsewhere. Both open the same search palette (#354).
#[cfg(target_os = "macos")]
const SEARCH_KEYS: (&str, &str) = ("cmd-k", "cmd-p");
#[cfg(not(target_os = "macos"))]
const SEARCH_KEYS: (&str, &str) = ("ctrl-k", "ctrl-p");

/// The manual scan shortcut: `cmd-shift-s` on macOS, `ctrl-shift-s` elsewhere.
#[cfg(target_os = "macos")]
const SCAN_KEY: &str = "cmd-shift-s";
#[cfg(not(target_os = "macos"))]
const SCAN_KEY: &str = "ctrl-shift-s";

/// Arrow-key chords to walk the same history as [`NAVIGATION_KEYS`] on
/// Windows and Linux, where `ctrl-[` is awkward on many keyboard layouts.
#[cfg(any(target_os = "windows", target_os = "linux"))]
const ALT_NAVIGATION_KEYS: (&str, &str) = ("alt-left", "alt-right");

/// Quit: `cmd-q` on macOS, `ctrl-q` elsewhere.
#[cfg(target_os = "macos")]
const QUIT_KEY: &str = "cmd-q";
#[cfg(not(target_os = "macos"))]
const QUIT_KEY: &str = "ctrl-q";

/// Registers the workspace key bindings. Call it once at boot.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(NAVIGATION_KEYS.0, GoBack, Some(WORKSPACE)),
        KeyBinding::new(NAVIGATION_KEYS.1, GoForward, Some(WORKSPACE)),
        KeyBinding::new(PALETTE_KEY, OpenCommandPalette, Some(WORKSPACE)),
        KeyBinding::new("q", OpenCommandPalette, Some(WORKSPACE_NOT_TYPING)),
        KeyBinding::new("s", OpenSearch, Some(WORKSPACE_NOT_TYPING)),
        KeyBinding::new(SCAN_KEY, ScanLibrary, Some(WORKSPACE)),
    ]);
    cx.bind_keys([
        KeyBinding::new("space", PlayPause, Some(PLAYER)),
        KeyBinding::new("left", SeekBack, Some(PLAYER)),
        KeyBinding::new("right", SeekForward, Some(PLAYER)),
        KeyBinding::new("enter", SkipChapter, Some(PLAYER)),
        KeyBinding::new("escape", StopPlayback, Some(PLAYER)),
    ]);
    #[cfg(debug_assertions)]
    cx.bind_keys([
        KeyBinding::new("f8", DebugSlowFetch, Some(WORKSPACE)),
        KeyBinding::new("f9", DebugRateLimited, Some(WORKSPACE)),
        KeyBinding::new("f10", DebugAniListUnavailable, Some(WORKSPACE)),
    ]);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    cx.bind_keys([
        KeyBinding::new(ALT_NAVIGATION_KEYS.0, GoBack, Some(WORKSPACE)),
        KeyBinding::new(ALT_NAVIGATION_KEYS.1, GoForward, Some(WORKSPACE)),
    ]);
    // No context predicate: the search shortcuts work from anywhere,
    // including while the palette is open, where they select its text (#354).
    cx.bind_keys([
        KeyBinding::new(SEARCH_KEYS.0, OpenSearch, None),
        KeyBinding::new(SEARCH_KEYS.1, OpenSearch, None),
    ]);
    // No context predicate: a focused sheet, dialog or text input must not
    // swallow the quit shortcut. The app-wide handler lives in the binary.
    cx.bind_keys([KeyBinding::new(QUIT_KEY, Quit, None)]);
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::{
        AppContext, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, Render, Styled,
        TestAppContext, Window, WindowBounds, WindowOptions, div, point, px, size,
    };

    use super::{QUIT_KEY, Quit, bind_keys};

    /// A sheet-like root whose key context is not the workspace's, so a
    /// workspace-scoped binding would not fire while it has focus.
    struct Overlay {
        focus: FocusHandle,
    }

    impl Render for Overlay {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            div()
                .id("overlay")
                .key_context("Sheet")
                .track_focus(&self.focus)
                .size_full()
        }
    }

    #[gpui_kit::test]
    fn quit_key_dispatches_while_an_overlay_has_focus(cx: &mut TestAppContext) {
        let seen = Rc::new(Cell::new(0));
        let window = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let seen = Rc::clone(&seen);
            cx.on_action(move |_: &Quit, _| seen.set(seen.get() + 1));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(400.), px(300.)),
                })),
                ..WindowOptions::default()
            };
            cx.open_window(options, |_, cx| {
                cx.new(|cx| Overlay {
                    focus: cx.focus_handle(),
                })
            })
            .expect("a headless window opens")
        });

        window
            .update(cx, |overlay, window, cx| window.focus(&overlay.focus, cx))
            .expect("the overlay can take focus");
        cx.simulate_keystrokes(window.into(), QUIT_KEY);

        assert_eq!(seen.get(), 1, "quit must dispatch from an overlay context");
    }
}
