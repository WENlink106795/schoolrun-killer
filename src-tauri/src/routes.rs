//! Route modeling, 6-point stadium ellipse model, Track projection, and dual-layer RouteDocument.

use crate::geo::{
    angle_diff_deg, convert_coord, haversine_m, meters_per_degree, pace_min_to_speed,
    speed_to_pace_str, CoordSystem, LatLon,
};
use crate::road_snap::{
    naturalize_polyline, snap_polyline_detailed, DetourWarning, SnapDetailedResult,
};
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::f64::consts::PI;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    #[default]
    Polyline,
    Stadium,
}

impl RouteMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "polyline" | "road" | "path" | "line" => Ok(Self::Polyline),
            "stadium" | "oval" => Ok(Self::Stadium),
            other => Err(format!("不支持的轨迹模式：{other}（可选 stadium / polyline）")),
        }
    }

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Polyline => "polyline",
            Self::Stadium => "stadium",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopType {
    #[default]
    Closed,
    BackAndForth,
}

impl LoopType {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "closed" | "loop" | "ring" => Ok(Self::Closed),
            "back_and_forth" | "back-and-forth" | "shuttle" | "pingpong" | "open" => {
                Ok(Self::BackAndForth)
            }
            other => Err(format!(
                "不支持的循环方式：{other}（可选 closed / back_and_forth）"
            )),
        }
    }

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::BackAndForth => "back_and_forth",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectionResult {
    pub dist_m: f64,
    pub err_m: f64,
    pub bearing_deg: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub raw: Vec<LatLon>,
    pub path: Vec<LatLon>,
    pub cum: Vec<f64>,
    pub length: f64,
    pub closed: bool,
    pub mode: RouteMode,
    pub loop_type: LoopType,
    pub total_distance_m: f64,
    pub lap_length_m: f64,
    pub snap_info: Option<SnapDetailedResult>,
}

impl Track {
    /// Build a `Track` from waypoints with optional quadratic Bezier corner rounding.
    pub fn new(
        waypoints: &[LatLon],
        closed: bool,
        corner_radius_m: f64,
        corner_segments: usize,
    ) -> Result<Self, String> {
        if waypoints.len() < 2 {
            return Err("至少需要 2 个顶点".to_string());
        }
        let mut pts = waypoints.to_vec();
        if closed && pts.first() != pts.last() {
            pts.push(pts[0]);
        }
        let raw = pts.clone();
        let rounded = if corner_radius_m > 0.0 {
            Self::round_corners(&pts, corner_radius_m, corner_segments.max(1), closed)
        } else {
            pts
        };
        let path = Self::dedupe(&rounded, 1e-9);
        if path.len() < 2 {
            return Err("路径点数不足 2".to_string());
        }
        let mut cum = Vec::with_capacity(path.len());
        cum.push(0.0);
        for w in path.windows(2) {
            let d = haversine_m(w[0].lat, w[0].lon, w[1].lat, w[1].lon);
            cum.push(*cum.last().unwrap() + d);
        }
        let length = *cum.last().unwrap();
        if length <= 0.0 || !length.is_finite() {
            return Err("路径长度为 0".to_string());
        }
        Ok(Self {
            raw,
            path,
            cum,
            length,
            closed,
            mode: RouteMode::Polyline,
            loop_type: if closed {
                LoopType::Closed
            } else {
                LoopType::BackAndForth
            },
            total_distance_m: length,
            lap_length_m: length,
            snap_info: None,
        })
    }

    fn dedupe(pts: &[LatLon], eps: f64) -> Vec<LatLon> {
        let mut out = vec![pts[0]];
        for &p in &pts[1..] {
            let last = *out.last().unwrap();
            if (p.lat - last.lat).abs() > eps || (p.lon - last.lon).abs() > eps {
                out.push(p);
            }
        }
        out
    }

    #[inline]
    fn toward(src: LatLon, dst: LatLon, dist: f64, total: f64) -> LatLon {
        if total <= 0.0 {
            return src;
        }
        let t = (dist / total).min(1.0);
        LatLon::new(src.lat + (dst.lat - src.lat) * t, src.lon + (dst.lon - src.lon) * t)
    }

    fn append_rounded_corner(
        out: &mut Vec<LatLon>,
        p_prev: LatLon,
        p_cur: LatLon,
        p_next: LatLon,
        radius_m: f64,
        segments: usize,
    ) {
        let d1 = haversine_m(p_cur.lat, p_cur.lon, p_prev.lat, p_prev.lon);
        let d2 = haversine_m(p_cur.lat, p_cur.lon, p_next.lat, p_next.lon);
        let lim1 = if d1 > 0.0 { d1 / 2.5 } else { radius_m };
        let lim2 = if d2 > 0.0 { d2 / 2.5 } else { radius_m };
        let r = radius_m.min(lim1).min(lim2);
        if r <= 0.5 {
            out.push(p_cur);
            return;
        }
        let a = Self::toward(p_cur, p_prev, r, d1);
        let b = Self::toward(p_cur, p_next, r, d2);
        for k in 0..=segments {
            let t = k as f64 / segments as f64;
            let omt = 1.0 - t;
            let lat = omt * omt * a.lat + 2.0 * omt * t * p_cur.lat + t * t * b.lat;
            let lon = omt * omt * a.lon + 2.0 * omt * t * p_cur.lon + t * t * b.lon;
            out.push(LatLon::new(lat, lon));
        }
    }

    fn round_corners(pts: &[LatLon], radius_m: f64, segments: usize, closed: bool) -> Vec<LatLon> {
        if !closed {
            if pts.len() < 3 {
                return pts.to_vec();
            }
            let mut out = vec![pts[0]];
            for i in 1..(pts.len() - 1) {
                Self::append_rounded_corner(&mut out, pts[i - 1], pts[i], pts[i + 1], radius_m, segments);
            }
            out.push(*pts.last().unwrap());
            return out;
        }
        if pts.len() < 4 {
            return pts.to_vec();
        }
        let core = if pts.first() == pts.last() {
            &pts[..pts.len() - 1]
        } else {
            pts
        };
        let n = core.len();
        let mut out = Vec::new();
        for i in 0..n {
            Self::append_rounded_corner(
                &mut out,
                core[(i + n - 1) % n],
                core[i],
                core[(i + 1) % n],
                radius_m,
                segments,
            );
        }
        if let Some(&first) = out.first() {
            out.push(first);
        }
        out
    }

