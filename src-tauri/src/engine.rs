//! Unified motion execution engine: 4-layer human pace sampling, zero-teleport breakpoint resume, smooth trajectory rejoin, 360° joystick, and MuMu GPS/StepFeeder bridge.

use crate::app_profiles::CadenceModel;
use crate::campus::{DEFAULT_START_LAT, DEFAULT_START_LON};
use crate::geo::{
    bearing_deg, haversine_m, offset_meters, speed_to_pace_str, LatLon, MAX_SPEED_MS, MIN_SPEED_MS,
};
use crate::mumu::{clamp_cadence, MumuClient, StepFeeder, SHAKE_PER_HUMAN_STEP_RATIO};
use crate::pace_profile::{HumanPaceProfile, PaceConfig, PaceHistoryPoint, PaceSample};
use crate::routes::ActiveRoute;
use crate::sim::SimDriverState;
use crate::storage::RunCheckpoint;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

pub const FACE_SLOW_SPEED_MS: f64 = 0.65;
pub const REJOIN_ARRIVAL_TOL_M: f64 = 1.5;
pub const SAME_ROUTE_PAUSE_TOL_M: f64 = 2.0;
pub const CORNER_LOOKAHEAD_M: f64 = 18.0;
pub const MAX_REJOIN_DISTANCE_M: f64 = 3000.0;
pub const MAX_CONSECUTIVE_SEND_FAILURES: u32 = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub mode: String,
    pub hold_reason: Option<String>,
    pub lat: f64,
    pub lon: f64,
    pub bearing: f64,
    pub speed_ms: f64,
    pub target_speed_ms: f64,
    pub moved_m: f64,
    pub route_progress_m: f64,
    pub route_run_m: f64,
    pub route_lap_m: f64,
    pub route_sig: String,
    pub rejoin_active: bool,
    pub rejoin_target: Option<LatLon>,
    pub route_edited: bool,
    pub feeder_active: bool,
    pub steps: u64,
    pub natural_sway: bool,
    pub hold_joystick: bool,
    pub pace_sample: PaceSample,
    pub pace_history: Vec<PaceHistoryPoint>,
    pub trail: Vec<LatLon>,
}

/// Core motion engine coordinating route cruise, breakpoint rejoin, 360° joystick, 4-layer human pace, and MuMu hardware bridge.
pub struct MotionEngine {
    client: Option<MumuClient>,
    feeder: Option<StepFeeder>,
    feeder_started: bool,
    feeder_paused: bool,

    lat: f64,
    lon: f64,
    start_lat: f64,
    start_lon: f64,

    mode: String,
    hold_reason: Option<String>,
    face_action: String,
    bearing: f64,
    target_speed_ms: f64,
    current_speed_ms: f64,
    joystick_strength: f64,

    natural_sway: bool,
    hold_joystick: bool,
    sway_noise: f64,
    route_sway: f64,

    moved_m: f64,
    trail: Vec<LatLon>,

    route: Option<ActiveRoute>,
    route_sig: Option<String>,
    route_dist: f64,
    route_run_m: f64,
    route_target_m: Option<f64>,
    rejoin_active: bool,
    rejoin_target: Option<LatLon>,
    route_edited: bool,

    pace_profile: HumanPaceProfile,
    cadence_model: CadenceModel,
    shake_ratio: f64,
    last_pace_sample: PaceSample,
    logs: Vec<String>,
    rng: rand::rngs::StdRng,
    consecutive_send_failures: u32,
    defer_client_push: bool,
    deferred_push: Option<(f64, f64)>,
}

impl Default for MotionEngine {
    fn default() -> Self {
        Self::new(DEFAULT_START_LAT, DEFAULT_START_LON, PaceConfig::default())
    }
}

impl MotionEngine {
    pub fn new(start_lat: f64, start_lon: f64, pace_config: PaceConfig) -> Self {
        let pace_profile = HumanPaceProfile::new(pace_config, 2050.0);
        let init_pace_s = pace_profile.session_base_pace_s();
        let init_speed = (1000.0 / init_pace_s).clamp(MIN_SPEED_MS, MAX_SPEED_MS);
        let last_pace_sample = PaceSample {
            speed_ms: 0.0,
            pace_s_per_km: init_pace_s,
            cadence_spm: 0.0,
            phase_label: "待机".to_string(),
            corner_factor: 1.0,
            session_base_pace_s: init_pace_s,
        };
        let seed = pace_profile
            .config()
            .seed
            .unwrap_or(0x51A7_900D_CAFE_BEEF);

        Self {
            client: None,
            feeder: None,
            feeder_started: false,
            feeder_paused: false,
            lat: start_lat,
            lon: start_lon,
            start_lat,
            start_lon,
            mode: "idle".to_string(),
            hold_reason: None,
            face_action: "pause".to_string(),
            bearing: 0.0,
            target_speed_ms: init_speed,
            current_speed_ms: 0.0,
            joystick_strength: 0.0,
            natural_sway: true,
            hold_joystick: false,
            sway_noise: 0.0,
            route_sway: 0.0,
            moved_m: 0.0,
            trail: vec![LatLon::new(start_lat, start_lon)],
            route: None,
            route_sig: None,
            route_dist: 0.0,
            route_run_m: 0.0,
            route_target_m: None,
            rejoin_active: false,
            rejoin_target: None,
            route_edited: false,
            pace_profile,
            cadence_model: CadenceModel::default(),
            shake_ratio: SHAKE_PER_HUMAN_STEP_RATIO,
            last_pace_sample,
            logs: Vec::new(),
            rng: rand::rngs::StdRng::seed_from_u64(seed),
            consecutive_send_failures: 0,
            defer_client_push: false,
            deferred_push: None,
        }
    }

    pub fn attach_client(&mut self, client: Option<MumuClient>) {
        let _ = self.attach_client_detached(client);
    }

