//! Geodesic math & coordinate transforms (WGS-84 / GCJ-02 / BD-09, Haversine, bearing, pace helpers).

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const SEMI_MAJOR_AXIS_A: f64 = 6_378_245.0;
pub const ECCENTRICITY_SQ_EE: f64 = 0.00669342162296594323;
pub const X_PI: f64 = PI * 3000.0 / 180.0;
pub const R_EARTH: f64 = 6_371_008.8;

pub const MIN_SPEED_MS: f64 = 1.0;
pub const MAX_SPEED_MS: f64 = 5.5;

/// Geographic coordinate in `(lat, lon)` decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    /// Construct a new `LatLon` coordinate.
    #[inline]
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }

    /// Return `true` when both latitude and longitude are finite and within valid WGS bounds.
    #[inline]
    pub fn is_valid(&self) -> bool {
        self.lat.is_finite()
            && self.lon.is_finite()
            && (-90.0..=90.0).contains(&self.lat)
            && (-180.0..=180.0).contains(&self.lon)
    }

    /// Round both components to `decimals` decimal places.
    #[inline]
    pub fn rounded(&self, decimals: u32) -> Self {
        let factor = 10_f64.powi(decimals as i32);
        Self {
            lat: (self.lat * factor).round() / factor,
            lon: (self.lon * factor).round() / factor,
        }
    }
}

impl From<(f64, f64)> for LatLon {
    #[inline]
    fn from((lat, lon): (f64, f64)) -> Self {
        Self { lat, lon }
    }
}

impl From<LatLon> for (f64, f64) {
    #[inline]
    fn from(p: LatLon) -> Self {
        (p.lat, p.lon)
    }
}

/// Supported map coordinate systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordSystem {
    #[default]
    Wgs84,
    Gcj02,
    Bd09,
}

impl CoordSystem {
    /// Parse a coordinate system string (`wgs84`, `gcj02`, `bd09`), case-insensitively.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "wgs84" => Ok(Self::Wgs84),
            "gcj02" => Ok(Self::Gcj02),
            "bd09" => Ok(Self::Bd09),
            other => Err(format!("不支持的坐标系：{other}（可选 wgs84 / gcj02 / bd09）")),
        }
    }

    /// Canonical lowercase identifier.
    #[inline]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Wgs84 => "wgs84",
            Self::Gcj02 => "gcj02",
            Self::Bd09 => "bd09",
        }
    }
}

/// Check whether `(lat, lon)` lies outside the rough China bounding box where GCJ-02 applies.
#[inline]
pub fn out_of_china(lat: f64, lon: f64) -> bool {
    !(73.66 < lon && lon < 135.05 && 3.86 < lat && lat < 53.55)
}

#[inline]
fn transform_lat(dlon: f64, dlat: f64) -> f64 {
    let mut r = -100.0 + 2.0 * dlon + 3.0 * dlat + 0.2 * dlat * dlat + 0.1 * dlon * dlat
        + 0.2 * dlon.abs().sqrt();
    r += (20.0 * (6.0 * dlon * PI).sin() + 20.0 * (2.0 * dlon * PI).sin()) * 2.0 / 3.0;
    r += (20.0 * (dlat * PI).sin() + 40.0 * (dlat / 3.0 * PI).sin()) * 2.0 / 3.0;
    r += (160.0 * (dlat / 12.0 * PI).sin() + 320.0 * (dlat * PI / 30.0).sin()) * 2.0 / 3.0;
    r
}

#[inline]
fn transform_lon(dlon: f64, dlat: f64) -> f64 {
    let mut r = 300.0 + dlon + 2.0 * dlat + 0.1 * dlon * dlon + 0.1 * dlon * dlat
        + 0.1 * dlon.abs().sqrt();
    r += (20.0 * (6.0 * dlon * PI).sin() + 20.0 * (2.0 * dlon * PI).sin()) * 2.0 / 3.0;
    r += (20.0 * (dlon * PI).sin() + 40.0 * (dlon / 3.0 * PI).sin()) * 2.0 / 3.0;
    r += (150.0 * (dlon / 12.0 * PI).sin() + 300.0 * (dlon / 30.0 * PI).sin()) * 2.0 / 3.0;
    r
}

