//! Level correction for the macOS app tap.

/// Stereo playback through a three-channel output measured 2/3 of its
/// stereo level. Wider layouts can carry other mixes. The process tap
/// does not report which source channels the app uses.
pub(super) fn needs_gain(output_channels: Option<u32>) -> bool {
    output_channels == Some(3)
}

/// Apply one gain to both parts of a ring read. A peak above 2/3 can
/// indicate a route change or audio on the third channel. Limit the
/// gain for the whole read so that the waveform does not clip.
pub(super) fn restore_stereo(a: &mut [f32], b: &mut [f32]) {
    let peak = a
        .iter()
        .chain(b.iter())
        .fold(0.0_f32, |peak, s| peak.max(s.abs()));
    let gain = 1.5_f32.min(peak.recip());
    for sample in a.iter_mut().chain(b) {
        *sample *= gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_tone_keeps_its_level_across_output_changes() {
        for channels in [2, 3, 2] {
            let mut samples = [0.5 / channels as f32, -0.5 / channels as f32];
            if needs_gain(Some(channels)) {
                restore_stereo(&mut samples, &mut []);
            }
            assert_eq!(samples, [0.25, -0.25]);
        }
    }

    #[test]
    fn other_layouts_and_unknown_routes_keep_unity_gain() {
        for channels in [None, Some(1), Some(2), Some(6), Some(16)] {
            assert!(!needs_gain(channels));
        }
    }

    #[test]
    fn a_loud_peak_limits_both_parts_of_a_ring_read() {
        let mut a = [0.4];
        let mut b = [-0.8];
        restore_stereo(&mut a, &mut b);
        assert_eq!(a, [0.5]);
        assert_eq!(b, [-1.0]);
    }
}