    /// Attaches a new `MumuClient`, signaling any existing `StepFeeder` to stop without blocking.
    /// Returns the old feeder's `JoinHandle` so callers can join it after releasing outer locks.
    pub fn attach_client_detached(&mut self, client: Option<MumuClient>) -> Option<JoinHandle<()>> {
        self.stop_motion();
        let old_handle = self.stop_feeder_detached();
        self.client = client;
        self.hold_reason = None;
        self.consecutive_send_failures = 0;
        self.deferred_push = None;
        old_handle
    }

    pub fn is_running(&self) -> bool {
        self.mode == "route" || self.mode == "joystick"
    }

    pub fn client(&self) -> Option<&MumuClient> {
        self.client.as_ref()
    }

    pub fn pace_profile(&self) -> &HumanPaceProfile {
        &self.pace_profile
    }

    pub fn drain_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    fn push_log(&mut self, msg: impl Into<String>) {
        self.logs.push(msg.into());
        if self.logs.len() > 200 {
            let excess = self.logs.len() - 200;
            self.logs.drain(0..excess);
        }
    }

    pub fn set_start(&mut self, lat: f64, lon: f64) {
        if lat.is_finite() && lon.is_finite() {
            self.start_lat = lat;
            self.start_lon = lon;
        }
    }

    pub fn start_pos(&self) -> LatLon {
        LatLon::new(self.start_lat, self.start_lon)
    }

    pub fn current_pos(&self) -> LatLon {
        LatLon::new(self.lat, self.lon)
    }

    pub fn set_natural_sway(&mut self, enabled: bool) {
        self.natural_sway = enabled;
    }

    pub fn set_hold_joystick(&mut self, enabled: bool) {
        self.hold_joystick = enabled;
    }

    pub fn set_face_action(&mut self, action: &str) {
        if matches!(action, "pause" | "slow") {
            self.face_action = action.to_string();
        }
    }

    pub fn update_pace_config(&mut self, cfg: PaceConfig) {
        self.pace_profile.update_config(cfg);
    }

    pub fn set_app_cadence_profile(&mut self, model: CadenceModel, shake_ratio: f64) {
        self.cadence_model = model;
        self.shake_ratio = if shake_ratio.is_finite() {
            shake_ratio.clamp(0.28, 0.85)
        } else {
            SHAKE_PER_HUMAN_STEP_RATIO
        };
        self.pace_profile.set_cadence_model(model);
    }

    /// Manually override target running speed (shifts HumanPaceProfile session center smoothly).
    pub fn set_speed_override(&mut self, speed_ms: f64) {
        if !speed_ms.is_finite() || speed_ms <= 0.1 {
            return;
        }
        let clamped = speed_ms.clamp(MIN_SPEED_MS, MAX_SPEED_MS);
        self.target_speed_ms = clamped;
        self.pace_profile.apply_manual_speed_override(clamped);
    }

    pub fn clear_speed_override(&mut self) {
        self.pace_profile.clear_manual_override();
    }

    pub fn set_position(
        &mut self,
        lat: f64,
        lon: f64,
        push_to_client: bool,
        reset_trail: bool,
    ) -> Result<(), String> {
        if !LatLon::new(lat, lon).is_valid() {
            return Err("目标位置坐标无效".to_string());
        }
        if push_to_client {
            if let Some(ref client) = self.client {
                if self.defer_client_push {
                    self.deferred_push = Some((lat, lon));
                } else if let Err(err) = client.set_wgs84(lat, lon) {
                    self.push_log(format!("⚠ 写入模拟器定位失败：{err}"));
                    return Err(err);
                } else {
                    self.consecutive_send_failures = 0;
                }
            }
        }
        self.lat = lat;
        self.lon = lon;
        if reset_trail {
            self.trail = vec![LatLon::new(lat, lon)];
            self.moved_m = 0.0;
        } else {
            self.append_trail(lat, lon);
        }
        Ok(())
    }

    pub fn record_client_push_result(&mut self, res: Result<(), String>) -> bool {
        match res {
            Ok(()) => {
                if self.consecutive_send_failures >= 2 {
                    self.push_log("✔ 模拟器定位通信已恢复");
                }
                self.consecutive_send_failures = 0;
                false
            }
            Err(err) => {
                if self.mode == "idle" {
                    return false;
                }
                self.consecutive_send_failures += 1;
                let count = self.consecutive_send_failures;
                if count >= MAX_CONSECUTIVE_SEND_FAILURES {
                    self.push_log(format!(
                        "错误：连续 {count} 次向模拟器注入定位失败，已自动暂停，请检查 MuMu12 连接状态：{err}"
                    ));
                    self.stop_motion();
                    true
                } else {
                    self.push_log(format!(
                        "⚠ 模拟器定位注入瞬时失败 ({count}/{MAX_CONSECUTIVE_SEND_FAILURES})：{err}"
                    ));
                    false
                }
            }
        }
    }

    fn send_position(&mut self, lat: f64, lon: f64, enabled: bool) -> Result<(), String> {
        if !enabled || self.client.is_none() {
            return Ok(());
        }
        if self.defer_client_push {
            self.deferred_push = Some((lat, lon));
            return Ok(());
        }
        let res = {
            let client = self.client.as_ref().expect("checked is_some");
            client.set_wgs84(lat, lon)
        };
        match res {
            Ok(()) => {
                let _ = self.record_client_push_result(Ok(()));
                Ok(())
            }
            Err(err) => {
                let _ = self.record_client_push_result(Err(err.clone()));
                Err(err)
            }
        }
    }

    fn append_trail(&mut self, lat: f64, lon: f64) {
        let should_push = self
            .trail
            .last()
            .map_or(true, |p| haversine_m(p.lat, p.lon, lat, lon) >= 1.5);
        if should_push {
            self.trail.push(LatLon::new(lat, lon));
            if self.trail.len() > 4000 {
                let drop_n = self.trail.len() - 3000;
                self.trail.drain(0..drop_n);
            }
        }
    }