/// Convert WGS-84 `(lat, lon)` to GCJ-02 `(lat, lon)`.
pub fn wgs84_to_gcj02(lat: f64, lon: f64) -> (f64, f64) {
    if out_of_china(lat, lon) {
        return (lat, lon);
    }
    let dlat_raw = transform_lat(lon - 105.0, lat - 35.0);
    let dlon_raw = transform_lon(lon - 105.0, lat - 35.0);
    let rad_lat = lat / 180.0 * PI;
    let s = rad_lat.sin();
    let magic = 1.0 - ECCENTRICITY_SQ_EE * s * s;
    let sqrt_magic = magic.sqrt();
    let dlat = (dlat_raw * 180.0)
        / ((SEMI_MAJOR_AXIS_A * (1.0 - ECCENTRICITY_SQ_EE)) / (magic * sqrt_magic) * PI);
    let dlon = (dlon_raw * 180.0) / (SEMI_MAJOR_AXIS_A / sqrt_magic * rad_lat.cos() * PI);
    (lat + dlat, lon + dlon)
}

/// Convert GCJ-02 `(lat, lon)` to WGS-84 `(lat, lon)` via fixed-point iteration (sub-millimeter accuracy).
pub fn gcj02_to_wgs84(lat: f64, lon: f64) -> (f64, f64) {
    if out_of_china(lat, lon) {
        return (lat, lon);
    }
    let (mut wlat, mut wlon) = (lat, lon);
    let eps = 1e-11;
    for _ in 0..8 {
        let (glat, glon) = wgs84_to_gcj02(wlat, wlon);
        let dlat = lat - glat;
        let dlon = lon - glon;
        wlat += dlat;
        wlon += dlon;
        if dlat.abs() < eps && dlon.abs() < eps {
            break;
        }
    }
    (wlat, wlon)
}

/// Convert GCJ-02 `(lat, lon)` to BD-09 `(lat, lon)`.
pub fn gcj02_to_bd09(lat: f64, lon: f64) -> (f64, f64) {
    let z = (lon * lon + lat * lat).sqrt() + 0.00002 * (lat * X_PI).sin();
    let theta = lat.atan2(lon) + 0.000003 * (lon * X_PI).cos();
    (z * theta.sin() + 0.006, z * theta.cos() + 0.0065)
}

/// Convert BD-09 `(lat, lon)` to GCJ-02 `(lat, lon)`.
pub fn bd09_to_gcj02(lat: f64, lon: f64) -> (f64, f64) {
    let x = lon - 0.0065;
    let y = lat - 0.006;
    let z = (x * x + y * y).sqrt() - 0.00002 * (y * X_PI).sin();
    let theta = y.atan2(x) - 0.000003 * (x * X_PI).cos();
    (z * theta.sin(), z * theta.cos())
}

/// Convert WGS-84 `(lat, lon)` to BD-09 `(lat, lon)`.
#[inline]
pub fn wgs84_to_bd09(lat: f64, lon: f64) -> (f64, f64) {
    let (glat, glon) = wgs84_to_gcj02(lat, lon);
    gcj02_to_bd09(glat, glon)
}

/// Convert BD-09 `(lat, lon)` to WGS-84 `(lat, lon)`.
#[inline]
pub fn bd09_to_wgs84(lat: f64, lon: f64) -> (f64, f64) {
    let (glat, glon) = bd09_to_gcj02(lat, lon);
    gcj02_to_wgs84(glat, glon)
}