    /// Interpolated position at distance `d` meters along the track.
    pub fn position_at(&self, distance_m: f64) -> LatLon {
        let d = if self.closed {
            distance_m.rem_euclid(self.length)
        } else {
            distance_m.clamp(0.0, self.length)
        };
        let mut lo = 0usize;
        let mut hi = self.cum.len() - 1;
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.cum[mid] <= d {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let seg = self.cum[hi] - self.cum[lo];
        let t = if seg <= 0.0 {
            0.0
        } else {
            (d - self.cum[lo]) / seg
        };
        let a = self.path[lo];
        let b = self.path[hi];
        LatLon::new(a.lat + (b.lat - a.lat) * t, a.lon + (b.lon - a.lon) * t)
    }

    /// Forward bearing in degrees `[0.0, 360.0)` at distance `d`.
    pub fn bearing_at(&self, distance_m: f64) -> f64 {
        let probe_m = 6.0;
        let a = self.position_at(distance_m);
        let b = self.position_at(distance_m + probe_m);
        let (mlat, mlon) = meters_per_degree(a.lat);
        let dn = (b.lat - a.lat) * mlat;
        let de = (b.lon - a.lon) * mlon;
        if dn == 0.0 && de == 0.0 {
            return 0.0;
        }
        de.atan2(dn).to_degrees().rem_euclid(360.0)
    }

    /// Compute maximum upcoming turn angle (in degrees `0..=180`) within `lookahead_m` ahead of `d`.
    pub fn turn_angle_at(&self, distance_m: f64, lookahead_m: f64) -> f64 {
        let la = lookahead_m.max(2.0);
        let b0 = self.bearing_at(distance_m);
        let mut max_turn = 0.0_f64;
        for frac in [0.35, 0.7, 1.0] {
            let d_ahead = distance_m + la * frac;
            if !self.closed && d_ahead >= self.length {
                continue;
            }
            let b_ahead = self.bearing_at(d_ahead);
            max_turn = max_turn.max(angle_diff_deg(b0, b_ahead));
        }
        max_turn
    }

    fn project_segments(
        &self,
        lat: f64,
        lon: f64,
        seg_indices: &[usize],
        hint_dist_m: Option<f64>,
        window_m: Option<f64>,
    ) -> Option<(f64, f64, f64)> {
        let (mlat, mlon) = meters_per_degree(lat);
        let mut best: Option<(f64, f64, f64)> = None;
        for &i in seg_indices {
            let a = self.path[i];
            let b = self.path[i + 1];
            let ax = (a.lon - lon) * mlon;
            let ay = (a.lat - lat) * mlat;
            let bx = (b.lon - lon) * mlon;
            let by = (b.lat - lat) * mlat;
            let dx = bx - ax;
            let dy = by - ay;
            let len2 = dx * dx + dy * dy;
            let t = if len2 <= 1e-12 {
                0.0
            } else {
                (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
            };
            let err = (ax + t * dx).hypot(ay + t * dy);
            let proj_d = self.cum[i] + t * (self.cum[i + 1] - self.cum[i]);
            let diff = if let Some(hint) = hint_dist_m {
                let mut d = (proj_d - hint).abs();
                if self.closed && self.length > 0.0 {
                    d = d.min(self.length - d);
                }
                if let Some(win) = window_m {
                    if d > win + 1e-6 {
                        continue;
                    }
                }
                d
            } else {
                0.0
            };

            let cand = (err, diff, proj_d);
            let hint_weight = if hint_dist_m.is_some() { 0.05 } else { 0.0 };
            let cand_score = cand.0 + hint_weight * cand.1;
            let best_score = best
                .map(|b| b.0 + hint_weight * b.1)
                .unwrap_or(f64::INFINITY);
            let replace = best.is_none()
                || (cand_score + 1e-6 < best_score)
                || ((cand_score - best_score).abs() <= 1e-6 && cand.1 < best.unwrap().1);
            if replace {
                best = Some(cand);
            }
        }
        best
    }

    /// Orthogonal projection in local meters onto the track, with `back_and_forth` leg guard and `err + 0.05 * diff` tie-break.
    pub fn project_point(
        &self,
        lat: f64,
        lon: f64,
        hint_dist_m: Option<f64>,
        window_m: Option<f64>,
    ) -> ProjectionResult {
        let n_segs = self.path.len().saturating_sub(1);
        let all_indices: Vec<usize> = (0..n_segs).collect();
        let mut best: Option<(f64, f64, f64)> = None;

        let norm_hint = hint_dist_m.map(|h| {
            if self.closed && self.length > 0.0 {
                h.rem_euclid(self.length)
            } else {
                h.clamp(0.0, self.length)
            }
        });

        if let Some(hint) = norm_hint {
            if self.length > 0.0 {
                let win = window_m.unwrap_or_else(|| (self.length * 0.25).clamp(80.0, 250.0));
                let allow_wrap = self.closed && self.loop_type != LoopType::BackAndForth;
                let shifts: &[f64] = if allow_wrap {
                    &[0.0, -self.length, self.length]
                } else {
                    &[0.0]
                };
                let mut win_indices = Vec::new();
                for &i in &all_indices {
                    let s0 = self.cum[i];
                    let s1 = self.cum[i + 1];
                    if shifts
                        .iter()
                        .any(|&sh| s1 >= hint - win + sh && s0 <= hint + win + sh)
                    {
                        win_indices.push(i);
                    }
                }
                best = self.project_segments(lat, lon, &win_indices, Some(hint), Some(win));
                if best.map_or(false, |b| b.0 > 120.0) {
                    if let Some(gb) = self.project_segments(lat, lon, &all_indices, Some(hint), None)
                    {
                        if gb.0 < best.unwrap().0 {
                            best = Some(gb);
                        }
                    }
                }
            }
        }

        if best.is_none() {
            best = self.project_segments(lat, lon, &all_indices, norm_hint, None);
        }

        let (err_m, _, mut proj_d) = best.unwrap_or((0.0, 0.0, 0.0));
        if self.closed && self.length > 0.0 {
            proj_d = proj_d.rem_euclid(self.length);
        } else {
            proj_d = proj_d.clamp(0.0, self.length);
        }
        ProjectionResult {
            dist_m: proj_d,
            err_m,
            bearing_deg: self.bearing_at(proj_d),
        }
    }

    pub fn bbox(&self) -> (f64, f64, f64, f64) {
        let mut min_lat = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut min_lon = f64::INFINITY;
        let mut max_lon = f64::NEG_INFINITY;
        for p in &self.path {
            min_lat = min_lat.min(p.lat);
            max_lat = max_lat.max(p.lat);
            min_lon = min_lon.min(p.lon);
            max_lon = max_lon.max(p.lon);
        }
        (min_lat, min_lon, max_lat, max_lon)
    }
}

/// Normalize 6 stadium control anchors in arbitrary order into strict clockwise order:
/// `[0: N tip, 1: NE tangent, 2: SE tangent, 3: S tip, 4: SW tangent, 5: NW tangent]`.
pub fn normalize_stadium_anchors(anchors: &[LatLon]) -> Result<Vec<LatLon>, String> {
    if anchors.len() != 6 {
        return Err("跑道环带需要六个控制点".to_string());
    }
    for p in anchors {
        if !p.lat.is_finite() || !p.lon.is_finite() {
            return Err("跑道控制点包含非法坐标值".to_string());
        }
        if p.lat > 60.0 && (-60.0..=60.0).contains(&p.lon) {
            return Err(format!(
                "检测到经纬度顺序可能填反 ({}, {})：应为 [纬度, 经度]",
                p.lat, p.lon
            ));
        }
        if !p.is_valid() {
            return Err(format!("跑道控制点超出有效经纬度范围: ({}, {})", p.lat, p.lon));
        }
    }

    let lat0 = anchors.iter().map(|p| p.lat).sum::<f64>() / 6.0;
    let lon0 = anchors.iter().map(|p| p.lon).sum::<f64>() / 6.0;
    let (mlat, mlon) = meters_per_degree(lat0);
    let xy: Vec<(f64, f64)> = anchors
        .iter()
        .map(|p| ((p.lon - lon0) * mlon, (p.lat - lat0) * mlat))
        .collect();

    let mut best_pair = (0usize, 1usize);
    let mut best_dist = -1.0_f64;
    for i in 0..6 {
        for j in (i + 1)..6 {
            let d = (xy[i].0 - xy[j].0).hypot(xy[i].1 - xy[j].1);
            if d > best_dist {
                best_dist = d;
                best_pair = (i, j);
            }
        }
    }
    if best_dist < 10.0 {
        return Err("操场控制点间距过小，无法识别长轴".to_string());
    }

    let (ia, ib) = best_pair;
    let (i_north, i_south) = if xy[ia].1 > xy[ib].1 + 1e-6
        || ((xy[ia].1 - xy[ib].1).abs() <= 1e-6 && xy[ia].0 >= xy[ib].0)
    {
        (ia, ib)
    } else {
        (ib, ia)
    };

    let p_n = xy[i_north];
    let p_s = xy[i_south];
    let axis_len = (p_n.0 - p_s.0).hypot(p_n.1 - p_s.1);
    let up = ((p_n.0 - p_s.0) / axis_len, (p_n.1 - p_s.1) / axis_len);
    let right = (up.1, -up.0);
    let mid = ((p_n.0 + p_s.0) * 0.5, (p_n.1 + p_s.1) * 0.5);

    let mut scored: Vec<(f64, f64, usize)> = (0..6)
        .filter(|&k| k != i_north && k != i_south)
        .map(|k| {
            let dx = xy[k].0 - mid.0;
            let dy = xy[k].1 - mid.1;
            let proj_r = dx * right.0 + dy * right.1;
            let proj_u = dx * up.0 + dy * up.1;
            (proj_r, proj_u, k)
        })
        .collect();

    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut left_side = scored[..2].to_vec();
    let mut right_side = scored[2..].to_vec();
    left_side.sort_by(|a, b| a.1.total_cmp(&b.1));
    right_side.sort_by(|a, b| a.1.total_cmp(&b.1));

    if left_side[1].0 >= 0.0 || right_side[0].0 <= 0.0 {
        return Err("六个控制点未能分布在跑道主轴两侧，请核对坐标是否构成闭合操场".to_string());
    }

    let order = [
        i_north,
        right_side[1].2,
        right_side[0].2,
        i_south,
        left_side[0].2,
        left_side[1].2,
    ];
    Ok(order.into_iter().map(|idx| anchors[idx]).collect())
}

/// 6-point stadium annular track model ported faithfully from `lepao/routes.py`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StadiumBand {
    pub anchors: Vec<LatLon>,
    pub origin: LatLon,
    pub scale: (f64, f64),
    pub north: (f64, f64),
    pub south: (f64, f64),
    pub straight: f64,
    pub up: (f64, f64),
    pub right: (f64, f64),
    pub axis_bearing_deg: f64,
    pub radius: f64,
    pub inner: f64,
    pub outer: f64,
    pub perimeter: f64,
}

impl StadiumBand {
    pub fn new(
        anchors: &[LatLon],
        inner_offset: f64,
        outer_offset: f64,
        auto_normalize: bool,
    ) -> Result<Self, String> {
        let norm = if auto_normalize {
            normalize_stadium_anchors(anchors)?
        } else {
            if anchors.len() != 6 {
                return Err("跑道环带需要六个控制点".to_string());
            }
            anchors.to_vec()
        };

        let origin = LatLon::new(
            norm.iter().map(|p| p.lat).sum::<f64>() / 6.0,
            norm.iter().map(|p| p.lon).sum::<f64>() / 6.0,
        );
        let scale = meters_per_degree(origin.lat);
        let to_xy = |p: LatLon| -> (f64, f64) {
            ((p.lon - origin.lon) * scale.1, (p.lat - origin.lat) * scale.0)
        };
        let p: Vec<(f64, f64)> = norm.iter().copied().map(to_xy).collect();
        let north = ((p[1].0 + p[5].0) * 0.5, (p[1].1 + p[5].1) * 0.5);
        let south = ((p[2].0 + p[4].0) * 0.5, (p[2].1 + p[4].1) * 0.5);
        let straight = (north.0 - south.0).hypot(north.1 - south.1);
        if straight < 5.0 {
            return Err("跑道中心轴无效".to_string());
        }
        let up = ((north.0 - south.0) / straight, (north.1 - south.1) / straight);
        let right = (up.1, -up.0);
        let axis_bearing_deg = up.0.atan2(up.1).to_degrees().rem_euclid(360.0);

        let r1 = (p[1].0 - p[5].0).hypot(p[1].1 - p[5].1) * 0.5;
        let r2 = (p[2].0 - p[4].0).hypot(p[2].1 - p[4].1) * 0.5;
        let r3 = (p[0].0 - north.0) * up.0 + (p[0].1 - north.1) * up.1;
        let r4 = (south.0 - p[3].0) * up.0 + (south.1 - p[3].1) * up.1;
        let radius = r1.min(r2).min(r3).min(r4);
        if radius < 5.0 || !(-radius < inner_offset && inner_offset < outer_offset) {
            return Err(
                "跑道内外边界无效（若这 6 个点是沿马路取的而非标准操场，请使用 polyline 模式）"
                    .to_string(),
            );
        }

        let inner = radius + inner_offset;
        let outer = radius + outer_offset;
        let perimeter = 2.0 * straight + 2.0 * PI * radius;

        Ok(Self {
            anchors: norm,
            origin,
            scale,
            north,
            south,
            straight,
            up,
            right,
            axis_bearing_deg,
            radius,
            inner,
            outer,
            perimeter,
        })
    }

