//! 25~50Hz Continuous 3-Axis Running Gait Accelerometer Waveform Synthesizer.
//!
//! Synthesizes biomechanically realistic `(ax, ay, az)` accelerometer samples (in `m/s²`)
//! coupled to instantaneous running speed and two-foot human cadence:
//! - Continuous phase accumulator `phase in [0.0, 1.0)` advancing by `(spm / 60.0) * dt_s`.
//! - Strictly 1 physical step and 1 unambiguous pedometer magnitude peak per phase wrap.
//! - Speed-scaled vertical ground-reaction force (GRF) impact/push-off pulse + flight unloading.
//! - Half-cadence (`f / 2`) C¹-continuous lateral (`X`) weight-transfer sway and fore-aft (`Z`) coupling.
//! - Left/right foot subtle asymmetry (`±3.8%`) and mean-reverting AR(1) stride micro-jitter.
//! - Clean settle-to-gravity rest vector `(0.0, 9.80665, 0.0)` when paused or stopped.

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const GRAVITY_MS2: f64 = 9.80665;
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 33;
pub const MIN_SAMPLE_RATE_HZ: u32 = 25;
pub const MAX_SAMPLE_RATE_HZ: u32 = 50;
pub const MIN_HUMAN_CADENCE_SPM: f64 = 120.0;
pub const MAX_HUMAN_CADENCE_SPM: f64 = 220.0;
pub const MAX_GAIT_SPEED_MS: f64 = 5.5;
pub const FOOT_ASYMMETRY_RATIO: f64 = 0.038;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GaitSample {
    pub ax: f64,
    pub ay: f64,
    pub az: f64,
    pub magnitude: f64,
    pub phase: f64,
    pub step_completed: bool,
    pub is_left_foot: bool,
    pub stride_length_m: f64,
}

impl GaitSample {
    pub fn rest(is_left_foot: bool) -> Self {
        Self {
            ax: 0.0,
            ay: GRAVITY_MS2,
            az: 0.0,
            magnitude: GRAVITY_MS2,
            phase: 0.0,
            step_completed: false,
            is_left_foot,
            stride_length_m: 0.0,
        }
    }
}

/// Clamp sample rate to `[25, 50]` Hz (`default = 33 Hz`, i.e. ~30ms tick).
#[inline]
pub fn clamp_sample_rate_hz(hz: u32) -> u32 {
    hz.clamp(MIN_SAMPLE_RATE_HZ, MAX_SAMPLE_RATE_HZ)
}

/// Compute effective two-foot running cadence (spm) and stride length (m) coupled to `speed_ms`.
///
/// When `speed_ms <= 0.05` (or non-finite), returns `(0.0, 0.0)`.
/// Otherwise clamps `human_cadence_spm` into `[120.0, 220.0]` (or derives it from speed if `<= 0`)
/// and applies gentle speed coupling so faster running yields higher frequency and longer strides.
pub fn coupled_cadence_and_stride(human_cadence_spm: f64, speed_ms: f64) -> (f64, f64) {
    if !speed_ms.is_finite() || speed_ms <= 0.05 {
        return (0.0, 0.0);
    }
    let v = speed_ms.clamp(0.1, MAX_GAIT_SPEED_MS);
    let speed_kmh = v * 3.6;
    let speed_derived_spm = (128.0 + speed_kmh * 5.0).clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM);
    let base_spm = if human_cadence_spm.is_finite() && human_cadence_spm > 1.0 {
        // Blend user/engine-supplied cadence with instantaneous speed coupling to guarantee
        // faster pace always tracks higher cadence while honoring app-specific cadence models.
        let clamped_in = human_cadence_spm.clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM);
        (0.85 * clamped_in + 0.15 * speed_derived_spm)
            .clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
    } else {
        speed_derived_spm
    };
    let freq_hz = base_spm / 60.0;
    let stride_len_m = v / freq_hz;
    (base_spm, stride_len_m)
}

