//! Making Roblox's own Fullscreen row toggle the window, from outside the engine.
//!
//! The row's request goes nowhere: `GuiService:ToggleFullscreen`, the only
//! member the engine exposes to Lua for this, looks a handler up by name in an
//! internal table that nothing in the shipped product ever fills, and returns
//! having changed nothing. That is established in ADR-044 from the binary, not
//! inferred. Filling the table from here would mean writing into engine state,
//! which ADR-001 rules out, and it would be the least stable option available
//! besides: the table, the handler interface and every offset involved move
//! with each build.
//!
//! What the click does leave behind, every time and synchronously, is one line
//! from Roblox's event re-entrancy guard firing on the row's handler, because
//! the handler writes back the index reality never confirmed (ADR-044 has the
//! whole chain). The engine's file logger formats that line and hands it to
//! `fputs` — a symbol Cordial's stdio shim already shadows for the engine — so
//! the line can be observed in Cordial's own code at the moment it is written,
//! on the thread that produced it. Reading it back from the log file instead
//! was tried first and missed live: the line sits in stdio's buffer until a
//! flush, by which time it can no longer be tied to the click that caused it.
//! The shim delivery has no buffer and no polling interval in between.
//!
//! So the shim reports matching lines to this module, and when one follows
//! forwarded input within two seconds the window toggles through the same
//! funnel every other fullscreen path uses. It toggles relative to Cordial's
//! known window state rather than counting clicks, so an F11 press in between
//! cannot desync it. The row's display stays wrong — the engine's state byte
//! never moves, because nothing here writes to it — and that is accepted:
//! peeking is the whole of the technique, and the window is the part a player
//! can see.
//!
//! If Roblox fixes the cyclic handler (their own fast flag,
//! `FFlagFixCyclicFullscreenIndexEvent`, is written and default-off), the error
//! stops appearing and this quietly stops working. That is the correct failure
//! mode: degradation to today's behaviour, not a wrong fullscreen.
//!
//! `CORDIAL_FULLSCREEN_ROW=off` disables the hook. It exists as the control
//! that proves the hook is what toggles the window, and as the escape hatch
//! if the correlation ever misfires on a build nobody has tested.

use std::ffi::c_char;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// How long after forwarded input an error line still counts as that input's
/// consequence. The guard fires inside the same dispatch as the click and the
/// shim sees the line before that dispatch returns, so this is generous by
/// orders of magnitude rather than tight.
const CLICK_WINDOW_MS: u64 = 2_000;

/// Minimum gap between toggles. One click produces one error line, but the
/// hook must not let a repeated line double-toggle the window.
const DEBOUNCE_MS: u64 = 1_500;

static START: OnceLock<Instant> = OnceLock::new();
static LAST_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_TOGGLE_MS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Stamp forwarded input. Called from the input entry points the engine's
/// events arrive through, so synthetic control-socket input stamps too — it
/// is the same door a real click comes through, which is what makes the
/// correlation testable and what keeps it honest in ordinary use.
pub fn note_input() {
    LAST_INPUT_MS.store(now_ms(), Ordering::Relaxed);
}

/// The one line that means the row was clicked, in either spelling its line
/// number has worn (`530` in the shipped CoreGui, `542` in the revision with
/// coverage counters). The number is deliberately not matched: it is the part
/// that changes every build, and the module path plus the guard's own wording
/// already narrow the line to this page's handler.
fn is_row_click_error(line: &str) -> bool {
    line.contains("Maximum event re-entrancy depth exceeded") && line.contains("GameSettings")
}

/// Whether an error line seen at `now` should toggle: fresh input behind it,
/// and no toggle moments ago. Zero timestamps are the uninitialised state and
/// never pass, which is what keeps a stray line from toggling on its own.
fn should_toggle(now: u64, last_input_ms: u64, last_toggle_ms: u64) -> bool {
    last_input_ms != 0
        && now.saturating_sub(last_input_ms) <= CLICK_WINDOW_MS
        && now.saturating_sub(last_toggle_ms) >= DEBOUNCE_MS
}

fn env_disabled() -> bool {
    std::env::var("CORDIAL_FULLSCREEN_ROW").is_ok_and(|v| v == "off")
}

