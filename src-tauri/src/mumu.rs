//! MuMu Player 12 / ADB device discovery, screenshot capture, input injection, and mock GPS bridge.

use crate::gait_waveform::{
    accel_to_mumu_gravity_deg, coupled_cadence_and_stride, GaitWaveformSynthesizer,
    DEFAULT_SAMPLE_RATE_HZ, MAX_HUMAN_CADENCE_SPM, MIN_HUMAN_CADENCE_SPM,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::f64::consts::PI;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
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

static GATEWAY_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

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
    pub gateway_port: u16,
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
    for _ in 0..5 {
        if cur.is_dir() {
            let is_install_root = cur.join("nx_main").is_dir()
                || cur.join("vms").is_dir()
                || cur.join("nx_device").is_dir()
                || cur.join("shell").join("MuMuManager.exe").is_file();
            if is_install_root {
                return Some(cur);
            }
            if cur.join("MuMuManager.exe").is_file() {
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

#[cfg(windows)]
fn running_mumu_roots() -> Vec<PathBuf> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> isize;
        fn QueryFullProcessImageNameW(
            h_process: isize,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    let targets = [
        "MuMuNxMain.exe",
        "MuMuNxDevice.exe",
        "MuMuPlayer.exe",
        "MuMuManager.exe",
    ];
    let mut out = Vec::new();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: ProcessEntry32W = zeroed();
        entry.dw_size = size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let exe_len = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let exe_name = String::from_utf16_lossy(&entry.sz_exe_file[..exe_len]);
                if targets.iter().any(|t| exe_name.eq_ignore_ascii_case(t)) {
                    let proc_h =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id);
                    if proc_h != 0 && proc_h != INVALID_HANDLE_VALUE {
                        let mut buf = vec![0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(proc_h, 0, buf.as_mut_ptr(), &mut len) != 0
                            && len > 0
                        {
                            let full = String::from_utf16_lossy(&buf[..len as usize]);
                            let p = PathBuf::from(full);
                            if let Some(root) = mumu_root_from_path(&p) {
                                out.push(root);
                            }
                        }
                        let _ = CloseHandle(proc_h);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    let _ = std::ptr::null::<c_void>();
    out
}

#[cfg(not(windows))]
fn running_mumu_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
fn extract_reg_path_candidate(raw: &str, out: &mut Vec<PathBuf>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let cleaned = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split(',').next().unwrap_or("").trim()
    };
    let cleaned = cleaned.trim().trim_matches('"');
    if cleaned.is_empty() {
        return;
    }
    let p = PathBuf::from(cleaned);
    if let Some(root) = mumu_root_from_path(&p) {
        out.push(root);
    } else if p.is_dir() {
        out.push(p);
    }
}

fn registry_mumu_roots() -> Vec<PathBuf> {
    #[cfg(not(windows))]
    {
        Vec::new()
    }
    #[cfg(windows)]
    {
        use std::ptr;

        const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
        const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
        const KEY_READ: u32 = 0x0002_0019;
        const KEY_WOW64_64KEY: u32 = 0x0100;
        const RRF_RT_REG_SZ_OR_EXPAND: u32 = 0x0000_0006;

        #[link(name = "advapi32")]
        extern "system" {
            fn RegOpenKeyExW(
                h_key: isize,
                lp_sub_key: *const u16,
                ul_options: u32,
                sam_desired: u32,
                phk_result: *mut isize,
            ) -> i32;
            fn RegGetValueW(
                h_key: isize,
                lp_sub_key: *const u16,
                lp_value: *const u16,
                dw_flags: u32,
                pdw_type: *mut u32,
                pv_data: *mut u8,
                pcb_data: *mut u32,
            ) -> i32;
            fn RegCloseKey(h_key: isize) -> i32;
        }

        let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };

        let keys: &[(isize, &str)] = &[
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Netease\MuMuPlayer"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Netease\MuMuPlayer"),
            (HKEY_CURRENT_USER, r"SOFTWARE\Netease\MuMuPlayer"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Netease\MuMuPlayer-12.0"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Netease\MuMuPlayer-12.0"),
            (HKEY_CURRENT_USER, r"SOFTWARE\Netease\MuMuPlayer-12.0"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Netease\MuMuPlayer-5.0"),
            (HKEY_CURRENT_USER, r"SOFTWARE\Netease\MuMuPlayer-5.0"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Netease\MuMuPlayerGlobal-12.0"),
            (HKEY_CURRENT_USER, r"SOFTWARE\Netease\MuMuPlayerGlobal-12.0"),
            (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
            ),
            (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
            ),
            (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-5.0",
            ),
            (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
            ),
            (
                HKEY_CURRENT_USER,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer-12.0",
            ),
            (
                HKEY_CURRENT_USER,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
            ),
        ];
        let value_names = ["InstallDir", "InstallLocation", "DisplayIcon", "UninstallString"];
        let mut out = Vec::new();

        unsafe {
            for &(hive, subkey) in keys {
                let sub_w = to_wide(subkey);
                let mut hkey: isize = 0;
                if RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut hkey)
                    != 0
                    && RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0
                {
                    continue;
                }
                for vname in value_names {
                    let val_w = to_wide(vname);
                    let mut cb_data: u32 = 0;
                    let status = RegGetValueW(
                        hkey,
                        ptr::null(),
                        val_w.as_ptr(),
                        RRF_RT_REG_SZ_OR_EXPAND,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        &mut cb_data,
                    );
                    if status == 0 && cb_data >= 2 && cb_data <= 65_536 {
                        let mut buf = vec![0u16; (cb_data as usize + 1) / 2];
                        let mut actual_bytes = (buf.len() * 2) as u32;
                        if RegGetValueW(
                            hkey,
                            ptr::null(),
                            val_w.as_ptr(),
                            RRF_RT_REG_SZ_OR_EXPAND,
                            ptr::null_mut(),
                            buf.as_mut_ptr() as *mut u8,
                            &mut actual_bytes,
                        ) == 0
                        {
                            let wide_len = (actual_bytes as usize / 2).min(buf.len());
                            let raw = String::from_utf16_lossy(&buf[..wide_len])
                                .trim_end_matches('\0')
                                .to_string();
                            extract_reg_path_candidate(&raw, &mut out);
                        }
                    }
                }
                let _ = RegCloseKey(hkey);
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

    raw_roots.extend(running_mumu_roots());
    raw_roots.extend(registry_mumu_roots());

    let drives = ["C:", "D:", "F:", "G:"];
    let subs = [
        r"\Program Files\NetEase\MuMu",
        r"\Program Files\Netease\MuMuPlayer-12.0",
        r"\Program Files\Netease\MuMuPlayer",
        r"\Program Files\Netease\MuMuPlayer-5.0",
        r"\Program Files\Netease\MuMu Player 12",
        r"\Program Files\MuMuPlayer-12.0",
        r"\Program Files (x86)\Netease\MuMuPlayer-12.0",
        r"\Program Files (x86)\NetEase\MuMu",
        r"\MuMuPlayer-12.0",
        r"\MuMu Player 12",
        r"\Netease\MuMu",
        r"\Netease\MuMuPlayer",
        r"\Netease\MuMuPlayer-12.0",
        r"\MuMu",
    ];
    for drive in drives {
        for sub in subs {
            raw_roots.push(PathBuf::from(format!("{drive}{sub}")));
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            let base = PathBuf::from(local_app.trim());
            raw_roots.push(base.join("Netease").join("MuMuPlayer-12.0"));
            raw_roots.push(base.join("Netease").join("MuMu"));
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

pub fn parse_gateway_port_from_vm_config(raw: &str) -> Option<u16> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let port = json_u16(val.pointer("/vm/nat/port_forward/gateway/host_port"))?;
    if port > 0 {
        Some(port)
    } else {
        None
    }
}

pub fn discover_gateway_port(roots: &[PathBuf], vm_index: u32) -> u16 {
    if let Ok(env_port) = std::env::var("MUMU_GATEWAY_PORT") {
        if let Ok(p) = env_port.trim().parse::<u16>() {
            if p > 0 {
                return p;
            }
        }
    }
    let suffix = format!("-{vm_index}");
    for root in roots {
        let vms_dir = root.join("vms");
        if !vms_dir.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&vms_dir) {
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map_or(false, |name| name.ends_with(&suffix))
                })
                .collect();
            dirs.sort();
            for vm_dir in dirs {
                let cfg_path = vm_dir.join("configs").join("vm_config.json");
                if cfg_path.is_file() {
                    if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
                        if let Some(port) = parse_gateway_port_from_vm_config(&raw) {
                            return port;
                        }
                    }
                }
            }
        }
    }
    DEFAULT_GATEWAY_PORT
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
    let gateway_port = discover_gateway_port(&search_roots, vm_index);

    MumuDiscovery {
        manager,
        adb,
        vm_index,
        gateway_port,
        instances,
        selected,
    }
}

// ---------- Local HTTP Gateway Helper (Pure Sync, Zero Tokio, Zero Proxy) ----------

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

fn check_gateway_json_errcode(body: &str, context: &str) -> Result<serde_json::Value, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("{context} 响应非 JSON: {e}"))?;
    if let Some(errcode) = val.get("errcode").and_then(|v| v.as_i64()) {
        if errcode != 0 {
            let msg = val
                .get("errmsg")
                .or_else(|| val.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            return Err(format!("{context} 返回错误 errcode={errcode} {msg}").trim().to_string());
        }
    }
    Ok(val)
}

pub(crate) fn post_gateway_window_at(
    port: u16,
    action: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    post_gateway_window_at_with_timeout(port, action, params, Duration::from_millis(1200))
}

pub(crate) fn post_gateway_window_at_with_timeout(
    port: u16,
    action: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    if port == 0 {
        return Err("网关端口无效 (0)".to_string());
    }
    let seq = GATEWAY_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let payload = serde_json::json!({
        "id": seq.to_string(),
        "action": action,
        "params": params,
    });
    let body_bytes =
        serde_json::to_vec(&payload).map_err(|e| format!("序列化网关请求失败: {e}"))?;

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("连接 MuMu 网关 127.0.0.1:{port} 失败: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let header = format!(
        "POST /player/window HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(&body_bytes))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送 MuMu 网关请求失败: {e}"))?;

    let mut raw = Vec::with_capacity(512);
    let mut tmp = [0u8; 2048];
    let mut header_end: Option<(usize, usize)> = None;
    let mut content_length: Option<usize> = None;

    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some((h_end, b_start)) = find_header_end(&raw) {
                        header_end = Some((h_end, b_start));
                        let head_str = String::from_utf8_lossy(&raw[..h_end]);
                        for line in head_str.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = v.trim().parse::<usize>().ok();
                                }
                            }
                        }
                    }
                }
                if let (Some((_, b_start)), Some(cl)) = (header_end, content_length) {
                    if raw.len().saturating_sub(b_start) >= cl {
                        break;
                    }
                }
                if raw.len() > 256 * 1024 {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                if let (Some((_, b_start)), Some(cl)) = (header_end, content_length) {
                    if raw.len().saturating_sub(b_start) >= cl {
                        break;
                    }
                }
                return Err(format!("读取 MuMu 网关响应超时: {e}"));
            }
            Err(e) => return Err(format!("读取 MuMu 网关响应失败: {e}")),
        }
    }

    let (h_end, b_start) =
        header_end.ok_or_else(|| "MuMu 网关返回格式无效（缺少 HTTP 响应头）".to_string())?;
    let head_str = String::from_utf8_lossy(&raw[..h_end]);
    let status_line = head_str.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if status_code != 200 {
        return Err(format!("MuMu 网关 HTTP 状态异常: {status_line}"));
    }

    let body_slice = if let Some(cl) = content_length {
        let end = (b_start + cl).min(raw.len());
        &raw[b_start..end]
    } else {
        &raw[b_start..]
    };
    let body_str = String::from_utf8_lossy(body_slice);
    check_gateway_json_errcode(&body_str, "MuMu 网关")
}