/// Maps synthesized 3-axis accelerometer `(ax, ay, az)` in `m/s²` to MuMu12 `action: "gravity"`
/// Euler tilt degrees `(deg_x, deg_y, deg_z)` for `sensors_set_device_rotation`.
///
/// At rest `(0.0, GRAVITY_MS2, 0.0)`, returns exact `(0.0, 0.0, 0.0)`.
/// During dynamic gait, maps lateral `ax` into Z-roll and fore-aft `az` + vertical GRF delta
/// `(ay - g)` into X-pitch so MuMu12's `3-axis Accelerometer` exhibits smooth step-locked swing.
pub fn accel_to_mumu_gravity_deg(ax: f64, ay: f64, az: f64) -> (f64, f64, f64) {
    if !ax.is_finite() || !ay.is_finite() || !az.is_finite() {
        return (0.0, 0.0, 0.0);
    }
    let dx = ax;
    let dy = ay - GRAVITY_MS2;
    let dz = az;
    if dx.abs() < 1e-4 && dy.abs() < 1e-4 && dz.abs() < 1e-4 {
        return (0.0, 0.0, 0.0);
    }
    let pitch_from_z = az.atan2(ay.max(0.5)).to_degrees();
    let vertical_pitch_coupling = (dy / GRAVITY_MS2) * 26.0;
    let deg_x = (pitch_from_z + vertical_pitch_coupling).clamp(-55.0, 55.0);
    let deg_z = (-ax).atan2(ay.hypot(az).max(0.5)).to_degrees().clamp(-45.0, 45.0);
    (deg_x, 0.0, deg_z)
}

#[derive(Debug, Clone)]
pub struct GaitWaveformSynthesizer {
    sample_rate_hz: u32,
    phase: f64,
    left_foot: bool,
    step_count: u64,
    ar_amp: f64,
    ar_period: f64,
    ar_noise: f64,
    rng: StdRng,
}

impl Default for GaitWaveformSynthesizer {
    fn default() -> Self {
        Self::new(rand::thread_rng().gen())
    }
}

impl GaitWaveformSynthesizer {
    pub fn new(seed: u64) -> Self {
        Self::with_sample_rate(seed, DEFAULT_SAMPLE_RATE_HZ)
    }