    fn ensure_feeder_running(&mut self, cadence_spm: f64, speed_ms: f64) {
        if self.client.is_none() && self.feeder.is_none() {
            return;
        }
        let shake_rate = if cadence_spm.is_finite() {
            clamp_cadence(cadence_spm * self.shake_ratio)
        } else {
            78.0
        };
        if self.feeder.is_none() {
            if let Some(ref client) = self.client {
                let feeder = StepFeeder::new(client.clone(), shake_rate);
                feeder.set_shake_ratio(self.shake_ratio);
                self.feeder = Some(feeder);
            }
        }
        if let Some(ref feeder) = self.feeder {
            feeder.set_shake_ratio(self.shake_ratio);
            feeder.set_motion(cadence_spm, speed_ms);
            if !self.feeder_started {
                feeder.start();
                self.feeder_started = true;
            }
            feeder.resume();
            self.feeder_paused = false;
        }
    }

    fn pause_feeder(&mut self) {
        if let Some(ref feeder) = self.feeder {
            feeder.set_motion(0.0, 0.0);
            feeder.pause();
        }
        self.feeder_paused = true;
    }

    fn stop_feeder_detached(&mut self) -> Option<JoinHandle<()>> {
        let handle = self
            .feeder
            .as_ref()
            .and_then(|feeder| feeder.signal_stop_and_take_handle());
        self.feeder = None;
        self.feeder_started = false;
        self.feeder_paused = false;
        handle
    }

    pub fn feeder_active(&self) -> bool {
        if !self.feeder_started || self.feeder_paused {
            return false;
        }
        self.feeder.as_ref().map_or(false, |f| f.is_active())
    }

    /// Start or resume cruising along `route`.
    ///
    /// When `!snap_to_start && resume`, never teleports back to start: projects current `(lat, lon)`
    /// onto `route`, preserves `route_run_m` & `pace_profile` across trajectory edits, and enables
    /// smooth rejoin (`rejoin_active = true`) when off-track > 1.5m.
    pub fn start_route(
        &mut self,
        route: ActiveRoute,
        target_km: Option<f64>,
        snap_to_start: bool,
        resume: bool,
    ) -> Result<(), String> {
        let prev_sig = self.route_sig.clone();
        let sig = route.route_sig();
        let same_route = prev_sig.as_deref() == Some(sig.as_str());

        self.route_target_m = target_km
            .filter(|&k| k.is_finite() && k > 0.0)
            .map(|k| k * 1000.0);
        let target_dist_m = self
            .route_target_m
            .unwrap_or_else(|| route.total_distance_m().max(400.0));

        let can_resume = resume && self.has_resumable_progress();
        let mut cross_city_reset = false;
        let mut proj_info: Option<(f64, f64)> = None;

        if !snap_to_start && can_resume {
            let hint = if same_route || (prev_sig.is_none() && self.route_dist > 0.0) {
                Some(self.route_dist)
            } else {
                None
            };

            let (proj_d, off_m) = if let Some(h) = hint {
                let cur_on_track = route.position_at(h);
                let cur_off = haversine_m(self.lat, self.lon, cur_on_track.lat, cur_on_track.lon);
                if cur_off <= SAME_ROUTE_PAUSE_TOL_M {
                    (h, 0.0)
                } else {
                    let pr = route.project_point(self.lat, self.lon, Some(h), None);
                    (pr.dist_m, pr.err_m)
                }
            } else {
                let pr = route.project_point(self.lat, self.lon, None, None);
                (pr.dist_m, pr.err_m)
            };

            if off_m >= MAX_REJOIN_DISTANCE_M {
                cross_city_reset = true;
            } else {
                proj_info = Some((proj_d, off_m));
            }
        }

        let resume_label: String;
        if snap_to_start || !can_resume || cross_city_reset {
            self.route_run_m = 0.0;
            self.route_dist = 0.0;
            self.route_sway = 0.0;
            self.rejoin_active = false;
            self.rejoin_target = None;
            self.route_edited = false;

            let cfg = self.pace_profile.config().clone();
            self.pace_profile = HumanPaceProfile::new(cfg, target_dist_m);
            self.pace_profile.set_cadence_model(self.cadence_model);

            let start_pt = route.position_at(0.0);
            let reset_trail = !self.has_resumable_progress() || cross_city_reset || snap_to_start;
            self.set_position(start_pt.lat, start_pt.lon, true, reset_trail)?;
            self.bearing = route.bearing_at(0.0);
            resume_label = if cross_city_reset {
                "跨城/远距新路线，已定位至路线起点".to_string()
            } else {
                "从起点开始".to_string()
            };
        } else {
            let (proj_d, off_m) = proj_info.unwrap_or((0.0, 0.0));

            self.route_dist = proj_d;
            if let Some(tm) = self.route_target_m {
                if self.route_run_m >= tm {
                    // Only reset leg counter when previous target was already completed.
                    self.route_run_m = 0.0;
                }
            }
            self.route_edited = prev_sig.is_some() && !same_route;
            self.route_sway = 0.0;

            if off_m > REJOIN_ARRIVAL_TOL_M {
                self.rejoin_active = true;
                self.rejoin_target = Some(route.position_at(proj_d));
                let tag = if self.route_edited {
                    "接入新轨迹平滑归队"
                } else {
                    "断点平滑归队"
                };
                resume_label = format!("{tag}（偏离 {off_m:.1}m，进度 {proj_d:.0}m）");
            } else {
                self.rejoin_active = false;
                self.rejoin_target = None;
                if self.route_edited && self.route_run_m > 0.5 {
                    resume_label = format!(
                        "沿着更正后轨迹续跑（进度 {proj_d:.0}m，累计 {:.0}m）",
                        self.route_run_m
                    );
                } else if proj_d > 0.5 {
                    resume_label = format!("断点续跑（进度 {proj_d:.0}m）");
                } else {
                    resume_label = "沿路线起跑".to_string();
                }
            }
        }

        let lap_m = route.lap_length_m();
        self.route = Some(route);
        self.route_sig = Some(sig);
        self.mode = "route".to_string();
        let pace_s = self.pace_profile.session_base_pace_s();
        let base_v = (1000.0 / pace_s).clamp(MIN_SPEED_MS, MAX_SPEED_MS);
        self.target_speed_ms = base_v;
        self.push_log(format!(
            "{resume_label}（单圈 {lap_m:.1} m，基准配速 {}）",
            speed_to_pace_str(base_v)
        ));
        Ok(())
    }

