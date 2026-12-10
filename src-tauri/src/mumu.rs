//! MuMu Player 12 / ADB device discovery, screenshot capture, input injection, and mock GPS bridge.

use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const DEFAULT_GATEWAY_PORT: u16 = 24576;
pub const MIN_CADENCE_SPM: f64 = 45.0;
pub const MAX_CADENCE_SPM: f64 = 84.0;
pub const SHAKE_PER_HUMAN_STEP_RATIO: f64 = 0.45;
pub const MIN_SHAKE_INTERVAL_S: f64 = 0.70;
pub const DEFAULT_START_LAT: f64 = 39.904200;

const EARTH_A: f64 = 6378245.0;
const EARTH_EE: f64 = 0.00669342162296594323;
const X_PI: f64 = PI * 3000.0 / 180.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MumuInstanceInfo {
    pub index: u32,
    pub name: String,
    pub android_version: String,
    pub is_process_started: bool,
    pub is_android_started: bool,
    pub adb_host_ip: String,
    pub adb_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MumuDiscovery {
    pub manager: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub vm_index: u32,
    pub instances: Vec<MumuInstanceInfo>,
    pub selected: Option<MumuInstanceInfo>,
}

// ---------- Hidden Windows Command Helper ----------

pub(crate) fn hidden_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub(crate) fn hidden_program(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn decode_output(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

// ---------- Local Geodesic Coordinate Helpers (self-contained) ----------

fn out_of_china(lon: f64, lat: f64) -> bool {
    !(73.66 < lon && lon < 135.05 && 3.86 < lat && lat < 53.55)
}

fn transform_lat(lon: f64, lat: f64) -> f64 {
    let mut r = -100.0 + 2.0 * lon + 3.0 * lat + 0.2 * lat * lat + 0.1 * lon * lat
        + 0.2 * lon.abs().sqrt();
    r += (20.0 * (6.0 * lon * PI).sin() + 20.0 * (2.0 * lon * PI).sin()) * 2.0 / 3.0;
    r += (20.0 * (lat * PI).sin() + 40.0 * (lat / 3.0 * PI).sin()) * 2.0 / 3.0;
    r += (160.0 * (lat / 12.0 * PI).sin() + 320.0 * (lat * PI / 30.0).sin()) * 2.0 / 3.0;
    r
}

fn transform_lon(lon: f64, lat: f64) -> f64 {
    let mut r = 300.0 + lon + 2.0 * lat + 0.1 * lon * lon + 0.1 * lon * lat
        + 0.1 * lon.abs().sqrt();
    r += (20.0 * (6.0 * lon * PI).sin() + 20.0 * (2.0 * lon * PI).sin()) * 2.0 / 3.0;
    r += (20.0 * (lon * PI).sin() + 40.0 * (lon / 3.0 * PI).sin()) * 2.0 / 3.0;
    r += (150.0 * (lon / 12.0 * PI).sin() + 300.0 * (lon / 30.0 * PI).sin()) * 2.0 / 3.0;
    r
}

pub fn wgs84_to_gcj02(lon: f64, lat: f64) -> (f64, f64) {
    if out_of_china(lon, lat) {
        return (lon, lat);
    }
    let mut dlat = transform_lat(lon - 105.0, lat - 35.0);
    let mut dlng = transform_lon(lon - 105.0, lat - 35.0);
    let radlat = lat / 180.0 * PI;
    let mut magic = radlat.sin();
    magic = 1.0 - EARTH_EE * magic * magic;
    let sqrtmagic = magic.sqrt();
    dlat = (dlat * 180.0) / ((EARTH_A * (1.0 - EARTH_EE)) / (magic * sqrtmagic) * PI);
    dlng = (dlng * 180.0) / (EARTH_A / sqrtmagic * radlat.cos() * PI);
    (lon + dlng, lat + dlat)
}

pub fn gcj02_to_bd09(lon: f64, lat: f64) -> (f64, f64) {
    let z = (lon * lon + lat * lat).sqrt() + 0.00002 * (lat * X_PI).sin();
    let theta = lat.atan2(lon) + 0.000003 * (lon * X_PI).cos();
    (z * theta.cos() + 0.0065, z * theta.sin() + 0.006)
}

pub fn wgs84_to_bd09(lon: f64, lat: f64) -> (f64, f64) {
    let (glon, glat) = wgs84_to_gcj02(lon, lat);
    gcj02_to_bd09(glon, glat)
}

pub fn meters_per_degree(lat: f64) -> (f64, f64) {
    let r = lat.to_radians();
    let mlat = 111132.92 - 559.82 * (2.0 * r).cos() + 1.175 * (4.0 * r).cos();
    let mlon = 111412.84 * r.cos() - 93.5 * (3.0 * r).cos();
    (mlat, mlon)
}

// ---------- Discovery & JSON Parsing ----------

fn mumu_root_from_path(path: &Path) -> Option<PathBuf> {
    let mut cur = if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    for _ in 0..4 {
        if cur.is_dir() {
            let has_marker = ["nx_main", "shell", "vms", "nx_device", "MuMuManager.exe"]
                .iter()
                .any(|sub| cur.join(sub).exists());
            if has_marker {
                if let Some(name) = cur.file_name().and_then(|n| n.to_str()) {
                    if name.eq_ignore_ascii_case("nx_main") || name.eq_ignore_ascii_case("shell") {
                        if let Some(parent) = cur.parent() {
                            if parent.is_dir() {
                                return Some(parent.to_path_buf());
                            }
                        }
                    }
                }
                return Some(cur);
            }
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

fn registry_mumu_roots() -> Vec<PathBuf> {
    #[cfg(not(windows))]
    {
        Vec::new()
    }
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        let keys = [
            r"HKLM\SOFTWARE\Netease\MuMuPlayer",
            r"HKLM\SOFTWARE\WOW6432Node\Netease\MuMuPlayer",
            r"HKCU\SOFTWARE\Netease\MuMuPlayer",
            r"HKLM\SOFTWARE\Netease\MuMuPlayer-12.0",
            r"HKLM\SOFTWARE\WOW6432Node\Netease\MuMuPlayer-12.0",
            r"HKCU\SOFTWARE\Netease\MuMuPlayer-12.0",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
            r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
        ];
        for key in keys {
            if let Ok(output) = hidden_program("reg").args(["query", key]).output() {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    for line in text.lines() {
                        let trimmed = line.trim();
                        for vname in ["InstallDir", "InstallLocation", "DisplayIcon", "UninstallString"] {
                            if trimmed.starts_with(vname) {
                                if let Some(pos) = trimmed.find("REG_SZ") {
                                    let raw = trimmed[pos + 6..].trim();
                                    let cleaned = raw.trim_matches('"').split(',').next().unwrap_or("").trim().trim_matches('"');
                                    if !cleaned.is_empty() {
                                        let p = PathBuf::from(cleaned);
                                        if let Some(root) = mumu_root_from_path(&p) {
                                            out.push(root);
                                        } else if p.is_dir() {
                                            out.push(p);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

pub fn candidate_mumu_roots() -> Vec<PathBuf> {
    let mut raw_roots: Vec<PathBuf> = Vec::new();

    if let Ok(env_home) = std::env::var("MUMU_HOME") {
        if !env_home.trim().is_empty() {
            let p = PathBuf::from(env_home.trim());
            raw_roots.push(p.clone());
            if let Some(r) = mumu_root_from_path(&p) {
                raw_roots.push(r);
            }
        }
    }

    if let Ok(env_mgr) = std::env::var("MUMU_MANAGER") {
        if !env_mgr.trim().is_empty() {
            let p = PathBuf::from(env_mgr.trim());
            if let Some(r) = mumu_root_from_path(&p) {
                raw_roots.push(r);
            }
        }
    }

    raw_roots.extend(registry_mumu_roots());

    let drives = ["C:", "D:", "E:", "F:", "G:"];
    let subs = [
        r"\Program Files\NetEase\MuMu",
        r"\Program Files\Netease\MuMuPlayer-12.0",
        r"\Program Files\Netease\MuMu Player 12",
        r"\Program Files\MuMuPlayer-12.0",
        r"\Program Files (x86)\Netease\MuMuPlayer-12.0",
        r"\Program Files (x86)\NetEase\MuMu",
        r"\MuMuPlayer-12.0",
        r"\MuMu Player 12",
        r"\Netease\MuMu",
        r"\Netease\MuMuPlayer-12.0",
        r"\MuMu",
    ];
    for drive in drives {
        for sub in subs {
            raw_roots.push(PathBuf::from(format!("{drive}{sub}")));
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in raw_roots {
        if r.is_dir() {
            let key = r.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                out.push(r);
            }
        }
    }
    out
}

fn find_manager(roots: &[PathBuf]) -> Option<PathBuf> {
    if let Ok(env_mgr) = std::env::var("MUMU_MANAGER") {
        let p = PathBuf::from(env_mgr.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let rels = [
        Path::new("nx_main").join("MuMuManager.exe"),
        Path::new("shell").join("MuMuManager.exe"),
        PathBuf::from("MuMuManager.exe"),
    ];
    for root in roots {
        for rel in &rels {
            let cand = root.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn find_adb(roots: &[PathBuf]) -> Option<PathBuf> {
    for var in ["MUMU_ADB", "ADB_PATH"] {
        if let Ok(env_adb) = std::env::var(var) {
            let p = PathBuf::from(env_adb.trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for root in roots {
        for rel in [
            Path::new("nx_main").join("adb.exe"),
            Path::new("shell").join("adb.exe"),
            PathBuf::from("adb.exe"),
        ] {
            let cand = root.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
        // Check nx_device/<ver>/shell/adb.exe
        let nx_device = root.join("nx_device");
        if nx_device.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&nx_device) {
                let mut subdirs: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                subdirs.sort();
                subdirs.reverse();
                for sub in subdirs {
                    let cand = sub.join("shell").join("adb.exe");
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin in ["adb.exe", "adb"] {
                let cand = dir.join(bin);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn json_u32(val: Option<&serde_json::Value>) -> Option<u32> {
    let v = val?;
    if let Some(n) = v.as_u64() {
        return u32::try_from(n).ok();
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u32>().ok();
    }
    None
}

fn json_u16(val: Option<&serde_json::Value>) -> Option<u16> {
    let v = val?;
    if let Some(n) = v.as_u64() {
        return u16::try_from(n).ok();
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u16>().ok();
    }
    None
}

fn json_bool(val: Option<&serde_json::Value>) -> bool {
    let Some(v) = val else {
        return false;
    };
    if let Some(b) = v.as_bool() {
        return b;
    }
    if let Some(n) = v.as_u64() {
        return n != 0;
    }
    if let Some(s) = v.as_str() {
        let lower = s.trim().to_ascii_lowercase();
        return lower == "true" || lower == "1";
    }
    false
}

fn parse_instance_value(val: &serde_json::Value) -> Option<MumuInstanceInfo> {
    let obj = val.as_object()?;
    let index = json_u32(obj.get("index"))?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("实例 #{index}"));
    let android_version = obj
        .get("android_version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let is_process_started = json_bool(obj.get("is_process_started"));
    let is_android_started = json_bool(obj.get("is_android_started"));
    let adb_host_ip = obj
        .get("adb_host_ip")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string();
    let adb_port = json_u16(obj.get("adb_port")).unwrap_or(0);
    Some(MumuInstanceInfo {
        index,
        name,
        android_version,
        is_process_started,
        is_android_started,
        adb_host_ip,
        adb_port,
    })
}

pub fn parse_mumu_instances_json(raw: &str) -> Vec<MumuInstanceInfo> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let parsed: Option<serde_json::Value> = serde_json::from_str(trimmed).ok().or_else(|| {
        for (idx, ch) in trimmed.char_indices() {
            if ch == '{' || ch == '[' {
                if let Ok(v) = serde_json::from_str(&trimmed[idx..]) {
                    return Some(v);
                }
            }
        }
        None
    });

    let Some(val) = parsed else {
        return Vec::new();
    };

    let mut out = Vec::new();
    match &val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                if let Some(info) = parse_instance_value(item) {
                    out.push(info);
                }
            }
        }
        serde_json::Value::Object(map) => {
            if map.contains_key("index") {
                if let Some(info) = parse_instance_value(&val) {
                    out.push(info);
                }
            } else {
                for item in map.values() {
                    if let Some(info) = parse_instance_value(item) {
                        out.push(info);
                    }
                }
            }
        }
        _ => {}
    }

    out.sort_by_key(|x| x.index);
    out
}

pub fn select_preferred_instance(
    instances: &[MumuInstanceInfo],
    prefer_android_version: &str,
    explicit_vm_index: Option<u32>,
) -> Option<MumuInstanceInfo> {
    if let Some(idx) = explicit_vm_index {
        return instances.iter().find(|i| i.index == idx).cloned();
    }
    let prefer = prefer_android_version.trim();
    if !prefer.is_empty() {
        let mut preferred: Vec<&MumuInstanceInfo> = instances
            .iter()
            .filter(|i| i.android_version.starts_with(prefer))
            .collect();
        if !preferred.is_empty() {
            preferred.sort_by_key(|i| (!i.is_android_started, !i.is_process_started, i.index));
            return preferred.first().copied().cloned();
        }
    }
    let mut fallback: Vec<&MumuInstanceInfo> = instances.iter().collect();
    fallback.sort_by_key(|i| (!i.is_android_started, !i.is_process_started, i.index));
    fallback.first().copied().cloned()
}

pub fn discover_mumu(prefer_android_version: &str) -> MumuDiscovery {
    let explicit_env = std::env::var("MUMU_VM_INDEX")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());

    let roots = candidate_mumu_roots();
    let manager = find_manager(&roots);

    let mut search_roots = Vec::new();
    if let Some(ref mgr) = manager {
        if let Some(root) = mumu_root_from_path(mgr) {
            search_roots.push(root);
        }
    }
    search_roots.extend(roots);
    let adb = find_adb(&search_roots);

    let mut instances = Vec::new();
    if let Some(ref mgr) = manager {
        if let Ok(output) = hidden_command(mgr).args(["info", "-v", "all"]).output() {
            let (stdout, _) = decode_output(&output);
            instances = parse_mumu_instances_json(&stdout);
        }
    }

    let selected = select_preferred_instance(&instances, prefer_android_version, explicit_env);
    let vm_index = selected
        .as_ref()
        .map(|s| s.index)
        .or(explicit_env)
        .unwrap_or(0);

    MumuDiscovery {
        manager,
        adb,
        vm_index,
        instances,
        selected,
    }
}

// ---------- MumuClient ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MumuClient {
    pub vm_index: u32,
    pub manager_path: Option<PathBuf>,
    pub adb_path: Option<PathBuf>,
    pub serial: String,
    pub mumu_coord: String,
    pub offset_north_m: f64,
    pub offset_east_m: f64,
}

impl MumuClient {
    pub fn from_discovery(disc: &MumuDiscovery) -> Self {
        let serial = disc
            .selected
            .as_ref()
            .filter(|s| s.adb_port > 0)
            .map(|s| format!("{}:{}", s.adb_host_ip, s.adb_port))
            .unwrap_or_else(|| format!("127.0.0.1:{}", 16384 + disc.vm_index * 32));
        Self {
            vm_index: disc.vm_index,
            manager_path: disc.manager.clone(),
            adb_path: disc.adb.clone(),
            serial,
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        }
    }

    pub fn discover_default() -> Self {
        let disc = discover_mumu("12");
        Self::from_discovery(&disc)
    }

    pub fn with_coord(mut self, coord: &str) -> Result<Self, String> {
        let normalized = coord.trim().to_ascii_lowercase();
        if !matches!(normalized.as_str(), "bd09" | "gcj02" | "wgs84") {
            return Err(format!("不支持的模拟器坐标系：{coord}（可选 bd09 / gcj02 / wgs84）"));
        }
        self.mumu_coord = normalized;
        Ok(self)
    }

    pub fn set_offset_meters(&mut self, north_m: f64, east_m: f64) {
        self.offset_north_m = north_m;
        self.offset_east_m = east_m;
    }

    /// Converts WGS-84 input (applying north/east meter offsets first) to the configured MuMu coordinate system.
    /// Returns `(lat_out, lon_out)`.
    pub fn convert_wgs84_for_mumu(&self, lat: f64, lon: f64) -> Result<(f64, f64), String> {
        let (mlat, mlon) = meters_per_degree(lat);
        let adj_lat = lat + self.offset_north_m / mlat;
        let adj_lon = lon + self.offset_east_m / mlon;
        match self.mumu_coord.as_str() {
            "bd09" => {
                let (out_lon, out_lat) = wgs84_to_bd09(adj_lon, adj_lat);
                Ok((out_lat, out_lon))
            }
            "gcj02" => {
                let (out_lon, out_lat) = wgs84_to_gcj02(adj_lon, adj_lat);
                Ok((out_lat, out_lon))
            }
            "wgs84" => Ok((adj_lat, adj_lon)),
            other => Err(format!("不支持的模拟器坐标系：{other}")),
        }
    }

    fn require_manager(&self) -> Result<&Path, String> {
        self.manager_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| "未找到 MuMuManager.exe，请确认已安装 MuMu 模拟器".to_string())
    }

    fn require_adb(&self) -> Result<&Path, String> {
        self.adb_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| "未找到 adb.exe".to_string())
    }

    fn run_manager(&self, args: &[&str]) -> Result<String, String> {
        let mgr = self.require_manager()?;
        let output = hidden_command(mgr)
            .args(args)
            .output()
            .map_err(|e| format!("执行 MuMuManager 失败: {e}"))?;
        let (stdout, stderr) = decode_output(&output);
        if !output.status.success() {
            let msg = format!("{stdout}{stderr}").trim().to_string();
            return Err(format!("MuMuManager 返回错误: {msg}"));
        }
        Ok(stdout)
    }

    pub fn connect_adb(&mut self) -> Result<String, String> {
        let adb = self.require_adb()?.to_path_buf();
        let mut target_serial = format!("127.0.0.1:{}", 16384 + self.vm_index * 32);

        if let Some(ref mgr) = self.manager_path {
            if mgr.is_file() {
                if let Ok(output) = hidden_command(mgr)
                    .args(["info", "-v", &self.vm_index.to_string()])
                    .output()
                {
                    let (stdout, _) = decode_output(&output);
                    let parsed = parse_mumu_instances_json(&stdout);
                    if let Some(inst) = parsed.into_iter().find(|i| i.index == self.vm_index) {
                        if inst.adb_port == 0 {
                            return Err(format!(
                                "MuMu 实例 #{} 尚未启动或未分配 ADB 端口",
                                self.vm_index
                            ));
                        }
                        target_serial = format!("{}:{}", inst.adb_host_ip, inst.adb_port);
                    }
                }
            }
        }

        let conn_out = hidden_command(&adb)
            .args(["connect", &target_serial])
            .output()
            .map_err(|e| format!("执行 adb connect 失败: {e}"))?;
        let (conn_stdout, conn_stderr) = decode_output(&conn_out);
        if !conn_out.status.success() {
            return Err(format!(
                "adb connect {} 失败: {}",
                target_serial,
                format!("{conn_stdout}{conn_stderr}").trim()
            ));
        }

        let devs_out = hidden_command(&adb)
            .args(["devices"])
            .output()
            .map_err(|e| format!("执行 adb devices 失败: {e}"))?;
        let (devs_stdout, _) = decode_output(&devs_out);
        let online = devs_stdout.lines().any(|line| {
            let mut parts = line.split_whitespace();
            matches!((parts.next(), parts.next()), (Some(s), Some("device")) if s == target_serial)
        });
        if !online {
            return Err(format!("ADB 设备 {target_serial} 未就绪（offline 或未连接）"));
        }
        self.serial = target_serial.clone();
        Ok(target_serial)
    }

    pub fn adb_shell(&self, args: &[&str]) -> Result<String, String> {
        let adb = self.require_adb()?;
        let run_once = || -> Result<Output, String> {
            hidden_command(adb)
                .arg("-s")
                .arg(&self.serial)
                .arg("shell")
                .args(args)
                .output()
                .map_err(|e| format!("执行 adb shell 失败: {e}"))
        };

        let mut out = run_once()?;
        let (mut stdout, mut stderr) = decode_output(&out);
        let combined_lower = format!("{stdout}{stderr}").to_ascii_lowercase();
        if !out.status.success()
            && (combined_lower.contains("not found")
                || combined_lower.contains("offline")
                || combined_lower.contains("closed")
                || combined_lower.contains("cannot connect"))
        {
            let _ = hidden_command(adb).args(["disconnect", &self.serial]).output();
            let _ = hidden_command(adb).args(["connect", &self.serial]).output();
            out = run_once()?;
            (stdout, stderr) = decode_output(&out);
        }

        if !out.status.success() {
            let err_msg = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(format!("模拟器 ADB 命令失败：{err_msg}"));
        }
        Ok(stdout.trim().to_string())
    }

    pub fn screencap_png(&self) -> Result<Vec<u8>, String> {
        let adb = self.require_adb()?;
        let run_cap = || -> Result<Output, String> {
            hidden_command(adb)
                .args(["-s", &self.serial, "exec-out", "screencap", "-p"])
                .output()
                .map_err(|e| format!("执行 adb screencap 失败: {e}"))
        };

        let mut out = run_cap()?;
        if !out.status.success() || out.stdout.len() < 8 {
            let _ = hidden_command(adb).args(["connect", &self.serial]).output();
            out = run_cap()?;
        }
        if !out.status.success() || out.stdout.is_empty() {
            let (_, stderr) = decode_output(&out);
            return Err(format!("截图失败: {}", stderr.trim()));
        }
        Ok(out.stdout)
    }

    pub fn set_wgs84(&self, lat: f64, lon: f64) -> Result<(), String> {
        let (out_lat, out_lon) = self.convert_wgs84_for_mumu(lat, lon)?;
        let idx_str = self.vm_index.to_string();
        let coords = format!("{out_lon:.7},{out_lat:.7}");
        let sim_res = self.run_manager(&[
            "simulation",
            "-v",
            &idx_str,
            "-c",
            "location",
            "-l",
            &coords,
        ]);
        if sim_res.is_ok() {
            return Ok(());
        }
        let lon_str = format!("{out_lon:.7}");
        let lat_str = format!("{out_lat:.7}");
        self.run_manager(&[
            "control",
            "-v",
            &idx_str,
            "tool",
            "location",
            "--longitude",
            &lon_str,
            "--latitude",
            &lat_str,
        ])
        .map(|_| ())
        .or(sim_res.map(|_| ()))
    }

    pub fn shake(&self) -> Result<(), String> {
        let idx_str = self.vm_index.to_string();
        let sim_res = self.run_manager(&["simulation", "-v", &idx_str, "-c", "shake"]);
        if sim_res.is_ok() {
            return Ok(());
        }
        self.run_manager(&["control", "-v", &idx_str, "tool", "func", "--name", "shake"])
            .map(|_| ())
            .or(sim_res.map(|_| ()))
    }

    pub fn location_enabled(&self) -> Result<bool, String> {
        if let Ok(ans) = self.adb_shell(&["cmd", "location", "is-location-enabled"]) {
            let lower = ans.trim().to_ascii_lowercase();
            if lower == "true" {
                return Ok(true);
            }
            if lower == "false" {
                return Ok(false);
            }
        }
        let mode = self.adb_shell(&["settings", "get", "secure", "location_mode"])?;
        match mode.trim() {
            "0" => Ok(false),
            "1" | "2" | "3" => Ok(true),
            _ => Err("无法读取位置开关状态，请检查所选系统镜像的定位服务".to_string()),
        }
    }

    pub fn ensure_gps_enabled(&self) -> Result<(), String> {
        let _ = self.adb_shell(&["cmd", "location", "set-location-enabled", "true"]);
        if self.location_enabled().ok() == Some(true) {
            return Ok(());
        }
        self.adb_shell(&["settings", "put", "secure", "location_mode", "3"])?;
        if self.location_enabled()? {
            Ok(())
        } else {
            Err("GPS 开关未成功开启，请检查模拟器的位置设置".to_string())
        }
    }

    pub fn gps_status(&self) -> Result<Option<(f64, f64)>, String> {
        let dump = self.adb_shell(&["dumpsys", "location"])?;
        Ok(parse_gps_location_from_dumpsys(&dump))
    }
}

pub fn parse_gps_location_from_dumpsys(dump: &str) -> Option<(f64, f64)> {
    // Isolate `gps provider:` block so passive provider cache never leaks through.
    let mut section = dump;
    let lines: Vec<&str> = dump.lines().collect();
    if let Some((start_idx, start_line)) = lines
        .iter()
        .enumerate()
        .find(|(_, l)| l.trim_start().eq_ignore_ascii_case("gps provider:"))
    {
        let indent = start_line.len() - start_line.trim_start().len();
        let mut end_idx = lines.len();
        for (i, line) in lines.iter().enumerate().skip(start_idx + 1) {
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            let cur_indent = line.len() - trimmed.len();
            if cur_indent <= indent {
                end_idx = i;
                break;
            }
        }
        let block = lines[start_idx + 1..end_idx].join("\n");
        return extract_location_gps(&block);
    }
    if lines.iter().any(|l| {
        let t = l.trim_start().to_ascii_lowercase();
        t.ends_with("provider:") && !t.starts_with("gps")
    }) {
        section = "";
    }
    extract_location_gps(section)
}

fn extract_location_gps(text: &str) -> Option<(f64, f64)> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("location[gps") {
            let rest = line[pos + "location[gps".len()..].trim_start();
            let mut parts = rest.split(|c: char| c == ',' || c == ' ' || c == ']');
            let lat_s = parts.find(|s| !s.is_empty())?;
            let lon_s = parts.find(|s| !s.is_empty())?;
            if let (Ok(lat), Ok(lon)) = (lat_s.parse::<f64>(), lon_s.parse::<f64>()) {
                if lat.is_finite() && lon.is_finite() {
                    return Some((lat, lon));
                }
            }
        }
    }
    None
}

// ---------- StepFeeder ----------

pub struct StepFeeder {
    active: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    cadence_spm: Arc<Mutex<f64>>,
    steps_counter: Arc<AtomicU64>,
    client: MumuClient,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl StepFeeder {
    pub fn new(client: MumuClient, cadence_spm: f64) -> Self {
        let clamped = clamp_cadence(cadence_spm);
        Self {
            active: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            cadence_spm: Arc::new(Mutex::new(clamped)),
            steps_counter: Arc::new(AtomicU64::new(0)),
            client,
            handle: Mutex::new(None),
        }
    }

    pub fn start(&self) {
        let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            self.active.store(true, Ordering::SeqCst);
            return;
        }
        self.stop_flag.store(false, Ordering::SeqCst);
        self.active.store(true, Ordering::SeqCst);

        let active = Arc::clone(&self.active);
        let stop_flag = Arc::clone(&self.stop_flag);
        let cadence_spm = Arc::clone(&self.cadence_spm);
        let steps_counter = Arc::clone(&self.steps_counter);
        let client = self.client.clone();

        let h = thread::Builder::new()
            .name("mumu-step-feeder".to_string())
            .spawn(move || {
                let mut rng = rand::thread_rng();
                let mut next_at = Instant::now();
                let mut ar_jitter: f64 = 0.0;
                while !stop_flag.load(Ordering::SeqCst) {
                    if !active.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(50));
                        next_at = Instant::now();
                        ar_jitter = 0.0;
                        continue;
                    }
                    if client.shake().is_ok() {
                        steps_counter.fetch_add(1, Ordering::SeqCst);
                    }
                    let spm = *cadence_spm.lock().unwrap_or_else(|e| e.into_inner());
                    let base_iv = (60.0 / spm.max(1.0)).max(MIN_SHAKE_INTERVAL_S);
                    // AR(1) mean-reverting stride interval jitter (positive lag-1 autocorrelation like human gait)
                    ar_jitter = (0.65 * ar_jitter + 0.35 * rng.gen_range(-0.035..=0.035))
                        .clamp(-0.04, 0.04);
                    let jitter = 1.0 + ar_jitter;
                    let iv = Duration::from_secs_f64(base_iv * jitter);
                    next_at += iv;
                    let now = Instant::now();
                    if next_at > now {
                        let mut remaining = next_at - now;
                        while remaining > Duration::ZERO && !stop_flag.load(Ordering::SeqCst) {
                            let chunk = remaining.min(Duration::from_millis(50));
                            thread::sleep(chunk);
                            remaining = remaining.saturating_sub(chunk);
                        }
                    } else if now.duration_since(next_at) > Duration::from_millis(350) {
                        next_at = now;
                    }
                }
            })
            .ok();
        *guard = h;
    }

    pub fn pause(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.active.store(true, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
        let h = {
            let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(handle) = h {
            let _ = handle.join();
        }
    }

    pub fn set_cadence(&self, spm: f64) {
        let mut guard = self.cadence_spm.lock().unwrap_or_else(|e| e.into_inner());
        *guard = clamp_cadence(spm);
    }

    pub fn cadence(&self) -> f64 {
        *self.cadence_spm.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn steps(&self) -> u64 {
        self.steps_counter.load(Ordering::SeqCst)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst) && !self.stop_flag.load(Ordering::SeqCst)
    }
}

impl Drop for StepFeeder {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn clamp_cadence(spm: f64) -> f64 {
    if !spm.is_finite() {
        return 80.0;
    }
    spm.clamp(MIN_CADENCE_SPM, MAX_CADENCE_SPM)
}

/// Convert two-foot human cadence (e.g. `170..185 spm`) into MuMu `shake` cycles/min (`~2 steps` per shake cycle).
#[inline]
pub fn spm_to_shake_rate(human_spm: f64) -> f64 {
    if !human_spm.is_finite() {
        return 78.0;
    }
    clamp_cadence(human_spm * SHAKE_PER_HUMAN_STEP_RATIO)
}

pub fn cadence_for_speed(speed_kmh: f64) -> f64 {
    spm_to_shake_rate(128.0 + speed_kmh * 5.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_array_and_map_instances() {
        let map_json = r#"{
            "0": {"index": "0", "name": "MuMu 15", "android_version": "15.0", "is_process_started": true, "is_android_started": true, "adb_host_ip": "127.0.0.1", "adb_port": 16384},
            "1": {"index": 1, "name": "MuMu 12", "android_version": "12.0", "is_process_started": true, "is_android_started": false, "adb_host_ip": "127.0.0.1", "adb_port": 16416}
        }"#;
        let list = parse_mumu_instances_json(map_json);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].index, 0);
        assert_eq!(list[1].index, 1);
        assert_eq!(list[1].adb_port, 16416);

        let arr_json = r#"[{"index": 2, "android_version": "12.1", "is_android_started": true, "adb_port": "16448"}]"#;
        let arr = parse_mumu_instances_json(arr_json);
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].index, 2);
        assert_eq!(arr[0].adb_port, 16448);

        let single_json = r#"{"index": 0, "name": "Single", "android_version": "12.0"}"#;
        let single = parse_mumu_instances_json(single_json);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].name, "Single");
    }

    #[test]
    fn never_picks_android15_when_android12_exists() {
        let instances = parse_mumu_instances_json(
            r#"{
                "0": {"index": 0, "name": "A15 Running", "android_version": "15.0", "is_process_started": true, "is_android_started": true, "adb_port": 16384},
                "1": {"index": 1, "name": "A12 Stopped", "android_version": "12.0", "is_process_started": false, "is_android_started": false, "adb_port": 16416},
                "2": {"index": 2, "name": "A12 Running", "android_version": "12.0", "is_process_started": true, "is_android_started": true, "adb_port": 16448}
            }"#,
        );
        let picked = select_preferred_instance(&instances, "12", None).expect("must select A12");
        assert_eq!(picked.index, 2);
        assert!(picked.android_version.starts_with("12"));

        // Even if only stopped A12 exists vs running A15, A12 still wins!
        let only_stopped_a12 = vec![instances[0].clone(), instances[1].clone()];
        let picked2 = select_preferred_instance(&only_stopped_a12, "12", None).expect("must select stopped A12");
        assert_eq!(picked2.index, 1);
    }

    #[test]
    fn convert_wgs84_applies_offset_before_coord_transform() {
        let mut client = MumuClient {
            vm_index: 0,
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 12.5,
            offset_east_m: -8.0,
        };
        let lat = 39.904200;
        let lon = 116.407400;
        let (mlat, mlon) = meters_per_degree(lat);
        let adj_lat = lat + 12.5 / mlat;
        let adj_lon = lon - 8.0 / mlon;

        let (bd_lat, bd_lon) = client.convert_wgs84_for_mumu(lat, lon).unwrap();
        let (exp_bd_lon, exp_bd_lat) = wgs84_to_bd09(adj_lon, adj_lat);
        assert!((bd_lat - exp_bd_lat).abs() < 1e-10);
        assert!((bd_lon - exp_bd_lon).abs() < 1e-10);

        client.mumu_coord = "gcj02".to_string();
        let (gcj_lat, gcj_lon) = client.convert_wgs84_for_mumu(lat, lon).unwrap();
        let (exp_gcj_lon, exp_gcj_lat) = wgs84_to_gcj02(adj_lon, adj_lat);
        assert!((gcj_lat - exp_gcj_lat).abs() < 1e-10);
        assert!((gcj_lon - exp_gcj_lon).abs() < 1e-10);

        client.mumu_coord = "wgs84".to_string();
        let (w_lat, w_lon) = client.convert_wgs84_for_mumu(lat, lon).unwrap();
        assert!((w_lat - adj_lat).abs() < 1e-10);
        assert!((w_lon - adj_lon).abs() < 1e-10);
    }

    #[test]
    fn parse_gps_dumpsys_ignores_stale_passive_provider() {
        let dump = "\
  passive provider:
    last location=Location[gps 38.000000,115.000000 hAcc=10]
  gps provider:
    last location=Location[gps 39.904200,116.407400 hAcc=5 et=+10s]
  network provider:
    last location=Location[network 31.2304,121.4737]";
        let loc = parse_gps_location_from_dumpsys(dump);
        assert_eq!(loc, Some((39.904200, 116.407400)));

        let only_passive = "\
  passive provider:
    last location=Location[gps 38.000000,115.000000 hAcc=10]";
        assert_eq!(parse_gps_location_from_dumpsys(only_passive), None);
    }

    #[test]
    fn step_feeder_cadence_and_lifecycle() {
        let client = MumuClient {
            vm_index: 0,
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        };
        let feeder = StepFeeder::new(client, 120.0);
        assert_eq!(feeder.cadence(), MAX_CADENCE_SPM);
        feeder.set_cadence(20.0);
        assert_eq!(feeder.cadence(), MIN_CADENCE_SPM);
        feeder.set_cadence(76.0);
        assert_eq!(feeder.cadence(), 76.0);
        assert!(!feeder.is_active());

        // Verify 6'40"/km (9.0 km/h -> 173 spm) vs 5'20"/km (11.25 km/h -> 184.25 spm) produce distinct un-pinned shake rates
        let slow_shake = spm_to_shake_rate(173.0);
        let fast_shake = spm_to_shake_rate(184.25);
        assert!(slow_shake > MIN_CADENCE_SPM && slow_shake < MAX_CADENCE_SPM);
        assert!(fast_shake > slow_shake && fast_shake < MAX_CADENCE_SPM);
        assert!((fast_shake - slow_shake) > 4.5);

        feeder.start();
        assert!(feeder.is_active());
        feeder.pause();
        assert!(!feeder.is_active());
        feeder.resume();
        assert!(feeder.is_active());
        feeder.stop();
        assert!(!feeder.is_active());
        assert_eq!(feeder.steps(), 0);
    }
}