    pub fn with_sample_rate(seed: u64, sample_rate_hz: u32) -> Self {
        Self {
            sample_rate_hz: clamp_sample_rate_hz(sample_rate_hz),
            phase: 0.0,
            left_foot: true,
            step_count: 0,
            ar_amp: 0.0,
            ar_period: 0.0,
            ar_noise: 0.0,
            rng: StdRng::seed_from_u64(seed),
        }
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn tick_interval_s(&self) -> f64 {
        1.0 / f64::from(self.sample_rate_hz)
    }

    pub fn phase(&self) -> f64 {
        self.phase
    }

    pub fn step_count(&self) -> u64 {
        self.step_count
    }

    pub fn is_left_foot(&self) -> bool {
        self.left_foot
    }

    /// Reset phase and AR state cleanly to stationary upright gravity baseline.
    pub fn reset_to_rest(&mut self) -> GaitSample {
        self.phase = 0.0;
        self.ar_amp = 0.0;
        self.ar_period = 0.0;
        self.ar_noise = 0.0;
        GaitSample::rest(self.left_foot)
    }

    /// Advance phase by `dt_s` and synthesize the next 3-axis accelerometer sample `(ax, ay, az)`.
    pub fn next_sample(&mut self, human_cadence_spm: f64, speed_ms: f64, dt_s: f64) -> GaitSample {
        let (eff_spm, stride_len_m) = coupled_cadence_and_stride(human_cadence_spm, speed_ms);
        if eff_spm <= 0.0 || !dt_s.is_finite() || dt_s <= 0.0 {
            return self.reset_to_rest();
        }

        let dt = dt_s.clamp(0.001, 0.25);
        let period_mult = (1.0 + self.ar_period).clamp(0.95, 1.05);
        let step_freq_hz = (eff_spm / 60.0) / period_mult;

        let mut new_phase = self.phase + step_freq_hz * dt;
        let mut step_completed = false;
        if new_phase >= 1.0 {
            let wraps = new_phase.floor() as u64;
            new_phase -= wraps as f64;
            step_completed = true;
            self.step_count = self.step_count.saturating_add(wraps);
            if wraps % 2 == 1 {
                self.left_foot = !self.left_foot;
            }
            // Step-level mean-reverting AR(1) amplitude & period micro-jitter
            let amp_innov = self.rng.gen_range(-0.065..=0.065);
            let period_innov = self.rng.gen_range(-0.032..=0.032);
            self.ar_amp = (0.62 * self.ar_amp + 0.38 * amp_innov).clamp(-0.08, 0.08);
            self.ar_period = (0.60 * self.ar_period + 0.40 * period_innov).clamp(-0.04, 0.04);
        }
        self.phase = new_phase.clamp(0.0, 0.999_999);

        // High-frequency subtle sensor micro-texture (kept tiny so it never creates false peaks)
        let tex_innov = self.rng.gen_range(-0.18..=0.18);
        self.ar_noise = (0.55 * self.ar_noise + 0.45 * tex_innov).clamp(-0.22, 0.22);

        let v = speed_ms.clamp(0.1, MAX_GAIT_SPEED_MS);
        let speed_norm = ((v - 1.2) / (MAX_GAIT_SPEED_MS - 1.2)).clamp(0.0, 1.0);

        // Dynamic vertical GRF scale: ~4.8 m/s² at slow jog (1.6 m/s) up to ~12.4 m/s² at fast run
        let base_amp = 4.2 + 8.2 * speed_norm.powf(0.85);
        let foot_asym = if self.left_foot {
            1.0 + FOOT_ASYMMETRY_RATIO
        } else {
            1.0 - FOOT_ASYMMETRY_RATIO
        };
        let amp_v = base_amp * foot_asym * (1.0 + self.ar_amp);

        // Unimodal skewed GRF stance pulse centered at phase = 0.28 + flight-phase unloading at 0.78.
        // Smooth window zero-tapers at boundaries (0 and 1) and guarantees exactly 1 clear peak per step.
        let phi = self.phase;
        let sigma = if phi < 0.28 { 0.13 } else { 0.17 };
        let stance_pulse = (-((phi - 0.28) / sigma).powi(2)).exp();
        let flight_unload = (-((phi - 0.78) / 0.15).powi(2)).exp();
        let ay_dynamic = amp_v * (1.0 * stance_pulse - 0.32 * flight_unload);
        let ay = (GRAVITY_MS2 + ay_dynamic + self.ar_noise).max(1.5);

        // Half-cadence (f / 2) C¹-continuous lateral weight-transfer sway on X axis.
        // `sin(PI * (phi + parity))` is continuous across phi=1.0 -> phi=0.0 when foot flips.
        let half_angle = PI * (phi + if self.left_foot { 0.0 } else { 1.0 });
        let amp_x = 0.20 * amp_v;
        let ax = amp_x * half_angle.sin() + 0.35 * self.ar_noise;

        // Fore-aft braking (heel strike ~0.16) -> propulsion push-off (~0.42) coupled to stance window.
        let stance_env = (-((phi - 0.30) / 0.20).powi(2)).exp();
        let amp_z = 0.24 * amp_v;
        let az = amp_z * ((2.0 * PI * (phi - 0.28)).sin()) * stance_env - 0.25 * self.ar_noise;

        let magnitude = (ax * ax + ay * ay + az * az).sqrt();

        GaitSample {
            ax,
            ay,
            az,
            magnitude,
            phase: self.phase,
            step_completed,
            is_left_foot: self.left_foot,
            stride_length_m: stride_len_m,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_magnitude_peaks(mags: &[f64], min_prominence_above_g: f64) -> usize {
        let mut peaks = 0usize;
        let threshold = GRAVITY_MS2 + min_prominence_above_g;
        for i in 1..mags.len().saturating_sub(1) {
            if mags[i] > threshold && mags[i] >= mags[i - 1] && mags[i] > mags[i + 1] {
                peaks += 1;
            }
        }
        peaks
    }

    #[test]
    fn sample_rate_and_cadence_coupling_bounds() {
        assert_eq!(clamp_sample_rate_hz(10), 25);
        assert_eq!(clamp_sample_rate_hz(33), 33);
        assert_eq!(clamp_sample_rate_hz(120), 50);

        let (spm0, stride0) = coupled_cadence_and_stride(175.0, 0.0);
        assert_eq!(spm0, 0.0);
        assert_eq!(stride0, 0.0);

        let (slow_spm, slow_stride) = coupled_cadence_and_stride(155.0, 1.8);
        let (fast_spm, fast_stride) = coupled_cadence_and_stride(188.0, 4.2);
        assert!(slow_spm >= MIN_HUMAN_CADENCE_SPM && slow_spm <= MAX_HUMAN_CADENCE_SPM);
        assert!(fast_spm > slow_spm);
        assert!(fast_stride > slow_stride);
        assert!(slow_stride > 0.5 && fast_stride < 2.2);
    }

    #[test]
    fn deterministic_one_peak_per_step_across_speeds() {
        for &(cadence_spm, speed_ms, label) in &[
            (152.0, 1.70, "slow-10min-km"),
            (175.0, 2.78, "cruise-6min-km"),
            (196.0, 4.50, "fast-3m40s-km"),
        ] {
            let mut synth = GaitWaveformSynthesizer::with_sample_rate(0x2026_1212, 33);
            let dt = synth.tick_interval_s();
            let mut mags = Vec::new();
            let mut step_wraps = 0usize;
            // Run 10 seconds = 330 ticks
            for _ in 0..330 {
                let s = synth.next_sample(cadence_spm, speed_ms, dt);
                assert!(s.ax.is_finite() && s.ay.is_finite() && s.az.is_finite());
                assert!(s.magnitude.is_finite() && s.magnitude > 1.0);
                if s.step_completed {
                    step_wraps += 1;
                }
                mags.push(s.magnitude);
            }
            let peaks = count_magnitude_peaks(&mags, 1.8);
            assert_eq!(synth.step_count() as usize, step_wraps);
            // Allow at most +/-1 boundary difference on start/end incomplete step
            assert!(
                peaks.abs_diff(step_wraps) <= 1,
                "{label}: peaks={peaks} vs step_wraps={step_wraps}"
            );
            assert!(
                step_wraps >= 22 && step_wraps <= 36,
                "{label}: unexpected step count {step_wraps}"
            );
        }
    }

    #[test]
    fn left_right_asymmetry_half_cadence_sway_and_ar_variability() {
        let mut synth = GaitWaveformSynthesizer::with_sample_rate(42, 40);
        let dt = synth.tick_interval_s();
        let mut left_peaks = Vec::new();
        let mut right_peaks = Vec::new();
        let mut left_x_means = Vec::new();
        let mut right_x_means = Vec::new();
        let mut cur_max = 0.0f64;
        let mut cur_x_sum = 0.0f64;
        let mut cur_n = 0usize;

        for _ in 0..400 {
            let s = synth.next_sample(176.0, 3.0, dt);
            cur_max = cur_max.max(s.magnitude);
            cur_x_sum += s.ax;
            cur_n += 1;
            if s.step_completed {
                // Note: `is_left_foot` flipped on completion, so the completed step was `!s.is_left_foot`
                let was_left = !s.is_left_foot;
                let mean_x = cur_x_sum / cur_n.max(1) as f64;
                if was_left {
                    left_peaks.push(cur_max);
                    left_x_means.push(mean_x);
                } else {
                    right_peaks.push(cur_max);
                    right_x_means.push(mean_x);
                }
                cur_max = 0.0;
                cur_x_sum = 0.0;
                cur_n = 0;
            }
        }

        assert!(left_peaks.len() >= 10 && right_peaks.len() >= 10);
        // Consecutive left steps are not robotic clones (AR(1) amplitude micro-jitter)
        let first_diff = (left_peaks[1] - left_peaks[0]).abs();
        assert!(first_diff > 1e-3, "consecutive steps must vary naturally");

        // Half-cadence lateral X sway alternates sign between left and right stance
        let mean_left_x: f64 = left_x_means.iter().sum::<f64>() / left_x_means.len() as f64;
        let mean_right_x: f64 = right_x_means.iter().sum::<f64>() / right_x_means.len() as f64;
        assert!(mean_left_x > 0.3, "mean_left_x={mean_left_x}");
        assert!(mean_right_x < -0.3, "mean_right_x={mean_right_x}");

        // Left foot average peak slightly higher than right foot (~7.6% gap from ±3.8% asymmetry)
        let avg_l: f64 = left_peaks.iter().sum::<f64>() / left_peaks.len() as f64;
        let avg_r: f64 = right_peaks.iter().sum::<f64>() / right_peaks.len() as f64;
        assert!(avg_l > avg_r, "avg_l={avg_l} vs avg_r={avg_r}");
    }

    #[test]
    fn settle_to_gravity_on_stop_or_pause() {
        let mut synth = GaitWaveformSynthesizer::with_sample_rate(7, 33);
        let dt = synth.tick_interval_s();
        for _ in 0..10 {
            let s = synth.next_sample(180.0, 3.2, dt);
            assert!(s.magnitude > 0.0);
        }
        assert!(synth.phase() > 0.0);

        let rest = synth.next_sample(180.0, 0.0, dt);
        assert_eq!(rest.ax, 0.0);
        assert!((rest.ay - GRAVITY_MS2).abs() < 1e-9);
        assert_eq!(rest.az, 0.0);
        assert!(!rest.step_completed);
        assert_eq!(synth.phase(), 0.0);
        assert_eq!(accel_to_mumu_gravity_deg(rest.ax, rest.ay, rest.az), (0.0, 0.0, 0.0));
    }

    #[test]
    fn mumu_gravity_deg_mapping_bounds_and_rest() {
        assert_eq!(accel_to_mumu_gravity_deg(0.0, GRAVITY_MS2, 0.0), (0.0, 0.0, 0.0));
        assert_eq!(accel_to_mumu_gravity_deg(f64::NAN, 9.8, 0.0), (0.0, 0.0, 0.0));
        let (dx, dy, dz) = accel_to_mumu_gravity_deg(2.0, 18.0, 2.5);
        assert_eq!(dy, 0.0);
        assert!(dx > 10.0 && dx <= 55.0);
        assert!(dz < -2.0 && dz >= -45.0);
    }
}
