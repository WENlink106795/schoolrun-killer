//! 4-Layer Human Randomized Pace Engine (session base pace, cosine macro waves, sharp-corner slowdown, AR(1) jitter & slew-rate limiter).

use crate::app_profiles::CadenceModel;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const PACE_HARD_MIN_S: f64 = 210.0; // 3'30"/km
pub const PACE_HARD_MAX_S: f64 = 630.0; // 10'30"/km
pub const MAX_ACCEL_SLEW_MS2: f64 = 0.45;
pub const CORNER_ANGLE_THRESHOLD_DEG: f64 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaceStyle {
    #[default]
    Steady,
    Wave,
    Fade,
}

impl PaceStyle {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "steady" | "稳健" => Ok(Self::Steady),
            "wave" | "随性" => Ok(Self::Wave),
            "fade" | "渐慢" => Ok(Self::Fade),
            other => Err(format!("不支持的配速风格：{other}（可选 steady / wave / fade）")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaceConfig {
    pub enabled: bool,
    pub min_pace_min: f64,
    pub max_pace_min: f64,
    pub style: PaceStyle,
    pub corner_slowdown: bool,
    pub jitter_ratio: f64,
    pub seed: Option<u64>,
}

impl Default for PaceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_pace_min: 5.3333, // 5'20"/km
            max_pace_min: 6.6667, // 6'40"/km
            style: PaceStyle::Steady,
            corner_slowdown: true,
            jitter_ratio: 0.06,
            seed: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaceSample {
    pub speed_ms: f64,
    pub pace_s_per_km: f64,
    pub cadence_spm: f64,
    pub phase_label: String,
    pub corner_factor: f64,
    pub session_base_pace_s: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaceHistoryPoint {
    pub t_s: f64,
    pub pace_s: f64,
    pub speed_ms: f64,
    pub phase: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MacroSegment {
    pub start_m: f64,
    pub end_m: f64,
    pub offset_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaceProfileState {
    pub config: PaceConfig,
    pub resolved_seed: u64,
    pub session_base_pace_s: f64,
    pub manual_override_pace_s: Option<f64>,
    pub target_distance_m: f64,
    pub macro_segments: Vec<MacroSegment>,
    pub elapsed_s: f64,
    pub current_speed_ms: f64,
    pub ar_jitter: f64,
    pub corner_factor: f64,
    pub step_counter: u64,
    pub history: Vec<PaceHistoryPoint>,
    #[serde(default)]
    pub cadence_model: CadenceModel,
}

#[derive(Debug, Clone)]
pub struct HumanPaceProfile {
    state: PaceProfileState,
}

impl HumanPaceProfile {
    /// Create a new 4-layer human pace engine for a target run distance (in meters).
    pub fn new(config: PaceConfig, target_distance_m: f64) -> Self {
        let resolved_seed = config.seed.unwrap_or_else(|| rand::thread_rng().gen());
        let mut rng = rand::rngs::StdRng::seed_from_u64(resolved_seed);

        let (lo_s, hi_s) = clamped_pace_bounds_s(&config);
        let span = hi_s - lo_s;
        let session_base_pace_s = if span > 12.0 {
            rng.gen_range((lo_s + 0.15 * span)..=(hi_s - 0.15 * span))
        } else if span > 0.1 {
            rng.gen_range(lo_s..=hi_s)
        } else {
            lo_s
        };

        let target_dist = target_distance_m.max(400.0);
        let macro_segments = generate_macro_segments(config.style, target_dist + 4000.0, &mut rng);

        // Initial speed reflects warm-up phase (for Steady) or opening base pace
        let initial_pace_s = match config.style {
            PaceStyle::Steady if config.enabled => (session_base_pace_s * 1.11).min(PACE_HARD_MAX_S),
            PaceStyle::Fade if config.enabled => (session_base_pace_s * 0.96).max(PACE_HARD_MIN_S),
            _ => session_base_pace_s,
        };
        let initial_speed_ms = 1000.0 / initial_pace_s;

        Self {
            state: PaceProfileState {
                config,
                resolved_seed,
                session_base_pace_s,
                manual_override_pace_s: None,
                target_distance_m: target_dist,
                macro_segments,
                elapsed_s: 0.0,
                current_speed_ms: initial_speed_ms,
                ar_jitter: 0.0,
                corner_factor: 1.0,
                step_counter: 0,
                history: Vec::new(),
                cadence_model: CadenceModel::default(),
            },
        }
    }

    pub fn set_cadence_model(&mut self, model: CadenceModel) {
        self.state.cadence_model = model;
    }

    pub fn cadence_model(&self) -> CadenceModel {
        self.state.cadence_model
    }

    pub fn config(&self) -> &PaceConfig {
        &self.state.config
    }

    pub fn session_base_pace_s(&self) -> f64 {
        self.state.manual_override_pace_s.unwrap_or(self.state.session_base_pace_s)
    }

    pub fn history(&self) -> &[PaceHistoryPoint] {
        &self.state.history
    }

    /// Update configuration dynamically while preserving running smoothness and current speed.
    pub fn update_config(&mut self, mut config: PaceConfig) {
        if config.seed.is_none() {
            config.seed = Some(self.state.resolved_seed);
        }
        let style_changed = config.style != self.state.config.style;
        self.state.config = config;

        let (lo_s, hi_s) = clamped_pace_bounds_s(&self.state.config);
        self.state.session_base_pace_s = self.state.session_base_pace_s.clamp(lo_s, hi_s);
        if style_changed {
            let mut rng = rand::rngs::StdRng::seed_from_u64(
                self.state.resolved_seed ^ self.state.step_counter.wrapping_mul(0x9E37_79B9),
            );
            self.state.macro_segments = generate_macro_segments(
                self.state.config.style,
                self.state.target_distance_m + 4000.0,
                &mut rng,
            );
        }
    }

    /// Shift the session pace center smoothly when the user adjusts speed manually.
    pub fn apply_manual_speed_override(&mut self, speed_ms: f64) {
        if !speed_ms.is_finite() || speed_ms <= 0.1 {
            return;
        }
        let target_pace_s = (1000.0 / speed_ms).clamp(PACE_HARD_MIN_S, PACE_HARD_MAX_S);
        self.state.manual_override_pace_s = Some(target_pace_s);
        self.state.session_base_pace_s = target_pace_s;
    }

    pub fn clear_manual_override(&mut self) {
        self.state.manual_override_pace_s = None;
    }

    /// Advance the 4-layer pace engine by `dt_s` seconds and compute the instantaneous `PaceSample`.
    pub fn sample(
        &mut self,
        dt_s: f64,
        dist_m: f64,
        target_distance_m: f64,
        turn_angle_deg: f64,
    ) -> PaceSample {
        let dt = dt_s.clamp(0.01, 2.0);
        if target_distance_m.is_finite() && target_distance_m > 100.0 {
            self.state.target_distance_m = target_distance_m;
        }
        self.ensure_segments_cover(dist_m + 2000.0);

        let (lo_s, hi_s) = clamped_pace_bounds_s(&self.state.config);
        let center_pace_s = self
            .state
            .manual_override_pace_s
            .unwrap_or(self.state.session_base_pace_s);

        let (macro_pace_s, mut phase_label) = if !self.state.config.enabled {
            let label = if self.state.manual_override_pace_s.is_some() {
                "手动接管"
            } else {
                "恒定配速"
            };
            (center_pace_s.clamp(PACE_HARD_MIN_S, PACE_HARD_MAX_S), label)
        } else {
            let progress = (dist_m / self.state.target_distance_m.max(100.0)).clamp(0.0, 1.0);
            let wave_ratio = sample_cosine_wave(&self.state.macro_segments, dist_m);
            let (style_ratio, style_label) = match self.state.config.style {
                PaceStyle::Steady => {
                    if progress < 0.12 {
                        let u = progress / 0.12;
                        let warm = 0.12 * 0.5 * (1.0 + (PI * u).cos());
                        (warm, "热身启动")
                    } else if progress >= 0.88 {
                        let u = (progress - 0.88) / 0.12;
                        let kick = -0.09 * 0.5 * (1.0 - (PI * u).cos());
                        (kick, "末段提速")
                    } else {
                        (wave_ratio * 0.045, "巡航波段")
                    }
                }
                PaceStyle::Wave => (wave_ratio * 0.085, "巡航波段"),
                PaceStyle::Fade => {
                    let drift = -0.055 + 0.145 * (0.5 * (1.0 - (PI * progress).cos()));
                    let label = if progress > 0.55 {
                        "稳态渐慢"
                    } else {
                        "巡航波段"
                    };
                    (drift + wave_ratio * 0.035, label)
                }
            };

            let raw_macro = center_pace_s * (1.0 + style_ratio);
            let clamped = if self.state.manual_override_pace_s.is_some() {
                raw_macro.clamp(PACE_HARD_MIN_S, PACE_HARD_MAX_S)
            } else {
                // Allow gentle ~12% warm-up slower margin while respecting hard bounds
                let soft_hi = (hi_s * 1.12).min(PACE_HARD_MAX_S);
                let soft_lo = lo_s.max(PACE_HARD_MIN_S);
                raw_macro.clamp(soft_lo, soft_hi.max(soft_lo))
            };
            let label = if self.state.manual_override_pace_s.is_some() {
                "手动接管"
            } else {
                style_label
            };
            (clamped, label)
        };

        // Layer 3: Sharp-corner slowdown (turn_angle_deg > 28° -> 6%..18% decel + exit recovery)
        let target_corner_factor = if self.state.config.corner_slowdown
            && turn_angle_deg.is_finite()
            && turn_angle_deg > CORNER_ANGLE_THRESHOLD_DEG
        {
            let sev = ((turn_angle_deg - CORNER_ANGLE_THRESHOLD_DEG)
                / (180.0 - CORNER_ANGLE_THRESHOLD_DEG))
                .clamp(0.0, 1.0);
            1.0 - (0.06 + 0.12 * sev)
        } else {
            1.0
        };
        let tau = if target_corner_factor < self.state.corner_factor {
            0.7
        } else {
            1.6
        };
        let alpha = 1.0 - (-dt / tau).exp();
        self.state.corner_factor += alpha * (target_corner_factor - self.state.corner_factor);
        if self.state.corner_factor < 0.965 {
            phase_label = "急弯减速";
        }

        // Layer 4: AR(1) micro-jitter + acceleration slew-rate limiter
        let jitter_mult = if self.state.config.enabled {
            self.state.step_counter = self.state.step_counter.wrapping_add(1);
            let step_seed = self.state.resolved_seed
                ^ self.state.step_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut step_rng = rand::rngs::StdRng::seed_from_u64(step_seed);
            let phi = (-dt / 2.2).exp();
            let innovation = step_rng.gen_range(-1.0..=1.0) * 1.732_050_8;
            self.state.ar_jitter =
                (phi * self.state.ar_jitter + (1.0 - phi * phi).sqrt() * innovation).clamp(-2.2, 2.2);
            let jr = self.state.config.jitter_ratio.clamp(0.0, 0.25);
            1.0 + jr * 0.45 * self.state.ar_jitter
        } else {
            self.state.ar_jitter = 0.0;
            1.0
        };

        let min_speed_hard = 1000.0 / PACE_HARD_MAX_S;
        let max_speed_hard = 1000.0 / PACE_HARD_MIN_S;
        let macro_speed_ms = 1000.0 / macro_pace_s;
        let target_speed_ms =
            (macro_speed_ms * self.state.corner_factor * jitter_mult).clamp(min_speed_hard, max_speed_hard);

        let max_dv = MAX_ACCEL_SLEW_MS2 * dt;
        let dv = (target_speed_ms - self.state.current_speed_ms).clamp(-max_dv, max_dv);
        self.state.current_speed_ms =
            (self.state.current_speed_ms + dv).clamp(min_speed_hard, max_speed_hard);

        self.state.elapsed_s += dt;
        let speed_ms = self.state.current_speed_ms;
        let pace_s_per_km = 1000.0 / speed_ms;
        let cadence_spm = self.state.cadence_model.compute_spm(speed_ms);
        let phase_str = phase_label.to_string();

        let should_record = self
            .state
            .history
            .last()
            .map_or(true, |last| (self.state.elapsed_s - last.t_s) >= 0.45);
        if should_record {
            let t_now = self.state.elapsed_s;
            self.state.history.push(PaceHistoryPoint {
                t_s: t_now,
                pace_s: pace_s_per_km,
                speed_ms,
                phase: phase_str.clone(),
            });
            self.state.history.retain(|pt| (t_now - pt.t_s) <= 60.0);
        }

        PaceSample {
            speed_ms,
            pace_s_per_km,
            cadence_spm,
            phase_label: phase_str,
            corner_factor: self.state.corner_factor,
            session_base_pace_s: center_pace_s,
        }
    }

    pub fn export_state(&self) -> PaceProfileState {
        self.state.clone()
    }

    pub fn restore_state(state: PaceProfileState) -> Self {
        Self { state }
    }

    fn ensure_segments_cover(&mut self, needed_m: f64) {
        let cur_end = self
            .state
            .macro_segments
            .last()
            .map(|s| s.end_m)
            .unwrap_or(0.0);
        if cur_end >= needed_m {
            return;
        }
        let mut rng = rand::rngs::StdRng::seed_from_u64(
            self.state.resolved_seed ^ (self.state.macro_segments.len() as u64 + 1).wrapping_mul(0xBF58_476D),
        );
        let mut cursor = cur_end;
        let (min_seg, max_seg) = segment_len_range(self.state.config.style);
        while cursor < needed_m {
            let len = rng.gen_range(min_seg..=max_seg);
            let offset_ratio = rng.gen_range(-1.0..=1.0);
            self.state.macro_segments.push(MacroSegment {
                start_m: cursor,
                end_m: cursor + len,
                offset_ratio,
            });
            cursor += len;
        }
    }
}

fn clamped_pace_bounds_s(cfg: &PaceConfig) -> (f64, f64) {
    let a = (cfg.min_pace_min * 60.0).clamp(PACE_HARD_MIN_S, PACE_HARD_MAX_S);
    let b = (cfg.max_pace_min * 60.0).clamp(PACE_HARD_MIN_S, PACE_HARD_MAX_S);
    (a.min(b), a.max(b))
}

fn segment_len_range(style: PaceStyle) -> (f64, f64) {
    match style {
        PaceStyle::Wave => (180.0, 420.0),
        PaceStyle::Steady | PaceStyle::Fade => (200.0, 400.0),
    }
}

fn generate_macro_segments(
    style: PaceStyle,
    cover_m: f64,
    rng: &mut rand::rngs::StdRng,
) -> Vec<MacroSegment> {
    let (min_seg, max_seg) = segment_len_range(style);
    let mut segs = Vec::new();
    let mut cursor = 0.0;
    while cursor < cover_m {
        let len = rng.gen_range(min_seg..=max_seg);
        let offset_ratio = rng.gen_range(-1.0..=1.0);
        segs.push(MacroSegment {
            start_m: cursor,
            end_m: cursor + len,
            offset_ratio,
        });
        cursor += len;
    }
    segs
}

fn sample_cosine_wave(segments: &[MacroSegment], dist_m: f64) -> f64 {
    if segments.is_empty() {
        return 0.0;
    }
    let d = dist_m.max(0.0);
    let idx = segments
        .iter()
        .position(|s| d < s.end_m)
        .unwrap_or(segments.len() - 1);
    let cur = &segments[idx];
    let seg_len = (cur.end_m - cur.start_m).max(1.0);
    let u = ((d - cur.start_m) / seg_len).clamp(0.0, 1.0);
    let next_val = segments
        .get(idx + 1)
        .map(|s| s.offset_ratio)
        .unwrap_or(cur.offset_ratio);
    let w = 0.5 * (1.0 - (PI * u).cos());
    cur.offset_ratio * (1.0 - w) + next_val * w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hard_safety_bounds_and_deterministic_seed() {
        let cfg = PaceConfig {
            enabled: true,
            min_pace_min: 2.0,  // Attempt faster than 3'30"/km -> must clamp to 210s
            max_pace_min: 12.0, // Attempt slower than 10'30"/km -> must clamp to 630s
            style: PaceStyle::Wave,
            corner_slowdown: true,
            jitter_ratio: 0.06,
            seed: Some(12345),
        };
        let mut p1 = HumanPaceProfile::new(cfg.clone(), 2000.0);
        let mut p2 = HumanPaceProfile::new(cfg, 2000.0);

        for i in 0..100 {
            let d = i as f64 * 8.0;
            let s1 = p1.sample(0.5, d, 2000.0, 5.0);
            let s2 = p2.sample(0.5, d, 2000.0, 5.0);
            assert!((s1.speed_ms - s2.speed_ms).abs() < 1e-12);
            assert!(
                s1.pace_s_per_km >= PACE_HARD_MIN_S - 1e-6
                    && s1.pace_s_per_km <= PACE_HARD_MAX_S + 1e-6,
                "pace={}",
                s1.pace_s_per_km
            );
        }

        // Verify slow pace up to 10'30"/km (630s) is accepted without premature 450s clamping
        let slow_cfg = PaceConfig {
            enabled: true,
            min_pace_min: 9.8,
            max_pace_min: 10.5,
            style: PaceStyle::Steady,
            corner_slowdown: false,
            jitter_ratio: 0.0,
            seed: Some(7),
        };
        let mut slow_p = HumanPaceProfile::new(slow_cfg, 2000.0);
        let mut saw_slow = false;
        for i in 0..40 {
            let s = slow_p.sample(0.5, i as f64 * 20.0, 2000.0, 0.0);
            assert!(s.pace_s_per_km <= 630.0 + 1e-6);
            if s.pace_s_per_km > 540.0 {
                saw_slow = true;
            }
        }
        assert!(saw_slow, "expected pace > 540s when configured near 10'30\"/km");
    }

    #[test]
    fn test_steady_phases_and_slew_rate_limiter() {
        let cfg = PaceConfig {
            seed: Some(77),
            ..PaceConfig::default()
        };
        let mut profile = HumanPaceProfile::new(cfg, 2000.0);
        let s_warm = profile.sample(0.5, 50.0, 2000.0, 0.0);
        assert_eq!(s_warm.phase_label, "热身启动");

        let mut prev_speed = s_warm.speed_ms;
        for step in 1..120 {
            let d = 50.0 + step as f64 * 12.0;
            let s = profile.sample(0.5, d, 2000.0, 0.0);
            let accel = (s.speed_ms - prev_speed).abs() / 0.5;
            assert!(accel <= MAX_ACCEL_SLEW_MS2 + 1e-6, "accel={accel}");
            prev_speed = s.speed_ms;
        }

        let s_finish = profile.sample(0.5, 1900.0, 2000.0, 0.0);
        assert_eq!(s_finish.phase_label, "末段提速");
    }

    #[test]
    fn test_sharp_corner_slowdown_and_exit_recovery() {
        let cfg = PaceConfig {
            seed: Some(99),
            corner_slowdown: true,
            ..PaceConfig::default()
        };
        let mut profile = HumanPaceProfile::new(cfg, 2000.0);
        // Settle in cruise phase
        let mut cruise_speed = 0.0;
        for _ in 0..20 {
            cruise_speed = profile.sample(0.5, 600.0, 2000.0, 0.0).speed_ms;
        }
        // Enter 110 deg sharp corner
        let mut corner_sample = profile.sample(0.5, 620.0, 2000.0, 110.0);
        for _ in 0..6 {
            corner_sample = profile.sample(0.5, 630.0, 2000.0, 110.0);
        }
        assert!(corner_sample.corner_factor <= 0.94);
        assert_eq!(corner_sample.phase_label, "急弯减速");
        assert!(corner_sample.speed_ms < cruise_speed);

        // Exit corner -> recovers toward 1.0
        for _ in 0..16 {
            corner_sample = profile.sample(0.5, 700.0, 2000.0, 0.0);
        }
        assert!(corner_sample.corner_factor > 0.97);
    }

    #[test]
    fn test_manual_override_rolling_history_and_state_persistence() {
        let cfg = PaceConfig {
            seed: Some(555),
            ..PaceConfig::default()
        };
        let mut profile = HumanPaceProfile::new(cfg, 2000.0);
        for i in 0..150 {
            profile.sample(0.5, 500.0 + i as f64 * 1.5, 2000.0, 0.0);
        }
        // Total elapsed = 75s -> rolling 60s history must drop points older than 60s
        let hist = profile.history();
        assert!(!hist.is_empty());
        assert!(hist.last().unwrap().t_s - hist.first().unwrap().t_s <= 60.5);

        profile.apply_manual_speed_override(3.6);
        let s_manual = profile.sample(0.5, 900.0, 2000.0, 0.0);
        assert_eq!(s_manual.phase_label, "手动接管");
        assert!((s_manual.session_base_pace_s - (1000.0 / 3.6)).abs() < 1e-6);

        let exported = profile.export_state();
        let json = serde_json::to_string(&exported).unwrap();
        let restored_state: PaceProfileState = serde_json::from_str(&json).unwrap();
        let mut restored = HumanPaceProfile::restore_state(restored_state);

        let next_orig = profile.sample(0.5, 905.0, 2000.0, 0.0);
        let next_restored = restored.sample(0.5, 905.0, 2000.0, 0.0);
        assert!((next_orig.speed_ms - next_restored.speed_ms).abs() < 1e-12);
    }

    #[test]
    fn test_fade_style_and_disabled_constant_pace() {
        let mut fade = HumanPaceProfile::new(
            PaceConfig {
                style: PaceStyle::Fade,
                seed: Some(33),
                ..PaceConfig::default()
            },
            2000.0,
        );
        let early = fade.sample(0.5, 100.0, 2000.0, 0.0);
        let late = fade.sample(0.5, 1600.0, 2000.0, 0.0);
        assert_eq!(early.phase_label, "巡航波段");
        assert_eq!(late.phase_label, "稳态渐慢");

        let mut fixed = HumanPaceProfile::new(
            PaceConfig {
                enabled: false,
                seed: Some(33),
                ..PaceConfig::default()
            },
            2000.0,
        );
        let s = fixed.sample(0.5, 500.0, 2000.0, 0.0);
        assert_eq!(s.phase_label, "恒定配速");
    }
}
