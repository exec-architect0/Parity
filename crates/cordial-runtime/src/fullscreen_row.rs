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
//! What the click does leave behind, every time and within the same second, is
//! one line in the engine's own log: Roblox's event re-entrancy guard firing on
//! the row's handler, because the handler writes back the index reality never
//! confirmed (ADR-044 has the whole chain). The log lives in a directory the
//! host owns, its format string is generic engine text, and the line names the
//! settings page rather than a build-specific line number. That makes it the
//! one indicator in the chain that is all three of visible without touching the
//! engine, stable across builds, and — joined with the input this same process
//! just forwarded — truthful about intent.
//!
//! So this watcher tails the engine log, and when the guard's line appears
//! within two seconds of forwarded input, it toggles Cordial's own fullscreen
//! through the same funnel every other path uses. It toggles relative to
//! Cordial's known window state rather than counting clicks, so an F11 press
//! in between cannot desync it. The row's display stays wrong — the engine's
//! state byte never moves, because nothing here writes to it — and that is
//! accepted: peeking is the whole of the technique, and the window is the part
//! a player can see.
//!
//! If Roblox fixes the cyclic handler (their own fast flag,
//! `FFlagFixCyclicFullscreenIndexEvent`, is written and default-off), the error
//! stops appearing and this quietly stops working. That is the correct failure
//! mode: degradation to today's behaviour, not a wrong fullscreen.
//!
//! `CORDIAL_FULLSCREEN_ROW=off` disables the watcher. It exists as the control
//! that proves the watcher is what toggles the window, and as the escape hatch
//! if the correlation ever misfires on a build nobody has tested.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long after forwarded input an error line still counts as that input's
/// consequence. The guard fires inside the same dispatch as the click, and the
/// engine flushes its log promptly, so this is generous by an order of
/// magnitude rather than tight.
const CLICK_WINDOW_MS: u64 = 2_000;

/// Minimum gap between toggles. One click produces one error line, but a file
/// tailer must not let a repeated or split line double-toggle the window.
const DEBOUNCE_MS: u64 = 1_500;

static START: OnceLock<Instant> = OnceLock::new();
static LAST_INPUT_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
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
/// never pass, which is what keeps a log line from before any input — or one
/// this watcher reads after a restart, if it ever did — from toggling.
fn should_toggle(now: u64, last_input_ms: u64, last_toggle_ms: u64) -> bool {
    last_input_ms != 0
        && now.saturating_sub(last_input_ms) <= CLICK_WINDOW_MS
        && now.saturating_sub(last_toggle_ms) >= DEBOUNCE_MS
}

fn env_disabled() -> bool {
    std::env::var("CORDIAL_FULLSCREEN_ROW").is_ok_and(|v| v == "off")
}

/// The engine log this session is writing: the newest `.log` in the profile's
/// log directory by modification time. The engine names one file per launch
/// and touches it throughout, so newest-by-mtime tracks the live one without
/// depending on its name shape.
fn newest_log(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "log") {
            if let Ok(meta) = entry.metadata() {
                if let Ok(modified) = meta.modified() {
                    if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                        best = Some((modified, path));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Start the watcher thread. Called once, at the same point the window-flags
/// sink is installed, because both exist to answer the engine's fullscreen
/// behaviour — one for the request the engine makes, this one for the request
/// it drops.
pub fn spawn(logs_dir: PathBuf) {
    if env_disabled() {
        eprintln!("[fullscreen-row] watcher disabled by CORDIAL_FULLSCREEN_ROW=off");
        return;
    }
    let shown = logs_dir.display().to_string();
    let spawned = std::thread::Builder::new()
        .name("fullscreen-row-watch".into())
        .spawn(move || watch(&logs_dir));
    match spawned {
        Ok(_) => eprintln!("[fullscreen-row] watching {shown} for the row's click error"),
        Err(e) => eprintln!("[fullscreen-row] watcher did not start: {e}"),
    }
}

fn watch(dir: &Path) {
    // Start at the end of whatever log is current: lines from before this
    // process existed describe clicks this process never forwarded, and
    // toggling for them would be answering somebody else's session.
    let mut current = newest_log(dir);
    let mut offset: u64 = current
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let mut last_toggle_ms: u64 = 0;

    loop {
        std::thread::sleep(Duration::from_millis(200));
        let Some(path) = newest_log(dir) else { continue };
        if current.as_ref() != Some(&path) {
            current = Some(path.clone());
            offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            continue;
        }
        let Ok(mut file) = std::fs::File::open(&path) else { continue };
        let len = match std::fs::metadata(&path) {
            Ok(m) => m.len(),
            Err(_) => continue,
        };
        if len < offset {
            offset = 0;
        }
        if len == offset {
            continue;
        }
        use std::io::{Read, Seek, SeekFrom};
        if file.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let mut buf = vec![0u8; (len - offset).min(1 << 20) as usize];
        let Ok(read) = file.read(&mut buf) else { continue };
        if read == 0 {
            continue;
        }
        buf.truncate(read);
        // Hold back a trailing partial line: advancing past half a line the
        // engine has not finished writing could split the one line this
        // watcher exists to see across two reads, and neither half matches.
        let complete = match buf.iter().rposition(|b| *b == b'\n') {
            Some(pos) => pos + 1,
            None => continue,
        };
        let text = String::from_utf8_lossy(&buf[..complete]);
        offset += complete as u64;
        for line in text.lines() {
            if !is_row_click_error(line) {
                continue;
            }
            let now = now_ms();
            if !should_toggle(now, LAST_INPUT_MS.load(Ordering::Relaxed), last_toggle_ms) {
                continue;
            }
            last_toggle_ms = now;
            let on = !crate::android::backend_fullscreen_state();
            eprintln!(
                "[fullscreen-row] the Fullscreen row was clicked (engine re-entrancy error, \
                 forwarded input {0} ms ago); setting fullscreen {1}",
                now.saturating_sub(LAST_INPUT_MS.load(Ordering::Relaxed)),
                on
            );
            crate::android::backend_set_fullscreen(on);
        }
    }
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
