//! Presentation-rate calculations shared with the direct frame-generation HUD.

/// Total successful presentation rate, using a non-resetting generated-frame counter.
pub(crate) fn presented_fps(real_fps: f64, before: u64, now: u64, seconds: f64) -> f64 {
    real_fps + now.saturating_sub(before) as f64 / seconds.max(0.0001)
}

/// The paired rate is useful only when a generated frame was presented in this window.
pub(crate) fn sampled_present_fps(
    direct: bool,
    real_fps: f64,
    before: u64,
    now: u64,
    seconds: f64,
) -> Option<f64> {
    (direct && now > before).then(|| presented_fps(real_fps, before, now, seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_rate_appears_only_when_the_sample_has_generated_presents() {
        assert_eq!(sampled_present_fps(false, 30.0, 100, 110, 1.0), None);
        assert_eq!(sampled_present_fps(true, 30.0, 100, 100, 1.0), None);
        assert_eq!(sampled_present_fps(true, 30.0, 100, 0, 1.0), None);
        assert_eq!(sampled_present_fps(true, 30.0, 100, 115, 0.5), Some(60.0));
    }

    #[test]
    fn counts_only_the_generated_presents_in_the_sample_window() {
        assert_eq!(presented_fps(25.0, 100, 125, 1.0), 50.0);
        assert_eq!(presented_fps(25.0, 125, 125, 1.0), 25.0);
        assert_eq!(presented_fps(20.0, 125, 130, 0.5), 30.0);
    }

    #[test]
    fn counter_reset_does_not_underflow() {
        assert_eq!(presented_fps(25.0, 100, 0, 1.0), 25.0);
    }
}
