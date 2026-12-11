//! Local JSON persistence for UI prefs, run checkpoints, favorite spots, route presets, and 3-tier place search.

use crate::campus::Landmark;
use crate::geo::{convert_coord, gcj02_to_wgs84, wgs84_to_gcj02, CoordSystem, LatLon};
use crate::pace_profile::{PaceConfig, PaceProfileState};
use crate::routes::RouteDocument;
use crate::sim::SimDriverState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CHINA_REGIONS_INDEX: OnceLock<Vec<OfflineRegionItem>> = OnceLock::new();

const SEARCH_TIMEOUT_S: u64 = 6;

#[derive(Debug, Clone)]
struct OfflineRegionItem {
    name: String,
    parent_label: String,
    search_blob: String,
    level: &'static str,
    lat: f64,
    lon: f64,
}

#[derive(Debug, Deserialize)]
struct RawRegionNode {
    n: String,
    a: f64,
    o: f64,
    #[serde(default)]
    c: Vec<RawRegionNode>,
}

fn china_regions_index() -> &'static [OfflineRegionItem] {
    CHINA_REGIONS_INDEX
        .get_or_init(|| {
            let raw_str = include_str!("../data/china_regions.json");
            let Ok(provinces) = serde_json::from_str::<Vec<RawRegionNode>>(raw_str) else {
                return Vec::new();
            };
            let mut out = Vec::with_capacity(3800);
            for p in provinces {
                let p_name = p.n.trim().to_string();
                if p_name.is_empty() {
                    continue;
                }
                out.push(OfflineRegionItem {
                    name: p_name.clone(),
                    parent_label: "省级行政区".to_string(),
                    search_blob: p_name.to_lowercase(),
                    level: "province",
                    lat: p.a,
                    lon: p.o,
                });
                for c in p.c {
                    let c_name = c.n.trim().to_string();
                    if !c_name.is_empty() && c_name != p_name {
                        out.push(OfflineRegionItem {
                            name: c_name.clone(),
                            parent_label: p_name.clone(),
                            search_blob: format!("{p_name} {c_name}").to_lowercase(),
                            level: "city",
                            lat: c.a,
                            lon: c.o,
                        });
                    }
                    for d in c.c {
                        let d_name = d.n.trim().to_string();
                        if d_name.is_empty() {
                            continue;
                        }
                        let parent = if c_name == p_name || c_name.is_empty() {
                            p_name.clone()
                        } else {
                            format!("{p_name} {c_name}")
                        };
                        out.push(OfflineRegionItem {
                            name: d_name.clone(),
                            parent_label: parent.clone(),
                            search_blob: format!("{parent} {d_name}").to_lowercase(),
                            level: "district",
                            lat: d.a,
                            lon: d.o,
                        });
                    }
                }
            }
            out
        })
        .as_slice()
}

fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chosen = if trimmed.contains('=') {
        let mut https_val = None;
        let mut http_val = None;
        let mut fallback = None;
        for part in trimmed.split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim().to_ascii_lowercase().as_str() {
                "https" => https_val = Some(v),
                "http" => http_val = Some(v),
                _ => {
                    if fallback.is_none() {
                        fallback = Some(v);
                    }
                }
            }
        }
        https_val.or(http_val).or(fallback)?
    } else {
        trimmed
    };
    if chosen.starts_with("http://")
        || chosen.starts_with("https://")
        || chosen.starts_with("socks")
    {
        Some(chosen.to_string())
    } else {
        Some(format!("http://{chosen}"))
    }
}

#[cfg(windows)]
pub(crate) fn detect_system_proxy_url() -> Option<String> {
    // 1. Respect explicit process environment variables first.
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(val) = std::env::var(key) {
            if let Some(parsed) = parse_windows_proxy_server(&val) {
                return Some(parsed);
            }
        }
    }
    // 2. Read Windows Internet Settings (works when double-clicked from Explorer without env vars).
    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001u32 as isize
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut u8,
            pcb_data: *mut u32,
        ) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let enable_name = to_wide("ProxyEnable");
    let mut enabled: u32 = 0;
    let mut enabled_len: u32 = std::mem::size_of::<u32>() as u32;
    let st = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            enable_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut enabled as *mut u32).cast::<u8>(),
            &mut enabled_len,
        )
    };
    if st != 0 || enabled == 0 {
        return None;
    }

    let server_name = to_wide("ProxyServer");
    let mut buf = vec![0u16; 512];
    let mut byte_len: u32 = (buf.len() * 2) as u32;
    let st2 = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            server_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast::<u8>(),
            &mut byte_len,
        )
    };
    if st2 != 0 || byte_len < 2 {
        return None;
    }
    let u16_len = (byte_len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..u16_len])
        .trim_end_matches('\0')
        .to_string();
    parse_windows_proxy_server(&s)
}

#[cfg(not(windows))]
pub(crate) fn detect_system_proxy_url() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(val) = std::env::var(key) {
            if let Some(parsed) = parse_windows_proxy_server(&val) {
                return Some(parsed);
            }
        }
    }
    None
}