// ---------- MumuClient ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MumuClient {
    pub vm_index: u32,
    pub gateway_port: u16,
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
            gateway_port: if disc.gateway_port > 0 {
                disc.gateway_port
            } else {
                DEFAULT_GATEWAY_PORT
            },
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

        let query_state = |serial: &str| -> Result<Option<String>, String> {
            let devs_out = hidden_command(&adb)
                .args(["devices"])
                .output()
                .map_err(|e| format!("执行 adb devices 失败: {e}"))?;
            let (devs_stdout, _) = decode_output(&devs_out);
            for line in devs_stdout.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(s), Some(st)) = (parts.next(), parts.next()) {
                    if s == serial {
                        return Ok(Some(st.to_string()));
                    }
                }
            }
            Ok(None)
        };

        // Only disconnect the exact target serial if it is currently stuck in `offline` state.
        if query_state(&target_serial)?.as_deref() == Some("offline") {
            let _ = hidden_command(&adb)
                .args(["disconnect", &target_serial])
                .output();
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

        let mut dev_state = query_state(&target_serial)?;
        if dev_state.as_deref() == Some("offline") {
            let _ = hidden_command(&adb)
                .args(["disconnect", &target_serial])
                .output();
            thread::sleep(Duration::from_millis(150));
            let _ = hidden_command(&adb)
                .args(["connect", &target_serial])
                .output();
            dev_state = query_state(&target_serial)?;
        }

        if dev_state.as_deref() != Some("device") {
            return Err(format!("ADB 设备 {target_serial} 未就绪（offline 或未连接）"));
        }
        self.serial = target_serial.clone();
        let _ = self.ensure_gps_enabled();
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
            && !self.serial.trim().is_empty()
            && (combined_lower.contains("not found")
                || combined_lower.contains("offline")
                || combined_lower.contains("closed")
                || combined_lower.contains("cannot connect"))
        {
            if combined_lower.contains("offline") {
                let _ = hidden_command(adb).args(["disconnect", &self.serial]).output();
            }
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

    pub fn post_gateway_window(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let port = if self.gateway_port > 0 {
            self.gateway_port
        } else {
            DEFAULT_GATEWAY_PORT
        };
        post_gateway_window_at(port, action, params)
    }

    pub fn post_gateway_window_fast(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let port = if self.gateway_port > 0 {
            self.gateway_port
        } else {
            DEFAULT_GATEWAY_PORT
        };
        post_gateway_window_at_with_timeout(port, action, params, Duration::from_millis(350))
    }

    /// Injects a 3-axis accelerometer sample `(ax, ay, az)` in `m/s²` over the loopback HTTP gateway.
    ///
    /// MuMu12's `/player/window` `action: "gravity"` maps `{"x", "y", "z"}` degrees onto
    /// `sensors_set_device_rotation`, so we convert `(ax, ay, az)` via `accel_to_mumu_gravity_deg`.
    pub fn set_accelerometer(&self, ax: f64, ay: f64, az: f64) -> Result<(), String> {
        let (dx, dy, dz) = accel_to_mumu_gravity_deg(ax, ay, az);
        let rx = (dx * 1000.0).round() / 1000.0;
        let ry = (dy * 1000.0).round() / 1000.0;
        let rz = (dz * 1000.0).round() / 1000.0;
        self.post_gateway_window_fast(
            "gravity",
            serde_json::json!({
                "x": rx,
                "y": ry,
                "z": rz,
            }),
        )
        .map(|_| ())
    }

    pub fn set_wgs84(&self, lat: f64, lon: f64) -> Result<(), String> {
        let (out_lat, out_lon) = self.convert_wgs84_for_mumu(lat, lon)?;
        let gw_res = self.post_gateway_window(
            "location",
            serde_json::json!({
                "address": "",
                "latitude": out_lat,
                "longitude": out_lon,
            }),
        );
        if gw_res.is_ok() {
            return Ok(());
        }

        let idx_str = self.vm_index.to_string();
        let lon_str = format!("{out_lon:.7}");
        let lat_str = format!("{out_lat:.7}");
        let mgr_res = self
            .run_manager(&[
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
            .and_then(|stdout| check_gateway_json_errcode(&stdout, "MuMuManager location").map(|_| ()));

        match (gw_res, mgr_res) {
            (_, Ok(())) => Ok(()),
            (Err(gw_err), Err(mgr_err)) => Err(format!(
                "注入定位失败（HTTP 网关: {gw_err}；命令行回退: {mgr_err}）"
            )),
            (Ok(_), Err(_)) => Ok(()),
        }
    }

    pub fn shake(&self) -> Result<(), String> {
        let gw_res = self.post_gateway_window_fast(
            "tool_click",
            serde_json::json!({ "type": "shake" }),
        );
        if gw_res.is_ok() {
            return Ok(());
        }

        let idx_str = self.vm_index.to_string();
        let mgr_res = self
            .run_manager(&["control", "-v", &idx_str, "tool", "func", "--name", "shake"])
            .and_then(|stdout| check_gateway_json_errcode(&stdout, "MuMuManager shake").map(|_| ()));

        match (gw_res, mgr_res) {
            (_, Ok(())) => Ok(()),
            (Err(gw_err), Err(mgr_err)) => Err(format!(
                "触发摇晃失败（HTTP 网关: {gw_err}；命令行回退: {mgr_err}）"
            )),
            (Ok(_), Err(_)) => Ok(()),
        }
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

fn atomic_load_f64(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Acquire))
}

fn atomic_store_f64(a: &AtomicU64, val: f64) {
    a.store(val.to_bits(), Ordering::Release);
}

pub struct StepFeeder {
    active: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    cadence_spm_bits: Arc<AtomicU64>,
    human_cadence_bits: Arc<AtomicU64>,
    speed_ms_bits: Arc<AtomicU64>,
    shake_ratio_bits: Arc<AtomicU64>,
    sample_rate_hz: u32,
    steps_counter: Arc<AtomicU64>,
    client: MumuClient,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl StepFeeder {
    pub fn new(client: MumuClient, cadence_spm: f64) -> Self {
        Self::with_sample_rate(client, cadence_spm, DEFAULT_SAMPLE_RATE_HZ)
    }

    pub fn with_sample_rate(client: MumuClient, cadence_spm: f64, sample_rate_hz: u32) -> Self {
        let clamped = clamp_cadence(cadence_spm);
        let init_human = if cadence_spm.is_finite() && cadence_spm > MAX_CADENCE_SPM {
            cadence_spm.clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
        } else {
            (clamped / SHAKE_PER_HUMAN_STEP_RATIO)
                .clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
        };
        Self {
            active: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            cadence_spm_bits: Arc::new(AtomicU64::new(clamped.to_bits())),
            human_cadence_bits: Arc::new(AtomicU64::new(init_human.to_bits())),
            speed_ms_bits: Arc::new(AtomicU64::new(2.78f64.to_bits())),
            shake_ratio_bits: Arc::new(AtomicU64::new(SHAKE_PER_HUMAN_STEP_RATIO.to_bits())),
            sample_rate_hz: crate::gait_waveform::clamp_sample_rate_hz(sample_rate_hz),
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
        let cadence_spm_bits = Arc::clone(&self.cadence_spm_bits);
        let human_cadence_bits = Arc::clone(&self.human_cadence_bits);
        let speed_ms_bits = Arc::clone(&self.speed_ms_bits);
        let shake_ratio_bits = Arc::clone(&self.shake_ratio_bits);
        let steps_counter = Arc::clone(&self.steps_counter);
        let client = self.client.clone();
        let sample_rate_hz = self.sample_rate_hz;

        let h = thread::Builder::new()
            .name("mumu-step-feeder".to_string())
            .spawn(move || {
                let mut rng = rand::thread_rng();
                let mut synth = GaitWaveformSynthesizer::with_sample_rate(
                    rng.gen(),
                    sample_rate_hz,
                );
                let mut next_at = Instant::now();
                let mut ar_jitter: f64 = 0.0;
                let mut use_fallback_shake = false;
                let mut consecutive_accel_failures = 0u32;
                let mut settled_rest = true;
                let mut last_shake_at = Instant::now() - Duration::from_secs(2);

                let sleep_interruptible = |target: Instant| {
                    let now = Instant::now();
                    if target > now {
                        let mut remaining = target - now;
                        while remaining > Duration::ZERO && !stop_flag.load(Ordering::SeqCst) {
                            let chunk = remaining.min(Duration::from_millis(25));
                            thread::sleep(chunk);
                            remaining = remaining.saturating_sub(chunk);
                        }
                    }
                };

                while !stop_flag.load(Ordering::SeqCst) {
                    if !active.load(Ordering::SeqCst) {
                        if !settled_rest && !use_fallback_shake {
                            let rest = synth.reset_to_rest();
                            let _ = client.set_accelerometer(rest.ax, rest.ay, rest.az);
                            settled_rest = true;
                        }
                        thread::sleep(Duration::from_millis(25));
                        next_at = Instant::now();
                        ar_jitter = 0.0;
                        continue;
                    }

                    if !use_fallback_shake {
                        settled_rest = false;
                        let human_spm = atomic_load_f64(&human_cadence_bits);
                        let speed_ms = atomic_load_f64(&speed_ms_bits);
                        let ratio = atomic_load_f64(&shake_ratio_bits).clamp(0.28, 0.85);
                        let dt_s = synth.tick_interval_s();
                        let sample = synth.next_sample(human_spm, speed_ms, dt_s);
                        match client.set_accelerometer(sample.ax, sample.ay, sample.az) {
                            Ok(()) => {
                                consecutive_accel_failures = 0;
                                if sample.step_completed {
                                    steps_counter.fetch_add(1, Ordering::SeqCst);
                                }
                                // Phase-synced hybrid magnitude impulse: MuMu12 `gravity` only rotates
                                // the 9.81 m/s² sphere (`|a| ≈ 9.803`), whereas Android pedometers
                                // (e.g. com.lptiyu.tanke) detect `sqrt(x²+y²+z²)` peaks; superimposing
                                // fast gateway `shake()` synced to stance push-off gives both smooth
                                // 33Hz 3-axis modulation and realistic `|a| > 15 m/s²` step peaks.
                                if speed_ms > 0.05 {
                                    let (eff_spm, _) = coupled_cadence_and_stride(human_spm, speed_ms);
                                    let shake_spm = clamp_cadence(eff_spm * ratio);
                                    let base_iv_s = (60.0 / shake_spm.max(1.0)).max(MIN_SHAKE_INTERVAL_S);
                                    let target_iv = Duration::from_secs_f64(base_iv_s * (1.0 + ar_jitter));
                                    let max_iv = Duration::from_secs_f64(base_iv_s * 1.35);
                                    let elapsed = last_shake_at.elapsed();
                                    let in_stance_peak = (0.18..=0.45).contains(&sample.phase);
                                    if (elapsed >= target_iv && in_stance_peak) || elapsed >= max_iv {
                                        last_shake_at = Instant::now();
                                        ar_jitter = (0.65 * ar_jitter + 0.35 * rng.gen_range(-0.035..=0.035))
                                            .clamp(-0.04, 0.04);
                                        let _ = client.shake();
                                    }
                                }
                            }
                            Err(err) => {
                                consecutive_accel_failures += 1;
                                if err.contains("errcode=") || consecutive_accel_failures >= 3 {
                                    use_fallback_shake = true;
                                    if client.shake().is_ok() {
                                        steps_counter.fetch_add(1, Ordering::SeqCst);
                                    }
                                    next_at = Instant::now();
                                }
                            }
                        }
                        next_at += Duration::from_secs_f64(dt_s);
                        let now = Instant::now();
                        if next_at > now {
                            sleep_interruptible(next_at);
                        } else if now.duration_since(next_at) > Duration::from_millis(200) {
                            next_at = now;
                        }
                    } else {
                        if client.shake().is_ok() {
                            steps_counter.fetch_add(1, Ordering::SeqCst);
                        }
                        let human_spm = atomic_load_f64(&human_cadence_bits);
                        let ratio = atomic_load_f64(&shake_ratio_bits);
                        let legacy_spm = atomic_load_f64(&cadence_spm_bits);
                        let spm = if human_spm.is_finite() && human_spm > 1.0 {
                            clamp_cadence(human_spm * ratio)
                        } else {
                            legacy_spm
                        };
                        let base_iv = (60.0 / spm.max(1.0)).max(MIN_SHAKE_INTERVAL_S);
                        // AR(1) mean-reverting stride interval jitter (positive lag-1 autocorrelation like human gait)
                        ar_jitter = (0.65 * ar_jitter + 0.35 * rng.gen_range(-0.035..=0.035))
                            .clamp(-0.04, 0.04);
                        let iv = Duration::from_secs_f64(base_iv * (1.0 + ar_jitter));
                        next_at += iv;
                        let now = Instant::now();
                        if next_at > now {
                            sleep_interruptible(next_at);
                        } else if now.duration_since(next_at) > Duration::from_millis(350) {
                            next_at = now;
                        }
                    }
                }

                if !settled_rest && !use_fallback_shake {
                    let rest = synth.reset_to_rest();
                    let _ = client.set_accelerometer(rest.ax, rest.ay, rest.az);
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

    /// Signals the worker thread to stop and returns its `JoinHandle` without blocking,
    /// so callers holding an outer `Mutex` can drop the lock before joining.
    pub fn signal_stop_and_take_handle(&self) -> Option<JoinHandle<()>> {
        self.active.store(false, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
        let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    }

    pub fn stop(&self) {
        if let Some(handle) = self.signal_stop_and_take_handle() {
            let _ = handle.join();
        }
    }

    pub fn set_cadence(&self, spm: f64) {
        let clamped = clamp_cadence(spm);
        atomic_store_f64(&self.cadence_spm_bits, clamped);
        let ratio = atomic_load_f64(&self.shake_ratio_bits).max(0.2);
        let inferred_human = if spm.is_finite() && spm > MAX_CADENCE_SPM {
            spm.clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
        } else {
            (clamped / ratio).clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
        };
        atomic_store_f64(&self.human_cadence_bits, inferred_human);
    }

    /// Lock-free atomic update of instantaneous two-foot running cadence (spm) and speed (m/s).
    pub fn set_motion(&self, human_spm: f64, speed_ms: f64) {
        let ratio = atomic_load_f64(&self.shake_ratio_bits).max(0.2);
        let clean_speed = if speed_ms.is_finite() && speed_ms > 0.0 {
            speed_ms.clamp(0.0, 5.5)
        } else {
            0.0
        };
        let clean_human = if human_spm.is_finite() && human_spm > 1.0 {
            human_spm.clamp(MIN_HUMAN_CADENCE_SPM, MAX_HUMAN_CADENCE_SPM)
        } else {
            0.0
        };
        atomic_store_f64(&self.speed_ms_bits, clean_speed);
        atomic_store_f64(&self.human_cadence_bits, clean_human);
        if clean_human > 0.0 {
            atomic_store_f64(&self.cadence_spm_bits, clamp_cadence(clean_human * ratio));
        }
    }

    pub fn set_shake_ratio(&self, ratio: f64) {
        if ratio.is_finite() {
            atomic_store_f64(&self.shake_ratio_bits, ratio.clamp(0.28, 0.85));
        }
    }

    pub fn cadence(&self) -> f64 {
        atomic_load_f64(&self.cadence_spm_bits)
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
            gateway_port: DEFAULT_GATEWAY_PORT,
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
            gateway_port: DEFAULT_GATEWAY_PORT,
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

    #[test]
    fn discover_gateway_port_reads_vm_config_and_falls_back_to_24576() {
        let tmp = std::env::temp_dir().join(format!(
            "lepao_mumu_vmcfg_{}_{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let vm_cfg_dir = tmp.join("vms").join("MuMuPlayer-12.0-0").join("configs");
        std::fs::create_dir_all(&vm_cfg_dir).unwrap();
        std::fs::write(
            vm_cfg_dir.join("vm_config.json"),
            r#"{"vm":{"nat":{"port_forward":{"gateway":{"host_port":24999}}}}}"#,
        )
        .unwrap();

        assert_eq!(discover_gateway_port(&[tmp.clone()], 0), 24999);
        assert_eq!(discover_gateway_port(&[tmp.clone()], 1), DEFAULT_GATEWAY_PORT);

        // Also verify mumu_root_from_path resolves nx_device/12.0/shell/MuMuNxDevice.exe to install root
        let nx_main = tmp.join("nx_main");
        let nx_shell = tmp.join("nx_device").join("12.0").join("shell");
        std::fs::create_dir_all(&nx_main).unwrap();
        std::fs::create_dir_all(&nx_shell).unwrap();
        let fake_exe = nx_shell.join("MuMuNxDevice.exe");
        std::fs::write(&fake_exe, b"").unwrap();
        assert_eq!(mumu_root_from_path(&fake_exe).as_deref(), Some(tmp.as_path()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn http_gateway_mock_server_handles_location_shake_and_errcode() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
        let port = listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let captured_srv = Arc::clone(&captured);

        let srv = thread::spawn(move || {
            for idx in 0..3 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut tmp = [0u8; 2048];
                let mut body_start = None;
                let mut content_len = 0usize;
                loop {
                    let n = sock.read(&mut tmp).unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if body_start.is_none() {
                        if let Some((_, b)) = find_header_end(&raw) {
                            body_start = Some(b);
                            let head = String::from_utf8_lossy(&raw[..b]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(b) = body_start {
                        if raw.len().saturating_sub(b) >= content_len {
                            break;
                        }
                    }
                }
                let b = body_start.expect("header end");
                let json_body: serde_json::Value =
                    serde_json::from_slice(&raw[b..b + content_len]).expect("valid json payload");
                let id_str = json_body["id"].as_str().unwrap_or("1").to_string();
                captured_srv.lock().unwrap().push(json_body);

                let resp_json = if idx < 2 {
                    format!(r#"{{"id":"{id_str}","errcode":0,"message":"OK"}}"#)
                } else {
                    format!(r#"{{"id":"{id_str}","errcode":500,"errmsg":"mock fail"}}"#)
                };
                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                );
                sock.write_all(http_resp.as_bytes()).unwrap();
            }
        });

        let client = MumuClient {
            vm_index: 0,
            gateway_port: port,
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        };

        // 1. set_wgs84 -> action="location", BD-09 coordinates
        client.set_wgs84(39.9042, 116.4074).expect("gateway location ok");
        // 2. shake -> action="tool_click", params.type="shake"
        client.shake().expect("gateway shake ok");
        // 3. errcode != 0 -> returns Err (and fallback manager_path=None reports clear error)
        let err = client.shake().unwrap_err();
        assert!(err.contains("errcode=500"));

        srv.join().unwrap();
        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert_eq!(reqs[0]["action"], "location");
        let (exp_lon, exp_lat) = wgs84_to_bd09(116.4074, 39.9042);
        assert!((reqs[0]["params"]["latitude"].as_f64().unwrap() - exp_lat).abs() < 1e-8);
        assert!((reqs[0]["params"]["longitude"].as_f64().unwrap() - exp_lon).abs() < 1e-8);
        assert_eq!(reqs[1]["action"], "tool_click");
        assert_eq!(reqs[1]["params"]["type"], "shake");
    }

    fn spawn_mock_gateway(
        reject_gravity: bool,
    ) -> (
        u16,
        Arc<Mutex<Vec<serde_json::Value>>>,
        Arc<AtomicBool>,
        JoinHandle<()>,
    ) {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
        let port = listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let captured_srv = Arc::clone(&captured);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop_flag);

        let handle = thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut raw = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut body_start = None;
                        let mut content_len = 0usize;
                        loop {
                            match sock.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    raw.extend_from_slice(&tmp[..n]);
                                    if body_start.is_none() {
                                        if let Some((_, b)) = find_header_end(&raw) {
                                            body_start = Some(b);
                                            let head = String::from_utf8_lossy(&raw[..b]);
                                            for line in head.lines() {
                                                if let Some((k, v)) = line.split_once(':') {
                                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                                        content_len = v.trim().parse().unwrap_or(0);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some(b) = body_start {
                                        if raw.len().saturating_sub(b) >= content_len {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(b) = body_start {
                            let end = (b + content_len).min(raw.len());
                            if let Ok(json_body) =
                                serde_json::from_slice::<serde_json::Value>(&raw[b..end])
                            {
                                let id_str = json_body["id"].as_str().unwrap_or("1").to_string();
                                let is_gravity = json_body["action"] == "gravity";
                                captured_srv.lock().unwrap().push(json_body);
                                let resp = if reject_gravity && is_gravity {
                                    format!(
                                        r#"{{"id":"{id_str}","errcode":302,"message":"API_ACTION_NOT_SUPPORTED"}}"#
                                    )
                                } else {
                                    format!(r#"{{"id":"{id_str}","errcode":0,"message":"OK"}}"#)
                                };
                                let http_resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp.len(),
                                    resp
                                );
                                let _ = sock.write_all(http_resp.as_bytes());
                            }
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, captured, stop_flag, handle)
    }

    #[test]
    fn step_feeder_streams_33hz_gravity_waveform_and_falls_back_to_shake() {
        // Part A: 33Hz gravity stream + pause settle-to-gravity + stop
        let (port_a, captured_a, stop_srv_a, srv_a) = spawn_mock_gateway(false);
        let client_a = MumuClient {
            vm_index: 0,
            gateway_port: port_a,
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        };
        let feeder_a = StepFeeder::new(client_a, 78.0);
        feeder_a.set_motion(180.0, 3.2);
        feeder_a.start();
        thread::sleep(Duration::from_millis(480));
        feeder_a.pause();
        thread::sleep(Duration::from_millis(80));
        feeder_a.stop();
        stop_srv_a.store(true, Ordering::SeqCst);
        let _ = srv_a.join();

        let reqs_a = captured_a.lock().unwrap();
        let grav_reqs: Vec<&serde_json::Value> =
            reqs_a.iter().filter(|r| r["action"] == "gravity").collect();
        let shake_reqs: Vec<&serde_json::Value> = reqs_a
            .iter()
            .filter(|r| r["action"] == "tool_click" && r["params"]["type"] == "shake")
            .collect();
        assert!(
            grav_reqs.len() >= 10,
            "expected >=10 33Hz gravity samples in 480ms, got {}",
            grav_reqs.len()
        );
        assert!(
            !shake_reqs.is_empty(),
            "expected phase-synced hybrid shake impulse alongside gravity stream"
        );
        let last_grav = grav_reqs.last().unwrap();
        assert_eq!(last_grav["params"]["x"], 0.0);
        assert_eq!(last_grav["params"]["y"], 0.0);
        assert_eq!(last_grav["params"]["z"], 0.0);
        assert!(feeder_a.steps() >= 1, "steps={}", feeder_a.steps());

        // Part B: errcode=302 unsupported triggers automatic seamless fallback to shake()
        let (port_b, captured_b, stop_srv_b, srv_b) = spawn_mock_gateway(true);
        let client_b = MumuClient {
            vm_index: 0,
            gateway_port: port_b,
            manager_path: None,
            adb_path: None,
            serial: "127.0.0.1:16384".to_string(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        };
        let feeder_b = StepFeeder::new(client_b, 78.0);
        feeder_b.set_motion(180.0, 3.2);
        feeder_b.start();
        thread::sleep(Duration::from_millis(200));
        feeder_b.stop();
        stop_srv_b.store(true, Ordering::SeqCst);
        let _ = srv_b.join();

        let reqs_b = captured_b.lock().unwrap();
        assert!(reqs_b.iter().any(|r| r["action"] == "gravity"));
        assert!(reqs_b
            .iter()
            .any(|r| r["action"] == "tool_click" && r["params"]["type"] == "shake"));
        assert!(feeder_b.steps() >= 1);
    }
}
