//! How large the interface is, and how many pixels it is drawn with.
//!
//! These are one decision, not two, and treating them as two is what produced
//! every version of "sharp but half size" and "the right size but soft".
//!
//! Roblox lays out in dp, and `dp = engine_pixels / DisplayMetrics.density`.
//! The engine's pixels are the buffer, which is `buffer_scale` times the
//! window's logical size. So an element of N dp covers
//!
//! ```text
//! N * density / buffer_scale
//! ```
//!
//! logical pixels of the window. Set the two independently and the interface
//! changes size whenever they differ: at density 1.0 against a 2x buffer it is
//! half size, which is what native rendering looked like before this. Equal
//! them and the size is right at any resolution, on any monitor, at any scale —
//! which is the whole rule, and the reason this module exists rather than two
//! `getenv` calls in two crates that can drift.
//!
//! Nothing on the default path is fractional: GTK reports an integer scale
//! factor per output, and that is the number used. A deliberate
//! `CORDIAL_DPI_SCALE` may be fractional, and `wl_surface.set_buffer_scale`
//! takes an integer, so the buffer is rounded *up* — the image is resampled
//! down rather than up, which stays sharp, but the interface then comes out at
//! `density / buffer_scale` of its nominal size. That is a property of the
//! override, not of the defaults.

/// The largest scale either knob accepts. Above this the buffer is more pixels
/// than a 4K window needs, and the engine's own layout starts to saturate.
pub const MAX_SCALE: f32 = 4.0;

/// A resolved pair. `buffer_scale` is what the surface is given and what the
/// engine renders into; `density` is what `DisplayMetrics` reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub density: f32,
    pub buffer_scale: i32,
}

impl Scale {
    /// What the engine multiplies an input coordinate by, and therefore the
    /// divisor the runtime has to apply to Wayland's logical positions.
    pub fn input_factor(&self) -> f32 {
        self.buffer_scale as f32 / self.density
    }
}

/// Resolve the pair from the two knobs and the monitor's own scale.
///
/// `buffer_scale` is `CORDIAL_BUFFER_SCALE` (`off`, `auto`, or a number) and
/// `dpi_scale` is `CORDIAL_DPI_SCALE`; both are optional because an absent
/// variable means "no opinion" and the monitor answers instead. `off` is the
/// historical behaviour and means both numbers are 1: a logical-sized buffer
/// stretched by the compositor, soft and the size it always was.
///
/// A knob that is set is honoured, and the other number is derived from it, so
/// `CORDIAL_BUFFER_SCALE=2` and `CORDIAL_DPI_SCALE=2` mean the same thing.
/// Setting *both* to different numbers is the only way to get a buffer that
/// does not match the density, and it is kept reachable on purpose — that
/// mismatch is the control arm that shows what the interface does when the two
/// disagree, and the answer is that it changes size by
/// `density / buffer_scale`.
pub fn resolve(buffer_scale: Option<&str>, monitor_scale: i32, dpi_scale: Option<&str>) -> Scale {
    let monitor_scale = monitor_scale.max(1) as f32;
    // `None` for "the monitor decides", which is the same as `auto`.
    let buffer_knob = match buffer_scale.map(str::trim) {
        Some("off") => Some(1.0),
        Some("") | Some("auto") | None => None,
        Some(other) => Some(
            other
                .parse::<f32>()
                .ok()
                .filter(|b| *b >= 1.0 && *b <= MAX_SCALE)
                .unwrap_or(monitor_scale),
        ),
    };
    let density_knob = match dpi_scale.map(str::trim) {
        Some(v) if !v.is_empty() => v.parse::<f32>().ok().filter(|d| *d > 0.0 && *d <= MAX_SCALE),
        // A number outside the range is not a scale this can honour, and
        // silently clamping it would make a typo look like a working setting.
        // Falling through to the buffer knob or the monitor is what an absent
        // variable would have given.
        _ => None,
    };
    let density = density_knob.or(buffer_knob).unwrap_or(monitor_scale);
    let buffer_scale = match buffer_knob {
        Some(b) => b,
        // Round up so a fractional density never renders fewer pixels than it
        // is about to divide by.
        None => density.ceil(),
    }
    .clamp(1.0, MAX_SCALE) as i32;
    Scale { density, buffer_scale }
}

