//! Dry-run trajectory & telemetry simulation driver with virtual checkpoints and fault injection.

use crate::campus::{DEFAULT_START_LAT, DEFAULT_START_LON};
use crate::geo::{haversine_m, offset_meters, LatLon};
use crate::routes::{ActiveRoute, LoopType};
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PUNCH_RADIUS_M: f64 = 18.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualCheckpoint {
    pub index: usize,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub punched: bool,
    pub dist_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimDriverState {
    pub version: u32,
    pub enabled: bool,
    pub target_km: f64,
    pub target_pace_min: f64,
    pub cps: usize,
    pub speed_multiplier: f64,
    pub start_lat: f64,
    pub start_lon: f64,
    pub distance_m: f64,
    pub elapsed_s: f64,
    pub started: bool,
    pub face_verify: bool,
    pub app_paused: bool,
    pub checkpoints: Vec<VirtualCheckpoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimSnapshot {
    pub enabled: bool,
    pub started: bool,
    pub speed_multiplier: f64,
    pub distance_km: f64,
    pub elapsed_s: f64,
    pub pace_s_per_km: Option<f64>,
    pub cp_done: u32,
    pub cp_total: u32,
    pub cp_dist_m: Option<f64>,
    pub cp_name: String,
    pub face_verify: bool,
    pub paused: bool,
    pub checkpoints: Vec<VirtualCheckpoint>,
}

/// Interactive offline simulation driver (supports 1x/5x/10x speed, virtual checkpoints, and face/pause drills).
#[derive(Debug, Clone)]
pub struct SimRunDriver {
    enabled: bool,
    target_km: f64,
    target_pace_min: f64,
    cps: usize,
    speed_multiplier: f64,
    start_lat: f64,
    start_lon: f64,
    punch_radius_m: f64,
    route: Option<ActiveRoute>,
    distance_m: f64,
    elapsed_s: f64,
    started: bool,
    face_verify: bool,
    app_paused: bool,
    pace_noise: f64,
    rng: rand::rngs::StdRng,
    checkpoints: Vec<VirtualCheckpoint>,
}

impl Default for SimRunDriver {
    fn default() -> Self {
        Self::new(2.05, 2, 1.0, DEFAULT_START_LAT, DEFAULT_START_LON)
    }
}

impl SimRunDriver {
    /// Construct a new offline simulation driver and build initial virtual checkpoints.
    pub fn new(
        target_km: f64,
        cps: usize,
        speed_multiplier: f64,
        start_lat: f64,
        start_lon: f64,
    ) -> Self {
        let mut driver = Self {
            enabled: false,
            target_km: target_km.max(0.05),
            target_pace_min: 6.0,
            cps,
            speed_multiplier: clamp_speed_multiplier(speed_multiplier),
            start_lat,
            start_lon,
            punch_radius_m: DEFAULT_PUNCH_RADIUS_M,
            route: None,
            distance_m: 0.0,
            elapsed_s: 0.0,
            started: false,
            face_verify: false,
            app_paused: false,
            pace_noise: 0.0,
            rng: rand::rngs::StdRng::seed_from_u64(2026),
            checkpoints: Vec::new(),
        };
        driver.rebuild_checkpoints();
        driver
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn target_km(&self) -> f64 {
        self.target_km
    }

    pub fn set_target_km(&mut self, target_km: f64) {
        if target_km.is_finite() && target_km > 0.0 {
            self.target_km = target_km.max(0.05);
        }
    }

    pub fn set_target_pace_min(&mut self, pace_min: f64) {
        if pace_min.is_finite() && pace_min >= 2.0 {
            self.target_pace_min = pace_min;
        }
    }

    pub fn set_punch_radius_m(&mut self, radius_m: f64) {
        if radius_m.is_finite() && radius_m >= 3.0 {
            self.punch_radius_m = radius_m;
        }
    }

    pub fn punch_radius_m(&self) -> f64 {
        self.punch_radius_m
    }

    pub fn speed_multiplier(&self) -> f64 {
        self.speed_multiplier
    }

    pub fn set_speed_multiplier(&mut self, multiplier: f64) -> f64 {
        if multiplier.is_finite() && multiplier > 0.0 {
            self.speed_multiplier = clamp_speed_multiplier(multiplier);
        }
        self.speed_multiplier
    }

    pub fn set_cps(&mut self, cps: usize, preserve_progress: bool) {
        if cps == self.cps {
            return;
        }
        let old_cps = self.checkpoints.clone();
        let has_progress =
            self.started || self.distance_m > 0.0 || old_cps.iter().any(|c| c.punched);
        self.cps = cps;
        self.rebuild_checkpoints();
        if preserve_progress && has_progress {
            self.apply_preserved_punches(&old_cps);
        }
    }

    /// Update active route or start point; preserves `_distance_m`, `_elapsed_s`, and punched CPs across trajectory edits.
    pub fn set_route(
        &mut self,
        route: Option<ActiveRoute>,
        start_lat: Option<f64>,
        start_lon: Option<f64>,
        preserve_progress: bool,
    ) {
        let old_cps = self.checkpoints.clone();
        let has_progress =
            self.started || self.distance_m > 0.0 || old_cps.iter().any(|c| c.punched);

        self.route = route;
        if let Some(lat) = start_lat.filter(|v| v.is_finite()) {
            self.start_lat = lat;
        }
        if let Some(lon) = start_lon.filter(|v| v.is_finite()) {
            self.start_lon = lon;
        }

        self.rebuild_checkpoints();
        if preserve_progress && has_progress {
            self.apply_preserved_punches(&old_cps);
        }
    }

    fn apply_preserved_punches(&mut self, old_cps: &[VirtualCheckpoint]) {
        let old_punched: Vec<&VirtualCheckpoint> = old_cps.iter().filter(|c| c.punched).collect();
        if old_punched.is_empty() || self.checkpoints.is_empty() {
            return;
        }
        if self.checkpoints.len() == old_cps.len() {
            for (idx, old_cp) in old_cps.iter().enumerate() {
                if old_cp.punched {
                    self.checkpoints[idx].punched = true;
                    self.checkpoints[idx].lat = old_cp.lat;
                    self.checkpoints[idx].lon = old_cp.lon;
                    self.checkpoints[idx].dist_m = 0.0;
                }
            }
        } else {
            // Preserve punched count cleanly when CP count changes after route edit.
            let keep_n = old_punched.len().min(self.checkpoints.len());
            for idx in 0..keep_n {
                self.checkpoints[idx].punched = true;
                self.checkpoints[idx].dist_m = 0.0;
            }
        }
    }

    fn sample_route_point(&self, frac: f64) -> Option<LatLon> {
        let r = self.route.as_ref()?;
        let lap_len = r.lap_length_m();
        if lap_len <= 1.0 {
            return None;
        }
        let span = if r.loop_type() == LoopType::BackAndForth {
            lap_len * 0.5
        } else {
            lap_len
        };
        Some(r.position_at(span * frac))
    }

    fn rebuild_checkpoints(&mut self) {
        self.checkpoints.clear();
        if self.cps == 0 {
            return;
        }
        for i in 0..self.cps {
            let frac = (i + 1) as f64 / (self.cps + 1) as f64;
            let pt = self.sample_route_point(frac).unwrap_or_else(|| {
                let bearing = (35.0 + (i as f64) * (360.0 / (self.cps.max(1) as f64))) % 360.0;
                let radius_m = 70.0 + ((i % 3) as f64) * 35.0;
                let dn = bearing.to_radians().cos() * radius_m;
                let de = bearing.to_radians().sin() * radius_m;
                let (lat, lon) = offset_meters(self.start_lat, self.start_lon, dn, de);
                LatLon::new(lat, lon)
            });
            let d_start = haversine_m(self.start_lat, self.start_lon, pt.lat, pt.lon);
            self.checkpoints.push(VirtualCheckpoint {
                index: i,
                name: format!("模拟打卡点 {}", i + 1),
                lat: pt.lat,
                lon: pt.lon,
                punched: false,
                dist_m: (d_start * 100.0).round() / 100.0,
            });
        }
    }

    pub fn trigger_face_verify(&mut self) {
        self.face_verify = true;
    }

    pub fn trigger_app_pause(&mut self) {
        self.app_paused = true;
    }

    pub fn clear_mock_alert(&mut self) {
        self.face_verify = false;
        self.app_paused = false;
    }

    pub fn reset(
        &mut self,
        route: Option<ActiveRoute>,
        start_lat: Option<f64>,
        start_lon: Option<f64>,
    ) {
        if route.is_some() {
            self.route = route;
        }
        if let Some(lat) = start_lat.filter(|v| v.is_finite()) {
            self.start_lat = lat;
        }
        if let Some(lon) = start_lon.filter(|v| v.is_finite()) {
            self.start_lon = lon;
        }
        self.distance_m = 0.0;
        self.elapsed_s = 0.0;
        self.started = false;
        self.face_verify = false;
        self.app_paused = false;
        self.pace_noise = 0.0;
        self.rebuild_checkpoints();
    }

    pub fn checkpoints(&self) -> &[VirtualCheckpoint] {
        &self.checkpoints
    }

    pub fn distance_m(&self) -> f64 {
        self.distance_m
    }

    pub fn elapsed_s(&self) -> f64 {
        self.elapsed_s
    }

    pub fn is_face_verify(&self) -> bool {
        self.face_verify
    }

    pub fn is_paused(&self) -> bool {
        self.app_paused
    }

    /// Advance simulation clock/distance by `dt_s * speed_multiplier` and auto-punch nearby checkpoints.
    pub fn step(&mut self, dt_s: f64, lat: f64, lon: f64, speed_mps: f64) -> SimSnapshot {
        let dt = dt_s.max(0.0) * self.speed_multiplier;
        let v = speed_mps.max(0.0);
        if !self.app_paused {
            if v > 0.05 {
                self.started = true;
                self.pace_noise =
                    self.pace_noise * 0.75 + self.rng.gen_range(-1.0..=1.0) * 0.25;
                self.distance_m += v * dt;
                self.elapsed_s += dt;
            } else if self.started {
                self.elapsed_s += dt;
            }
        }
        let allow_punch = !self.app_paused && !self.face_verify;
        self.build_snapshot(lat, lon, v, allow_punch)
    }

    pub fn current_snapshot(&mut self, lat: f64, lon: f64) -> SimSnapshot {
        self.build_snapshot(lat, lon, 0.0, false)
    }

    fn update_checkpoints(&mut self, lat: f64, lon: f64, allow_punch: bool) {
        let mut active_checked = false;
        for cp in &mut self.checkpoints {
            if cp.punched {
                cp.dist_m = 0.0;
                continue;
            }
            let d = haversine_m(lat, lon, cp.lat, cp.lon);
            cp.dist_m = (d * 100.0).round() / 100.0;
            if allow_punch && !active_checked && d <= self.punch_radius_m {
                cp.punched = true;
                cp.dist_m = 0.0;
            }
            active_checked = true;
        }
    }

    fn build_snapshot(
        &mut self,
        lat: f64,
        lon: f64,
        speed_mps: f64,
        allow_punch: bool,
    ) -> SimSnapshot {
        self.update_checkpoints(lat, lon, allow_punch);
        let cp_done = self.checkpoints.iter().filter(|c| c.punched).count() as u32;
        let cp_total = self.checkpoints.len() as u32;
        let next_cp = self.checkpoints.iter().find(|c| !c.punched);

        let (cp_name, cp_dist_m) = match next_cp {
            Some(cp) => (cp.name.clone(), Some(cp.dist_m)),
            None => (String::new(), None),
        };

        let pace_s_per_km = if self.distance_m >= 50.0 && self.elapsed_s > 0.0 {
            Some(((self.elapsed_s / (self.distance_m / 1000.0)) * 100.0).round() / 100.0)
        } else if speed_mps > 0.2 {
            let base = 1000.0 / speed_mps;
            Some((base * (1.0 + self.pace_noise * 0.03) * 100.0).round() / 100.0)
        } else {
            None
        };

        SimSnapshot {
            enabled: self.enabled,
            started: self.started,
            speed_multiplier: self.speed_multiplier,
            distance_km: ((self.distance_m / 1000.0) * 10000.0).round() / 10000.0,
            elapsed_s: (self.elapsed_s * 100.0).round() / 100.0,
            pace_s_per_km,
            cp_done,
            cp_total,
            cp_dist_m,
            cp_name,
            face_verify: self.face_verify,
            paused: self.app_paused,
            checkpoints: self.checkpoints.clone(),
        }
    }

    pub fn export_state(&self) -> SimDriverState {
        SimDriverState {
            version: 1,
            enabled: self.enabled,
            target_km: self.target_km,
            target_pace_min: self.target_pace_min,
            cps: self.cps,
            speed_multiplier: self.speed_multiplier,
            start_lat: self.start_lat,
            start_lon: self.start_lon,
            distance_m: (self.distance_m * 1000.0).round() / 1000.0,
            elapsed_s: (self.elapsed_s * 1000.0).round() / 1000.0,
            started: self.started,
            face_verify: self.face_verify,
            app_paused: self.app_paused,
            checkpoints: self.checkpoints.clone(),
        }
    }

    pub fn restore_state(&mut self, state: &SimDriverState) -> bool {
        if !state.distance_m.is_finite()
            || state.distance_m < 0.0
            || !state.elapsed_s.is_finite()
            || state.elapsed_s < 0.0
        {
            return false;
        }
        for cp in &state.checkpoints {
            if !cp.lat.is_finite()
                || !cp.lon.is_finite()
                || !(-90.0..=90.0).contains(&cp.lat)
                || !(-180.0..=180.0).contains(&cp.lon)
            {
                return false;
            }
        }
        self.enabled = state.enabled;
        if state.target_km.is_finite() && state.target_km > 0.0 {
            self.target_km = state.target_km.max(0.05);
        }
        if state.target_pace_min.is_finite() && state.target_pace_min >= 2.0 {
            self.target_pace_min = state.target_pace_min;
        }
        self.set_speed_multiplier(state.speed_multiplier);
        if state.start_lat.is_finite() && state.start_lon.is_finite() {
            self.start_lat = state.start_lat;
            self.start_lon = state.start_lon;
        }
        self.distance_m = state.distance_m;
        self.elapsed_s = state.elapsed_s;
        self.started = state.started || state.distance_m > 0.0 || state.elapsed_s > 0.0;
        self.face_verify = state.face_verify;
        self.app_paused = state.app_paused;
        self.checkpoints = state.checkpoints.clone();
        self.cps = self.checkpoints.len();
        true
    }
}

#[inline]
fn clamp_speed_multiplier(multiplier: f64) -> f64 {
    if !multiplier.is_finite() {
        1.0
    } else {
        multiplier.clamp(0.25, 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::{build_polyline_route, LoopType};

    fn sample_route(shift_east_m: f64) -> ActiveRoute {
        let base = [
            (39.904200, 116.407400),
            (39.905000, 116.407400),
            (39.905000, 116.408600),
            (39.904200, 116.408600),
        ];
        let pts: Vec<LatLon> = base
            .iter()
            .map(|&(lat, lon)| {
                let (nlat, nlon) = offset_meters(lat, lon, 0.0, shift_east_m);
                LatLon::new(nlat, nlon)
            })
            .collect();
        let track = build_polyline_route(&pts, LoopType::Closed, 2.5, false, false, 0.0, false)
            .expect("valid polyline track");
        ActiveRoute::Track(track)
    }

    #[test]
    fn test_sim_step_multiplier_and_checkpoint_punching() {
        let route = sample_route(0.0);
        let mut sim = SimRunDriver::new(2.05, 2, 5.0, DEFAULT_START_LAT, DEFAULT_START_LON);
        sim.set_enabled(true);
        sim.set_route(Some(route), None, None, false);
        assert_eq!(sim.checkpoints().len(), 2);

        // Step 2s at 3.0 m/s with 5x multiplier => 30.0m distance, 10.0s elapsed
        let snap1 = sim.step(2.0, DEFAULT_START_LAT, DEFAULT_START_LON, 3.0);
        assert!(snap1.started);
        assert!((snap1.distance_km - 0.030).abs() < 1e-4);
        assert!((snap1.elapsed_s - 10.0).abs() < 1e-4);
        assert_eq!(snap1.cp_done, 0);

        // Move within punch radius of CP1
        let cp1 = sim.checkpoints()[0].clone();
        let snap2 = sim.step(1.0, cp1.lat, cp1.lon, 3.0);
        assert_eq!(snap2.cp_done, 1);
        assert!(snap2.checkpoints[0].punched);
        assert!(!snap2.checkpoints[1].punched);
    }

    #[test]
    fn test_sim_fault_injection_blocks_progress_and_punching() {
        let mut sim = SimRunDriver::new(2.0, 2, 1.0, DEFAULT_START_LAT, DEFAULT_START_LON);
        let cp1 = sim.checkpoints()[0].clone();

        // Face verify blocks punching even when standing on CP1
        sim.trigger_face_verify();
        let snap_face = sim.step(1.0, cp1.lat, cp1.lon, 3.0);
        assert!(snap_face.face_verify);
        assert_eq!(snap_face.cp_done, 0);

        // App pause blocks time/distance accumulation
        let prev_dist = snap_face.distance_km;
        let prev_elapsed = snap_face.elapsed_s;
        sim.clear_mock_alert();
        sim.trigger_app_pause();
        let snap_pause = sim.step(5.0, cp1.lat, cp1.lon, 3.0);
        assert!(snap_pause.paused);
        assert!((snap_pause.distance_km - prev_dist).abs() < 1e-6);
        assert!((snap_pause.elapsed_s - prev_elapsed).abs() < 1e-6);
        assert_eq!(snap_pause.cp_done, 0);

        // Clear alert -> resumes and punches CP1
        sim.clear_mock_alert();
        let snap_ok = sim.step(1.0, cp1.lat, cp1.lon, 3.0);
        assert!(!snap_ok.paused);
        assert!(!snap_ok.face_verify);
        assert_eq!(snap_ok.cp_done, 1);
    }

    #[test]
    fn test_sim_cp_retention_across_route_edit_and_state_roundtrip() {
        let route_a = sample_route(0.0);
        let mut sim = SimRunDriver::new(2.05, 3, 1.0, DEFAULT_START_LAT, DEFAULT_START_LON);
        sim.set_enabled(true);
        sim.set_route(Some(route_a), None, None, false);

        // Advance and punch CP1 + CP2
        let cp1 = sim.checkpoints()[0].clone();
        sim.step(10.0, cp1.lat, cp1.lon, 3.0);
        let cp2 = sim.checkpoints()[1].clone();
        let mid_snap = sim.step(10.0, cp2.lat, cp2.lon, 3.0);
        assert_eq!(mid_snap.cp_done, 2);
        assert!((sim.distance_m() - 60.0).abs() < 1e-6);

        // Edit trajectory 45m east AND change CP count from 3 to 2 while preserving progress
        let route_b = sample_route(45.0);
        sim.set_cps(2, true);
        sim.set_route(Some(route_b), None, None, true);
        assert!((sim.distance_m() - 60.0).abs() < 1e-6);
        assert!((sim.elapsed_s() - 20.0).abs() < 1e-6);
        let punched_after = sim.checkpoints().iter().filter(|c| c.punched).count();
        assert_eq!(punched_after, 2);

        // Export -> JSON -> Restore roundtrip
        let exported = sim.export_state();
        let json = serde_json::to_string(&exported).unwrap();
        let decoded: SimDriverState = serde_json::from_str(&json).unwrap();
        let mut restored = SimRunDriver::default();
        assert!(restored.restore_state(&decoded));
        assert_eq!(restored.export_state(), exported);
    }
}
