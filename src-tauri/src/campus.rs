//! Campus profile loading, saving, validation, and neutral Beijing default profile.

use crate::geo::{convert_coord, wgs84_to_gcj02, CoordSystem, LatLon};
use crate::routes::normalize_stadium_anchors;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::Path;

pub const REQUIRED_ANDROID_VERSION: &str = "12";
pub const DEFAULT_START_LAT: f64 = 39.904200;
pub const DEFAULT_START_LON: f64 = 116.407400;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Landmark {
    pub id: String,
    pub name: String,
    pub category: String,
    pub lat: f64,
    pub lon: f64,
    pub gcj_lat: f64,
    pub gcj_lon: f64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CampusProfile {
    pub schema_version: u32,
    pub campus_id: String,
    pub campus_name: String,
    pub short_name: String,
    pub address: String,
    pub postcode: String,
    pub coord_system: CoordSystem,
    pub default_start: [f64; 2],
    pub default_start_gcj02: [f64; 2],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stadium_anchors_wgs84: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stadium_anchors_gcj02: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roads_file: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landmarks: Vec<Landmark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

impl CampusProfile {
    #[inline]
    pub fn default_start_lat(&self) -> f64 {
        self.default_start[0]
    }

    #[inline]
    pub fn default_start_lon(&self) -> f64 {
        self.default_start[1]
    }

    #[inline]
    pub fn default_start_latlon(&self) -> LatLon {
        LatLon::new(self.default_start[0], self.default_start[1])
    }

    pub fn stadium_anchors_latlon(&self) -> Vec<LatLon> {
        self.stadium_anchors_wgs84
            .iter()
            .map(|p| LatLon::new(p[0], p[1]))
            .collect()
    }
}

#[inline]
fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

fn to_wgs84_checked(lat: f64, lon: f64, coord: CoordSystem) -> Result<(f64, f64), String> {
    if !lat.is_finite() || !lon.is_finite() {
        return Err("校区坐标包含非法数值".to_string());
    }
    if lat > 60.0 && (-60.0..=60.0).contains(&lon) {
        return Err(format!(
            "检测到经纬度顺序可能填反 ({lat}, {lon})：应为 [纬度, 经度]"
        ));
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(format!("校区坐标超出有效范围: ({lat}, {lon})"));
    }
    Ok(convert_coord(lat, lon, coord, CoordSystem::Wgs84))
}

/// Return the neutral built-in Beijing default profile (no school-specific or tourist preset data).
pub fn builtin_beijing_default_profile() -> CampusProfile {
    let (glat, glon) = wgs84_to_gcj02(DEFAULT_START_LAT, DEFAULT_START_LON);
    CampusProfile {
        schema_version: 1,
        campus_id: "beijing-default".to_string(),
        campus_name: "默认区域（北京）".to_string(),
        short_name: "默认区域（北京）".to_string(),
        address: "北京市".to_string(),
        postcode: "100000".to_string(),
        coord_system: CoordSystem::Wgs84,
        default_start: [DEFAULT_START_LAT, DEFAULT_START_LON],
        default_start_gcj02: [round6(glat), round6(glon)],
        stadium_anchors_wgs84: Vec::new(),
        stadium_anchors_gcj02: Vec::new(),
        bbox: Some([39.8942, 116.3974, 39.9142, 116.4174]),
        roads_file: None,
        landmarks: Vec::new(),
        source_path: None,
    }
}

/// Parse a `.campus.json` string, automatically converting `wgs84` / `gcj02` / `bd09` coordinates to WGS-84 + GCJ-02.
pub fn parse_campus_json_str(raw: &str, source_path: Option<&Path>) -> Result<CampusProfile, String> {
    let val: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("解析校区侧载 JSON 失败: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "校区侧载文件顶层必须是 JSON 对象".to_string())?;

    let campus_name = obj
        .get("campus_name")
        .or_else(|| obj.get("name"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "校区侧载文件缺少 campus_name".to_string())?
        .to_string();

    let short_name = obj
        .get("short_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&campus_name)
        .to_string();

    let fallback_id = source_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("custom-campus");
    let campus_id = obj
        .get("campus_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id)
        .to_string();

    let address = obj
        .get("address")
        .or_else(|| obj.get("campus_address"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let postcode = obj
        .get("postcode")
        .or_else(|| obj.get("campus_postcode"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let coord_str = obj
        .get("coord_system")
        .and_then(|v| v.as_str())
        .unwrap_or("wgs84");
    let coord_sys = CoordSystem::parse(coord_str)?;

    let (start_lat_raw, start_lon_raw) = if let Some(arr) = obj
        .get("default_start")
        .or_else(|| obj.get("start"))
        .and_then(|v| v.as_array())
    {
        if arr.len() < 2 {
            return Err("校区侧载文件 default_start 至少需要 2 个数值".to_string());
        }
        (
            arr[0].as_f64().ok_or("default_start 纬度无效")?,
            arr[1].as_f64().ok_or("default_start 经度无效")?,
        )
    } else if let (Some(lat), Some(lon)) = (
        obj.get("default_start_lat").and_then(|v| v.as_f64()),
        obj.get("default_start_lon").and_then(|v| v.as_f64()),
    ) {
        (lat, lon)
    } else {
        return Err("校区侧载文件缺少 default_start [lat, lon]".to_string());
    };

    let (start_wlat, start_wlon) = to_wgs84_checked(start_lat_raw, start_lon_raw, coord_sys)?;
    let (start_glat, start_glon) = wgs84_to_gcj02(start_wlat, start_wlon);

    let (raw_anchors_opt, anchor_sys) = if let Some(v) = obj.get("stadium_anchors_wgs84") {
        (Some(v), CoordSystem::Wgs84)
    } else if let Some(v) = obj.get("stadium_anchors").or_else(|| obj.get("anchors")) {
        (Some(v), coord_sys)
    } else {
        (None, coord_sys)
    };

    let mut stadium_anchors_wgs84 = Vec::new();
    let mut stadium_anchors_gcj02 = Vec::new();
    if let Some(raw_anchors_val) = raw_anchors_opt {
        if !raw_anchors_val.is_null() {
            let arr = raw_anchors_val
                .as_array()
                .ok_or_else(|| "stadium_anchors 必须是数组".to_string())?;
            if !arr.is_empty() {
                if arr.len() != 6 {
                    return Err("stadium_anchors 必须包含恰好 6 个 [纬度, 经度] 坐标点".to_string());
                }
                let mut conv = Vec::with_capacity(6);
                for item in arr {
                    let pair = item
                        .as_array()
                        .ok_or_else(|| "stadium_anchors 元素必须是 [lat, lon]".to_string())?;
                    if pair.len() < 2 {
                        return Err("stadium_anchors 点位缺少经纬度".to_string());
                    }
                    let alat = pair[0].as_f64().ok_or("操场锚点纬度无效")?;
                    let alon = pair[1].as_f64().ok_or("操场锚点经度无效")?;
                    let (wlat, wlon) = to_wgs84_checked(alat, alon, anchor_sys)?;
                    conv.push(LatLon::new(wlat, wlon));
                }
                let norm = normalize_stadium_anchors(&conv)?;
                for pt in norm {
                    let rlat = round6(pt.lat);
                    let rlon = round6(pt.lon);
                    let (glat, glon) = wgs84_to_gcj02(rlat, rlon);
                    stadium_anchors_wgs84.push([rlat, rlon]);
                    stadium_anchors_gcj02.push([round6(glat), round6(glon)]);
                }
            }
        }
    }

    let bbox = obj
        .get("bbox")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            if arr.len() == 4 {
                let b0 = arr[0].as_f64()?;
                let b1 = arr[1].as_f64()?;
                let b2 = arr[2].as_f64()?;
                let b3 = arr[3].as_f64()?;
                if b0.is_finite() && b1.is_finite() && b2.is_finite() && b3.is_finite() {
                    Some([b0, b1, b2, b3])
                } else {
                    None
                }
            } else {
                None
            }
        });

    let roads_file = obj
        .get("roads_file")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|raw_rp| {
            let rp = Path::new(raw_rp);
            if rp.is_absolute() {
                rp.to_string_lossy().to_string()
            } else if let Some(sp) = source_path.and_then(|p| p.parent()) {
                let cand = sp.join(rp);
                if cand.exists() {
                    fs::canonicalize(&cand)
                        .unwrap_or(cand)
                        .to_string_lossy()
                        .to_string()
                } else {
                    raw_rp.to_string()
                }
            } else {
                raw_rp.to_string()
            }
        });

    let mut landmarks = Vec::new();
    if let Some(lm_arr) = obj.get("landmarks").and_then(|v| v.as_array()) {
        for (idx, item) in lm_arr.iter().enumerate() {
            let Some(lm_obj) = item.as_object() else {
                continue;
            };
            let (Some(lat_v), Some(lon_v)) = (
                lm_obj.get("lat").and_then(|v| v.as_f64()),
                lm_obj.get("lon").and_then(|v| v.as_f64()),
            ) else {
                continue;
            };
            let lm_sys_str = lm_obj
                .get("coord_system")
                .and_then(|v| v.as_str())
                .unwrap_or(coord_str);
            let lm_sys = CoordSystem::parse(lm_sys_str)?;
            let (wlat, wlon) = to_wgs84_checked(lat_v, lon_v, lm_sys)?;
            let (glat, glon) = wgs84_to_gcj02(wlat, wlon);

            let id = lm_obj
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("lm_{}", idx + 1));
            let name = lm_obj
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("地标 {}", idx + 1));
            let category = lm_obj
                .get("category")
                .and_then(|v| v.as_str())
                .unwrap_or("landmark")
                .to_string();
            let note = lm_obj
                .get("note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            landmarks.push(Landmark {
                id,
                name,
                category,
                lat: round6(wlat),
                lon: round6(wlon),
                gcj_lat: round6(glat),
                gcj_lon: round6(glon),
                note,
            });
        }
    }

    let schema_version = obj
        .get("schema_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(1) as u32;

    Ok(CampusProfile {
        schema_version,
        campus_id,
        campus_name,
        short_name,
        address,
        postcode,
        coord_system: CoordSystem::Wgs84,
        default_start: [round6(start_wlat), round6(start_wlon)],
        default_start_gcj02: [round6(start_glat), round6(start_glon)],
        stadium_anchors_wgs84,
        stadium_anchors_gcj02,
        bbox,
        roads_file,
        landmarks,
        source_path: source_path.map(|p| p.to_string_lossy().to_string()),
    })
}

/// Load a `.campus.json` file from disk, supporting `wgs84` / `gcj02` / `bd09` auto-conversion.
pub fn load_campus_file(path: &Path) -> Result<CampusProfile, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("读取校区侧载文件失败 {}: {e}", path.display()))?;
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    parse_campus_json_str(&raw, Some(&abs))
}

/// Export a `CampusProfile` to a `.campus.json` file on disk (WGS-84 normalized with GCJ-02 mirrors).
pub fn export_campus_file(profile: &CampusProfile, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
    }
    let mut out = profile.clone();
    out.coord_system = CoordSystem::Wgs84;
    out.source_path = None;
    let payload = serde_json::to_string_pretty(&out)
        .map_err(|e| format!("序列化校区配置失败: {e}"))?
        + "\n";
    let tmp = path.with_extension(format!("campus.tmp.{}", std::process::id()));
    fs::write(&tmp, payload.as_bytes()).map_err(|e| format!("写入校区文件失败: {e}"))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存校区文件失败: {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtin_beijing_default_profile_matches_defaults() {
        let profile = builtin_beijing_default_profile();
        assert_eq!(profile.campus_id, "beijing-default");
        assert_eq!(profile.campus_name, "默认区域（北京）");
        assert_eq!(profile.address, "北京市");
        assert!((profile.default_start_lat() - DEFAULT_START_LAT).abs() < 1e-6);
        assert!((profile.default_start_lon() - DEFAULT_START_LON).abs() < 1e-6);
        assert!(profile.stadium_anchors_wgs84.is_empty());
        assert!(profile.landmarks.is_empty());
        assert_eq!(REQUIRED_ANDROID_VERSION, "12");
    }

    #[test]
    fn test_load_generic_gcj02_template_auto_converts_to_wgs84() {
        let generic_raw = include_str!("../data/campuses/generic_template.campus.json");
        let prof = parse_campus_json_str(generic_raw, None).unwrap();
        assert_eq!(prof.coord_system, CoordSystem::Wgs84);
        // Original default_start was GCJ-02 (39.9042, 116.4074); converted WGS-84 must differ noticeably
        assert!((prof.default_start_lat() - 39.9042).abs() > 0.0005);
        assert!((prof.default_start_lon() - 116.4074).abs() > 0.001);
        // Converted GCJ-02 mirror must match original (39.9042, 116.4074) closely
        assert!((prof.default_start_gcj02[0] - 39.9042).abs() < 2e-5);
        assert!((prof.default_start_gcj02[1] - 116.4074).abs() < 2e-5);
        assert_eq!(prof.stadium_anchors_wgs84.len(), 6);
        assert_eq!(prof.landmarks.len(), 1);
    }

    #[test]
    fn test_load_bd09_and_export_roundtrip() {
        let (blat, blon) = convert_coord(
            DEFAULT_START_LAT,
            DEFAULT_START_LON,
            CoordSystem::Wgs84,
            CoordSystem::Bd09,
        );
        let bd_json = serde_json::json!({
            "campus_id": "test-bd09",
            "campus_name": "测试 BD09 校区",
            "coord_system": "bd09",
            "default_start": [blat, blon],
            "landmarks": [
                { "id": "gate", "name": "正门", "lat": blat, "lon": blon }
            ]
        });
        let tmp_in = std::env::temp_dir().join(format!("budao_rs_campus_in_{}.campus.json", std::process::id()));
        let tmp_out = std::env::temp_dir().join(format!("budao_rs_campus_out_{}.campus.json", std::process::id()));
        fs::write(&tmp_in, serde_json::to_string(&bd_json).unwrap()).unwrap();

        let loaded = load_campus_file(&tmp_in).unwrap();
        assert!((loaded.default_start_lat() - DEFAULT_START_LAT).abs() < 1e-4);
        assert!((loaded.default_start_lon() - DEFAULT_START_LON).abs() < 1e-4);

        export_campus_file(&loaded, &tmp_out).unwrap();
        let reloaded = load_campus_file(&tmp_out).unwrap();
        assert_eq!(reloaded.campus_id, "test-bd09");
        assert_eq!(reloaded.landmarks.len(), 1);

        let _ = fs::remove_file(&tmp_in);
        let _ = fs::remove_file(&tmp_out);
    }

    #[test]
    fn test_rejects_swapped_lat_lon_and_invalid_anchor_count() {
        let swapped = r#"{
            "campus_name": "Bad Order",
            "coord_system": "wgs84",
            "default_start": [116.40, 39.90]
        }"#;
        assert!(parse_campus_json_str(swapped, None).is_err());

        let bad_anchors = r#"{
            "campus_name": "Bad Anchors",
            "coord_system": "wgs84",
            "default_start": [39.90, 116.40],
            "stadium_anchors": [[39.90, 116.40], [39.91, 116.40]]
        }"#;
        assert!(parse_campus_json_str(bad_anchors, None).is_err());
    }
}