fn build_search_clients(prefer_direct: bool) -> Vec<reqwest::Client> {
    let ua = "SchoolRunKiller/1.0 (campus-route-planner)";
    let direct = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
        .user_agent(ua)
        .build()
        .ok();
    let proxied = detect_system_proxy_url().and_then(|url| {
        let proxy = reqwest::Proxy::all(&url).ok()?;
        reqwest::Client::builder()
            .proxy(proxy)
            .connect_timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
            .timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
            .user_agent(ua)
            .build()
            .ok()
    });

    let mut clients = Vec::with_capacity(2);
    if prefer_direct {
        if let Some(c) = direct {
            clients.push(c);
        }
        if let Some(c) = proxied {
            clients.push(c);
        }
    } else {
        if let Some(c) = proxied {
            clients.push(c);
        }
        if let Some(c) = direct {
            clients.push(c);
        }
    }
    clients
}

fn default_true() -> bool {
    true
}

fn default_accent() -> String {
    "fog-blue".to_string()
}

fn default_mode() -> String {
    "dark".to_string()
}

fn default_tile_layer() -> String {
    "amap_dark".to_string()
}

fn default_target_app_id() -> String {
    "zjwh_campus".to_string()
}

fn default_version_one() -> u32 {
    1
}

#[inline]
fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

fn now_unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn default_config_dir() -> PathBuf {
    for key in ["SCHOOLRUN_CONFIG_DIR", "LEPAO_CONFIG_DIR"] {
        if let Ok(env_dir) = std::env::var(key) {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().join(".config").join("schoolrun-killer"))
        .unwrap_or_else(|| PathBuf::from(".config").join("schoolrun-killer"))
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
        }
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), seq));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入临时文件失败: {e}"));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子替换文件失败: {e}"));
    }
    Ok(())
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("序列化 JSON 失败: {e}"))?
        + "\n";
    write_atomic_bytes(path, text.as_bytes())
}

// ---------- UiPrefs ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiPrefs {
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_tile_layer")]
    pub tile_layer: String,
    #[serde(default = "default_true")]
    pub show_road_overlay: bool,
    #[serde(default = "default_true")]
    pub follow_runner: bool,
    #[serde(default)]
    pub amap_key: String,
    #[serde(default)]
    pub pace_config: PaceConfig,
    #[serde(default)]
    pub campus_file: Option<String>,
    #[serde(default)]
    pub hidden_landmark_ids: Vec<String>,
    #[serde(default = "default_target_app_id")]
    pub target_app_id: String,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            accent: default_accent(),
            mode: default_mode(),
            tile_layer: default_tile_layer(),
            show_road_overlay: true,
            follow_runner: true,
            amap_key: String::new(),
            pace_config: PaceConfig::default(),
            campus_file: None,
            hidden_landmark_ids: Vec::new(),
            target_app_id: default_target_app_id(),
        }
    }
}

impl UiPrefs {
    pub fn resolve_path() -> PathBuf {
        for key in ["SCHOOLRUN_UI_CONFIG_PATH", "LEPAO_UI_CONFIG_PATH"] {
            if let Ok(env_path) = std::env::var(key) {
                let trimmed = env_path.trim();
                if !trimmed.is_empty() {
                    return PathBuf::from(trimmed);
                }
            }
        }
        default_config_dir().join("console_ui.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::resolve_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::resolve_path();
        self.save_to(&path)?;
        Ok(path)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        write_json_atomic(path, self)
    }
}

// ---------- RunCheckpoint & RunProgressStore ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCheckpoint {
    #[serde(default = "default_version_one")]
    pub version: u32,
    #[serde(default)]
    pub route_sig: String,
    #[serde(default)]
    pub route_mode: String,
    #[serde(default)]
    pub route_dist_m: f64,
    #[serde(default)]
    pub route_run_m: f64,
    #[serde(default)]
    pub moved_m: f64,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub bearing: Option<f64>,
    #[serde(default)]
    pub target_km: Option<f64>,
    #[serde(default)]
    pub pace_state: Option<PaceProfileState>,
    #[serde(default)]
    pub sim_state: Option<SimDriverState>,
    #[serde(default)]
    pub updated_at: f64,
}

impl RunCheckpoint {
    pub fn is_valid(&self) -> bool {
        if !self.route_dist_m.is_finite()
            || self.route_dist_m < 0.0
            || !self.route_run_m.is_finite()
            || self.route_run_m < 0.0
            || !self.moved_m.is_finite()
            || self.moved_m < 0.0
        {
            return false;
        }
        match (self.lat, self.lon) {
            (Some(lat), Some(lon)) => {
                lat.is_finite()
                    && lon.is_finite()
                    && (-90.0..=90.0).contains(&lat)
                    && (-180.0..=180.0).contains(&lon)
            }
            (None, None) => true,
            _ => false,
        }
    }
}

/// Atomic cross-restart run checkpoint persistence (~/.config/budao-lepao/run_checkpoint.json).
pub struct RunProgressStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Default for RunProgressStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RunProgressStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        let resolved = path.unwrap_or_else(Self::resolve_default_path);
        Self {
            path: resolved,
            lock: Mutex::new(()),
        }
    }

    pub fn resolve_default_path() -> PathBuf {
        for key in ["SCHOOLRUN_PROGRESS_PATH", "LEPAO_PROGRESS_PATH"] {
            if let Ok(env_path) = std::env::var(key) {
                let trimmed = env_path.trim();
                if !trimmed.is_empty() {
                    return PathBuf::from(trimmed);
                }
            }
        }
        default_config_dir().join("run_checkpoint.json")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, ckpt: &RunCheckpoint) -> Result<PathBuf, String> {
        if !ckpt.is_valid() {
            return Err("断点数据包含非法经纬度或负里程".to_string());
        }
        let mut normalized = ckpt.clone();
        normalized.version = if normalized.version == 0 { 1 } else { normalized.version };
        if !normalized.updated_at.is_finite() || normalized.updated_at <= 0.0 {
            normalized.updated_at = now_unix_s();
        }

        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_json_atomic(&self.path, &normalized)?;
        Ok(self.path.clone())
    }

    pub fn load(&self) -> Option<RunCheckpoint> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.path.is_file() {
            return None;
        }
        let raw = fs::read_to_string(&self.path).ok()?;
        let ckpt: RunCheckpoint = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
        if !ckpt.is_valid() {
            return None;
        }
        Some(ckpt)
    }

    pub fn clear(&self) -> bool {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.path.is_file() {
            fs::remove_file(&self.path).is_ok()
        } else {
            false
        }
    }
}