    pub fn start_route_detached(
        &mut self,
        route: ActiveRoute,
        target_km: Option<f64>,
        snap_to_start: bool,
        resume: bool,
    ) -> Result<Option<(MumuClient, f64, f64)>, String> {
        self.defer_client_push = true;
        self.deferred_push = None;
        let res = self.start_route(route, target_km, snap_to_start, resume);
        self.defer_client_push = false;
        let push = self
            .deferred_push
            .take()
            .and_then(|(lat, lon)| self.client.clone().map(|c| (c, lat, lon)));
        res.map(|()| push)
    }

    /// Evaluate whether resuming onto `route` from current `(lat, lon)` requires smooth rejoin (> 1.5m off-track).
    pub fn preview_rejoin_for(&self, route: &ActiveRoute) -> (bool, Option<LatLon>, f64, bool) {
        if !self.has_resumable_progress() {
            return (false, None, 0.0, false);
        }
        let sig = route.route_sig();
        let same_route = self.route_sig.as_deref() == Some(sig.as_str());
        let route_edited = self.route_sig.is_some() && !same_route;
        let hint = if same_route { Some(self.route_dist) } else { None };
        let pr = route.project_point(self.lat, self.lon, hint, None);
        if pr.err_m > REJOIN_ARRIVAL_TOL_M && pr.err_m < MAX_REJOIN_DISTANCE_M {
            (
                true,
                Some(route.position_at(pr.dist_m)),
                pr.err_m,
                route_edited,
            )
        } else {
            (false, None, pr.err_m, route_edited)
        }
    }

    pub fn set_joystick(&mut self, bearing: Option<f64>, strength: f64) {
        match bearing {
            None => {
                if self.mode == "joystick" && !self.hold_joystick {
                    self.mode = "idle".to_string();
                    self.joystick_strength = 0.0;
                    self.current_speed_ms = 0.0;
                    self.pause_feeder();
                }
            }
            Some(b) if !b.is_finite() || !strength.is_finite() || strength <= 0.0 => {
                if self.mode == "joystick" && !self.hold_joystick {
                    self.mode = "idle".to_string();
                    self.joystick_strength = 0.0;
                    self.current_speed_ms = 0.0;
                    self.pause_feeder();
                }
            }
            Some(b) => {
                let was_route = self.mode == "route";
                self.mode = "joystick".to_string();
                self.rejoin_active = false;
                self.rejoin_target = None;
                self.bearing = b.rem_euclid(360.0);
                self.joystick_strength = strength.clamp(0.15, 1.0);
                if was_route {
                    self.push_log(format!("摇杆接管控制：已切换为手动方向 {:.0}°", self.bearing));
                }
            }
        }
    }

    pub fn stop_motion(&mut self) {
        let was_moving = self.mode != "idle";
        self.mode = "idle".to_string();
        self.joystick_strength = 0.0;
        self.current_speed_ms = 0.0;
        self.pause_feeder();
        if was_moving {
            self.push_log(format!("已停止移动与步频脉冲（累计 {:.0} m）", self.moved_m));
        }
    }

    pub fn emergency_stop(&mut self) {
        let _ = self.emergency_stop_detached();
    }

    /// Immediately zeroes speed and signals `StepFeeder` to stop without blocking on TCP/join I/O.
    /// Returns the feeder `JoinHandle` so callers can join it after dropping any outer `AppState` lock.
    pub fn emergency_stop_detached(&mut self) -> Option<JoinHandle<()>> {
        self.mode = "idle".to_string();
        self.hold_reason = None;
        self.joystick_strength = 0.0;
        self.current_speed_ms = 0.0;
        self.rejoin_active = false;
        self.rejoin_target = None;
        let handle = self.stop_feeder_detached();
        self.push_log("紧急停止：已归零速度并终止步频脉冲");
        handle
    }

    pub fn set_hold(&mut self, reason: Option<String>) {
        let normalized = reason.and_then(|r| {
            let t = r.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        });
        if normalized == self.hold_reason {
            return;
        }
        let prev = self.hold_reason.take();
        self.hold_reason = normalized.clone();
        if let Some(ref r) = normalized {
            self.pause_feeder();
            if r != "face" || self.face_action != "slow" {
                self.current_speed_ms = 0.0;
            }
            self.push_log(format!("触发运行护航暂停：{r}"));
        } else if prev.is_some() {
            self.push_log("护航暂停已解除，恢复控制");
        }
    }

    pub fn hold_reason(&self) -> Option<&str> {
        self.hold_reason.as_deref()
    }

    pub fn clear_route_progress(&mut self) {
        self.route_dist = 0.0;
        self.route_run_m = 0.0;
        self.route_sig = None;
        self.rejoin_active = false;
        self.rejoin_target = None;
        self.route_edited = false;
    }

    pub fn clear_trail(&mut self) {
        self.trail = vec![LatLon::new(self.lat, self.lon)];
    }

    pub fn reset_to_start(&mut self) -> Result<(), String> {
        self.stop_motion();
        self.clear_route_progress();
        let cfg = self.pace_profile.config().clone();
        let target_m = self.route_target_m.unwrap_or(2050.0);
        self.pace_profile = HumanPaceProfile::new(cfg, target_m);
        self.pace_profile.set_cadence_model(self.cadence_model);
        self.set_position(self.start_lat, self.start_lon, true, true)?;
        self.push_log(format!(
            "已复位到起点 ({:.6}, {:.6})",
            self.start_lat, self.start_lon
        ));
        Ok(())
    }