    #[inline]
    pub fn xy(&self, p: LatLon) -> (f64, f64) {
        (
            (p.lon - self.origin.lon) * self.scale.1,
            (p.lat - self.origin.lat) * self.scale.0,
        )
    }

    #[inline]
    pub fn location(&self, xy: (f64, f64)) -> LatLon {
        LatLon::new(
            self.origin.lat + xy.1 / self.scale.0,
            self.origin.lon + xy.0 / self.scale.1,
        )
    }

    pub fn radial_distance(&self, p: LatLon) -> f64 {
        let q = self.xy(p);
        let t = ((q.0 - self.south.0) * self.up.0 + (q.1 - self.south.1) * self.up.1)
            .clamp(0.0, self.straight);
        let proj = (self.south.0 + t * self.up.0, self.south.1 + t * self.up.1);
        (q.0 - proj.0).hypot(q.1 - proj.1)
    }

    pub fn require_point(&self, p: LatLon) -> Result<(), String> {
        let d = self.radial_distance(p);
        if !d.is_finite() || !(self.inner..=self.outer).contains(&d) {
            return Err("定位离开跑道环带（进入草坪或超出外沿），已停止下发".to_string());
        }
        Ok(())
    }

    pub fn require_segment(&self, a: LatLon, b: LatLon) -> Result<(), String> {
        let n = (haversine_m(a.lat, a.lon, b.lat, b.lon) / 0.5)
            .ceil()
            .max(1.0) as usize;
        for j in 0..=n {
            let t = j as f64 / n as f64;
            let p = LatLon::new(a.lat * (1.0 - t) + b.lat * t, a.lon * (1.0 - t) + b.lon * t);
            self.require_point(p)?;
        }
        Ok(())
    }

    pub fn point(&self, distance: f64, offset: f64) -> LatLon {
        let s = distance.rem_euclid(self.perimeter);
        let arc = PI * self.radius;
        let r = self.radius + offset;
        let (centre, normal) = if s < self.straight {
            (
                (self.north.0 - s * self.up.0, self.north.1 - s * self.up.1),
                self.right,
            )
        } else if s < self.straight + arc {
            let theta = (s - self.straight) / self.radius;
            (
                self.south,
                (
                    self.right.0 * theta.cos() - self.up.0 * theta.sin(),
                    self.right.1 * theta.cos() - self.up.1 * theta.sin(),
                ),
            )
        } else if s < 2.0 * self.straight + arc {
            let t = s - self.straight - arc;
            (
                (self.south.0 + t * self.up.0, self.south.1 + t * self.up.1),
                (-self.right.0, -self.right.1),
            )
        } else {
            let theta = (s - 2.0 * self.straight - arc) / self.radius;
            (
                self.north,
                (
                    -self.right.0 * theta.cos() + self.up.0 * theta.sin(),
                    -self.right.1 * theta.cos() + self.up.1 * theta.sin(),
                ),
            )
        };
        self.location((centre.0 + r * normal.0, centre.1 + r * normal.1))
    }

    fn sample_loop(&self, radius_m: f64, samples_per_arc: usize) -> Vec<LatLon> {
        let n_arc = samples_per_arc.max(8);
        let mut pts = Vec::with_capacity(n_arc * 2 + 1);
        pts.push(self.location((
            self.north.0 + radius_m * self.right.0,
            self.north.1 + radius_m * self.right.1,
        )));
        for j in 1..=n_arc {
            let theta = PI * j as f64 / n_arc as f64;
            let normal = (
                self.right.0 * theta.cos() - self.up.0 * theta.sin(),
                self.right.1 * theta.cos() - self.up.1 * theta.sin(),
            );
            pts.push(self.location((
                self.south.0 + radius_m * normal.0,
                self.south.1 + radius_m * normal.1,
            )));
        }
        for j in 1..=n_arc {
            let theta = PI * j as f64 / n_arc as f64;
            let normal = (
                -self.right.0 * theta.cos() + self.up.0 * theta.sin(),
                -self.right.1 * theta.cos() + self.up.1 * theta.sin(),
            );
            pts.push(self.location((
                self.north.0 + radius_m * normal.0,
                self.north.1 + radius_m * normal.1,
            )));
        }
        if let Some(&first) = pts.first() {
            if let Some(last) = pts.last_mut() {
                *last = first;
            }
        }
        pts
    }