// ---------- FavoritePlace, RoutePresetInfo, PresetStore ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoritePlace {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub gcj_lat: f64,
    pub gcj_lon: f64,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutePresetInfo {
    pub name: String,
    pub path: String,
    pub point_count: usize,
    pub distance_m: f64,
    pub mode: String,
    #[serde(default)]
    pub loop_type: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Manages favorite spots (`favorites.json`) and saved route presets (`routes/*.json`).
pub struct PresetStore {
    base_dir: PathBuf,
    favorites_path: PathBuf,
    routes_dir: PathBuf,
    lock: Mutex<()>,
}

impl Default for PresetStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl PresetStore {
    pub fn new(base_dir: Option<PathBuf>) -> Self {
        let base = base_dir.unwrap_or_else(default_config_dir);
        let favorites_path = base.join("favorites.json");
        let routes_dir = base.join("routes");
        Self {
            base_dir: base,
            favorites_path,
            routes_dir,
            lock: Mutex::new(()),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn routes_dir(&self) -> &Path {
        &self.routes_dir
    }

    pub fn list_favorites(&self) -> Vec<FavoritePlace> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read_favorites_unlocked()
    }

    fn read_favorites_unlocked(&self) -> Vec<FavoritePlace> {
        if !self.favorites_path.is_file() {
            return Vec::new();
        }
        let Ok(raw) = fs::read_to_string(&self.favorites_path) else {
            return Vec::new();
        };
        let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw.trim_start_matches('\u{feff}'))
        else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let (Some(lat), Some(lon)) = (
                obj.get("lat").and_then(|v| v.as_f64()),
                obj.get("lon").and_then(|v| v.as_f64()),
            ) else {
                continue;
            };
            if !LatLon::new(lat, lon).is_valid() {
                continue;
            }
            let (glat_def, glon_def) = wgs84_to_gcj02(lat, lon);
            let gcj_lat = obj
                .get("gcjLat")
                .or_else(|| obj.get("gcj_lat"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(glat_def);
            let gcj_lon = obj
                .get("gcjLon")
                .or_else(|| obj.get("gcj_lon"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(glon_def);
            out.push(FavoritePlace {
                id: obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                name: obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                lat: round6(lat),
                lon: round6(lon),
                gcj_lat: round6(gcj_lat),
                gcj_lon: round6(gcj_lon),
                address: obj
                    .get("address")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                note: obj
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
        out
    }

    pub fn add_favorite(
        &self,
        name: &str,
        lat: f64,
        lon: f64,
        coord_system: CoordSystem,
    ) -> Result<FavoritePlace, String> {
        if !lat.is_finite() || !lon.is_finite() {
            return Err("收藏坐标包含非法数值".to_string());
        }
        if lat > 60.0 && (-60.0..=60.0).contains(&lon) {
            return Err("经纬度顺序可能填反（请先填纬度，后填经度）".to_string());
        }
        if !LatLon::new(lat, lon).is_valid() {
            return Err("收藏坐标超出有效范围".to_string());
        }

        let (wlat, wlon) = convert_coord(lat, lon, coord_system, CoordSystem::Wgs84);
        let (glat, glon) = wgs84_to_gcj02(wlat, wlon);
        let clean_name = name.trim();
        let final_name = if clean_name.is_empty() {
            "未命名收藏".to_string()
        } else {
            clean_name.to_string()
        };

        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = self.read_favorites_unlocked();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("fav_{:x}_{}", now_unix_s() as u64, seq);

        let entry = FavoritePlace {
            id: id.clone(),
            name: final_name.clone(),
            lat: round6(wlat),
            lon: round6(wlon),
            gcj_lat: round6(glat),
            gcj_lon: round6(glon),
            address: String::new(),
            note: String::new(),
        };

        if let Some(pos) = items.iter().position(|it| it.name == final_name) {
            let mut updated = entry.clone();
            updated.id = items[pos].id.clone();
            items[pos] = updated.clone();
            write_json_atomic(&self.favorites_path, &items)?;
            return Ok(updated);
        }

        items.push(entry.clone());
        write_json_atomic(&self.favorites_path, &items)?;
        Ok(entry)
    }

    pub fn update_favorite(
        &self,
        id: &str,
        name: &str,
        lat: f64,
        lon: f64,
        coord_system: CoordSystem,
    ) -> Result<FavoritePlace, String> {
        let target_id = id.trim();
        if target_id.is_empty() {
            return Err("自定义地点 ID 不能为空".to_string());
        }
        if !lat.is_finite() || !lon.is_finite() {
            return Err("地点坐标包含非法数值".to_string());
        }
        if lat > 60.0 && (-60.0..=60.0).contains(&lon) {
            return Err("经纬度顺序可能填反（请先填纬度，后填经度）".to_string());
        }
        if !LatLon::new(lat, lon).is_valid() {
            return Err("地点坐标超出有效范围".to_string());
        }

        let (wlat, wlon) = convert_coord(lat, lon, coord_system, CoordSystem::Wgs84);
        let (glat, glon) = wgs84_to_gcj02(wlat, wlon);
        let clean_name = name.trim();
        let final_name = if clean_name.is_empty() {
            "未命名地点".to_string()
        } else {
            clean_name.to_string()
        };

        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = self.read_favorites_unlocked();
        let Some(pos) = items.iter().position(|it| it.id == target_id) else {
            return Err(format!("未找到自定义地点：{target_id}"));
        };
        items[pos].name = final_name;
        items[pos].lat = round6(wlat);
        items[pos].lon = round6(wlon);
        items[pos].gcj_lat = round6(glat);
        items[pos].gcj_lon = round6(glon);
        let updated = items[pos].clone();
        write_json_atomic(&self.favorites_path, &items)?;
        Ok(updated)
    }

    pub fn remove_favorite(&self, id_or_name: &str) -> Result<bool, String> {
        let target = id_or_name.trim();
        if target.is_empty() {
            return Ok(false);
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let items = self.read_favorites_unlocked();
        let prev_len = items.len();
        let kept: Vec<FavoritePlace> = items
            .into_iter()
            .filter(|it| it.id != target && it.name != target)
            .collect();
        if kept.len() == prev_len {
            return Ok(false);
        }
        write_json_atomic(&self.favorites_path, &kept)?;
        Ok(true)
    }

    fn safe_route_stem(name: &str) -> String {
        let cleaned: String = name
            .trim()
            .chars()
            .map(|ch| {
                if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    ch
                }
            })
            .collect();
        let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.');
        if trimmed.is_empty() {
            "route".to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn save_route(
        &self,
        name: &str,
        doc: &mut RouteDocument,
        coord_system: CoordSystem,
    ) -> Result<PathBuf, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(&self.routes_dir).map_err(|e| format!("创建预设目录失败: {e}"))?;
        let stem = Self::safe_route_stem(name);
        let target = self.routes_dir.join(format!("{stem}.json"));
        doc.save_track_json(&target, coord_system, true, Some(name.trim()))?;
        Ok(target)
    }

    pub fn load_route(&self, name_or_path: &str) -> Result<RouteDocument, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let p = Path::new(name_or_path);
        if p.is_file() {
            return RouteDocument::load_track_json(p);
        }
        let candidate = self
            .routes_dir
            .join(format!("{}.json", Self::safe_route_stem(name_or_path)));
        if candidate.is_file() {
            return RouteDocument::load_track_json(&candidate);
        }
        Err(format!("未找到预设路线：{name_or_path}"))
    }

    pub fn delete_route(&self, name_or_path: &str) -> Result<bool, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let p = PathBuf::from(name_or_path);
        let target = if p.is_file() {
            p
        } else {
            self.routes_dir
                .join(format!("{}.json", Self::safe_route_stem(name_or_path)))
        };
        if target.is_file() {
            fs::remove_file(&target).map_err(|e| format!("删除预设路线失败: {e}"))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn list_routes(&self) -> Vec<RoutePresetInfo> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.routes_dir.is_dir() {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&self.routes_dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json") && p.is_file())
            .collect();
        paths.sort();

        let mut out = Vec::new();
        for p in paths {
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            let Ok(doc) = RouteDocument::load_track_json(&p) else {
                continue;
            };
            let val = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')).ok();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("route")
                .to_string();
            let display_name = val
                .as_ref()
                .and_then(|v| v.get("editor"))
                .and_then(|e| e.get("name"))
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or(stem);

            let layers = doc.preview_layers(false);
            let distance_m = (layers.resolved_length_m * 10.0).round() / 10.0;
            let updated_at = fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .map(|t| {
                    let dt: chrono::DateTime<chrono::Local> = t.into();
                    dt.format("%Y-%m-%d %H:%M").to_string()
                })
                .unwrap_or_default();

            out.push(RoutePresetInfo {
                name: display_name,
                path: p.to_string_lossy().to_string(),
                point_count: doc.waypoints.len(),
                distance_m,
                mode: doc.mode.as_str().to_string(),
                loop_type: doc.loop_type.as_str().to_string(),
                updated_at,
            });
        }
        out
    }
}

// ---------- PlaceResult & 3-tier Place Search ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceResult {
    pub name: String,
    pub address: String,
    pub lat: f64,
    pub lon: f64,
    pub gcj_lat: f64,
    pub gcj_lon: f64,
    pub source: String,
}

fn make_place_result(
    name: impl Into<String>,
    address: impl Into<String>,
    lat: f64,
    lon: f64,
    gcj_override: Option<(f64, f64)>,
    source: impl Into<String>,
) -> PlaceResult {
    let (glat, glon) = gcj_override.unwrap_or_else(|| wgs84_to_gcj02(lat, lon));
    PlaceResult {
        name: name.into(),
        address: address.into(),
        lat: round6(lat),
        lon: round6(lon),
        gcj_lat: round6(glat),
        gcj_lon: round6(glon),
        source: source.into(),
    }
}

fn parse_direct_lat_lon(query: &str) -> Option<(f64, f64)> {
    let normalized = query.trim().replace('，', ",");
    let parts: Vec<&str> = if normalized.contains(',') {
        normalized.split(',').map(str::trim).collect()
    } else {
        normalized.split_whitespace().collect()
    };
    if parts.len() != 2 {
        return None;
    }
    let lat = parts[0].parse::<f64>().ok()?;
    let lon = parts[1].parse::<f64>().ok()?;
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    if lat > 60.0 && (-60.0..=60.0).contains(&lon) {
        return None;
    }
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

fn run_http_future<F, T>(fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime init failed: {e}"))?;
        rt.block_on(fut)
    })
    .join()
    .map_err(|_| "http worker thread panicked".to_string())?
}

fn query_amap_places(
    query: &str,
    amap_key: &str,
    region_hint: Option<&str>,
    limit: usize,
) -> Vec<PlaceResult> {
    let q = query.to_string();
    let key = amap_key.to_string();
    let city = region_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let clients = build_search_clients(true);
    let res = run_http_future(async move {
        let mut last_err = "no http client".to_string();
        for client in clients {
            let mut params: Vec<(&str, String)> = vec![
                ("key", key.clone()),
                ("keywords", q.clone()),
                ("offset", limit.to_string()),
                ("page", "1".to_string()),
                ("extensions", "base".to_string()),
            ];
            if let Some(ref c) = city {
                params.push(("city", c.clone()));
            }
            match client
                .get("https://restapi.amap.com/v3/place/text")
                .query(&params)
                .timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
                .send()
                .await
            {
                Ok(resp) => match resp.json::<Value>().await {
                    Ok(val) => return Ok(val),
                    Err(e) => last_err = e.to_string(),
                },
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(last_err)
    });

    let Ok(data) = res else {
        return Vec::new();
    };
    if data.get("status").and_then(|v| v.as_str()) == Some("0") {
        return Vec::new();
    }
    let Some(pois) = data.get("pois").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for poi in pois {
        let Some(loc) = poi.get("location").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some((glon_s, glat_s)) = loc.split_once(',') else {
            continue;
        };
        let (Ok(glon), Ok(glat)) = (glon_s.trim().parse::<f64>(), glat_s.trim().parse::<f64>())
        else {
            continue;
        };
        if !LatLon::new(glat, glon).is_valid() {
            continue;
        }
        let (wlat, wlon) = gcj02_to_wgs84(glat, glon);
        let addr = poi
            .get("address")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                ["pname", "cityname", "adname"]
                    .iter()
                    .filter_map(|k| poi.get(*k).and_then(|v| v.as_str()))
                    .collect::<String>()
            });
        let name = poi
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(query)
            .to_string();
        out.push(make_place_result(
            name,
            addr,
            wlat,
            wlon,
            Some((glat, glon)),
            "amap",
        ));
    }
    out
}

fn query_arcgis_places(
    query: &str,
    region_hint: Option<&str>,
    bias_center: Option<(f64, f64)>,
    limit: usize,
) -> Vec<PlaceResult> {
    let q = query.trim();
    let single_line = match region_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hint) if !q.contains(hint) && q.chars().count() <= 14 => format!("{hint} {q}"),
        _ => q.to_string(),
    };
    let loc_param = bias_center
        .filter(|(lat, lon)| LatLon::new(*lat, *lon).is_valid())
        .map(|(lat, lon)| format!("{lon:.5},{lat:.5}"));
    let clients = build_search_clients(false);
    let res = run_http_future(async move {
        let mut last_err = "no http client".to_string();
        for client in clients {
            let mut params: Vec<(&str, String)> = vec![
                ("SingleLine", single_line.clone()),
                ("countryCode", "CHN".to_string()),
                ("outFields", "Match_addr,PlaceName,City,Region,Subregion".to_string()),
                ("maxLocations", limit.to_string()),
                ("langCode", "zh-CN".to_string()),
                ("f", "json".to_string()),
            ];
            if let Some(ref loc) = loc_param {
                params.push(("location", loc.clone()));
            }
            match client
                .get("https://geocode.arcgis.com/arcgis/rest/services/World/GeocodeServer/findAddressCandidates")
                .query(&params)
                .timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
                .send()
                .await
            {
                Ok(resp) => match resp.json::<Value>().await {
                    Ok(val) => return Ok(val),
                    Err(e) => last_err = e.to_string(),
                },
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(last_err)
    });

    let Ok(data) = res else {
        return Vec::new();
    };
    let Some(cands) = data.get("candidates").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cand in cands {
        let Some(loc) = cand.get("location") else {
            continue;
        };
        let (Some(lon), Some(lat)) = (
            loc.get("x").and_then(|v| v.as_f64()),
            loc.get("y").and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        if !LatLon::new(lat, lon).is_valid() {
            continue;
        }
        let attrs = cand.get("attributes");
        let place_name = attrs
            .and_then(|a| a.get("PlaceName"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let match_addr = cand
            .get("address")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let name = place_name.or(match_addr).unwrap_or(q).to_string();
        let region_parts: Vec<&str> = ["Region", "City", "Subregion"]
            .iter()
            .filter_map(|k| {
                attrs
                    .and_then(|a| a.get(*k))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect();
        let addr = if !region_parts.is_empty() {
            let joined = region_parts.join(" ");
            if let Some(ma) = match_addr {
                if ma != name && !joined.contains(ma) {
                    format!("{joined} · {ma}")
                } else {
                    joined
                }
            } else {
                joined
            }
        } else {
            match_addr.unwrap_or("在线地图检索").to_string()
        };
        out.push(make_place_result(name, addr, lat, lon, None, "arcgis"));
    }
    out
}

fn query_nominatim_places(
    query: &str,
    region_hint: Option<&str>,
    limit: usize,
) -> Vec<PlaceResult> {
    let q = match region_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hint) if !query.contains(hint) && query.chars().count() <= 14 => {
            format!("{hint} {query}")
        }
        _ => query.to_string(),
    };
    let clients = build_search_clients(false);
    let res = run_http_future(async move {
        let mut last_err = "no http client".to_string();
        for client in clients {
            match client
                .get("https://nominatim.openstreetmap.org/search")
                .query(&[
                    ("q", q.as_str()),
                    ("format", "json"),
                    ("limit", &limit.to_string()),
                    ("accept-language", "zh-CN"),
                    ("countrycodes", "cn"),
                ])
                .timeout(Duration::from_secs(SEARCH_TIMEOUT_S))
                .send()
                .await
            {
                Ok(resp) => match resp.json::<Value>().await {
                    Ok(val) => return Ok(val),
                    Err(e) => last_err = e.to_string(),
                },
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(last_err)
    });

    let Ok(Value::Array(items)) = res else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let lat = item
            .get("lat")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()));
        let lon = item
            .get("lon")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()));
        let (Some(lat), Some(lon)) = (lat, lon) else {
            continue;
        };
        if !LatLon::new(lat, lon).is_valid() {
            continue;
        }
        let disp = item
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or(query)
            .to_string();
        let short = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                disp.split(',')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(query)
                    .to_string()
            });
        out.push(make_place_result(short, disp, lat, lon, None, "nominatim"));
    }
    out
}

fn match_offline_china_regions(query: &str, max_items: usize) -> Vec<PlaceResult> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let tokens: Vec<&str> = q
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '/' | '·' | ',' | '，'))
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut scored: Vec<(u8, &OfflineRegionItem)> = Vec::new();
    for item in china_regions_index() {
        let name_low = item.name.to_lowercase();
        let score = if name_low == q {
            0
        } else if name_low.starts_with(&q) {
            1
        } else if name_low.contains(&q) {
            2
        } else if tokens.len() > 1 && tokens.iter().all(|t| item.search_blob.contains(t)) {
            3
        } else {
            continue;
        };
        let level_bias: u8 = match item.level {
            "district" => 0,
            "city" => 1,
            _ => 2,
        };
        scored.push((score * 4 + level_bias, item));
    }
    scored.sort_by_key(|(s, it)| (*s, it.name.len()));

    let mut out = Vec::new();
    for (_, it) in scored.into_iter().take(max_items) {
        out.push(make_place_result(
            it.name.clone(),
            it.parent_label.clone(),
            it.lat,
            it.lon,
            None,
            "region",
        ));
    }
    out
}

fn push_unique_place(
    results: &mut Vec<PlaceResult>,
    seen: &mut HashSet<(i64, i64, String)>,
    limit: usize,
    rec: PlaceResult,
) {
    if results.len() >= limit {
        return;
    }
    let key = (
        (rec.lat * 1e5).round() as i64,
        (rec.lon * 1e5).round() as i64,
        rec.name.clone(),
    );
    if seen.insert(key) {
        results.push(rec);
    }
}

/// Multi-tier place search:
/// 1) Direct `lat, lon` + instant offline campus landmarks, favorites & embedded China regions;
/// 2) Amap Place Text API when `amap_key` is non-empty;
/// 3) Free keyless ArcGIS World Geocoder (WGS-84, region-biased);
/// 4) OSM Nominatim fallback (auto-respecting Windows system proxy).
pub fn search_place(
    query: &str,
    amap_key: &str,
    campus_landmarks: &[Landmark],
    favorites: &[FavoritePlace],
    include_online: bool,
) -> Vec<PlaceResult> {
    search_place_with_context(
        query,
        amap_key,
        campus_landmarks,
        favorites,
        None,
        None,
        include_online,
    )
}

pub fn search_place_with_context(
    query: &str,
    amap_key: &str,
    campus_landmarks: &[Landmark],
    favorites: &[FavoritePlace],
    region_hint: Option<&str>,
    bias_center: Option<(f64, f64)>,
    include_online: bool,
) -> Vec<PlaceResult> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let limit = 8usize;
    let q_low = q.to_lowercase();
    let tokens: Vec<&str> = q_low.split_whitespace().collect();
    let matches = |hay: &str| -> bool {
        let low = hay.to_lowercase();
        low.contains(&q_low) || (tokens.len() > 1 && tokens.iter().all(|t| low.contains(t)))
    };

    let mut results = Vec::new();
    let mut seen: HashSet<(i64, i64, String)> = HashSet::new();

    // 1a. Direct "lat, lon" parsing
    if let Some((lat, lon)) = parse_direct_lat_lon(q) {
        push_unique_place(
            &mut results,
            &mut seen,
            limit,
            make_place_result(
                format!("{lat:.6}, {lon:.6}"),
                "直接坐标定位 (WGS-84)",
                lat,
                lon,
                None,
                "coords",
            ),
        );
    }

    // 1b. Instant offline campus landmarks
    for lm in campus_landmarks {
        let blob = format!("{} {} {} {}", lm.name, lm.category, lm.note, lm.id);
        if matches(&blob) {
            let addr = if lm.note.is_empty() {
                "校园地标".to_string()
            } else {
                lm.note.clone()
            };
            push_unique_place(
                &mut results,
                &mut seen,
                limit,
                make_place_result(
                    lm.name.clone(),
                    addr,
                    lm.lat,
                    lm.lon,
                    Some((lm.gcj_lat, lm.gcj_lon)),
                    "landmark",
                ),
            );
        }
    }

    // 1c. Instant offline user favorites
    for fav in favorites {
        let blob = format!("{} {} {} {}", fav.name, fav.address, fav.note, fav.id);
        if matches(&blob) {
            let addr = if !fav.address.is_empty() {
                fav.address.clone()
            } else if !fav.note.is_empty() {
                fav.note.clone()
            } else {
                "自定义地点".to_string()
            };
            push_unique_place(
                &mut results,
                &mut seen,
                limit,
                make_place_result(
                    fav.name.clone(),
                    addr,
                    fav.lat,
                    fav.lon,
                    Some((fav.gcj_lat, fav.gcj_lon)),
                    "favorite",
                ),
            );
        }
    }

    // 1d. Instant offline China province/city/district index (0ms, works without network)
    for rec in match_offline_china_regions(q, 4) {
        push_unique_place(&mut results, &mut seen, limit, rec);
    }

    if results.len() >= limit || !include_online {
        return results;
    }

    // 2. Amap Place Text API (falls through on empty/error)
    let key_trimmed = amap_key.trim();
    if !key_trimmed.is_empty() {
        let before = results.len();
        for rec in query_amap_places(q, key_trimmed, region_hint, limit) {
            push_unique_place(&mut results, &mut seen, limit, rec);
        }
        if results.len() > before || results.len() >= limit {
            return results;
        }
    }

    // 3. Free keyless ArcGIS World Geocoder (fast, accurate Chinese POIs, WGS-84)
    let before_arcgis = results.len();
    for rec in query_arcgis_places(q, region_hint, bias_center, limit) {
        push_unique_place(&mut results, &mut seen, limit, rec);
    }
    if results.len() > before_arcgis || results.len() >= limit {
        return results;
    }

    // 4. OSM Nominatim fallback (proxy-aware)
    for rec in query_nominatim_places(q, region_hint, limit) {
        push_unique_place(&mut results, &mut seen, limit, rec);
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pace_profile::HumanPaceProfile;
    use crate::routes::{LoopType, RouteMode};
    use crate::sim::SimRunDriver;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "budao_rs_storage_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn test_ui_prefs_atomic_save_and_load_roundtrip() {
        let dir = temp_test_dir("uiprefs");
        let path = dir.join("console_ui.json");

        let prefs = UiPrefs {
            accent: "celadon".to_string(),
            mode: "light".to_string(),
            tile_layer: "amap_vec".to_string(),
            show_road_overlay: false,
            follow_runner: true,
            amap_key: "test-amap-key".to_string(),
            pace_config: PaceConfig {
                min_pace_min: 5.0,
                max_pace_min: 6.5,
                seed: Some(42),
                ..PaceConfig::default()
            },
            campus_file: Some("custom.campus.json".to_string()),
            hidden_landmark_ids: vec!["demo_lm".to_string()],
            target_app_id: "budao_lepao".to_string(),
        };
        prefs.save_to(&path).expect("save UiPrefs");
        assert!(path.is_file());

        let loaded = UiPrefs::load_from(&path);
        assert_eq!(loaded, prefs);

        // Missing file returns sensible defaults
        let defaults = UiPrefs::load_from(&dir.join("nonexistent.json"));
        assert_eq!(defaults.accent, "fog-blue");
        assert_eq!(defaults.mode, "dark");
        assert_eq!(defaults.tile_layer, "amap_dark");
        assert!(defaults.show_road_overlay);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_run_progress_store_atomic_save_load_clear_and_validation() {
        let dir = temp_test_dir("ckpt");
        let ckpt_path = dir.join("run_checkpoint.json");
        let store = RunProgressStore::new(Some(ckpt_path.clone()));

        let pace = HumanPaceProfile::new(
            PaceConfig {
                seed: Some(77),
                ..PaceConfig::default()
            },
            2050.0,
        );
        let sim = SimRunDriver::new(2.05, 2, 5.0, 39.904200, 116.407400);
        let ckpt = RunCheckpoint {
            version: 1,
            route_sig: "deadbeef12345678".to_string(),
            route_mode: "polyline".to_string(),
            route_dist_m: 412.5,
            route_run_m: 812.5,
            moved_m: 820.0,
            lat: Some(39.9046),
            lon: Some(116.4078),
            bearing: Some(45.0),
            target_km: Some(2.05),
            pace_state: Some(pace.export_state()),
            sim_state: Some(sim.export_state()),
            updated_at: 1_700_000_000.0,
        };

        store.save(&ckpt).expect("save checkpoint");
        assert!(ckpt_path.is_file());
        // No leftover .tmp files in dir
        let has_tmp = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".tmp."));
        assert!(!has_tmp);

        let loaded = store.load().expect("load checkpoint");
        assert_eq!(loaded.version, ckpt.version);
        assert_eq!(loaded.route_sig, ckpt.route_sig);
        assert_eq!(loaded.route_mode, ckpt.route_mode);
        assert!((loaded.route_dist_m - ckpt.route_dist_m).abs() < 1e-12);
        assert!((loaded.route_run_m - ckpt.route_run_m).abs() < 1e-12);
        assert!((loaded.moved_m - ckpt.moved_m).abs() < 1e-12);
        assert_eq!(loaded.lat, ckpt.lat);
        assert_eq!(loaded.lon, ckpt.lon);
        assert_eq!(loaded.bearing, ckpt.bearing);
        assert_eq!(loaded.target_km, ckpt.target_km);
        let lp = loaded.pace_state.as_ref().unwrap();
        let cp = ckpt.pace_state.as_ref().unwrap();
        assert!((lp.session_base_pace_s - cp.session_base_pace_s).abs() < 1e-12);
        assert_eq!(lp.macro_segments.len(), cp.macro_segments.len());
        let ls = loaded.sim_state.as_ref().unwrap();
        let cs = ckpt.sim_state.as_ref().unwrap();
        assert_eq!(ls.checkpoints.len(), cs.checkpoints.len());
        assert!((ls.speed_multiplier - cs.speed_multiplier).abs() < 1e-12);

        // Reject invalid negative distance
        let mut bad = ckpt.clone();
        bad.route_run_m = -10.0;
        assert!(store.save(&bad).is_err());

        // Clear removes file
        assert!(store.clear());
        assert!(!ckpt_path.is_file());
        assert!(store.load().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_preset_store_favorites_and_routes_crud() {
        let dir = temp_test_dir("presets");
        let store = PresetStore::new(Some(dir.clone()));

        let fav = store
            .add_favorite("北京示例公园", 39.904200, 116.407400, CoordSystem::Wgs84)
            .expect("add favorite");
        assert_eq!(fav.name, "北京示例公园");
        assert!((fav.gcj_lat - 39.904200).abs() > 0.0005);

        let favs = store.list_favorites();
        assert_eq!(favs.len(), 1);

        let renamed = store
            .update_favorite(&fav.id, "东侧操场入口", 39.905100, 116.408200, CoordSystem::Wgs84)
            .expect("update favorite");
        assert_eq!(renamed.id, fav.id);
        assert_eq!(renamed.name, "东侧操场入口");
        assert!((renamed.lat - 39.905100).abs() < 1e-6);

        let mut doc = RouteDocument::new(
            vec![
                LatLon::new(39.904200, 116.407400),
                LatLon::new(39.904900, 116.407400),
                LatLon::new(39.904900, 116.408300),
            ],
            RouteMode::Polyline,
            LoopType::Closed,
            false,
            false,
        );
        let saved_path = store
            .save_route("晨跑环线", &mut doc, CoordSystem::Gcj02)
            .expect("save preset route");
        assert!(saved_path.is_file());

        let list = store.list_routes();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "晨跑环线");
        assert_eq!(list[0].point_count, 3);
        assert!(list[0].distance_m > 100.0);

        let reloaded = store.load_route("晨跑环线").expect("load preset route");
        assert_eq!(reloaded.waypoints.len(), 3);

        assert!(store.delete_route("晨跑环线").unwrap());
        assert!(store.list_routes().is_empty());
        assert!(store.remove_favorite(&fav.id).unwrap());
        assert!(store.list_favorites().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_search_place_offline_landmarks_favorites_and_direct_coords() {
        let landmarks = vec![Landmark {
            id: "demo_stadium".to_string(),
            name: "测试主田径场".to_string(),
            category: "stadium".to_string(),
            lat: 39.9050,
            lon: 116.4075,
            gcj_lat: 39.9064,
            gcj_lon: 116.4137,
            note: "测试地标".to_string(),
        }];
        let favs = vec![FavoritePlace {
            id: "f1".to_string(),
            name: "北门打卡点".to_string(),
            lat: 39.9060,
            lon: 116.4080,
            gcj_lat: 39.9074,
            gcj_lon: 116.4142,
            address: "北京城区北侧".to_string(),
            note: "自定义".to_string(),
        }];

        // Direct "lat, lon" parsing
        let coord_hits = search_place("39.904200, 116.407400", "", &landmarks, &favs, false);
        assert_eq!(coord_hits.len(), 1);
        assert_eq!(coord_hits[0].source, "coords");
        assert!((coord_hits[0].lat - 39.904200).abs() < 1e-6);

        // Campus landmark match
        let lm_hits = search_place("田径场", "", &landmarks, &favs, false);
        assert!(!lm_hits.is_empty());
        assert_eq!(lm_hits[0].source, "landmark");

        // Favorite match
        let fav_hits = search_place("北门打卡", "", &landmarks, &favs, false);
        assert_eq!(fav_hits.len(), 1);
        assert_eq!(fav_hits[0].source, "favorite");

        // Offline China region match ("江夏区" & "湖北 武汉 江夏")
        let reg_hits = search_place("江夏区", "", &[], &[], false);
        assert!(!reg_hits.is_empty());
        assert_eq!(reg_hits[0].source, "region");
        assert_eq!(reg_hits[0].name, "江夏区");
        assert!(reg_hits[0].address.contains("武汉"));

        let combo_hits = search_place("湖北-武汉-江夏", "", &[], &[], false);
        assert!(!combo_hits.is_empty());
        assert_eq!(combo_hits[0].name, "江夏区");

        // Windows proxy parser check
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:10808"),
            Some("http://127.0.0.1:10808".to_string())
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891"),
            Some("http://127.0.0.1:7891".to_string())
        );
    }
}