    pub fn has_resumable_progress(&self) -> bool {
        self.route_dist > 0.5 || self.route_run_m > 0.5 || self.moved_m > 0.5
    }

    pub fn matches_route_sig(&self, route: &ActiveRoute) -> bool {
        self.route_sig
            .as_deref()
            .map_or(false, |sig| sig == route.route_sig())
    }

    /// Advance motion by `dt_s` seconds (sampling 4-layer pace, corner slowdown, rejoin walk, sway, and hardware bridge).
    pub fn step(&mut self, dt_s: f64) -> EngineSnapshot {
        if !dt_s.is_finite() || dt_s <= 0.0 {
            if self.mode == "idle" {
                self.current_speed_ms = 0.0;
                self.pause_feeder();
            }
            return self.snapshot();
        }

        let total_dt = dt_s.min(30.0);
        let mut remaining = total_dt;
        while remaining > 1e-9 {
            let chunk = if remaining > 1.5 { 1.0 } else { remaining };
            self.step_chunk(chunk);
            remaining -= chunk;
            if self.mode == "idle" {
                break;
            }
        }
        self.snapshot()
    }

    pub fn step_detached(&mut self, dt_s: f64) -> (EngineSnapshot, Option<(MumuClient, f64, f64)>) {
        self.defer_client_push = true;
        self.deferred_push = None;
        let snap = self.step(dt_s);
        self.defer_client_push = false;
        let push = self
            .deferred_push
            .take()
            .and_then(|(lat, lon)| self.client.clone().map(|c| (c, lat, lon)));
        (snap, push)
    }

    fn step_chunk(&mut self, dt: f64) {
        if self.hold_reason.is_some() {
            let is_face_slow = self.hold_reason.as_deref() == Some("face")
                && self.face_action == "slow"
                && self.mode != "idle"
                && dt > 0.0;
            self.pause_feeder();
            if is_face_slow {
                let rad = self.bearing.to_radians();
                let dist = FACE_SLOW_SPEED_MS * dt;
                let (nlat, nlon) = offset_meters(self.lat, self.lon, rad.cos() * dist, rad.sin() * dist);
                if self.send_position(nlat, nlon, true).is_ok() {
                    self.lat = nlat;
                    self.lon = nlon;
                    self.current_speed_ms = FACE_SLOW_SPEED_MS;
                    self.moved_m += dist;
                    self.append_trail(nlat, nlon);
                }
            } else {
                self.current_speed_ms = 0.0;
            }
            return;
        }

        if self.mode == "idle" {
            self.current_speed_ms = 0.0;
            self.pause_feeder();
            return;
        }

        if self.mode == "joystick" {
            let target_dist = self.route_target_m.unwrap_or(2050.0);
            let sample = self
                .pace_profile
                .sample(dt, self.moved_m, target_dist, 0.0);
            let v = if self.joystick_strength < 0.999 {
                (sample.speed_ms * self.joystick_strength).max(MIN_SPEED_MS * 0.5)
            } else {
                sample.speed_ms
            };
            self.last_pace_sample = sample.clone();
            self.target_speed_ms = 1000.0 / sample.session_base_pace_s;

            let eff_bearing = if self.natural_sway {
                self.sway_noise =
                    self.sway_noise * 0.80 + self.rng.gen_range(-1.0..=1.0) * 0.20;
                (self.bearing + self.sway_noise * 2.5).rem_euclid(360.0)
            } else {
                self.bearing
            };

            let dist_m = v * dt;
            let rad = eff_bearing.to_radians();
            let (nlat, nlon) = offset_meters(self.lat, self.lon, rad.cos() * dist_m, rad.sin() * dist_m);
            if self.send_position(nlat, nlon, true).is_err() {
                return;
            }
            self.lat = nlat;
            self.lon = nlon;
            self.current_speed_ms = v;
            self.moved_m += dist_m;
            self.append_trail(nlat, nlon);
            self.ensure_feeder_running(sample.cadence_spm, v);
            return;
        }

        if self.mode == "route" {
            let Some(route) = self.route.clone() else {
                self.stop_motion();
                return;
            };

            let turn_angle = route.turn_angle_at(self.route_dist, CORNER_LOOKAHEAD_M);
            let target_dist = self
                .route_target_m
                .unwrap_or_else(|| route.total_distance_m().max(400.0));
            let sample =
                self.pace_profile
                    .sample(dt, self.route_run_m, target_dist, turn_angle);
            let v = sample.speed_ms;
            let dist_m = v * dt;
            self.last_pace_sample = sample.clone();
            self.target_speed_ms = 1000.0 / sample.session_base_pace_s;

            if self.rejoin_active {
                let target = route.position_at(self.route_dist);
                self.rejoin_target = Some(target);
                let rem_m = haversine_m(self.lat, self.lon, target.lat, target.lon);
                if rem_m > REJOIN_ARRIVAL_TOL_M {
                    let rejoin_bearing = bearing_deg(self.lat, self.lon, target.lat, target.lon);
                    let move_m = dist_m.min(rem_m);
                    let rad = rejoin_bearing.to_radians();
                    let (nlat, nlon) =
                        offset_meters(self.lat, self.lon, rad.cos() * move_m, rad.sin() * move_m);
                    if self.send_position(nlat, nlon, true).is_err() {
                        return;
                    }
                    self.bearing = rejoin_bearing;
                    self.lat = nlat;
                    self.lon = nlon;
                    self.current_speed_ms = v;
                    self.moved_m += move_m;
                    self.route_run_m += move_m;
                    self.append_trail(nlat, nlon);
                    self.ensure_feeder_running(sample.cadence_spm, v);

                    if haversine_m(self.lat, self.lon, target.lat, target.lon)
                        <= REJOIN_ARRIVAL_TOL_M
                    {
                        self.rejoin_active = false;
                        self.rejoin_target = None;
                    }
                    if let Some(tm) = self.route_target_m {
                        if self.route_run_m >= tm {
                            self.push_log(format!(
                                "✔ 路线巡航已达到设定里程 {:.2} km，已自动停下。",
                                self.route_run_m / 1000.0
                            ));
                            self.stop_motion();
                        }
                    }
                    return;
                }
                self.rejoin_active = false;
                self.rejoin_target = None;
            }

            let mut next_dist = self.route_dist + dist_m;
            let total_len = route.total_distance_m();
            let lap_len = route.lap_length_m();
            if next_dist >= total_len && lap_len > 0.0 {
                next_dist = next_dist.rem_euclid(lap_len);
            }

            let mut pos = route.position_at(next_dist);
            let bearing = route.bearing_at(next_dist);

            // Gentle lateral sway only on Polyline Track (zero drift outside PreparedRoute stadium band).
            if self.natural_sway && matches!(route, ActiveRoute::Track(_)) {
                self.route_sway =
                    (self.route_sway * 0.80 + self.rng.gen_range(-1.0..=1.0) * 0.35)
                        .clamp(-1.0, 1.0);
                let lateral_m = self.route_sway * 1.2;
                if lateral_m.abs() > 1e-6 {
                    let perp_rad = (bearing + 90.0).to_radians();
                    let (slat, slon) = offset_meters(
                        pos.lat,
                        pos.lon,
                        perp_rad.cos() * lateral_m,
                        perp_rad.sin() * lateral_m,
                    );
                    pos = LatLon::new(slat, slon);
                }
            }

            if self.send_position(pos.lat, pos.lon, true).is_err() {
                return;
            }
            self.route_dist = next_dist;
            self.bearing = bearing;
            self.lat = pos.lat;
            self.lon = pos.lon;
            self.current_speed_ms = v;
            self.moved_m += dist_m;
            self.route_run_m += dist_m;
            self.append_trail(pos.lat, pos.lon);
            self.ensure_feeder_running(sample.cadence_spm, v);

            if let Some(tm) = self.route_target_m {
                if self.route_run_m >= tm {
                    self.push_log(format!(
                        "✔ 路线巡航已达到设定里程 {:.2} km，已自动停下。",
                        self.route_run_m / 1000.0
                    ));
                    self.stop_motion();
                }
            }
        }
    }