/// Convert `(lat, lon)` between any two `CoordSystem` variants.
pub fn convert_coord(lat: f64, lon: f64, from: CoordSystem, to: CoordSystem) -> (f64, f64) {
    if from == to {
        return (lat, lon);
    }
    let (wlat, wlon) = match from {
        CoordSystem::Wgs84 => (lat, lon),
        CoordSystem::Gcj02 => gcj02_to_wgs84(lat, lon),
        CoordSystem::Bd09 => bd09_to_wgs84(lat, lon),
    };
    match to {
        CoordSystem::Wgs84 => (wlat, wlon),
        CoordSystem::Gcj02 => wgs84_to_gcj02(wlat, wlon),
        CoordSystem::Bd09 => wgs84_to_bd09(wlat, wlon),
    }
}

/// Convert a `LatLon` struct between any two `CoordSystem` variants.
#[inline]
pub fn convert_latlon(pt: LatLon, from: CoordSystem, to: CoordSystem) -> LatLon {
    let (lat, lon) = convert_coord(pt.lat, pt.lon, from, to);
    LatLon { lat, lon }
}

/// Great-circle Haversine distance in meters between two `(lat, lon)` points.
#[inline]
pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp * 0.5).sin().powi(2) + p1.cos() * p2.cos() * (dl * 0.5).sin().powi(2);
    2.0 * R_EARTH * a.sqrt().min(1.0)
}

/// Forward azimuth bearing in degrees `[0.0, 360.0)` from `(lat1, lon1)` to `(lat2, lon2)` (North=0, East=90).
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (mlat, mlon) = meters_per_degree((lat1 + lat2) * 0.5);
    let dn = (lat2 - lat1) * mlat;
    let de = (lon2 - lon1) * mlon;
    if dn.abs() <= 1e-12 && de.abs() <= 1e-12 {
        return 0.0;
    }
    de.atan2(dn).to_degrees().rem_euclid(360.0)
}

/// WGS-84 ellipsoid local `(meters_per_lat_deg, meters_per_lon_deg)` at `lat` degrees.
#[inline]
pub fn meters_per_degree(lat: f64) -> (f64, f64) {
    let rad = lat.to_radians();
    let mlat = 111_132.92 - 559.82 * (2.0 * rad).cos() + 1.175 * (4.0 * rad).cos();
    let mlon = 111_412.84 * rad.cos() - 93.5 * (3.0 * rad).cos();
    (mlat, mlon)
}

/// Offset `(lat, lon)` by `dn` meters north and `de` meters east.
#[inline]
pub fn offset_meters(lat: f64, lon: f64, dn: f64, de: f64) -> (f64, f64) {
    let (mlat, mlon) = meters_per_degree(lat);
    (lat + dn / mlat, lon + de / mlon.max(1.0))
}

/// Smallest unsigned angular difference in degrees `[0.0, 180.0]` between two bearings.
#[inline]
pub fn angle_diff_deg(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        360.0 - d
    } else {
        d
    }
}

/// Realistic human running cadence (steps per minute) for a given speed in km/h.
#[inline]
pub fn cadence_for_speed_kmh(kmh: f64) -> f64 {
    if !kmh.is_finite() || kmh <= 0.1 {
        return 0.0;
    }
    (128.0 + kmh * 5.0).clamp(110.0, 210.0)
}

/// Format speed (m/s) as running pace string, e.g. `2.78 -> "6'00\"/km"`.
pub fn speed_to_pace_str(speed_ms: f64) -> String {
    if !speed_ms.is_finite() || speed_ms <= 0.05 {
        return "--".to_string();
    }
    let pace_s = 1000.0 / speed_ms;
    let mut mins = (pace_s / 60.0).floor() as u32;
    let mut secs = (pace_s % 60.0).round() as u32;
    if secs >= 60 {
        mins += 1;
        secs = 0;
    }
    format!("{mins}'{secs:02}\"/km")
}