/// [`resolve`] against the process environment. `monitor_scale` comes from the
/// display, because nothing in the environment knows what the output is.
pub fn from_env(monitor_scale: i32) -> Scale {
    resolve(
        std::env::var("CORDIAL_BUFFER_SCALE").ok().as_deref(),
        monitor_scale,
        std::env::var("CORDIAL_DPI_SCALE").ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one case that matters on this desk: a 2x output with nothing
    /// overridden.
    #[test]
    fn two_x_output_is_two_of_each() {
        assert_eq!(resolve(None, 2, None), Scale { density: 2.0, buffer_scale: 2 });
    }

    /// A 1x output renders at the window size and lays out one dp per pixel.
    #[test]
    fn one_x_output_is_one_of_each() {
        assert_eq!(resolve(None, 1, None), Scale { density: 1.0, buffer_scale: 1 });
    }

    /// The control arm: the old soft behaviour, which must stay reachable.
    #[test]
    fn off_means_one_of_each_on_any_monitor() {
        assert_eq!(resolve(Some("off"), 3, None), Scale { density: 1.0, buffer_scale: 1 });
    }

    /// A fractional compositor scale renders one more pixel than it needs and
    /// resamples down, because `set_buffer_scale` is an integer.
    #[test]
    fn fractional_density_rounds_the_buffer_up() {
        let s = resolve(None, 2, Some("1.5"));
        assert_eq!(s, Scale { density: 1.5, buffer_scale: 2 });
        assert!((s.input_factor() - 4.0 / 3.0).abs() < 1e-6);
    }

    /// Asking for a denser interface is a request for a bigger one, and the
    /// buffer has to come with it or the size is wrong.
    #[test]
    fn buffer_follows_an_explicit_density() {
        assert_eq!(resolve(None, 1, Some("3")), Scale { density: 3.0, buffer_scale: 3 });
    }

    /// Both knobs set is the only way to ask for a mismatch, and what is asked
    /// for is what happens: the buffer does not quietly follow the density.
    #[test]
    fn an_explicit_buffer_is_honoured_beside_a_density() {
        assert_eq!(resolve(Some("2"), 2, Some("3")), Scale { density: 3.0, buffer_scale: 2 });
        assert_eq!(resolve(Some("off"), 2, Some("2")), Scale { density: 2.0, buffer_scale: 1 });
    }

    /// `CORDIAL_BUFFER_SCALE=N` on a 1x output means N, for both.
    #[test]
    fn numeric_buffer_scale_sets_both() {
        assert_eq!(resolve(Some("3"), 1, None), Scale { density: 3.0, buffer_scale: 3 });
    }

    /// Nonsense is not clamped into looking like it worked: the monitor
    /// answers, which is what an absent variable would have produced.
    #[test]
    fn nonsense_falls_back_to_the_monitor() {
        assert_eq!(resolve(None, 2, Some("0")), Scale { density: 2.0, buffer_scale: 2 });
        assert_eq!(resolve(None, 2, Some("-1")), Scale { density: 2.0, buffer_scale: 2 });
        assert_eq!(resolve(None, 2, Some("99")), Scale { density: 2.0, buffer_scale: 2 });
        assert_eq!(resolve(None, 2, Some("big")), Scale { density: 2.0, buffer_scale: 2 });
        assert_eq!(resolve(Some("big"), 2, None), Scale { density: 2.0, buffer_scale: 2 });
    }

    /// A monitor reporting no scale at all is not a reason to render at zero.
    #[test]
    fn zero_monitor_scale_is_treated_as_one() {
        assert_eq!(resolve(None, 0, None), Scale { density: 1.0, buffer_scale: 1 });
    }

    /// The buffer is never smaller than the density it divides, which is what
    /// keeps the interface the same size rather than merely sharp.
    #[test]
    fn buffer_is_never_below_density() {
        for monitor in 1..=4 {
            for dpi in ["1", "1.25", "1.5", "2", "2.5", "3", "4"] {
                let s = resolve(None, monitor, Some(dpi));
                assert!(
                    s.buffer_scale as f32 >= s.density,
                    "{s:?} renders fewer pixels than it divides by"
                );
                assert!(s.input_factor() > 0.0);
            }
        }
    }
}