    pub fn export_progress(&self, sim_state: Option<SimDriverState>) -> RunCheckpoint {
        let route_mode = self
            .route
            .as_ref()
            .map(|r| r.mode().as_str().to_string())
            .unwrap_or_default();
        let updated_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        RunCheckpoint {
            version: 1,
            route_sig: self.route_sig.clone().unwrap_or_default(),
            route_mode,
            route_dist_m: (self.route_dist * 1000.0).round() / 1000.0,
            route_run_m: (self.route_run_m * 1000.0).round() / 1000.0,
            moved_m: (self.moved_m * 1000.0).round() / 1000.0,
            lat: Some(self.lat),
            lon: Some(self.lon),
            bearing: Some((self.bearing * 100.0).round() / 100.0),
            target_km: self
                .route_target_m
                .map(|m| ((m / 1000.0) * 10000.0).round() / 10000.0),
            pace_state: Some(self.pace_profile.export_state()),
            sim_state,
            updated_at,
        }
    }

    pub fn restore_progress(&mut self, ckpt: &RunCheckpoint, apply_position: bool) -> bool {
        if !ckpt.is_valid() {
            return false;
        }
        self.route_sig = if ckpt.route_sig.trim().is_empty() {
            None
        } else {
            Some(ckpt.route_sig.clone())
        };
        self.route_dist = ckpt.route_dist_m.max(0.0);
        self.route_run_m = ckpt.route_run_m.max(0.0);
        self.moved_m = ckpt.moved_m.max(0.0);
        self.route_target_m = ckpt
            .target_km
            .filter(|&k| k.is_finite() && k > 0.0)
            .map(|k| k * 1000.0);
        self.rejoin_active = false;
        self.rejoin_target = None;
        if let Some(b) = ckpt.bearing.filter(|v| v.is_finite()) {
            self.bearing = b.rem_euclid(360.0);
        }
        if let Some(ref pace_state) = ckpt.pace_state {
            self.pace_profile = HumanPaceProfile::restore_state(pace_state.clone());
            self.pace_profile.set_cadence_model(self.cadence_model);
            let base_s = self.pace_profile.session_base_pace_s();
            self.target_speed_ms = (1000.0 / base_s).clamp(MIN_SPEED_MS, MAX_SPEED_MS);
        }
        if apply_position {
            if let (Some(lat), Some(lon)) = (ckpt.lat, ckpt.lon) {
                self.lat = lat;
                self.lon = lon;
                self.append_trail(lat, lon);
            }
        }
        true
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let lap_m = self
            .route
            .as_ref()
            .map(|r| r.lap_length_m())
            .unwrap_or(0.0);
        let steps = self.feeder.as_ref().map_or(0, |f| f.steps());
        EngineSnapshot {
            mode: if self.hold_reason.is_some() {
                "hold".to_string()
            } else {
                self.mode.clone()
            },
            hold_reason: self.hold_reason.clone(),
            lat: self.lat,
            lon: self.lon,
            bearing: self.bearing,
            speed_ms: self.current_speed_ms,
            target_speed_ms: self.target_speed_ms,
            moved_m: self.moved_m,
            route_progress_m: self.route_dist,
            route_run_m: self.route_run_m,
            route_lap_m: lap_m,
            route_sig: self.route_sig.clone().unwrap_or_default(),
            rejoin_active: self.rejoin_active,
            rejoin_target: self.rejoin_target,
            route_edited: self.route_edited,
            feeder_active: self.feeder_active(),
            steps,
            natural_sway: self.natural_sway,
            hold_joystick: self.hold_joystick,
            pace_sample: self.last_pace_sample.clone(),
            pace_history: self.pace_profile.history().to_vec(),
            trail: self.trail.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::{build_polyline_route, make_plan, LoopType, PreparedRoute, StadiumBand};

    fn make_rect_route(shift_east_m: f64, corner_radius_m: f64) -> ActiveRoute {
        let raw = [
            (39.904200, 116.407400),
            (39.905100, 116.407400),
            (39.905100, 116.408600),
            (39.904200, 116.408600),
        ];
        let pts: Vec<LatLon> = raw
            .iter()
            .map(|&(lat, lon)| {
                let (nlat, nlon) = offset_meters(lat, lon, 0.0, shift_east_m);
                LatLon::new(nlat, nlon)
            })
            .collect();
        let track = build_polyline_route(
            &pts,
            LoopType::Closed,
            corner_radius_m,
            false,
            false,
            0.0,
            false,
        )
        .expect("rect route");
        ActiveRoute::Track(track)
    }

    #[test]
    fn test_four_layer_pace_sampling_and_corner_slowdown_in_engine() {
        let cfg = PaceConfig {
            enabled: true,
            min_pace_min: 5.5,
            max_pace_min: 6.2,
            corner_slowdown: true,
            seed: Some(123),
            ..PaceConfig::default()
        };
        // Sharp 90-deg corners (corner_radius_m = 0) so turn_angle_at > 28 deg near vertex #1
        let route = make_rect_route(0.0, 0.0);
        let mut engine = MotionEngine::new(DEFAULT_START_LAT, DEFAULT_START_LON, cfg);
        engine.set_natural_sway(false);
        engine.start_route(route.clone(), Some(2.0), true, false).unwrap();

        // Advance past warm-up and settle on the first straight (~100m long -> settle around 55m)
        for _ in 0..40 {
            engine.step(0.5);
        }
        let straight_snap = engine.snapshot();
        assert!(!straight_snap.pace_history.is_empty());

        // Jump progress near first 90° corner (~90m along track) without changing run_m
        engine.route_dist = 88.0;
        let corner_angle = route.turn_angle_at(88.0, CORNER_LOOKAHEAD_M);
        assert!(corner_angle > 60.0, "corner_angle={corner_angle}");

        let mut corner_snap = engine.snapshot();
        for _ in 0..6 {
            corner_snap = engine.step(0.5);
        }
        assert!(corner_snap.pace_sample.corner_factor < 0.965);
        assert_eq!(corner_snap.pace_sample.phase_label, "急弯减速");
        assert!(corner_snap.speed_ms < straight_snap.speed_ms);
    }

    #[test]
    fn test_zero_teleport_breakpoint_resume_and_back_and_forth_leg_preservation() {
        // Shuttle route along a straight road: outbound and inbound overlap closely!
        let pts = vec![
            LatLon::new(39.904200, 116.407400),
            LatLon::new(39.905450, 116.407400),
        ];
        let track = build_polyline_route(
            &pts,
            LoopType::BackAndForth,
            0.0,
            false,
            true,
            1.2,
            false,
        )
        .unwrap();
        let route = ActiveRoute::Track(track);

        let mut engine = MotionEngine::new(
            DEFAULT_START_LAT,
            DEFAULT_START_LON,
            PaceConfig {
                seed: Some(88),
                ..PaceConfig::default()
            },
        );
        engine.start_route(route.clone(), Some(2.0), true, false).unwrap();

        // Run past half-lap into return leg
        let half = route.lap_length_m() * 0.5;
        while engine.snapshot().route_progress_m <= half + 15.0 {
            engine.step(0.5);
        }
        let paused_snap = engine.snapshot();
        let paused_lat = paused_snap.lat;
        let paused_lon = paused_snap.lon;
        let paused_progress = paused_snap.route_progress_m;
        let paused_run_m = paused_snap.route_run_m;

        engine.stop_motion();
        // Resume with default flags (snap_to_start=false, resume=true)
        engine.start_route(route, Some(2.0), false, true).unwrap();
        let resumed_snap = engine.snapshot();

        // Zero teleport back to start AND no leg reversal on return leg!
        assert!((resumed_snap.lat - paused_lat).abs() < 1e-7);
        assert!((resumed_snap.lon - paused_lon).abs() < 1e-7);
        assert!((resumed_snap.route_progress_m - paused_progress).abs() <= 2.0);
        assert!((resumed_snap.route_run_m - paused_run_m).abs() < 1e-6);
        assert!(!resumed_snap.rejoin_active);
    }

    #[test]
    fn test_pause_edit_trajectory_45m_east_resume_smooth_rejoin_preserves_run_m_and_pace() {
        let route_a = make_rect_route(0.0, 2.5);
        let mut engine = MotionEngine::new(
            DEFAULT_START_LAT,
            DEFAULT_START_LON,
            PaceConfig {
                seed: Some(2026),
                ..PaceConfig::default()
            },
        );
        engine.set_natural_sway(false);
        engine.start_route(route_a, Some(2.0), true, false).unwrap();

        // Run ~120m along route A
        for _ in 0..80 {
            engine.step(0.5);
        }
        let before_pause = engine.snapshot();
        assert!(before_pause.route_run_m > 80.0);
        let saved_run_m = before_pause.route_run_m;
        let saved_base_pace = before_pause.pace_sample.session_base_pace_s;
        let saved_pos = LatLon::new(before_pause.lat, before_pause.lon);

        // Pause and edit trajectory 45m east!
        engine.stop_motion();
        let route_b = make_rect_route(45.0, 2.5);
        assert_ne!(before_pause.route_sig, route_b.route_sig());

        // Resume onto edited trajectory: zero teleport, preserves route_run_m & pace_profile, enables smooth rejoin!
        engine.start_route(route_b.clone(), Some(2.0), false, true).unwrap();
        let after_resume = engine.snapshot();
        assert_eq!(after_resume.mode, "route");
        assert!(after_resume.rejoin_active);
        assert!(after_resume.route_edited);
        assert!((after_resume.lat - saved_pos.lat).abs() < 1e-9);
        assert!((after_resume.lon - saved_pos.lon).abs() < 1e-9);
        assert!((after_resume.route_run_m - saved_run_m).abs() < 1e-6);
        assert!((after_resume.pace_sample.session_base_pace_s - saved_base_pace).abs() < 1e-6);

        // Step until smooth rejoin completes (> 30s at ~2.8 m/s covers 45m)
        let mut joined = false;
        for _ in 0..80 {
            let s = engine.step(0.5);
            if !s.rejoin_active {
                joined = true;
                break;
            }
        }
        assert!(joined, "runner must smoothly walk onto edited route 45m east");
        let final_snap = engine.snapshot();
        assert!(final_snap.route_run_m >= saved_run_m + 40.0);
        let proj = route_b.project_point(final_snap.lat, final_snap.lon, None, None);
        assert!(proj.err_m <= 2.5, "err_m={}", proj.err_m);
    }

    #[test]
    fn test_stadium_prepared_route_zero_lateral_drift_and_auto_stop() {
        let anchors = vec![
            LatLon::new(39.904960, 116.407360),
            LatLon::new(39.904623, 116.407774),
            LatLon::new(39.903800, 116.407822),
            LatLon::new(39.903443, 116.407430),
            LatLon::new(39.903780, 116.407016),
            LatLon::new(39.904603, 116.406968),
        ];
        let band = StadiumBand::new(&anchors, -2.0, 0.75, true).unwrap();
        let plan = make_plan(&band, 2.0, Some(0.0), Some(1)).unwrap();
        let prep = PreparedRoute::new(band.clone(), plan).unwrap();
        let route = ActiveRoute::Prepared(prep);

        let mut engine = MotionEngine::new(
            DEFAULT_START_LAT,
            DEFAULT_START_LON,
            PaceConfig {
                seed: Some(11),
                ..PaceConfig::default()
            },
        );
        // Even with natural_sway=true, PreparedRoute must stay strictly inside StadiumBand!
        engine.set_natural_sway(true);
        engine.start_route(route, Some(0.08), true, false).unwrap();

        for _ in 0..80 {
            let s = engine.step(0.5);
            band.require_point(LatLon::new(s.lat, s.lon))
                .expect("PreparedRoute must never drift outside stadium band");
            if s.mode == "idle" {
                break;
            }
        }
        let end = engine.snapshot();
        assert_eq!(end.mode, "idle");
        assert!(end.route_run_m >= 80.0);
    }

    #[test]
    fn test_joystick_override_hold_and_checkpoint_restore() {
        let mut engine = MotionEngine::new(
            DEFAULT_START_LAT,
            DEFAULT_START_LON,
            PaceConfig {
                seed: Some(7),
                ..PaceConfig::default()
            },
        );
        engine.set_speed_override(3.5);
        engine.set_joystick(Some(90.0), 1.0);
        let s1 = engine.step(1.0);
        assert_eq!(s1.mode, "joystick");
        assert!(s1.moved_m > 2.0);
        assert_eq!(s1.pace_sample.phase_label, "手动接管");

        // Hold joystick keeps moving on release when enabled
        engine.set_hold_joystick(true);
        engine.set_joystick(None, 0.0);
        assert_eq!(engine.snapshot().mode, "joystick");

        // Export checkpoint and restore into fresh engine
        let ckpt = engine.export_progress(None);
        let mut engine2 = MotionEngine::default();
        assert!(engine2.restore_progress(&ckpt, true));
        assert!(engine2.has_resumable_progress());
        assert!((engine2.snapshot().moved_m - s1.moved_m).abs() < 1e-2);

        // Emergency stop resets cleanly
        engine.emergency_stop();
        assert_eq!(engine.snapshot().mode, "idle");
        assert_eq!(engine.snapshot().speed_ms, 0.0);
    }

    #[test]
    fn test_fresh_start_and_cross_city_snap_directly_to_route_start_without_rejoin() {
        let route_far = make_rect_route(500.0, 0.0);
        let route_start = route_far.position_at(0.0);
        let mut engine = MotionEngine::new(DEFAULT_START_LAT, DEFAULT_START_LON, PaceConfig::default());
        assert!(!engine.has_resumable_progress());

        engine.start_route(route_far, Some(2.0), false, true).unwrap();
        let snap = engine.snapshot();
        assert_eq!(snap.mode, "route");
        assert!(!snap.rejoin_active);
        assert_eq!(snap.route_progress_m, 0.0);
        assert!((snap.lat - route_start.lat).abs() < 1e-8);
        assert!((snap.lon - route_start.lon).abs() < 1e-8);
    }

    #[test]
    fn test_send_position_transient_failures_tolerate_under_threshold_and_pause_at_five() {
        use crate::mumu::{MumuClient, DEFAULT_GATEWAY_PORT};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = listener.local_addr().unwrap().port();
        drop(listener);

        let dead_client = MumuClient {
            vm_index: 0,
            gateway_port: dead_port.max(DEFAULT_GATEWAY_PORT.min(dead_port)),
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        };

        let mut engine = MotionEngine::default();
        engine.attach_client(Some(dead_client));
        engine.set_joystick(Some(90.0), 1.0);

        for i in 1..MAX_CONSECUTIVE_SEND_FAILURES {
            let snap = engine.step(0.2);
            assert_eq!(snap.mode, "joystick", "transient failure #{i} must not stop motion");
        }
        let snap5 = engine.step(0.2);
        assert_eq!(snap5.mode, "idle");
    }
}