/// The stdio shim's sink: called synchronously, on the engine thread that
/// wrote the line, with a NUL-terminated copy valid only for the call. The
/// C side has already matched the guard's wording and the settings page
/// before paying for the copy, so most lines never reach here.
extern "C" fn on_log_line(text: *const c_char) {
    // SAFETY: the caller hands over a NUL-terminated string valid for the
    // call, per `legacy_stdio_set_line_sink`'s contract.
    let Some(text) = (unsafe { crate::ffi_util::borrow_request(text) }) else {
        return;
    };
    let Ok(text) = text.to_str() else { return };
    // Single-path rule: once the registered handler is armed it answers the
    // click itself (and the error may not even fire). Toggling here as well
    // would flip the window twice per click.
    if crate::fullscreen_handler::is_armed() {
        return;
    }
    if !is_row_click_error(text) {
        return;
    }
    let now = now_ms();
    let last_toggle_ms = LAST_TOGGLE_MS.load(Ordering::Relaxed);
    if !should_toggle(now, LAST_INPUT_MS.load(Ordering::Relaxed), last_toggle_ms) {
        return;
    }
    LAST_TOGGLE_MS.store(now, Ordering::Relaxed);
    let on = !crate::android::backend_fullscreen_state();
    eprintln!(
        "[fullscreen-row] the Fullscreen row was clicked (engine re-entrancy error, \
         forwarded input {0} ms ago); setting fullscreen {1}",
        now.saturating_sub(LAST_INPUT_MS.load(Ordering::Relaxed)),
        on
    );
    crate::android::backend_set_fullscreen(on);
}

/// Install the hook. Called once, at the same point the window-flags sink is
/// installed, because both exist to answer the engine's fullscreen behaviour —
/// one for the request the engine makes, this one for the request it drops.
pub fn install() {
    if env_disabled() {
        eprintln!("[fullscreen-row] hook disabled by CORDIAL_FULLSCREEN_ROW=off");
        return;
    }
    cordial_linker_sys::game_activity::legacy_stdio_set_line_sink(Some(on_log_line));
    eprintln!("[fullscreen-row] hook installed on the stdio shim for the row's click error");
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE_530: &str = "2026-11-28T09:22:24.000Z,1,0,6,Error [FLog::CreatorError] Error: \
        Maximum event re-entrancy depth exceeded for BindableEvent.Event when calling \
        anonymous function on line 530 in CoreGui.RobloxGui.Modules.Settings.Pages.GameSettings";
    const LINE_542: &str = "2026-12-05T04:21:48.807Z,442.807281,145826c0,6,Error \
        [FLog::CreatorError] Error: Maximum event re-entrancy depth exceeded for \
        BindableEvent.Event when calling anonymous function on line 542 in \
        CoreGui.RobloxGui.Modules.Settings.Pages.GameSettings";

    #[test]
    fn matches_both_line_spellings() {
        assert!(is_row_click_error(LINE_530));
        assert!(is_row_click_error(LINE_542));
    }

    #[test]
    fn rejects_other_errors_and_other_pages() {
        assert!(!is_row_click_error(
            "Maximum event re-entrancy depth exceeded for BindableEvent.Event when calling \
             anonymous function on line 12 in CoreGui.Somewhere.Else"
        ));
        assert!(!is_row_click_error(
            "Error in CoreGui.RobloxGui.Modules.Settings.Pages.GameSettings something else"
        ));
        assert!(!is_row_click_error(""));
    }

    #[test]
    fn toggles_only_with_fresh_input_and_no_recent_toggle() {
        // Input just forwarded, no toggle yet: toggle.
        assert!(should_toggle(10_000, 9_500, 0));
        // No input ever: the error alone is not evidence of a click.
        assert!(!should_toggle(10_000, 0, 0));
        // Input went stale: the click that caused this line is not this one.
        assert!(!should_toggle(20_000, 9_500, 0));
        // Inside the debounce window, even with fresh input: one click, one toggle.
        assert!(!should_toggle(10_500, 10_400, 10_000));
        // Debounce served and input fresh again: a second click toggles back.
        assert!(should_toggle(13_000, 12_900, 10_000));
    }
}