    /// Return `(inner_loop, outer_loop)` closed boundary polylines in WGS-84.
    pub fn outline_polylines(&self, samples_per_arc: usize) -> (Vec<LatLon>, Vec<LatLon>) {
        (
            self.sample_loop(self.inner, samples_per_arc),
            self.sample_loop(self.outer, samples_per_arc),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StadiumPlan {
    pub laps: f64,
    pub start_phase_m: f64,
    pub offset_start_m: f64,
    pub offset_end_m: f64,
    pub wave_phase: f64,
    pub wave_phase2: f64,
    pub direction: i32,
    pub route_profile: String,
    pub start: LatLon,
}

pub fn route_offset(plan: &StadiumPlan, phase: f64, progress: f64, perimeter: f64) -> f64 {
    let theta = 2.0 * PI * phase / perimeter;
    plan.offset_start_m
        + (plan.offset_end_m - plan.offset_start_m) * progress
        + 0.06 * (2.0 * theta + plan.wave_phase).sin()
        + 0.04 * (3.0 * theta + plan.wave_phase2).sin()
}

pub fn make_plan(
    band: &StadiumBand,
    laps: f64,
    fixed_phase_m: Option<f64>,
    seed: Option<u64>,
) -> Result<StadiumPlan, String> {
    if !(laps > 0.0 && laps <= 200.0) {
        return Err("圈数应为 0～200".to_string());
    }
    let mut rng = match seed {
        Some(s) => rand::rngs::StdRng::seed_from_u64(s),
        None => rand::rngs::StdRng::from_entropy(),
    };
    let (phase, lo, hi, wave1, wave2) = if let Some(fp) = fixed_phase_m {
        (fp.rem_euclid(band.perimeter), -1.25, -0.80, 0.0, 0.0)
    } else {
        let ph = rng.gen_range(0.0..band.perimeter);
        let mut lo = rng.gen_range(-1.75..-1.65);
        let mut hi = rng.gen_range(-0.80..-0.70);
        if rng.gen_bool(0.5) {
            std::mem::swap(&mut lo, &mut hi);
        }
        (
            ph,
            lo,
            hi,
            rng.gen_range(0.0..(2.0 * PI)),
            rng.gen_range(0.0..(2.0 * PI)),
        )
    };
    let mut plan = StadiumPlan {
        laps,
        start_phase_m: phase,
        offset_start_m: lo,
        offset_end_m: hi,
        wave_phase: wave1,
        wave_phase2: wave2,
        direction: -1,
        route_profile: "inner_counterclockwise_v2".to_string(),
        start: LatLon::new(0.0, 0.0),
    };
    let off0 = route_offset(&plan, phase, 0.0, band.perimeter);
    plan.start = band.point(phase, off0);
    Ok(plan)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreparedRoute {
    pub plan: StadiumPlan,
    pub band: StadiumBand,
    pub track: Track,
    pub total_distance_m: f64,
    pub lap_length_m: f64,
}

impl PreparedRoute {
    pub fn new(band: StadiumBand, plan: StadiumPlan) -> Result<Self, String> {
        if plan.direction != -1 || plan.route_profile != "inner_counterclockwise_v2" {
            return Err("旧路线不符合逆时针内圈设置，请重新准备".to_string());
        }
        let distance = plan.laps * band.perimeter;
        let count = ((distance / 0.8).ceil() as usize).max(2);
        let mut pts = Vec::with_capacity(count + 1);
        for j in 0..=count {
            let progress = j as f64 / count as f64;
            let phase = plan.start_phase_m + (plan.direction as f64) * distance * progress;
            let point = band.point(phase, route_offset(&plan, phase, progress, band.perimeter));
            band.require_point(point)?;
            if let Some(&prev) = pts.last() {
                band.require_segment(prev, point)?;
            }
            pts.push(point);
        }
        let mut track = Track::new(&pts, false, 0.0, 1)?;
        track.mode = RouteMode::Stadium;
        track.loop_type = LoopType::Closed;
        let total_distance_m = track.length;
        let lap_length_m = track.length / plan.laps;
        track.total_distance_m = total_distance_m;
        track.lap_length_m = lap_length_m;
        Ok(Self {
            plan,
            band,
            track,
            total_distance_m,
            lap_length_m,
        })
    }

    #[inline]
    pub fn position_at(&self, d: f64) -> LatLon {
        self.track.position_at(d)
    }

    #[inline]
    pub fn bearing_at(&self, d: f64) -> f64 {
        self.track.bearing_at(d)
    }

    #[inline]
    pub fn turn_angle_at(&self, d: f64, lookahead_m: f64) -> f64 {
        self.track.turn_angle_at(d, lookahead_m)
    }

    /// Lap-locked projection on multi-lap stadium route (prevents lap jumping from radial drift).
    pub fn project_point(
        &self,
        lat: f64,
        lon: f64,
        hint_dist_m: Option<f64>,
        window_m: Option<f64>,
    ) -> ProjectionResult {
        let Some(hint_raw) = hint_dist_m else {
            return self.track.project_point(lat, lon, None, window_m);
        };
        if self.lap_length_m <= 0.0 {
            return self.track.project_point(lat, lon, Some(hint_raw), window_m);
        }

        let lap = self.lap_length_m;
        let hint = hint_raw.clamp(0.0, self.total_distance_m);
        let win = window_m.unwrap_or_else(|| (lap * 0.25).clamp(80.0, 250.0));
        let half_win = (win * 0.5).min(lap * 0.25);

        let mut base_lap = (hint / lap).floor() * lap;
        if base_lap >= self.total_distance_m && self.total_distance_m > 0.0 {
            base_lap = (self.total_distance_m - lap).max(0.0);
        }
        let lap_end = (base_lap + lap).min(self.total_distance_m);
        let n_segs = self.track.path.len().saturating_sub(1);

        let strict_indices: Vec<usize> = (0..n_segs)
            .filter(|&i| self.track.cum[i + 1] >= base_lap && self.track.cum[i] <= lap_end)
            .collect();
        let mut best = self
            .track
            .project_segments(lat, lon, &strict_indices, Some(hint), None);

        let lo = (base_lap - half_win).max(0.0);
        let hi = (lap_end + half_win).min(self.total_distance_m);
        if best.map_or(true, |b| b.0 > 15.0)
            || (hint - base_lap) <= half_win
            || (lap_end - hint) <= half_win
        {
            let boundary_indices: Vec<usize> = (0..n_segs)
                .filter(|&i| self.track.cum[i + 1] >= lo && self.track.cum[i] <= hi)
                .collect();
            let boundary_win = if best.map_or(false, |b| b.0 <= 120.0) {
                Some(half_win)
            } else {
                None
            };
            if let Some(b_best) = self.track.project_segments(
                lat,
                lon,
                &boundary_indices,
                Some(hint),
                boundary_win,
            ) {
                if best.map_or(true, |cur| b_best.0 + 0.5 < cur.0) {
                    best = Some(b_best);
                }
            }
        }

        if let Some((err_m, _, proj_d)) = best {
            if err_m <= 120.0 {
                return ProjectionResult {
                    dist_m: proj_d,
                    err_m,
                    bearing_deg: self.bearing_at(proj_d),
                };
            }
        }

        let all_indices: Vec<usize> = (0..n_segs).collect();
        if let Some(gb) = self
            .track
            .project_segments(lat, lon, &all_indices, Some(hint), None)
        {
            if best.map_or(true, |cur| gb.0 < cur.0) {
                best = Some(gb);
            }
        }
        let (err_m, _, proj_d) = best.unwrap_or((0.0, 0.0, 0.0));
        ProjectionResult {
            dist_m: proj_d,
            err_m,
            bearing_deg: self.bearing_at(proj_d),
        }
    }
}

/// Unified active route enum (`Track` or `PreparedRoute`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum ActiveRoute {
    Track(Track),
    Prepared(PreparedRoute),
}

impl ActiveRoute {
    pub fn length(&self) -> f64 {
        match self {
            Self::Track(t) => t.length,
            Self::Prepared(p) => p.total_distance_m,
        }
    }

    pub fn lap_length_m(&self) -> f64 {
        match self {
            Self::Track(t) => t.lap_length_m,
            Self::Prepared(p) => p.lap_length_m,
        }
    }

    pub fn total_distance_m(&self) -> f64 {
        match self {
            Self::Track(t) => t.total_distance_m,
            Self::Prepared(p) => p.total_distance_m,
        }
    }

    pub fn closed(&self) -> bool {
        match self {
            Self::Track(t) => t.closed,
            Self::Prepared(_) => false,
        }
    }

    pub fn mode(&self) -> RouteMode {
        match self {
            Self::Track(t) => t.mode,
            Self::Prepared(_) => RouteMode::Stadium,
        }
    }

    pub fn loop_type(&self) -> LoopType {
        match self {
            Self::Track(t) => t.loop_type,
            Self::Prepared(_) => LoopType::Closed,
        }
    }

    pub fn path(&self) -> &[LatLon] {
        match self {
            Self::Track(t) => &t.path,
            Self::Prepared(p) => &p.track.path,
        }
    }

    pub fn position_at(&self, d: f64) -> LatLon {
        match self {
            Self::Track(t) => t.position_at(d),
            Self::Prepared(p) => p.position_at(d),
        }
    }

    pub fn bearing_at(&self, d: f64) -> f64 {
        match self {
            Self::Track(t) => t.bearing_at(d),
            Self::Prepared(p) => p.bearing_at(d),
        }
    }

    pub fn turn_angle_at(&self, d: f64, lookahead_m: f64) -> f64 {
        match self {
            Self::Track(t) => t.turn_angle_at(d, lookahead_m),
            Self::Prepared(p) => p.turn_angle_at(d, lookahead_m),
        }
    }

    pub fn project_point(
        &self,
        lat: f64,
        lon: f64,
        hint_dist_m: Option<f64>,
        window_m: Option<f64>,
    ) -> ProjectionResult {
        match self {
            Self::Track(t) => t.project_point(lat, lon, hint_dist_m, window_m),
            Self::Prepared(p) => p.project_point(lat, lon, hint_dist_m, window_m),
        }
    }

    pub fn bbox(&self) -> (f64, f64, f64, f64) {
        match self {
            Self::Track(t) => t.bbox(),
            Self::Prepared(p) => p.track.bbox(),
        }
    }

    /// Compute a stable 16-hex-char SHA-256 route signature for breakpoint matching.
    pub fn route_sig(&self) -> String {
        let payload = match self {
            Self::Prepared(p) => {
                let anchors: Vec<[f64; 2]> = p
                    .band
                    .anchors
                    .iter()
                    .map(|a| {
                        let r = a.rounded(6);
                        [r.lat, r.lon]
                    })
                    .collect();
                let perim = (p.band.perimeter * 100.0).round() / 100.0;
                serde_json::json!(["stadium", perim, anchors])
            }
            Self::Track(t) => {
                let lap_len = (t.lap_length_m * 100.0).round() / 100.0;
                let mut samples = Vec::new();
                if t.path.len() >= 2 {
                    let step = (t.path.len() / 8).max(1);
                    for p in t.path.iter().step_by(step).take(8) {
                        let r = p.rounded(6);
                        samples.push([r.lat, r.lon]);
                    }
                    if let Some(last) = t.path.last() {
                        let r = last.rounded(6);
                        samples.push([r.lat, r.lon]);
                    }
                }
                serde_json::json!([t.mode.as_str(), t.loop_type.as_str(), lap_len, samples])
            }
        };
        let raw = serde_json::to_vec(&payload).unwrap_or_default();
        let digest = Sha256::digest(&raw);
        let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        hex
    }
}

pub fn build_polyline_route(
    points_wgs: &[LatLon],
    loop_type: LoopType,
    corner_radius_m: f64,
    snap_road: bool,
    anti_straight: bool,
    sway_amp_m: f64,
    use_online: bool,
) -> Result<Track, String> {
    if points_wgs.len() < 2 {
        return Err("折线轨迹至少需要 2 个点".to_string());
    }
    let mut pts = points_wgs.to_vec();
    let is_shuttle = loop_type == LoopType::BackAndForth || pts.len() == 2;
    let mut snap_info = None;

    if snap_road {
        let closed = !is_shuttle && pts.len() >= 3;
        let res = snap_polyline_detailed(&pts, closed, None, use_online);
        if res.points.len() >= 2 {
            pts = res.points.clone();
        }
        snap_info = Some(res);
    }

    let mut route = if is_shuttle {
        let seq = if anti_straight {
            naturalize_polyline(&pts, false, true, sway_amp_m, 0.9)
        } else {
            let mut s = pts.clone();
            if pts.len() > 1 {
                for &p in pts[..pts.len() - 1].iter().rev() {
                    s.push(p);
                }
            }
            s
        };
        let mut t = Track::new(&seq, true, 0.0, 1)?;
        t.loop_type = LoopType::BackAndForth;
        t
    } else {
        if anti_straight {
            pts = naturalize_polyline(&pts, true, false, sway_amp_m, 0.0);
        }
        let mut t = Track::new(&pts, true, corner_radius_m.max(0.0), 6)?;
        t.loop_type = LoopType::Closed;
        t
    };

    route.mode = RouteMode::Polyline;
    route.total_distance_m = route.length;
    route.lap_length_m = route.length;
    route.snap_info = snap_info;
    Ok(route)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteLayersPreview {
    pub raw: Vec<LatLon>,
    pub resolved: Vec<LatLon>,
    pub detours: Vec<DetourWarning>,
    pub source: String,
    pub raw_length_m: f64,
    pub resolved_length_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteInspectResult {
    pub ok: bool,
    pub mode: RouteMode,
    pub loop_type: LoopType,
    pub points: usize,
    pub lap_m: f64,
    pub width_m: f64,
    pub height_m: f64,
    pub laps_needed: f64,
    pub est_seconds: f64,
    pub eta_text: String,
    pub raw_length_m: f64,
    pub resolved_length_m: f64,
    pub detour_count: usize,
    pub snap_source: String,
    pub issues: Vec<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct DocSnapshot {
    waypoints: Vec<LatLon>,
    segment_snap: Vec<bool>,
    mode: RouteMode,
    loop_type: LoopType,
    snap_road: bool,
    anti_straight: bool,
    sway_amp_m: f64,
    snapped_points: Option<Vec<LatLon>>,
    detour_segments: Vec<DetourWarning>,
    snap_source: String,
}

/// Non-destructive dual-layer route editor document with undo/redo and `track.json` v2 compatibility.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDocument {
    pub waypoints: Vec<LatLon>,
    pub segment_snap: Vec<bool>,
    pub snapped_points: Option<Vec<LatLon>>,
    pub detour_segments: Vec<DetourWarning>,
    pub snap_source: String,
    pub mode: RouteMode,
    pub loop_type: LoopType,
    pub snap_road: bool,
    pub anti_straight: bool,
    pub sway_amp_m: f64,
    pub source_path: Option<String>,
    #[serde(skip)]
    undo_stack: Vec<DocSnapshot>,
    #[serde(skip)]
    redo_stack: Vec<DocSnapshot>,
    #[serde(skip)]
    max_history: usize,
}

impl Default for RouteDocument {
    fn default() -> Self {
        Self::new(Vec::new(), RouteMode::Polyline, LoopType::Closed, false, false)
    }
}

impl RouteDocument {
    pub fn new(
        points_wgs: Vec<LatLon>,
        mode: RouteMode,
        loop_type: LoopType,
        snap_road: bool,
        anti_straight: bool,
    ) -> Self {
        let mut doc = Self {
            waypoints: points_wgs,
            segment_snap: Vec::new(),
            snapped_points: None,
            detour_segments: Vec::new(),
            snap_source: "none".to_string(),
            mode,
            loop_type,
            snap_road,
            anti_straight,
            sway_amp_m: 1.6,
            source_path: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_history: 100,
        };
        doc.sync_segment_snap();
        doc
    }

    pub fn resolved_path(&self) -> Vec<LatLon> {
        match &self.snapped_points {
            Some(pts) if !pts.is_empty() => pts.clone(),
            _ => self.waypoints.clone(),
        }
    }

    fn segment_count(&self) -> usize {
        let n = self.waypoints.len();
        if n < 2 {
            return 0;
        }
        if self.mode == RouteMode::Polyline && self.loop_type == LoopType::Closed && n >= 3 {
            n
        } else {
            n - 1
        }
    }

    fn sync_segment_snap(&mut self) {
        let target = self.segment_count();
        if self.segment_snap.len() < target {
            self.segment_snap.resize(target, true);
        } else if self.segment_snap.len() > target {
            self.segment_snap.truncate(target);
        }
    }

    fn invalidate_derived(&mut self) {
        self.snapped_points = None;
        self.detour_segments.clear();
        self.snap_source = "none".to_string();
    }

    fn snapshot_state(&self) -> DocSnapshot {
        DocSnapshot {
            waypoints: self.waypoints.clone(),
            segment_snap: self.segment_snap.clone(),
            mode: self.mode,
            loop_type: self.loop_type,
            snap_road: self.snap_road,
            anti_straight: self.anti_straight,
            sway_amp_m: self.sway_amp_m,
            snapped_points: self.snapped_points.clone(),
            detour_segments: self.detour_segments.clone(),
            snap_source: self.snap_source.clone(),
        }
    }

    fn restore_state(&mut self, s: DocSnapshot) {
        self.waypoints = s.waypoints;
        self.segment_snap = s.segment_snap;
        self.mode = s.mode;
        self.loop_type = s.loop_type;
        self.snap_road = s.snap_road;
        self.anti_straight = s.anti_straight;
        self.sway_amp_m = s.sway_amp_m;
        self.snapped_points = s.snapped_points;
        self.detour_segments = s.detour_segments;
        self.snap_source = s.snap_source;
        self.sync_segment_snap();
    }

    pub fn push_undo_snapshot(&mut self) {
        let snap = self.snapshot_state();
        self.undo_stack.push(snap);
        if self.undo_stack.len() > self.max_history.max(1) {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot_state();
        self.redo_stack.push(cur);
        self.restore_state(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot_state();
        self.undo_stack.push(cur);
        self.restore_state(next);
        true
    }

    pub fn add_point(&mut self, lat: f64, lon: f64) {
        self.push_undo_snapshot();
        self.waypoints.push(LatLon::new(lat, lon));
        self.sync_segment_snap();
        self.invalidate_derived();
    }

    pub fn insert_point(&mut self, index: usize, lat: f64, lon: f64) {
        self.push_undo_snapshot();
        let old_len = self.waypoints.len();
        let idx = index.min(old_len);
        self.waypoints.insert(idx, LatLon::new(lat, lon));
        if !self.segment_snap.is_empty() {
            if idx < self.segment_snap.len() {
                let inherit = self.segment_snap[idx.saturating_sub(1)];
                self.segment_snap.insert(idx, inherit);
            } else if self.mode == RouteMode::Polyline
                && self.loop_type == LoopType::Closed
                && old_len >= 3
                && idx == old_len
            {
                let last_flag = *self.segment_snap.last().unwrap();
                self.segment_snap.push(last_flag);
            }
        }
        self.sync_segment_snap();
        self.invalidate_derived();
    }

    pub fn move_point(&mut self, index: usize, lat: f64, lon: f64, record_undo: bool) {
        if index < self.waypoints.len() {
            if record_undo {
                self.push_undo_snapshot();
            }
            self.waypoints[index] = LatLon::new(lat, lon);
            self.invalidate_derived();
        }
    }

    pub fn remove_point(&mut self, index: usize) -> Option<LatLon> {
        if index < self.waypoints.len() {
            self.push_undo_snapshot();
            let pt = self.waypoints.remove(index);
            if index < self.segment_snap.len() {
                self.segment_snap.remove(index);
            }
            self.sync_segment_snap();
            self.invalidate_derived();
            Some(pt)
        } else {
            None
        }
    }

    pub fn pop_point(&mut self) -> Option<LatLon> {
        if self.waypoints.is_empty() {
            return None;
        }
        self.push_undo_snapshot();
        let pt = self.waypoints.pop();
        self.sync_segment_snap();
        self.invalidate_derived();
        pt
    }

    pub fn toggle_segment_snap(&mut self, seg_idx: usize) -> Result<bool, String> {
        self.sync_segment_snap();
        if seg_idx >= self.segment_snap.len() {
            return Err(format!("分段索引超出范围：{seg_idx}"));
        }
        self.push_undo_snapshot();
        self.segment_snap[seg_idx] = !self.segment_snap[seg_idx];
        self.invalidate_derived();
        Ok(self.segment_snap[seg_idx])
    }

    pub fn replace_points(
        &mut self,
        points_wgs: Vec<LatLon>,
        snap_road: Option<bool>,
        anti_straight: Option<bool>,
    ) {
        self.push_undo_snapshot();
        self.waypoints = points_wgs;
        if let Some(sr) = snap_road {
            self.snap_road = sr;
        }
        if let Some(as_flag) = anti_straight {
            self.anti_straight = as_flag;
        }
        self.segment_snap.clear();
        self.sync_segment_snap();
        self.invalidate_derived();
    }

    pub fn clear(&mut self) {
        if !self.waypoints.is_empty() || self.snapped_points.is_some() {
            self.push_undo_snapshot();
        }
        self.waypoints.clear();
        self.segment_snap.clear();
        self.invalidate_derived();
    }

    pub fn set_mode(&mut self, mode: RouteMode) {
        if mode != self.mode {
            self.push_undo_snapshot();
            self.mode = mode;
            self.sync_segment_snap();
            self.invalidate_derived();
        }
    }

    pub fn set_loop_type(&mut self, loop_type: LoopType) {
        if loop_type != self.loop_type {
            self.push_undo_snapshot();
            self.loop_type = loop_type;
            self.sync_segment_snap();
            self.invalidate_derived();
        }
    }

    pub fn apply_snap_result(
        &mut self,
        resolved_pts: Vec<LatLon>,
        detours: Vec<DetourWarning>,
        source: &str,
    ) {
        self.push_undo_snapshot();
        let has_pts = resolved_pts.len() >= 2;
        self.snapped_points = if resolved_pts.is_empty() {
            None
        } else {
            Some(resolved_pts)
        };
        self.detour_segments = detours;
        self.snap_source = if source.trim().is_empty() {
            "none".to_string()
        } else {
            source.to_string()
        };
        if has_pts && self.snap_source != "none" {
            self.snap_road = true;
        }
    }

    fn compute_snapped_layer(&self, use_online: bool) -> (Vec<LatLon>, Vec<DetourWarning>, String) {
        if let Some(ref pts) = self.snapped_points {
            if !pts.is_empty() {
                return (
                    pts.clone(),
                    self.detour_segments.clone(),
                    self.snap_source.clone(),
                );
            }
        }
        if !self.snap_road || self.mode == RouteMode::Stadium || self.waypoints.len() < 2 {
            return (self.waypoints.clone(), Vec::new(), "raw".to_string());
        }

        let closed = self.loop_type == LoopType::Closed && self.waypoints.len() >= 3;
        let res = snap_polyline_detailed(
            &self.waypoints,
            closed,
            Some(&self.segment_snap),
            use_online,
        );
        let pts = if res.points.is_empty() {
            self.waypoints.clone()
        } else {
            res.points
        };
        (pts, res.detour_segments, res.source)
    }

    pub fn preview_layers(&self, use_online: bool) -> RouteLayersPreview {
        let raw_pts = self.waypoints.clone();
        if raw_pts.len() < 2 {
            return RouteLayersPreview {
                raw: raw_pts.clone(),
                resolved: raw_pts,
                detours: Vec::new(),
                source: "none".to_string(),
                raw_length_m: 0.0,
                resolved_length_m: 0.0,
            };
        }

        if self.mode == RouteMode::Stadium {
            let raw_len = polyline_lap_length_m(&raw_pts, LoopType::Closed);
            let mut resolved = raw_pts.clone();
            let mut resolved_len = raw_len;
            let mut source = "raw".to_string();
            if raw_pts.len() == 6 {
                if let Ok(band) = StadiumBand::new(&raw_pts, -2.0, 0.75, true) {
                    if let Ok(plan) = make_plan(&band, 1.0, Some(0.0), Some(1)) {
                        if let Ok(prep) = PreparedRoute::new(band.clone(), plan) {
                            resolved = prep.track.path;
                            resolved_len = band.perimeter;
                            source = "stadium".to_string();
                        }
                    }
                }
            }
            return RouteLayersPreview {
                raw: raw_pts,
                resolved,
                detours: Vec::new(),
                source,
                raw_length_m: raw_len,
                resolved_length_m: resolved_len,
            };
        }

        let raw_len = polyline_lap_length_m(&raw_pts, self.loop_type);
        let (base_pts, detours, source) = self.compute_snapped_layer(use_online);
        let (resolved, resolved_len) = if self.anti_straight {
            match build_polyline_route(
                &base_pts,
                self.loop_type,
                2.5,
                false,
                true,
                self.sway_amp_m,
                false,
            ) {
                Ok(route) => (route.path, route.length),
                Err(_) => {
                    let l = polyline_lap_length_m(&base_pts, self.loop_type);
                    (base_pts, l)
                }
            }
        } else {
            let l = polyline_lap_length_m(&base_pts, self.loop_type);
            (base_pts, l)
        };

        RouteLayersPreview {
            raw: raw_pts,
            resolved,
            detours,
            source,
            raw_length_m: raw_len,
            resolved_length_m: resolved_len,
        }
    }

    pub fn build_route(&self, target_km: f64, use_online: bool) -> Result<ActiveRoute, String> {
        if self.waypoints.len() < 2 {
            return Err("路线至少需要 2 个点".to_string());
        }
        if self.mode == RouteMode::Stadium {
            if self.waypoints.len() != 6 {
                return Err(format!(
                    "标准操场模式需要恰好 6 个控制点（当前 {} 个），沿马路跑请切换为折线模式",
                    self.waypoints.len()
                ));
            }
            let band = StadiumBand::new(&self.waypoints, -2.0, 0.75, true)?;
            let laps = ((target_km * 1000.0 + 400.0) / band.perimeter)
                .ceil()
                .max(2.0);
            let plan = make_plan(&band, laps, Some(0.0), Some(1))?;
            let prep = PreparedRoute::new(band, plan)?;
            return Ok(ActiveRoute::Prepared(prep));
        }

        if let Some(ref snapped) = self.snapped_points {
            if snapped.len() >= 2 {
                let t = build_polyline_route(
                    snapped,
                    self.loop_type,
                    if self.loop_type == LoopType::BackAndForth {
                        0.0
                    } else {
                        2.5
                    },
                    false,
                    self.anti_straight,
                    self.sway_amp_m,
                    false,
                )?;
                return Ok(ActiveRoute::Track(t));
            }
        }

        let has_disabled_seg = self.segment_snap.iter().any(|&f| !f);
        if self.snap_road && has_disabled_seg {
            let (base_pts, detours, source) = self.compute_snapped_layer(use_online);
            let mut t = build_polyline_route(
                &base_pts,
                self.loop_type,
                if self.loop_type == LoopType::BackAndForth {
                    0.0
                } else {
                    2.5
                },
                false,
                self.anti_straight,
                self.sway_amp_m,
                false,
            )?;
            let snapped_count = self.segment_snap.iter().filter(|&&f| f).count();
            t.snap_info = Some(SnapDetailedResult {
                points: base_pts,
                source,
                detour_segments: detours,
                snapped_count,
                fallback_count: self.segment_snap.len().saturating_sub(snapped_count),
            });
            return Ok(ActiveRoute::Track(t));
        }

        let t = build_polyline_route(
            &self.waypoints,
            self.loop_type,
            if self.loop_type == LoopType::BackAndForth {
                0.0
            } else {
                2.5
            },
            self.snap_road,
            self.anti_straight,
            self.sway_amp_m,
            use_online,
        )?;
        Ok(ActiveRoute::Track(t))
    }

    /// Inspect route geometry, bounds, estimated laps & ETA at `pace_min` min/km.
    pub fn inspect(&self, target_km: f64, pace_min: f64) -> RouteInspectResult {
        let n = self.waypoints.len();
        if n < 2 {
            return RouteInspectResult {
                ok: false,
                mode: self.mode,
                loop_type: self.loop_type,
                points: n,
                lap_m: 0.0,
                width_m: 0.0,
                height_m: 0.0,
                laps_needed: 0.0,
                est_seconds: 0.0,
                eta_text: "--".to_string(),
                raw_length_m: 0.0,
                resolved_length_m: 0.0,
                detour_count: 0,
                snap_source: "none".to_string(),
                issues: vec!["当前点数不足 2 个，无法构成路线。".to_string()],
                summary: "当前点数不足 2 个，无法构成路线。".to_string(),
            };
        }

        let layers = self.preview_layers(false);
        let route = match self.build_route(target_km, false) {
            Ok(r) => r,
            Err(err) => {
                return RouteInspectResult {
                    ok: false,
                    mode: self.mode,
                    loop_type: self.loop_type,
                    points: n,
                    lap_m: 0.0,
                    width_m: 0.0,
                    height_m: 0.0,
                    laps_needed: 0.0,
                    est_seconds: 0.0,
                    eta_text: "--".to_string(),
                    raw_length_m: layers.raw_length_m,
                    resolved_length_m: layers.resolved_length_m,
                    detour_count: layers.detours.len(),
                    snap_source: layers.source,
                    issues: vec![err.clone()],
                    summary: err,
                };
            }
        };

        let lap_m = route.lap_length_m();
        let (min_lat, min_lon, max_lat, max_lon) = route.bbox();
        let lat_mid = (min_lat + max_lat) * 0.5;
        let (mlat, mlon) = meters_per_degree(lat_mid);
        let height_m = (max_lat - min_lat) * mlat;
        let width_m = (max_lon - min_lon) * mlon;

        let speed_ms = pace_min_to_speed(pace_min);
        let laps_needed = (target_km * 1000.0) / lap_m.max(1.0);
        let est_seconds = (target_km * 1000.0) / speed_ms.max(0.5);
        let eta_text = format_eta_text(est_seconds);
        let detour_count = layers.detours.len();

        let mut issues = Vec::new();
        if lap_m < 40.0 {
            issues.push(format!("单圈长度过短（{lap_m:.1}m），建议扩大取点范围"));
        }
        if width_m > 3000.0 || height_m > 3000.0 {
            issues.push(format!(
                "包围盒超过 3km（{width_m:.0}m × {height_m:.0}m），请检查是否混入错误坐标"
            ));
        }
        if detour_count > 0 {
            issues.push(format!(
                "检测到 {detour_count} 处道路吸附绕行，建议检查分段吸附开关"
            ));
        }

        let mins = (est_seconds / 60.0).floor() as u32;
        let secs = (est_seconds % 60.0).round() as u32 % 60;
        let conclusion = if issues.is_empty() {
            "✔ 轨迹有效，可以直接开跑".to_string()
        } else {
            format!("⚠ {}", issues.join("；"))
        };
        let summary = format!(
            "模式: {} ({})\n控制点: {} 个 | 单圈长: {:.1} m (原始 {:.1} m)\n包围盒: {:.0} m × {:.0} m\n目标 {:.2} km 约需 {:.1} 圈，按 {} 预计用时 {} 分 {:02} 秒 ({})\n结论: {}",
            self.mode.as_str(),
            self.loop_type.as_str(),
            n,
            lap_m,
            layers.raw_length_m,
            width_m,
            height_m,
            target_km,
            laps_needed,
            speed_to_pace_str(speed_ms),
            mins,
            secs,
            eta_text,
            conclusion
        );

        RouteInspectResult {
            ok: issues.is_empty(),
            mode: self.mode,
            loop_type: self.loop_type,
            points: n,
            lap_m,
            width_m,
            height_m,
            laps_needed,
            est_seconds,
            eta_text,
            raw_length_m: layers.raw_length_m,
            resolved_length_m: layers.resolved_length_m,
            detour_count,
            snap_source: layers.source,
            issues,
            summary,
        }
    }

    /// Save route document as backward-compatible Python `track.json` (editor v2).
    pub fn save_track_json(
        &mut self,
        path: &Path,
        coord_system: CoordSystem,
        fixed_start: bool,
        name: Option<&str>,
    ) -> Result<(), String> {
        if self.waypoints.len() < 2 {
            return Err("至少需要 2 个点才能保存路线".to_string());
        }
        self.sync_segment_snap();

        let (final_pts_wgs, top_loop, top_snap, top_anti) =
            if self.mode == RouteMode::Stadium && self.waypoints.len() == 6 {
                let norm = normalize_stadium_anchors(&self.waypoints)?;
                (norm, self.loop_type, self.snap_road, self.anti_straight)
            } else {
                let (base_pts, _, _) = self.compute_snapped_layer(false);
                if self.anti_straight {
                    let route = build_polyline_route(
                        &base_pts,
                        self.loop_type,
                        2.5,
                        false,
                        true,
                        self.sway_amp_m,
                        false,
                    )?;
                    (route.path, LoopType::Closed, false, false)
                } else {
                    (base_pts, self.loop_type, false, false)
                }
            };

        let conv_pts = |pts: &[LatLon]| -> Vec<[f64; 2]> {
            pts.iter()
                .map(|p| {
                    let (clat, clon) = convert_coord(p.lat, p.lon, CoordSystem::Wgs84, coord_system);
                    let r = LatLon::new(clat, clon).rounded(6);
                    [r.lat, r.lon]
                })
                .collect()
        };

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("route");
        let route_name = name.unwrap_or(stem);

        let payload = serde_json::json!({
            "mode": self.mode.as_str(),
            "loop": top_loop.as_str(),
            "coord_system": coord_system.as_str(),
            "fixed_start": fixed_start,
            "offset_north_m": 0,
            "offset_east_m": 0,
            "snap_road": top_snap,
            "anti_straight": top_anti,
            "sway_amp_m": (self.sway_amp_m * 1000.0).round() / 1000.0,
            "points": conv_pts(&final_pts_wgs),
            "editor": {
                "version": 2,
                "name": route_name,
                "mode": self.mode.as_str(),
                "loop": self.loop_type.as_str(),
                "coord_system": coord_system.as_str(),
                "waypoints": conv_pts(&self.waypoints),
                "segment_snap": self.segment_snap,
                "snap_road": self.snap_road,
                "anti_straight": self.anti_straight,
                "sway_amp_m": (self.sway_amp_m * 1000.0).round() / 1000.0,
                "snap_source": self.snap_source,
            }
        });

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
            }
        }
        let text = serde_json::to_string_pretty(&payload)
            .map_err(|e| format!("序列化路线失败: {e}"))?
            + "\n";
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        fs::write(&tmp, text.as_bytes()).map_err(|e| format!("写入临时路线文件失败: {e}"))?;
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("替换路线文件失败: {e}"));
        }
        self.source_path = Some(path.to_string_lossy().to_string());
        Ok(())
    }

    /// Load a `track.json` file (supports Python v1 and v2 editor format).
    pub fn load_track_json(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("读取轨迹文件失败 {}: {e}", path.display()))?;
        let val: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("解析轨迹 JSON 失败: {e}"))?;

        if let Some(obj) = val.as_object() {
            if let Some(editor) = obj.get("editor").and_then(|v| v.as_object()) {
                if editor.get("version").and_then(|v| v.as_i64()) == Some(2) {
                    if let Some(raw_wps) = editor.get("waypoints").and_then(|v| v.as_array()) {
                        let coord_str = editor
                            .get("coord_system")
                            .or_else(|| obj.get("coord_system"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("gcj02");
                        let coord = CoordSystem::parse(coord_str)?;
                        let waypoints = parse_coord_array(raw_wps, coord)?;
                        let mode_str = editor
                            .get("mode")
                            .or_else(|| obj.get("mode"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("polyline");
                        let mode = RouteMode::parse(mode_str).unwrap_or(RouteMode::Polyline);
                        let loop_str = editor
                            .get("loop")
                            .or_else(|| obj.get("loop"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("closed");
                        let loop_type = LoopType::parse(loop_str).unwrap_or(LoopType::Closed);
                        let snap_road = editor
                            .get("snap_road")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let anti_straight = editor
                            .get("anti_straight")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let sway_amp_m = editor
                            .get("sway_amp_m")
                            .or_else(|| obj.get("sway_amp_m"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.6)
                            .max(0.0);
                        let seg_snap: Vec<bool> = editor
                            .get("segment_snap")
                            .and_then(|v| v.as_array())
                            .map(|arr| arr.iter().filter_map(|x| x.as_bool()).collect())
                            .unwrap_or_default();

                        let mut snapped_points = None;
                        if snap_road && !anti_straight {
                            if let Some(top_pts) = obj.get("points").and_then(|v| v.as_array()) {
                                if top_pts.len() >= 2 {
                                    let top_coord_str = obj
                                        .get("coord_system")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or(coord_str);
                                    let top_coord = CoordSystem::parse(top_coord_str)?;
                                    if let Ok(pts) = parse_coord_array(top_pts, top_coord) {
                                        snapped_points = Some(pts);
                                    }
                                }
                            }
                        }

                        let snap_source = editor
                            .get("snap_source")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                if snapped_points.is_some() {
                                    "saved".to_string()
                                } else {
                                    "none".to_string()
                                }
                            });

                        let mut doc = Self::new(waypoints, mode, loop_type, snap_road, anti_straight);
                        doc.sway_amp_m = sway_amp_m;
                        if !seg_snap.is_empty() {
                            doc.segment_snap = seg_snap;
                            doc.sync_segment_snap();
                        }
                        doc.snapped_points = snapped_points;
                        doc.snap_source = snap_source;
                        doc.source_path = Some(path.to_string_lossy().to_string());
                        return Ok(doc);
                    }
                }
            }

            // V1 object format
            let raw_pts = obj
                .get("points")
                .or_else(|| obj.get("anchors"))
                .and_then(|v| v.as_array())
                .ok_or_else(|| "轨迹文件格式错误：缺少 points".to_string())?;
            let coord_str = obj
                .get("coord_system")
                .or_else(|| obj.get("track_coord"))
                .and_then(|v| v.as_str())
                .unwrap_or("gcj02");
            let coord = CoordSystem::parse(coord_str)?;
            let mut wgs = parse_coord_array(raw_pts, coord)?;
            if wgs.len() < 2 {
                return Err("轨迹文件格式错误：至少需要 2 个点".to_string());
            }
            let default_mode = if wgs.len() == 6 { "stadium" } else { "polyline" };
            let mode_str = obj
                .get("mode")
                .or_else(|| obj.get("track_mode"))
                .and_then(|v| v.as_str())
                .unwrap_or(default_mode);
            let mode = RouteMode::parse(mode_str)?;
            if mode == RouteMode::Stadium {
                wgs = normalize_stadium_anchors(&wgs)?;
            }
            let default_loop = if wgs.len() == 2 {
                "back_and_forth"
            } else {
                "closed"
            };
            let loop_str = obj
                .get("loop")
                .or_else(|| obj.get("track_loop"))
                .and_then(|v| v.as_str())
                .unwrap_or(default_loop);
            let loop_type = LoopType::parse(loop_str)?;
            let snap_road = obj
                .get("snap_road")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let anti_straight = obj
                .get("anti_straight")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sway_amp_m = obj
                .get("sway_amp_m")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.6)
                .max(0.0);

            let mut doc = Self::new(wgs, mode, loop_type, snap_road, anti_straight);
            doc.sway_amp_m = sway_amp_m;
            doc.source_path = Some(path.to_string_lossy().to_string());
            return Ok(doc);
        }

        // Plain coordinate array
        if let Some(arr) = val.as_array() {
            let mut wgs = parse_coord_array(arr, CoordSystem::Gcj02)?;
            if wgs.len() < 2 {
                return Err("轨迹文件格式错误：至少需要 2 个点".to_string());
            }
            let mode = if wgs.len() == 6 {
                wgs = normalize_stadium_anchors(&wgs)?;
                RouteMode::Stadium
            } else {
                RouteMode::Polyline
            };
            let loop_type = if wgs.len() == 2 {
                LoopType::BackAndForth
            } else {
                LoopType::Closed
            };
            let mut doc = Self::new(wgs, mode, loop_type, false, false);
            doc.source_path = Some(path.to_string_lossy().to_string());
            return Ok(doc);
        }

        Err("不支持的轨迹文件格式".to_string())
    }
}

fn parse_coord_array(arr: &[Value], coord: CoordSystem) -> Result<Vec<LatLon>, String> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let pair = item
            .as_array()
            .ok_or_else(|| "坐标点必须是 [lat, lon] 数组".to_string())?;
        if pair.len() < 2 {
            return Err("坐标点至少需要 2 个数值".to_string());
        }
        let lat = pair[0]
            .as_f64()
            .ok_or_else(|| "纬度必须是数值".to_string())?;
        let lon = pair[1]
            .as_f64()
            .ok_or_else(|| "经度必须是数值".to_string())?;
        if !lat.is_finite() || !lon.is_finite() {
            return Err("路径坐标包含非法数值".to_string());
        }
        if lat > 60.0 && (-60.0..=60.0).contains(&lon) {
            return Err(format!(
                "检测到经纬度顺序可能填反 ({lat}, {lon})：应为 [纬度, 经度]"
            ));
        }
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(format!("路径坐标超出有效经纬度范围: ({lat}, {lon})"));
        }
        let (wlat, wlon) = convert_coord(lat, lon, coord, CoordSystem::Wgs84);
        out.push(LatLon::new(wlat, wlon));
    }
    Ok(out)
}

fn polyline_lap_length_m(pts: &[LatLon], loop_type: LoopType) -> f64 {
    if pts.len() < 2 {
        return 0.0;
    }
    let mut total: f64 = pts
        .windows(2)
        .map(|w| haversine_m(w[0].lat, w[0].lon, w[1].lat, w[1].lon))
        .sum();
    if loop_type == LoopType::BackAndForth || pts.len() == 2 {
        return total * 2.0;
    }
    if pts.len() >= 3 {
        let last = pts.last().unwrap();
        total += haversine_m(last.lat, last.lon, pts[0].lat, pts[0].lon);
    }
    total
}

fn format_eta_text(est_seconds: f64) -> String {
    if !est_seconds.is_finite() || est_seconds < 0.0 {
        return "--".to_string();
    }
    let total_s = est_seconds.round() as u32;
    let mins = total_s / 60;
    let secs = total_s % 60;
    if mins >= 60 {
        format!("{}:{:02}:{:02}", mins / 60, mins % 60, secs)
    } else {
        format!("{mins}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_beijing_anchors() -> Vec<LatLon> {
        vec![
            LatLon::new(39.904960, 116.407360),
            LatLon::new(39.904623, 116.407774),
            LatLon::new(39.903800, 116.407822),
            LatLon::new(39.903443, 116.407430),
            LatLon::new(39.903780, 116.407016),
            LatLon::new(39.904603, 116.406968),
        ]
    }

    #[test]
    fn test_track_position_bearing_turn_angle_and_projection() {
        let p0 = LatLon::new(39.903000, 116.405000);
        let p1 = LatLon::new(39.904000, 116.405000); // ~111m North
        let p2 = LatLon::new(39.904000, 116.406350); // ~115m East (90 deg right turn)
        let track = Track::new(&[p0, p1, p2], false, 0.0, 1).unwrap();

        let b_start = track.bearing_at(10.0);
        assert!(b_start < 1.0 || b_start > 359.0, "b_start={b_start}");

        // Straight section has ~0 turn angle
        assert!(track.turn_angle_at(20.0, 15.0) < 5.0);
        // Approaching corner at ~111m should detect ~90 deg turn
        let turn_near_corner = track.turn_angle_at(102.0, 15.0);
        assert!(turn_near_corner > 75.0 && turn_near_corner < 105.0, "turn={turn_near_corner}");

        let mid = track.position_at(50.0);
        let proj = track.project_point(mid.lat, mid.lon, Some(48.0), None);
        assert!((proj.dist_m - 50.0).abs() < 1.0, "dist={}", proj.dist_m);
        assert!(proj.err_m < 0.5);
    }

    #[test]
    fn test_back_and_forth_projection_does_not_wrap_around_to_return_leg() {
        let a = LatLon::new(39.903368, 116.405320);
        let b = LatLon::new(39.905000, 116.405320);
        let route = build_polyline_route(
            &[a, b],
            LoopType::BackAndForth,
            0.0,
            false,
            true,
            1.6,
            false,
        )
        .unwrap();

        // Point 12m into outbound leg; hint=12m must NOT jump to return leg near length-12m
        let p_out = route.position_at(12.0);
        let proj = route.project_point(p_out.lat, p_out.lon, Some(12.0), None);
        assert!((proj.dist_m - 12.0).abs() < 3.0, "proj={}", proj.dist_m);
        assert!(proj.dist_m < route.length * 0.25);
    }

    #[test]
    fn test_stadium_band_outlines_and_prepared_route_lap_lock() {
        let mut shuffled = synthetic_beijing_anchors();
        shuffled.swap(0, 3);
        shuffled.swap(1, 4);
        let band = StadiumBand::new(&shuffled, -2.0, 0.75, true).unwrap();
        assert!((band.perimeter - 400.0).abs() < 30.0, "perim={}", band.perimeter);

        let (inner, outer) = band.outline_polylines(24);
        assert_eq!(inner.len(), 49);
        assert_eq!(outer.len(), 49);
        assert_eq!(inner.first(), inner.last());

        let plan = make_plan(&band, 3.0, Some(0.0), Some(42)).unwrap();
        let prep = PreparedRoute::new(band, plan).unwrap();
        assert!((prep.total_distance_m - 3.0 * prep.lap_length_m).abs() < 1.0);

        let lap2_d = prep.lap_length_m + 50.0;
        let pt = prep.position_at(lap2_d);
        let proj = prep.project_point(pt.lat, pt.lon, Some(lap2_d - 2.0), None);
        assert!((proj.dist_m - lap2_d).abs() < 3.0, "lap-locked proj={}", proj.dist_m);

        let active = ActiveRoute::Prepared(prep);
        assert_eq!(active.route_sig().len(), 16);
    }

    #[test]
    fn test_route_document_undo_redo_dual_layer_and_track_v2_roundtrip() {
        let road_tmp = std::env::temp_dir().join(format!("budao_rs_routes_graph_{}.json", std::process::id()));
        let road_json = serde_json::json!({
            "version": 1,
            "source": "campus",
            "bbox": [39.960, 116.360, 39.965, 116.365],
            "nodes": {
                "1": [39.9610, 116.3610],
                "2": [39.9625, 116.3613],
                "3": [39.9640, 116.3610],
                "4": [39.9640, 116.3640],
                "5": [39.9610, 116.3640]
            },
            "ways": [
                { "id": 7001, "highway": "footway", "nodes": ["1", "2", "3", "4", "5", "1"] }
            ]
        });
        fs::write(&road_tmp, serde_json::to_string(&road_json).unwrap()).unwrap();
        crate::road_snap::register_extra_road_graph(&road_tmp).unwrap();

        let mut doc = RouteDocument::new(
            vec![
                LatLon::new(39.96105, 116.36105),
                LatLon::new(39.96395, 116.36105),
            ],
            RouteMode::Polyline,
            LoopType::Closed,
            true,
            false,
        );
        doc.add_point(39.96105, 116.36395);
        assert_eq!(doc.waypoints.len(), 3);
        assert!(doc.can_undo());

        let flag = doc.toggle_segment_snap(1).unwrap();
        assert!(!flag);
        let preview = doc.preview_layers(false);
        assert_eq!(preview.raw.len(), 3);
        assert!(preview.resolved.len() > 3, "len={}", preview.resolved.len());

        assert!(doc.undo());
        assert!(doc.segment_snap[1]);
        assert!(doc.redo());
        assert!(!doc.segment_snap[1]);

        let inspect = doc.inspect(2.05, 6.0);
        assert!(inspect.lap_m > 100.0);
        assert_ne!(inspect.eta_text, "--");

        let tmp = std::env::temp_dir().join(format!("budao_rs_track_v2_{}.json", std::process::id()));
        doc.save_track_json(&tmp, CoordSystem::Gcj02, true, Some("beijing_test"))
            .unwrap();
        let loaded = RouteDocument::load_track_json(&tmp).unwrap();
        assert_eq!(loaded.waypoints.len(), 3);
        assert_eq!(loaded.segment_snap, vec![true, false, true]);
        assert!(loaded.snap_road);
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&road_tmp);
    }

    #[test]
    fn test_route_document_insert_move_remove_pop_and_apply_snap() {
        let mut doc = RouteDocument::default();
        doc.add_point(39.903368, 116.405320);
        doc.add_point(39.905800, 116.405200);
        doc.insert_point(1, 39.904500, 116.405250);
        assert_eq!(doc.waypoints.len(), 3);
        doc.move_point(1, 39.904600, 116.405300, true);
        assert!((doc.waypoints[1].lat - 39.904600).abs() < 1e-9);

        doc.apply_snap_result(
            vec![
                LatLon::new(39.903368, 116.405320),
                LatLon::new(39.904600, 116.405300),
                LatLon::new(39.905800, 116.405200),
            ],
            vec![],
            "campus",
        );
        assert_eq!(doc.snap_source, "campus");
        assert!(doc.remove_point(1).is_some());
        assert_eq!(doc.waypoints.len(), 2);
        assert!(doc.pop_point().is_some());
        assert_eq!(doc.waypoints.len(), 1);
    }
}