/// Convert pace in `min/km` (e.g. `6.0` for `6'00"/km`) to speed in `m/s` clamped to `[MIN_SPEED_MS, MAX_SPEED_MS]`.
#[inline]
pub fn pace_min_to_speed(pace_min: f64) -> f64 {
    if !pace_min.is_finite() || pace_min <= 0.0 {
        return 1000.0 / 360.0;
    }
    (1000.0 / (pace_min * 60.0)).clamp(MIN_SPEED_MS, MAX_SPEED_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_beijing_wgs84_gcj02_roundtrip() {
        let wlat = 39.904200;
        let wlon = 116.407400;
        let (glat, glon) = wgs84_to_gcj02(wlat, wlon);
        assert!((glat - wlat).abs() > 0.0005, "glat={glat}");
        assert!((glon - wlon).abs() > 0.001, "glon={glon}");

        let (rlat, rlon) = gcj02_to_wgs84(glat, glon);
        assert!((rlat - wlat).abs() < 1e-9, "rlat={rlat}");
        assert!((rlon - wlon).abs() < 1e-9, "rlon={rlon}");
    }

    #[test]
    fn test_bd09_and_convert_coord_roundtrips() {
        let wlat = 39.925500;
        let wlon = 116.389000;
        let (blat, blon) = wgs84_to_bd09(wlat, wlon);
        let (rlat, rlon) = bd09_to_wgs84(blat, blon);
        assert!((rlat - wlat).abs() < 1e-6);
        assert!((rlon - wlon).abs() < 1e-6);

        let (g1_lat, g1_lon) = convert_coord(wlat, wlon, CoordSystem::Wgs84, CoordSystem::Gcj02);
        let (b1_lat, b1_lon) = convert_coord(g1_lat, g1_lon, CoordSystem::Gcj02, CoordSystem::Bd09);
        let (w1_lat, w1_lon) = convert_coord(b1_lat, b1_lon, CoordSystem::Bd09, CoordSystem::Wgs84);
        assert!((w1_lat - wlat).abs() < 1e-6);
        assert!((w1_lon - wlon).abs() < 1e-6);
        assert_eq!(convert_coord(wlat, wlon, CoordSystem::Wgs84, CoordSystem::Wgs84), (wlat, wlon));
    }

    #[test]
    fn test_out_of_china_identity() {
        let (lat, lon) = (37.7749, -122.4194);
        assert!(out_of_china(lat, lon));
        assert_eq!(wgs84_to_gcj02(lat, lon), (lat, lon));
        assert_eq!(gcj02_to_wgs84(lat, lon), (lat, lon));
    }

    #[test]
    fn test_haversine_bearing_and_offset() {
        let lat0 = 39.904200;
        let lon0 = 116.407400;
        let (lat_n, lon_n) = offset_meters(lat0, lon0, 100.0, 0.0);
        let d_n = haversine_m(lat0, lon0, lat_n, lon_n);
        assert!((d_n - 100.0).abs() < 0.5, "d_n={d_n}");
        assert!(bearing_deg(lat0, lon0, lat_n, lon_n) < 0.5);

        let (lat_e, lon_e) = offset_meters(lat0, lon0, 0.0, 150.0);
        let d_e = haversine_m(lat0, lon0, lat_e, lon_e);
        assert!((d_e - 150.0).abs() < 0.5, "d_e={d_e}");
        assert!((bearing_deg(lat0, lon0, lat_e, lon_e) - 90.0).abs() < 0.5);
    }

    #[test]
    fn test_angle_diff_and_pace_helpers() {
        assert!((angle_diff_deg(350.0, 10.0) - 20.0).abs() < 1e-9);
        assert!((angle_diff_deg(10.0, 350.0) - 20.0).abs() < 1e-9);
        assert!((angle_diff_deg(0.0, 180.0) - 180.0).abs() < 1e-9);
        assert!((angle_diff_deg(90.0, 90.0) - 0.0).abs() < 1e-9);

        let s600 = pace_min_to_speed(6.0);
        assert!((s600 - 1000.0 / 360.0).abs() < 1e-9);
        assert_eq!(speed_to_pace_str(s600), "6'00\"/km");
        assert_eq!(speed_to_pace_str(0.0), "--");
        assert!((cadence_for_speed_kmh(10.0) - 178.0).abs() < 1e-9);
    }
}
