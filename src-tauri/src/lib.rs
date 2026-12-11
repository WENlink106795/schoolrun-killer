pub mod app_profiles;
pub mod campus;
pub mod cli;
pub mod engine;
pub mod gait_waveform;
pub mod geo;
pub mod mumu;
pub mod ocr;
pub mod pace_profile;
pub mod provisioner;
pub mod road_snap;
pub mod routes;
pub mod sim;
pub mod storage;
pub mod tiles;

use app_profiles::{AppProfileStore, CustomAppInput, RunningAppProfile};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use campus::{
    builtin_beijing_default_profile, export_campus_file, load_campus_file, CampusProfile, Landmark,
};
use cli::run_preflight_check_for_app as cli_run_preflight_check_for_app;
use engine::MotionEngine;
use geo::{haversine_m, wgs84_to_gcj02, CoordSystem, LatLon};
use mumu::{discover_mumu, hidden_command, MumuClient, DEFAULT_GATEWAY_PORT};
use ocr::analyze_screenshot_png_with_keywords;
use pace_profile::{PaceConfig, PaceHistoryPoint, PaceStyle};
use provisioner::{
    apply_anti_auto_update, ensure_lepao_apk, install_and_configure_mumu, install_lepao_apk,
    MUMU_ANDROID12_SETTINGS,
};
use road_snap::{
    get_road_edges_in_bbox, get_road_source_summary, refresh_viewport_roads as snap_refresh_roads,
    register_extra_road_graph, snap_polyline_detailed, DetourWarning,
};
use routes::{ActiveRoute, LoopType, RouteDocument, RouteMode, StadiumBand};
use serde::{Deserialize, Serialize};
use sim::{SimRunDriver, VirtualCheckpoint};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use storage::{
    default_config_dir, search_place_with_context as storage_search_place_with_context,
    FavoritePlace, PresetStore, RoutePresetInfo, RunProgressStore, UiPrefs,
};
use tauri::{Manager, State, WindowEvent};
use tiles::{normalize_layer, shared_tile_cache};

const MAX_LOG_LINES: usize = 200;
const TICK_INTERVAL_MS: u64 = 160;
const CHECKPOINT_SAVE_INTERVAL_SECS: u64 = 3;

// ---------------------------------------------------------------------------
// Frontend-aligned DTO structs (exact 1:1 camelCase match with src/types.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LandmarkDto {
    pub id: String,
    pub name: String,
    pub category: String,
    pub lat: f64,
    pub lon: f64,
    pub gcj_lat: f64,
    pub gcj_lon: f64,
    pub note: String,
}

impl From<&Landmark> for LandmarkDto {
    fn from(l: &Landmark) -> Self {
        Self {
            id: l.id.clone(),
            name: l.name.clone(),
            category: l.category.clone(),
            lat: l.lat,
            lon: l.lon,
            gcj_lat: l.gcj_lat,
            gcj_lon: l.gcj_lon,
            note: l.note.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CampusProfileDto {
    pub schema_version: u32,
    pub campus_id: String,
    pub campus_name: String,
    pub short_name: String,
    pub address: String,
    pub default_start: LatLon,
    pub stadium_anchors: Vec<LatLon>,
    pub bbox: [f64; 4],
    pub landmarks: Vec<LandmarkDto>,
}

impl From<&CampusProfile> for CampusProfileDto {
    fn from(c: &CampusProfile) -> Self {
        let bbox = c.bbox.unwrap_or([
            c.default_start[0] - 0.008,
            c.default_start[1] - 0.009,
            c.default_start[0] + 0.008,
            c.default_start[1] + 0.009,
        ]);
        Self {
            schema_version: c.schema_version,
            campus_id: c.campus_id.clone(),
            campus_name: c.campus_name.clone(),
            short_name: c.short_name.clone(),
            address: c.address.clone(),
            default_start: c.default_start_latlon(),
            stadium_anchors: c.stadium_anchors_latlon(),
            bbox,
            landmarks: c.landmarks.iter().map(LandmarkDto::from).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoriteSpotDto {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl From<&FavoritePlace> for FavoriteSpotDto {
    fn from(f: &FavoritePlace) -> Self {
        Self {
            id: f.id.clone(),
            name: f.name.clone(),
            lat: f.lat,
            lon: f.lon,
            created_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSearchResultDto {
    pub name: String,
    pub district: String,
    pub address: String,
    pub lat: f64,
    pub lon: f64,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetourWarningDto {
    pub seg_idx: usize,
    pub direct_m: f64,
    pub snapped_m: f64,
    pub ratio: f64,
}

impl From<&DetourWarning> for DetourWarningDto {
    fn from(d: &DetourWarning) -> Self {
        Self {
            seg_idx: d.index,
            direct_m: d.raw_m,
            snapped_m: d.snapped_m,
            ratio: d.ratio,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteInspectDto {
    pub point_count: usize,
    pub resolved_point_count: usize,
    pub lap_distance_m: f64,
    pub target_distance_m: f64,
    pub est_duration_s: f64,
    pub laps: f64,
    pub snap_source: String,
    pub detour_warnings: Vec<DetourWarningDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteStateDto {
    pub mode: String,
    pub loop_type: String,
    pub snap_road: bool,
    pub anti_straight: bool,
    pub target_km: f64,
    pub waypoints: Vec<LatLon>,
    pub segment_snap: Vec<bool>,
    pub raw_polyline: Vec<LatLon>,
    pub resolved_polyline: Vec<LatLon>,
    pub stadium_inner_loop: Vec<LatLon>,
    pub stadium_outer_loop: Vec<LatLon>,
    pub detour_segments: Vec<DetourWarningDto>,
    pub snap_source: String,
    pub can_undo: bool,
    pub can_redo: bool,
    pub route_sig: String,
    pub inspect: RouteInspectDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceConfigDto {
    pub enabled: bool,
    pub min_pace_min: f64,
    pub max_pace_min: f64,
    pub style: PaceStyle,
    pub corner_slowdown: bool,
    pub jitter_ratio: f64,
}

impl From<&PaceConfig> for PaceConfigDto {
    fn from(c: &PaceConfig) -> Self {
        Self {
            enabled: c.enabled,
            min_pace_min: c.min_pace_min,
            max_pace_min: c.max_pace_min,
            style: c.style,
            corner_slowdown: c.corner_slowdown,
            jitter_ratio: c.jitter_ratio,
        }
    }
}

impl PaceConfigDto {
    fn into_pace_config(self, existing_seed: Option<u64>) -> PaceConfig {
        let min_p = if self.min_pace_min.is_finite() {
            self.min_pace_min.clamp(3.5, 10.5)
        } else {
            5.3333
        };
        let max_p = if self.max_pace_min.is_finite() {
            self.max_pace_min.clamp(3.5, 10.5)
        } else {
            6.6667
        };
        PaceConfig {
            enabled: self.enabled,
            min_pace_min: min_p.min(max_p),
            max_pace_min: min_p.max(max_p),
            style: self.style,
            corner_slowdown: self.corner_slowdown,
            jitter_ratio: if self.jitter_ratio.is_finite() {
                self.jitter_ratio.clamp(0.0, 0.25)
            } else {
                0.06
            },
            seed: existing_seed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceHistoryPointDto {
    pub t_s: f64,
    pub pace_s: f64,
    pub speed_ms: f64,
    pub phase: String,
}

impl From<&PaceHistoryPoint> for PaceHistoryPointDto {
    fn from(p: &PaceHistoryPoint) -> Self {
        Self {
            t_s: p.t_s,
            pace_s: p.pace_s,
            speed_ms: p.speed_ms,
            phase: p.phase.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualCheckpointDto {
    pub id: String,
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    pub radius_m: f64,
    pub punched: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RejoinGuideDto {
    pub active: bool,
    pub from: LatLon,
    pub to: LatLon,
    pub distance_m: f64,
    pub route_edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileStatsDto {
    pub cached_count: u64,
    pub failed_count: u64,
    pub loading_count: u64,
    pub memory_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileFetchResultDto {
    pub data_url: Option<String>,
    pub from_cache: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoadEdgeDto {
    pub lat1: f64,
    pub lon1: f64,
    pub lat2: f64,
    pub lon2: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoadSourceSummaryDto {
    pub label: String,
    pub edge_count: usize,
    pub source_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocateGpsResultDto {
    pub lat: f64,
    pub lon: f64,
    pub gcj_lat: f64,
    pub gcj_lon: f64,
    pub source: String,
    pub label: String,
    pub accuracy_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocateGpsResponseDto {
    pub location: LocateGpsResultDto,
    pub state: AppStateDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPrefsDto {
    pub accent: String,
    pub color_mode: String,
    pub map_layer: String,
    pub show_roads: bool,
    pub follow_runner: bool,
    pub amap_key: String,
}

impl From<&UiPrefs> for UiPrefsDto {
    fn from(u: &UiPrefs) -> Self {
        let map_layer = match u.tile_layer.as_str() {
            "amap_dark" | "dark" => "dark".to_string(),
            "amap_vec" | "amap" => "amap_vec".to_string(),
            "amap_sat" => "amap_sat".to_string(),
            "osm" => "osm".to_string(),
            "offline" => "offline".to_string(),
            _ => "dark".to_string(),
        };
        let color_mode = if u.mode.eq_ignore_ascii_case("light") {
            "light".to_string()
        } else {
            "dark".to_string()
        };
        Self {
            accent: u.accent.clone(),
            color_mode,
            map_layer,
            show_roads: u.show_road_overlay,
            follow_runner: u.follow_runner,
            amap_key: u.amap_key.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MumuStatusDto {
    pub connected: bool,
    pub offline_mode: bool,
    pub vm_index: u32,
    pub instance_name: String,
    pub android_version: String,
    pub app_version: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightCheckItemDto {
    pub id: String,
    pub label: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReportDto {
    pub ok: bool,
    pub vm_index: u32,
    pub android_version: String,
    pub app_version: String,
    pub items: Vec<PreflightCheckItemDto>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionActionResultDto {
    pub ok: bool,
    pub title: String,
    pub detail: String,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntryDto {
    pub id: u64,
    pub time: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickStateDto {
    pub connected: bool,
    pub sim_mode: bool,
    pub sim_speed_multiplier: f64,
    pub sim_alert: String,
    pub running: bool,
    pub cruise_active: bool,
    pub has_checkpoint: bool,
    pub paused_at_checkpoint: bool,
    pub route_edited_since_pause: bool,
    pub current_pos: LatLon,
    pub current_gcj: LatLon,
    pub heading_deg: f64,
    pub speed_ms: f64,
    pub pace_s_per_km: f64,
    pub pace_str: String,
    pub cadence_spm: f64,
    pub distance_km: f64,
    pub target_km: f64,
    pub elapsed_s: f64,
    pub eta_s: f64,
    pub cp_done: u32,
    pub cp_total: u32,
    pub guard_state: String,
    pub guard_label: String,
    pub pace_phase: String,
    pub pace_history: Vec<PaceHistoryPointDto>,
    pub trail: Vec<LatLon>,
    pub rejoin_guide: Option<RejoinGuideDto>,
    pub checkpoints: Vec<VirtualCheckpointDto>,
    pub tile_stats: TileStatsDto,
    pub mumu: MumuStatusDto,
    pub logs: Vec<LogEntryDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateDto {
    pub app_profiles: Vec<RunningAppProfile>,
    pub active_app: RunningAppProfile,
    pub campus: CampusProfileDto,
    pub start_pos: LatLon,
    pub favorites: Vec<FavoriteSpotDto>,
    pub presets: Vec<RoutePresetInfo>,
    pub route: RouteStateDto,
    pub pace_config: PaceConfigDto,
    pub natural_sway: bool,
    pub hold_joystick: bool,
    pub ui_prefs: UiPrefsDto,
    pub road_summary: RoadSourceSummaryDto,
    pub tick: TickStateDto,
}

// ---------------------------------------------------------------------------
// Internal CoreState & Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MumuStatusState {
    pub connected: bool,
    pub offline_mode: bool,
    pub vm_index: u32,
    pub gateway_port: u16,
    pub instance_name: String,
    pub android_version: String,
    pub app_version: String,
    pub serial: String,
    pub adb_path: Option<PathBuf>,
    pub manager_path: Option<PathBuf>,
    pub message: String,
}

impl Default for MumuStatusState {
    fn default() -> Self {
        Self {
            connected: false,
            offline_mode: true,
            vm_index: 0,
            gateway_port: DEFAULT_GATEWAY_PORT,
            instance_name: "MuMu12-Android12 (离线待命)".to_string(),
            android_version: "12".to_string(),
            app_version: String::new(),
            serial: "127.0.0.1:16384".to_string(),
            adb_path: None,
            manager_path: None,
            message: "未连接 MuMu12 · 可启用仿真演练或点击「重连」".to_string(),
        }
    }
}

impl MumuStatusState {
    fn to_dto(&self) -> MumuStatusDto {
        MumuStatusDto {
            connected: self.connected,
            offline_mode: self.offline_mode,
            vm_index: self.vm_index,
            instance_name: self.instance_name.clone(),
            android_version: self.android_version.clone(),
            app_version: self.app_version.clone(),
            message: self.message.clone(),
        }
    }

    fn build_client(&self) -> Option<MumuClient> {
        if self.manager_path.is_none() && self.adb_path.is_none() {
            return None;
        }
        Some(MumuClient {
            vm_index: self.vm_index,
            gateway_port: if self.gateway_port > 0 {
                self.gateway_port
            } else {
                DEFAULT_GATEWAY_PORT
            },
            manager_path: self.manager_path.clone(),
            adb_path: self.adb_path.clone(),
            serial: self.serial.clone(),
            mumu_coord: "bd09".to_string(),
            offset_north_m: 0.0,
            offset_east_m: 0.0,
        })
    }
}

pub struct CoreState {
    pub engine: MotionEngine,
    pub sim: SimRunDriver,
    pub route_doc: RouteDocument,
    pub cached_route: Option<ActiveRoute>,
    pub app_profile_store: AppProfileStore,
    pub active_app: RunningAppProfile,
    pub campus: CampusProfile,
    pub ui_prefs: UiPrefs,
    pub progress_store: RunProgressStore,
    pub preset_store: PresetStore,
    pub mumu_status: MumuStatusState,
    pub target_km: f64,
    pub logs: VecDeque<LogEntryDto>,
    pub next_log_id: u64,
    pub last_checkpoint_save: Instant,
    pub was_moving: bool,
    pub last_punched_cp_count: u32,
    pub ocr_cp_done: Option<u32>,
    pub ocr_cp_total: Option<u32>,
}

pub type AppState = Arc<Mutex<CoreState>>;

fn infer_log_level(msg: &str) -> &'static str {
    if msg.contains("错误") || msg.contains("失败") || msg.contains("人脸验证") || msg.contains("异常")
    {
        "error"
    } else if msg.contains('⚠')
        || msg.contains("警告")
        || msg.contains("急停")
        || msg.contains("暂停")
        || msg.contains("护航")
    {
        "warn"
    } else if msg.contains('✔')
        || msg.contains("成功")
        || msg.contains("通过")
        || msg.contains("已完成")
        || msg.contains("打卡")
        || msg.contains("已连接")
        || msg.contains("已恢复")
    {
        "success"
    } else {
        "info"
    }
}

fn format_pace_short(pace_s: f64, active: bool) -> String {
    if !active || !pace_s.is_finite() || pace_s <= 0.0 || pace_s > 3600.0 {
        return "--'--\"".to_string();
    }
    let rounded = pace_s.round() as u32;
    let mins = rounded / 60;
    let secs = rounded % 60;
    format!("{mins}'{secs:02}\"")
}

fn expand_raw_polyline(doc: &RouteDocument) -> Vec<LatLon> {
    let wps = &doc.waypoints;
    if wps.len() < 2 {
        return wps.clone();
    }
    if doc.mode == RouteMode::Stadium {
        let mut out = wps.clone();
        out.push(wps[0]);
        return out;
    }
    match doc.loop_type {
        LoopType::Closed => {
            let mut out = wps.clone();
            out.push(wps[0]);
            out
        }
        LoopType::BackAndForth => {
            let mut out = wps.clone();
            for p in wps.iter().rev().skip(1) {
                out.push(*p);
            }
            out
        }
    }
}

impl CoreState {
    pub fn init_default() -> Self {
        let ui_prefs = UiPrefs::load();
        let has_custom_campus = ui_prefs
            .campus_file
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let mut campus = builtin_beijing_default_profile();
        if let Some(ref cp_path) = ui_prefs.campus_file {
            let trimmed = cp_path.trim();
            if !trimmed.is_empty() {
                if let Ok(loaded) = load_campus_file(Path::new(trimmed)) {
                    campus = loaded;
                }
            }
        }
        if let Some(ref rp) = campus.roads_file {
            let _ = register_extra_road_graph(Path::new(rp));
        }

        let config_dir = default_config_dir();
        let app_profile_store = AppProfileStore::new(&config_dir);
        let active_app = app_profile_store.find_or_default(&ui_prefs.target_app_id);

        let start = campus.default_start_latlon();
        let pace_cfg = ui_prefs.pace_config.clone();
        let mut engine = MotionEngine::new(start.lat, start.lon, pace_cfg);
        engine.set_app_cadence_profile(active_app.cadence_model, active_app.shake_ratio);

        let route_doc =
            RouteDocument::new(Vec::new(), RouteMode::Polyline, LoopType::Closed, true, true);

        let target_km = 3.0_f64;
        let progress_store = RunProgressStore::default();
        let preset_store = PresetStore::default();
        let sim = SimRunDriver::new(target_km, 2, 1.0, start.lat, start.lon);

        let mut core = Self {
            engine,
            sim,
            route_doc,
            cached_route: None,
            app_profile_store,
            active_app,
            campus,
            ui_prefs,
            progress_store,
            preset_store,
            mumu_status: MumuStatusState::default(),
            target_km,
            logs: VecDeque::with_capacity(MAX_LOG_LINES),
            next_log_id: 1,
            last_checkpoint_save: Instant::now(),
            was_moving: false,
            last_punched_cp_count: 0,
            ocr_cp_done: None,
            ocr_cp_total: None,
        };

        core.rebuild_route_cache(false);

        if let Some(ckpt) = core.progress_store.load() {
            if core.engine.restore_progress(&ckpt, true) {
                let mut sim_start = start;
                if !has_custom_campus {
                    if let (Some(clat), Some(clon)) = (ckpt.lat, ckpt.lon) {
                        if LatLon::new(clat, clon).is_valid()
                            && haversine_m(start.lat, start.lon, clat, clon) > 3000.0
                        {
                            core.engine.set_start(clat, clon);
                            sim_start = LatLon::new(clat, clon);
                        }
                    }
                }
                if let Some(tk) = ckpt.target_km.filter(|&k| k.is_finite() && k > 0.0) {
                    core.target_km = tk;
                    core.sim.set_target_km(tk);
                }
                if let Some(ref sim_state) = ckpt.sim_state {
                    let _ = core.sim.restore_state(sim_state);
                }
                core.sim.set_route(
                    core.cached_route.clone(),
                    Some(sim_start.lat),
                    Some(sim_start.lon),
                    true,
                );
                core.last_punched_cp_count = core
                    .sim
                    .checkpoints()
                    .iter()
                    .filter(|c| c.punched)
                    .count() as u32;
                core.push_log(
                    "success",
                    format!(
                        "已恢复上次运行断点（累计 {:.2} km · 零瞬移续跑就绪）",
                        ckpt.route_run_m.max(ckpt.moved_m) / 1000.0
                    ),
                );
            }
        } else {
            core.sim.set_route(
                core.cached_route.clone(),
                Some(start.lat),
                Some(start.lon),
                false,
            );
        }

        core.push_log(
            "info",
            format!(
                "SchoolRun Killer 已就绪 · 当前目标「{}」({}) · 请先确定本次跑步起点",
                core.active_app.name,
                core.active_app.cadence_model.label()
            ),
        );
        core
    }

    pub fn push_log(&mut self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        let id = self.next_log_id;
        self.next_log_id += 1;
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogEntryDto {
            id,
            time,
            level: level.to_string(),
            message: msg,
        });
    }

    pub fn drain_engine_logs(&mut self) {
        for msg in self.engine.drain_logs() {
            let level = infer_log_level(&msg);
            self.push_log(level, msg);
        }
    }

    pub fn rebuild_route_cache(&mut self, preserve_sim_progress: bool) {
        self.cached_route = self.route_doc.build_route(self.target_km, false).ok();
        let start = self.engine.start_pos();
        self.sim.set_target_km(self.target_km);
        self.sim.set_route(
            self.cached_route.clone(),
            Some(start.lat),
            Some(start.lon),
            preserve_sim_progress,
        );
    }

    pub fn save_checkpoint_now(&mut self) {
        let has_sim_progress = self.sim.is_enabled() && self.sim.distance_m() > 0.5;
        if !self.engine.has_resumable_progress() && !has_sim_progress {
            return;
        }
        let sim_state = Some(self.sim.export_state());
        let mut ckpt = self.engine.export_progress(sim_state);
        if ckpt.target_km.is_none() {
            ckpt.target_km = Some(self.target_km);
        }
        let _ = self.progress_store.save(&ckpt);
        self.last_checkpoint_save = Instant::now();
    }

    pub fn route_state_dto(&self) -> RouteStateDto {
        let layers = self.route_doc.preview_layers(false);
        let raw_polyline = expand_raw_polyline(&self.route_doc);

        let (stadium_inner_loop, stadium_outer_loop) =
            if self.route_doc.mode == RouteMode::Stadium && self.route_doc.waypoints.len() == 6 {
                if let Ok(band) = StadiumBand::new(&self.route_doc.waypoints, -2.0, 0.75, true) {
                    band.outline_polylines(24)
                } else {
                    (Vec::new(), Vec::new())
                }
            } else {
                (Vec::new(), Vec::new())
            };

        let resolved_polyline = if self.route_doc.mode == RouteMode::Polyline
            && !self.route_doc.anti_straight
            && layers.resolved.len() >= 2
        {
            match self.route_doc.loop_type {
                LoopType::Closed => {
                    let mut v = layers.resolved.clone();
                    if v.first() != v.last() {
                        v.push(v[0]);
                    }
                    v
                }
                LoopType::BackAndForth => {
                    if let Some(ref route) = self.cached_route {
                        route.path().to_vec()
                    } else {
                        let mut v = layers.resolved.clone();
                        for p in layers.resolved.iter().rev().skip(1) {
                            v.push(*p);
                        }
                        v
                    }
                }
            }
        } else {
            layers.resolved.clone()
        };

        let lap_distance_m = if let Some(ref r) = self.cached_route {
            r.lap_length_m()
        } else {
            layers.resolved_length_m
        };
        let target_distance_m = (self.target_km * 1000.0).max(100.0);
        let pace_cfg = self.engine.pace_profile().config();
        let avg_pace_s = ((pace_cfg.min_pace_min + pace_cfg.max_pace_min) * 0.5) * 60.0;
        let est_duration_s = (target_distance_m / 1000.0) * avg_pace_s;
        let laps = if lap_distance_m > 1.0 {
            ((target_distance_m / lap_distance_m) * 10.0).round() / 10.0
        } else {
            0.0
        };

        let detours: Vec<DetourWarningDto> =
            layers.detours.iter().map(DetourWarningDto::from).collect();
        let snap_source_label = match layers.source.as_str() {
            "stadium" => "6点操场参数椭圆".to_string(),
            "campus" => "校区侧载路网".to_string(),
            "cache" | "osm" | "overpass" => "OSM 缓存路网".to_string(),
            "osrm" => "OSRM 在线路网".to_string(),
            "raw" | "none" => {
                if self.route_doc.snap_road {
                    "离线道路吸附".to_string()
                } else {
                    "纯直线模式".to_string()
                }
            }
            other => other.to_string(),
        };
        let route_sig = self
            .cached_route
            .as_ref()
            .map(ActiveRoute::route_sig)
            .unwrap_or_default();

        RouteStateDto {
            mode: self.route_doc.mode.as_str().to_string(),
            loop_type: self.route_doc.loop_type.as_str().to_string(),
            snap_road: self.route_doc.snap_road,
            anti_straight: self.route_doc.anti_straight,
            target_km: self.target_km,
            waypoints: self.route_doc.waypoints.clone(),
            segment_snap: self.route_doc.segment_snap.clone(),
            raw_polyline,
            resolved_polyline: resolved_polyline.clone(),
            stadium_inner_loop,
            stadium_outer_loop,
            detour_segments: detours.clone(),
            snap_source: snap_source_label.clone(),
            can_undo: self.route_doc.can_undo(),
            can_redo: self.route_doc.can_redo(),
            route_sig,
            inspect: RouteInspectDto {
                point_count: self.route_doc.waypoints.len(),
                resolved_point_count: resolved_polyline.len(),
                lap_distance_m,
                target_distance_m,
                est_duration_s,
                laps,
                snap_source: snap_source_label,
                detour_warnings: detours,
            },
        }
    }

    pub fn road_summary_dto(&self) -> RoadSourceSummaryDto {
        let start = self.engine.start_pos();
        let summary = get_road_source_summary(start.lat, start.lon);
        let (source_type, label) = match summary.source.as_str() {
            "none" => ("none".to_string(), "未加载路网".to_string()),
            s if s.contains("osm") || s.contains("cache") || s.contains("overpass") => (
                "cache".to_string(),
                format!("OSM缓存 ({}边)", summary.edge_count),
            ),
            _ => (
                "sideload".to_string(),
                format!("侧载路网 ({}边)", summary.edge_count),
            ),
        };
        RoadSourceSummaryDto {
            label,
            edge_count: summary.edge_count,
            source_type,
        }
    }

    pub fn tick_state_dto(&mut self) -> TickStateDto {
        let snap = self.engine.snapshot();
        let current_pos = LatLon::new(snap.lat, snap.lon);
        let (glat, glon) = wgs84_to_gcj02(snap.lat, snap.lon);
        let current_gcj = LatLon::new(glat, glon);

        let sim_enabled = self.sim.is_enabled();
        let sim_snap = self.sim.current_snapshot(snap.lat, snap.lon);
        let sim_alert = if sim_snap.face_verify {
            "face_verify".to_string()
        } else if sim_snap.paused {
            "app_pause".to_string()
        } else {
            "none".to_string()
        };

        let running = snap.mode == "route" || snap.mode == "joystick";
        let cruise_active = snap.mode == "route";
        let has_checkpoint = self.engine.has_resumable_progress()
            || (sim_enabled && self.sim.distance_m() > 0.5);
        let paused_at_checkpoint = !running && has_checkpoint;

        let (rejoin_guide, route_edited_since_pause) = if snap.rejoin_active {
            if let Some(target) = snap.rejoin_target {
                let d = haversine_m(snap.lat, snap.lon, target.lat, target.lon);
                (
                    Some(RejoinGuideDto {
                        active: true,
                        from: current_pos,
                        to: target,
                        distance_m: d,
                        route_edited: snap.route_edited,
                    }),
                    snap.route_edited,
                )
            } else {
                (None, snap.route_edited)
            }
        } else if has_checkpoint {
            if let Some(ref route) = self.cached_route {
                let (needed, target_opt, err_m, edited) = self.engine.preview_rejoin_for(route);
                let guide = if needed {
                    target_opt.map(|to| RejoinGuideDto {
                        active: true,
                        from: current_pos,
                        to,
                        distance_m: err_m,
                        route_edited: edited,
                    })
                } else {
                    None
                };
                (guide, edited)
            } else {
                (None, snap.route_edited)
            }
        } else {
            (None, false)
        };

        let pace_state = self.engine.pace_profile().export_state();
        let distance_m = if sim_enabled {
            self.sim.distance_m().max(snap.route_run_m)
        } else {
            snap.route_run_m.max(snap.moved_m)
        };
        let distance_km = (distance_m / 1000.0 * 10000.0).round() / 10000.0;
        let elapsed_s = if sim_enabled {
            self.sim.elapsed_s().max(pace_state.elapsed_s)
        } else {
            pace_state.elapsed_s
        };
        let rem_m = (self.target_km * 1000.0 - distance_m).max(0.0);
        let ref_speed = if snap.speed_ms > 0.5 {
            snap.speed_ms
        } else {
            1000.0 / snap.pace_sample.session_base_pace_s.max(210.0)
        };
        let eta_s = rem_m / ref_speed.max(0.8);

        let active_pace_s = if running && snap.speed_ms > 0.3 {
            snap.pace_sample.pace_s_per_km
        } else if snap.pace_sample.session_base_pace_s > 0.0 {
            snap.pace_sample.session_base_pace_s
        } else {
            360.0
        };
        let pace_str = format_pace_short(active_pace_s, running || snap.speed_ms > 0.1);

        let (guard_state, guard_label) = if sim_alert == "face_verify" {
            ("danger".to_string(), "模拟人脸验证拦截".to_string())
        } else if sim_alert == "app_pause" {
            ("warn".to_string(), "模拟 App 暂停".to_string())
        } else if let Some(ref hr) = snap.hold_reason {
            if hr == "face" {
                (
                    "danger".to_string(),
                    "OCR 检测到验证弹窗 · 已暂停保护".to_string(),
                )
            } else if hr == "paused" || hr == "pause" {
                (
                    "warn".to_string(),
                    "OCR 检测到 App 暂停 · 护航等待".to_string(),
                )
            } else {
                ("warn".to_string(), format!("运行护航暂停 ({hr})"))
            }
        } else if running && sim_enabled {
            ("safe".to_string(), "仿真巡航中".to_string())
        } else if running {
            ("safe".to_string(), "巡航保护中".to_string())
        } else if has_checkpoint {
            ("warn".to_string(), "已保留断点".to_string())
        } else if sim_enabled {
            ("safe".to_string(), "仿真演练就绪".to_string())
        } else if self.mumu_status.connected {
            ("safe".to_string(), "MuMu12 就绪".to_string())
        } else {
            ("idle".to_string(), "离线待命".to_string())
        };

        let punch_radius = self.sim.punch_radius_m();
        let checkpoints: Vec<VirtualCheckpointDto> = sim_snap
            .checkpoints
            .iter()
            .map(|cp: &VirtualCheckpoint| VirtualCheckpointDto {
                id: format!("cp{}", cp.index + 1),
                label: format!("CP{}", cp.index + 1),
                lat: cp.lat,
                lon: cp.lon,
                radius_m: punch_radius,
                punched: cp.punched,
            })
            .collect();

        let tile_cache = shared_tile_cache();
        let raw_stats = tile_cache.get_stats();
        let tile_stats = TileStatsDto {
            cached_count: raw_stats.disk_hits + raw_stats.net_ok,
            failed_count: raw_stats.failed,
            loading_count: raw_stats.inflight as u64,
            memory_count: tile_cache.mem_len() as u64,
        };

        let (cp_done, cp_total) = if sim_enabled {
            (sim_snap.cp_done, sim_snap.cp_total)
        } else {
            (
                self.ocr_cp_done.unwrap_or(0),
                self.ocr_cp_total.unwrap_or(2),
            )
        };

        TickStateDto {
            connected: self.mumu_status.connected,
            sim_mode: sim_enabled,
            sim_speed_multiplier: sim_snap.speed_multiplier,
            sim_alert,
            running,
            cruise_active,
            has_checkpoint,
            paused_at_checkpoint,
            route_edited_since_pause,
            current_pos,
            current_gcj,
            heading_deg: snap.bearing,
            speed_ms: snap.speed_ms,
            pace_s_per_km: active_pace_s,
            pace_str,
            cadence_spm: snap.pace_sample.cadence_spm,
            distance_km,
            target_km: self.target_km,
            elapsed_s,
            eta_s,
            cp_done,
            cp_total,
            guard_state,
            guard_label,
            pace_phase: snap.pace_sample.phase_label,
            pace_history: snap
                .pace_history
                .iter()
                .map(PaceHistoryPointDto::from)
                .collect(),
            trail: snap.trail,
            rejoin_guide,
            checkpoints,
            tile_stats,
            mumu: self.mumu_status.to_dto(),
            logs: self.logs.iter().cloned().collect(),
        }
    }

    pub fn app_state_dto(&mut self) -> AppStateDto {
        let favorites = self
            .preset_store
            .list_favorites()
            .iter()
            .map(FavoriteSpotDto::from)
            .collect();
        let presets = self.preset_store.list_routes();
        let route = self.route_state_dto();
        let road_summary = self.road_summary_dto();
        let snap = self.engine.snapshot();
        let pace_config = PaceConfigDto::from(self.engine.pace_profile().config());
        let ui_prefs = UiPrefsDto::from(&self.ui_prefs);
        let mut campus = CampusProfileDto::from(&self.campus);
        if !self.ui_prefs.hidden_landmark_ids.is_empty() {
            campus
                .landmarks
                .retain(|lm| !self.ui_prefs.hidden_landmark_ids.contains(&lm.id));
        }
        let start_pos = self.engine.start_pos();
        let tick = self.tick_state_dto();
        let app_profiles = self.app_profile_store.list_all();
        let active_app = self.active_app.clone();

        AppStateDto {
            app_profiles,
            active_app,
            campus,
            start_pos,
            favorites,
            presets,
            route,
            pace_config,
            natural_sway: snap.natural_sway,
            hold_joystick: snap.hold_joystick,
            ui_prefs,
            road_summary,
            tick,
        }
    }
}

fn discover_and_connect_mumu(target_package: &str) -> (MumuStatusState, Option<MumuClient>, String) {
    let disc = discover_mumu(campus::REQUIRED_ANDROID_VERSION);
    let mut client = MumuClient::from_discovery(&disc);

    let instance_name = disc
        .selected
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| format!("MuMu12 #{}", disc.vm_index));
    let mut android_version = disc
        .selected
        .as_ref()
        .map(|s| s.android_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "12".to_string());

    if disc.manager.is_none() || disc.adb.is_none() {
        let status = MumuStatusState {
            connected: false,
            offline_mode: true,
            vm_index: disc.vm_index,
            gateway_port: disc.gateway_port,
            instance_name,
            android_version,
            app_version: String::new(),
            serial: client.serial.clone(),
            adb_path: disc.adb.clone(),
            manager_path: disc.manager.clone(),
            message: "未检测到 MuMu12 安装目录 · 可启用仿真模式或一键配 MuMu12".to_string(),
        };
        return (status, None, "未检测到 MuMu12（进入离线待命）".to_string());
    }

    match client.connect_adb() {
        Ok(serial) => {
            if let Ok(boot) = client.adb_shell(&["getprop", "sys.boot_completed"]) {
                let b = boot.trim();
                if !b.is_empty() && b != "1" {
                    let status = MumuStatusState {
                        connected: false,
                        offline_mode: true,
                        vm_index: client.vm_index,
                        gateway_port: client.gateway_port,
                        instance_name,
                        android_version,
                        app_version: String::new(),
                        serial,
                        adb_path: client.adb_path.clone(),
                        manager_path: client.manager_path.clone(),
                        message: "MuMu12 正在开机启动，等待 Android 系统就绪…".to_string(),
                    };
                    return (
                        status,
                        None,
                        "MuMu12 正在开机启动，等待系统就绪后自动连接".to_string(),
                    );
                }
            }

            if let Ok(rel) = client.adb_shell(&["getprop", "ro.build.version.release"]) {
                if !rel.trim().is_empty() {
                    android_version = rel.trim().to_string();
                }
            }
            let app_version = client
                .adb_shell(&["dumpsys", "package", target_package])
                .ok()
                .and_then(|dump| {
                    dump.split_whitespace()
                        .find_map(|tok| tok.strip_prefix("versionName=").map(str::to_string))
                })
                .unwrap_or_default();

            let msg = format!(
                "已连接 {instance_name} (Android {android_version} · {serial} · 网关:{})",
                client.gateway_port
            );
            let status = MumuStatusState {
                connected: true,
                offline_mode: false,
                vm_index: client.vm_index,
                gateway_port: client.gateway_port,
                instance_name,
                android_version,
                app_version,
                serial,
                adb_path: client.adb_path.clone(),
                manager_path: client.manager_path.clone(),
                message: msg.clone(),
            };
            (status, Some(client), msg)
        }
        Err(err) => {
            let status = MumuStatusState {
                connected: false,
                offline_mode: true,
                vm_index: disc.vm_index,
                gateway_port: disc.gateway_port,
                instance_name,
                android_version,
                app_version: String::new(),
                serial: client.serial.clone(),
                adb_path: disc.adb.clone(),
                manager_path: disc.manager.clone(),
                message: format!("MuMu12 未连接：{err}"),
            };
            (status, None, format!("MuMu12 重连失败：{err}"))
        }
    }
}

fn ensure_connected_mumu_client(state: &AppState) -> Result<MumuClient, String> {
    let target_pkg = {
        let Ok(core) = state.lock() else {
            return Err("内部状态锁异常".to_string());
        };
        if core.mumu_status.connected {
            if let Some(c) = core
                .engine
                .client()
                .cloned()
                .or_else(|| core.mumu_status.build_client())
            {
                return Ok(c);
            }
        }
        core.active_app.package_name.clone()
    };

    let (status, client_opt, log_msg) = discover_and_connect_mumu(&target_pkg);
    let old_feeder = if let Ok(mut core) = state.lock() {
        let ok = status.connected;
        core.mumu_status = status.clone();
        let h = if let Some(ref c) = client_opt {
            core.engine.attach_client_detached(Some(c.clone()))
        } else {
            None
        };
        if ok {
            core.push_log("success", log_msg);
        }
        h
    } else {
        None
    };
    if let Some(h) = old_feeder {
        let _ = h.join();
    }
    client_opt.ok_or_else(|| status.message)
}

fn spawn_ticker_thread(state: AppState) {
    std::thread::spawn(move || {
        let mut last_tick = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(TICK_INTERVAL_MS));
            let now = Instant::now();
            let raw_dt = now.duration_since(last_tick).as_secs_f64().clamp(0.01, 1.0);
            last_tick = now;

            let push_opt = {
                let Ok(mut core) = state.lock() else {
                    continue;
                };

                let sim_enabled = core.sim.is_enabled();
                if sim_enabled {
                    if core.sim.is_face_verify() {
                        core.engine.set_hold(Some("face".to_string()));
                    } else if core.sim.is_paused() {
                        core.engine.set_hold(Some("pause".to_string()));
                    } else if matches!(core.engine.hold_reason(), Some("face" | "pause" | "paused"))
                    {
                        core.engine.set_hold(None);
                    }
                }

                let sim_mult = if sim_enabled {
                    core.sim.speed_multiplier()
                } else {
                    1.0
                };
                let (snap, push_opt) = core.engine.step_detached(raw_dt * sim_mult);

                if sim_enabled {
                    let sim_snap = core.sim.step(raw_dt, snap.lat, snap.lon, snap.speed_ms);
                    if sim_snap.cp_done > core.last_punched_cp_count {
                        core.last_punched_cp_count = sim_snap.cp_done;
                        core.push_log(
                            "success",
                            format!(
                                "虚拟打卡点已触发打卡 ({}/{})",
                                sim_snap.cp_done, sim_snap.cp_total
                            ),
                        );
                    }
                }

                core.drain_engine_logs();

                let is_moving = snap.mode == "route" || snap.mode == "joystick";
                if (is_moving
                    && core.last_checkpoint_save.elapsed()
                        >= Duration::from_secs(CHECKPOINT_SAVE_INTERVAL_SECS))
                    || (core.was_moving && !is_moving)
                {
                    core.save_checkpoint_now();
                }
                core.was_moving = is_moving;
                push_opt
            };

            if let Some((client, lat, lon)) = push_opt {
                let res = client.set_wgs84(lat, lon);
                if let Ok(mut core) = state.lock() {
                    let triggered_pause = core.engine.record_client_push_result(res);
                    if triggered_pause {
                        core.mumu_status.connected = false;
                        core.mumu_status.offline_mode = true;
                        core.mumu_status.message =
                            "MuMu12 定位通信连续失败，已自动暂停并等待重连…".to_string();
                    }
                    core.drain_engine_logs();
                }
            }
        }
    });
}

fn spawn_mumu_background_threads(state: AppState) {
    let reconnect_state = Arc::clone(&state);
    std::thread::Builder::new()
        .name("mumu-auto-reconnect".to_string())
        .spawn(move || {
            let mut first_probe = true;
            loop {
                let target_pkg_opt = reconnect_state.lock().ok().and_then(|core| {
                    if !core.mumu_status.connected && !core.sim.is_enabled() {
                        Some(core.active_app.package_name.clone())
                    } else {
                        None
                    }
                });

                if let Some(target_pkg) = target_pkg_opt {
                    let (status, client_opt, log_msg) = discover_and_connect_mumu(&target_pkg);
                    let (sync_client, old_feeder) = if status.connected && client_opt.is_some() {
                        let mut sync_target = None;
                        let mut detached_h = None;
                        if let Ok(mut core) = reconnect_state.lock() {
                            if !core.mumu_status.connected && !core.sim.is_enabled() {
                                core.mumu_status = status;
                                detached_h = core.engine.attach_client_detached(client_opt.clone());
                                core.push_log("success", log_msg);
                                if core.route_doc.waypoints.is_empty()
                                    && !core.engine.has_resumable_progress()
                                    && !core.engine.is_running()
                                {
                                    sync_target = client_opt;
                                }
                            }
                        }
                        (sync_target, detached_h)
                    } else {
                        if first_probe {
                            if let Ok(mut core) = reconnect_state.lock() {
                                if !core.mumu_status.connected {
                                    core.mumu_status = status;
                                    core.push_log("info", log_msg);
                                }
                            }
                        }
                        (None, None)
                    };
                    if let Some(h) = old_feeder {
                        let _ = h.join();
                    }

                    if let Some(client) = sync_client {
                        if let Ok(Some((lat, lon))) = client.gps_status() {
                            if LatLon::new(lat, lon).is_valid()
                                && (lat.abs() > 1e-6 || lon.abs() > 1e-6)
                            {
                                if let Ok(mut core) = reconnect_state.lock() {
                                    if core.route_doc.waypoints.is_empty()
                                        && !core.engine.has_resumable_progress()
                                        && !core.engine.is_running()
                                    {
                                        core.engine.set_start(lat, lon);
                                        let _ = core.engine.set_position(lat, lon, false, true);
                                        let cached = core.cached_route.clone();
                                        core.sim.set_route(cached, Some(lat), Some(lon), false);
                                        core.push_log(
                                            "info",
                                            format!(
                                                "已读取 MuMu12 当前定位并同步地图起点 ({lat:.6}, {lon:.6})"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    first_probe = false;
                }

                std::thread::sleep(Duration::from_secs(4));
            }
        })
        .ok();
}

fn spawn_live_ocr_guard_thread(state: AppState) {
    std::thread::Builder::new()
        .name("mumu-ocr-guard".to_string())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(2500));
            let probe_ctx = {
                let Ok(core) = state.lock() else {
                    continue;
                };
                let active_or_held = core.engine.is_running()
                    || matches!(core.engine.hold_reason(), Some("face" | "pause" | "paused"));
                if !core.mumu_status.connected || core.sim.is_enabled() || !active_or_held {
                    None
                } else {
                    core.engine
                        .client()
                        .cloned()
                        .or_else(|| core.mumu_status.build_client())
                        .map(|c| {
                            (
                                c,
                                core.active_app.verify_keywords.clone(),
                                core.active_app.name.clone(),
                            )
                        })
                }
            };

            let Some((client, keywords, app_name)) = probe_ctx else {
                continue;
            };
            let Ok(png) = client.screencap_png() else {
                continue;
            };
            let Ok(ocr_state) = analyze_screenshot_png_with_keywords(&png, &keywords) else {
                continue;
            };
            if let Ok(mut core) = state.lock() {
                if !core.mumu_status.connected || core.sim.is_enabled() {
                    continue;
                }
                if let Some(tot) = ocr_state.cp_total {
                    core.ocr_cp_total = Some(tot);
                }
                if let Some(done) = ocr_state.cp_done {
                    let increased = core.ocr_cp_done.map_or(done > 0, |prev| done > prev);
                    core.ocr_cp_done = Some(done);
                    if increased {
                        let tot_s = core
                            .ocr_cp_total
                            .map_or("?".to_string(), |t| t.to_string());
                        core.push_log("success", format!("✔ OCR 识别到打卡完成：{done}/{tot_s}"));
                    }
                }

                if ocr_state.face_verify {
                    if core.engine.hold_reason() != Some("face") {
                        core.engine.set_hold(Some("face".to_string()));
                        core.save_checkpoint_now();
                        core.push_log(
                            "error",
                            format!(
                                "离线视觉守卫：检测到「{app_name}」验证弹窗，已即时停表停摇并保留断点"
                            ),
                        );
                    }
                } else if ocr_state.paused {
                    core.engine.set_hold(Some("paused".to_string()));
                    core.save_checkpoint_now();
                } else if matches!(core.engine.hold_reason(), Some("face" | "paused")) {
                    core.engine.set_hold(None);
                }
                core.drain_engine_logs();
            }
        })
        .ok();
}

// ---------------------------------------------------------------------------
// Tauri IPC Commands (1:1 match with src/api.ts)
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_app_state(state: State<'_, AppState>) -> Result<AppStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    Ok(core.app_state_dto())
}

#[tauri::command]
fn get_tick_state(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    Ok(core.tick_state_dto())
}

#[tauri::command]
async fn search_place(
    state: State<'_, AppState>,
    query: String,
    amap_key: Option<String>,
    region_hint: Option<String>,
    bias_lat: Option<f64>,
    bias_lon: Option<f64>,
) -> Result<Vec<PlaceSearchResultDto>, String> {
    let (landmarks, favorites, default_key, short_name) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let visible_landmarks: Vec<_> = core
            .campus
            .landmarks
            .iter()
            .filter(|lm| !core.ui_prefs.hidden_landmark_ids.contains(&lm.id))
            .cloned()
            .collect();
        (
            visible_landmarks,
            core.preset_store.list_favorites(),
            core.ui_prefs.amap_key.clone(),
            core.campus.short_name.clone(),
        )
    };
    let effective_key = amap_key
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_key);
    let bias_center = match (bias_lat, bias_lon) {
        (Some(lat), Some(lon)) if LatLon::new(lat, lon).is_valid() => Some((lat, lon)),
        _ => None,
    };

    tokio::task::spawn_blocking(move || {
        let results = storage_search_place_with_context(
            &query,
            &effective_key,
            &landmarks,
            &favorites,
            region_hint.as_deref(),
            bias_center,
            true,
        );
        results
            .into_iter()
            .map(|r| {
                let district = match r.source.as_str() {
                    "coords" => "坐标".to_string(),
                    "region" => "行政区".to_string(),
                    "landmark" => short_name.clone(),
                    "favorite" => "自定义".to_string(),
                    "amap" => "高德".to_string(),
                    "arcgis" => "在线检索".to_string(),
                    "nominatim" => "OSM".to_string(),
                    other => other.to_string(),
                };
                PlaceSearchResultDto {
                    name: r.name,
                    district,
                    address: r.address,
                    lat: r.lat,
                    lon: r.lon,
                    source: r.source,
                }
            })
            .collect()
    })
    .await
    .map_err(|e| format!("地名搜索任务异常: {e}"))
}

#[tauri::command]
async fn set_start_position(
    state: State<'_, AppState>,
    lat: f64,
    lon: f64,
    move_current: bool,
) -> Result<AppStateDto, String> {
    if !LatLon::new(lat, lon).is_valid() {
        return Err("起点坐标无效".to_string());
    }

    let sim_enabled = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.sim.is_enabled()
    };

    let state_clone = Arc::clone(&*state);
    let injected = if move_current && !sim_enabled {
        tokio::task::spawn_blocking(move || -> Result<bool, String> {
            match ensure_connected_mumu_client(&state_clone) {
                Ok(client) => {
                    client.set_wgs84(lat, lon)?;
                    Ok(true)
                }
                Err(_) => Ok(false),
            }
        })
        .await
        .map_err(|e| format!("设置起点任务异常: {e}"))?
    } else {
        Ok(false)
    };

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    match injected {
        Err(err) => {
            core.push_log("error", format!("设置起点并注入模拟器定位失败：{err}"));
            return Err(format!("注入模拟器定位失败：{err}"));
        }
        Ok(pushed_to_mumu) => {
            core.engine.set_start(lat, lon);
            if move_current {
                let should_reset_trail = !core.engine.has_resumable_progress();
                core.engine
                    .set_position(lat, lon, false, should_reset_trail)?;
            }
            let cached = core.cached_route.clone();
            core.sim.set_route(cached, Some(lat), Some(lon), true);
            if pushed_to_mumu {
                core.push_log(
                    "success",
                    format!("已设置起跑点并同步传送至 MuMu12 ({lat:.6}, {lon:.6})"),
                );
            } else if move_current && !sim_enabled {
                core.push_log(
                    "warn",
                    format!("未检测到运行中的 MuMu12，仅在本地更新起跑点 ({lat:.6}, {lon:.6})"),
                );
            } else {
                core.push_log("info", format!("已更新起跑点 ({lat:.6}, {lon:.6})"));
            }
        }
    }
    Ok(core.app_state_dto())
}

#[tauri::command]
fn add_favorite(
    state: State<'_, AppState>,
    name: String,
    lat: f64,
    lon: f64,
) -> Result<Vec<FavoriteSpotDto>, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.preset_store
        .add_favorite(&name, lat, lon, CoordSystem::Wgs84)?;
    core.push_log("success", format!("已添加收藏点：{name}"));
    Ok(core
        .preset_store
        .list_favorites()
        .iter()
        .map(FavoriteSpotDto::from)
        .collect())
}

#[tauri::command]
fn update_favorite(
    state: State<'_, AppState>,
    id: String,
    name: String,
    lat: f64,
    lon: f64,
) -> Result<Vec<FavoriteSpotDto>, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.preset_store
        .update_favorite(&id, &name, lat, lon, CoordSystem::Wgs84)?;
    core.push_log("info", format!("已更新自定义地点：{name}"));
    Ok(core
        .preset_store
        .list_favorites()
        .iter()
        .map(FavoriteSpotDto::from)
        .collect())
}

#[tauri::command]
fn remove_favorite(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<FavoriteSpotDto>, String> {
    let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.preset_store.remove_favorite(&id)?;
    Ok(core
        .preset_store
        .list_favorites()
        .iter()
        .map(FavoriteSpotDto::from)
        .collect())
}

#[tauri::command]
fn remove_campus_landmark(
    state: State<'_, AppState>,
    id: String,
) -> Result<AppStateDto, String> {
    let target = id.trim().to_string();
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    if !target.is_empty() && !core.ui_prefs.hidden_landmark_ids.contains(&target) {
        core.ui_prefs.hidden_landmark_ids.push(target);
        let _ = core.ui_prefs.save();
    }
    Ok(core.app_state_dto())
}

#[tauri::command]
fn restore_campus_landmarks(state: State<'_, AppState>) -> Result<AppStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.ui_prefs.hidden_landmark_ids.clear();
    let _ = core.ui_prefs.save();
    Ok(core.app_state_dto())
}

#[tauri::command]
async fn import_campus_dialog(state: State<'_, AppState>) -> Result<Option<AppStateDto>, String> {
    let picked = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("导入校区配置文件 (.campus.json)")
            .add_filter("Campus Profile", &["json"])
            .pick_file()
    })
    .await
    .map_err(|e| format!("文件选择弹窗异常: {e}"))?;

    let Some(path) = picked else {
        return Ok(None);
    };
    let loaded = load_campus_file(&path)?;
    if let Some(ref rp) = loaded.roads_file {
        let _ = register_extra_road_graph(Path::new(rp));
    }

    let (start, _name, sync_client) = {
        let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let start = loaded.default_start_latlon();
        let name = loaded.campus_name.clone();
        core.campus = loaded;
        core.ui_prefs.campus_file = Some(path.to_string_lossy().to_string());
        core.ui_prefs.hidden_landmark_ids.clear();
        let _ = core.ui_prefs.save();

        core.engine.set_start(start.lat, start.lon);
        let sync_client = if !core.engine.has_resumable_progress() {
            let _ = core.engine.set_position(start.lat, start.lon, false, true);
            core.route_doc.set_mode(RouteMode::Polyline);
            core.route_doc.clear();
            core.rebuild_route_cache(false);
            core.push_log(
                "success",
                format!("已导入校区侧载文件：{name} · 请先确定起点并瞬移到位"),
            );
            if !core.sim.is_enabled() && core.mumu_status.connected {
                core.engine
                    .client()
                    .cloned()
                    .or_else(|| core.mumu_status.build_client())
            } else {
                None
            }
        } else {
            let cached = core.cached_route.clone();
            core.sim
                .set_route(cached, Some(start.lat), Some(start.lon), true);
            core.push_log("success", format!("已导入校区侧载文件：{name}"));
            None
        };
        (start, name, sync_client)
    };

    if let Some(client) = sync_client {
        let _ = tokio::task::spawn_blocking(move || client.set_wgs84(start.lat, start.lon)).await;
    }

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    Ok(Some(core.app_state_dto()))
}

#[tauri::command]
async fn export_campus_dialog(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let campus = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.campus.clone()
    };
    let default_name = format!("{}.campus.json", campus.campus_id);
    let picked = tokio::task::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("导出校区配置文件 (.campus.json)")
            .set_file_name(&default_name)
            .add_filter("Campus Profile", &["json"])
            .save_file()
    })
    .await
    .map_err(|e| format!("保存弹窗异常: {e}"))?;

    let Some(path) = picked else {
        return Ok(None);
    };
    export_campus_file(&campus, &path)?;
    let path_str = path.to_string_lossy().to_string();
    if let Ok(mut core) = state.lock() {
        core.push_log("success", format!("已导出校区文件：{path_str}"));
    }
    Ok(Some(path_str))
}

#[tauri::command]
async fn read_mumu_gps(state: State<'_, AppState>) -> Result<Option<LatLon>, String> {
    let state_clone = Arc::clone(&*state);
    let client = match tokio::task::spawn_blocking(move || ensure_connected_mumu_client(&state_clone))
        .await
        .map_err(|e| format!("连接 MuMu12 异常: {e}"))?
    {
        Ok(c) => c,
        Err(reason) => {
            if let Ok(mut core) = state.lock() {
                core.push_log("warn", format!("读取 MuMu12 GPS 失败：{reason}"));
            }
            return Err(format!("未能连接 MuMu12：{reason}"));
        }
    };

    let gps = tokio::task::spawn_blocking(move || client.gps_status())
        .await
        .map_err(|e| format!("读取 MuMu GPS 异常: {e}"))?;

    match gps {
        Ok(Some((lat, lon))) => {
            if !LatLon::new(lat, lon).is_valid() || (lat.abs() <= 1e-6 && lon.abs() <= 1e-6) {
                let msg = "MuMu GPS 尚未获取到有效坐标（0, 0），请先在模拟器内打开跑步软件或地图定位页";
                if let Ok(mut core) = state.lock() {
                    core.push_log("warn", msg);
                }
                return Err(msg.to_string());
            }
            if let Ok(mut core) = state.lock() {
                if !core.engine.is_running() {
                    let has_progress = core.engine.has_resumable_progress();
                    let _ = core.engine.set_position(lat, lon, false, !has_progress);
                    if !has_progress {
                        core.engine.set_start(lat, lon);
                        let cached = core.cached_route.clone();
                        core.sim.set_route(cached, Some(lat), Some(lon), false);
                    }
                }
                core.push_log(
                    "success",
                    format!("已读取 MuMu12 实时 GPS ({lat:.6}, {lon:.6})"),
                );
            }
            Ok(Some(LatLon::new(lat, lon)))
        }
        Ok(None) => {
            let msg = "MuMu12 GPS 暂无缓存定位点（请先在模拟器内触发一次定位或直接点「传送起点」）";
            if let Ok(mut core) = state.lock() {
                core.push_log("warn", msg);
            }
            Err(msg.to_string())
        }
        Err(err) => {
            if let Ok(mut core) = state.lock() {
                core.push_log("warn", format!("读取 MuMu GPS 失败：{err}"));
            }
            Err(format!("读取 MuMu GPS 失败：{err}"))
        }
    }
}

#[cfg(windows)]
fn try_windows_geolocation() -> Option<(f64, f64, Option<f64>)> {
    use windows::core::Interface;
    use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy};
    use windows::Foundation::{IReference, PropertyValue, TimeSpan};

    let access_op = Geolocator::RequestAccessAsync().ok()?;
    let status = access_op.get().ok()?;
    if status != GeolocationAccessStatus::Allowed {
        return None;
    }

    let locator = Geolocator::new().ok()?;
    let _ = locator.SetDesiredAccuracy(PositionAccuracy::High);
    if let Ok(acc_ref) = PropertyValue::CreateUInt32(50).and_then(|pv| pv.cast::<IReference<u32>>())
    {
        let _ = locator.SetDesiredAccuracyInMeters(&acc_ref);
    }

    let max_age = TimeSpan {
        Duration: 60 * 10_000_000,
    };
    let timeout = TimeSpan {
        Duration: 4 * 10_000_000,
    };
    let pos = locator
        .GetGeopositionAsyncWithAgeAndTimeout(max_age, timeout)
        .ok()?
        .get()
        .ok()?;
    let coord = pos.Coordinate().ok()?;
    let point = coord.Point().ok()?;
    let basic = point.Position().ok()?;
    let lat = basic.Latitude;
    let lon = basic.Longitude;
    if !LatLon::new(lat, lon).is_valid() || (lat.abs() <= 1e-6 && lon.abs() <= 1e-6) {
        return None;
    }
    let accuracy_m = coord.Accuracy().ok().filter(|v| v.is_finite() && *v > 0.0);
    Some((lat, lon, accuracy_m))
}

#[cfg(not(windows))]
fn try_windows_geolocation() -> Option<(f64, f64, Option<f64>)> {
    None
}

fn format_ip_geo_label(country_code: Option<&str>, region: &str, city: &str) -> String {
    let place = [region.trim(), city.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let prefix = match country_code {
        Some(cc) if cc.eq_ignore_ascii_case("CN") => "国内直连 IP 定位",
        _ => "IP 粗定位",
    };
    if place.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix} ({place})")
    }
}

fn parse_ip_sb_geoip_json(payload: &serde_json::Value) -> Option<(f64, f64, String)> {
    let lat = payload.get("latitude").and_then(|v| v.as_f64())?;
    let lon = payload.get("longitude").and_then(|v| v.as_f64())?;
    if !LatLon::new(lat, lon).is_valid() || (lat.abs() <= 1e-6 && lon.abs() <= 1e-6) {
        return None;
    }
    let cc = payload.get("country_code").and_then(|v| v.as_str());
    let region = payload.get("region").and_then(|v| v.as_str()).unwrap_or("");
    let city = payload.get("city").and_then(|v| v.as_str()).unwrap_or("");
    Some((lat, lon, format_ip_geo_label(cc, region, city)))
}

fn parse_ipwho_geoip_json(payload: &serde_json::Value) -> Option<(f64, f64, String)> {
    if payload.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    let lat = payload.get("latitude").and_then(|v| v.as_f64())?;
    let lon = payload.get("longitude").and_then(|v| v.as_f64())?;
    if !LatLon::new(lat, lon).is_valid() || (lat.abs() <= 1e-6 && lon.abs() <= 1e-6) {
        return None;
    }
    let cc = payload.get("country_code").and_then(|v| v.as_str());
    let region = payload.get("region").and_then(|v| v.as_str()).unwrap_or("");
    let city = payload.get("city").and_then(|v| v.as_str()).unwrap_or("");
    Some((lat, lon, format_ip_geo_label(cc, region, city)))
}

fn decode_utf8_or_gbk(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.contains('\u{FFFD}') {
            return s.to_string();
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                dw_flags: u32,
                lp_multi_byte_str: *const u8,
                cb_multi_byte: i32,
                lp_wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        if !bytes.is_empty() && bytes.len() <= i32::MAX as usize {
            unsafe {
                let wlen = MultiByteToWideChar(
                    936,
                    0,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    std::ptr::null_mut(),
                    0,
                );
                if wlen > 0 {
                    let mut wbuf = vec![0u16; wlen as usize];
                    let written = MultiByteToWideChar(
                        936,
                        0,
                        bytes.as_ptr(),
                        bytes.len() as i32,
                        wbuf.as_mut_ptr(),
                        wlen,
                    );
                    if written > 0 {
                        return String::from_utf16_lossy(&wbuf[..written as usize]);
                    }
                }
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_pconline_geoip_bytes(bytes: &[u8]) -> Option<(String, String)> {
    let text = decode_utf8_or_gbk(bytes);
    let val = serde_json::from_str::<serde_json::Value>(text.trim()).ok()?;
    let pro = val
        .get("pro")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let city = val
        .get("city")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if pro.is_empty() && city.is_empty() {
        None
    } else {
        Some((pro, city))
    }
}

fn try_ip_geolocation() -> Option<(f64, f64, String)> {
    const IP_SB_URL: &str = "https://api.ip.sb/geoip";
    const PCONLINE_URL: &str = "https://whois.pconline.com.cn/ipJson.jsp?json=true";
    const IPWHO_URL: &str = "https://ipwho.is/";

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;

    rt.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(5))
            .user_agent("schoolrun-killer/1.0")
            .build()
            .ok()?;

        if let Ok(resp) = client.get(IP_SB_URL).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(parsed) = parse_ip_sb_geoip_json(&val) {
                        return Some(parsed);
                    }
                }
            }
        }

        if let Ok(resp) = client.get(PCONLINE_URL).send().await {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    if let Some((pro, city)) = parse_pconline_geoip_bytes(&bytes) {
                        let query = format!("{pro} {city}").trim().to_string();
                        let hits = storage_search_place_with_context(
                            &query,
                            "",
                            &[],
                            &[],
                            None,
                            None,
                            true,
                        );
                        if let Some(hit) = hits.first() {
                            if LatLon::new(hit.lat, hit.lon).is_valid() {
                                return Some((
                                    hit.lat,
                                    hit.lon,
                                    format_ip_geo_label(Some("CN"), &pro, &city),
                                ));
                            }
                        }
                    }
                }
            }
        }

        if let Ok(resp) = client.get(IPWHO_URL).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(parsed) = parse_ipwho_geoip_json(&val) {
                        return Some(parsed);
                    }
                }
            }
        }

        None
    })
}

fn resolve_user_location(
    mumu_client: Option<MumuClient>,
) -> Result<(f64, f64, String, String, Option<f64>), String> {
    if let Some((lat, lon, acc)) = try_windows_geolocation() {
        return Ok((
            lat,
            lon,
            "windows_gps".to_string(),
            "Windows 系统 GPS".to_string(),
            acc,
        ));
    }

    if let Some(client) = mumu_client {
        if let Ok(Some((lat, lon))) = client.gps_status() {
            if LatLon::new(lat, lon).is_valid() && (lat.abs() > 1e-6 || lon.abs() > 1e-6) {
                return Ok((
                    lat,
                    lon,
                    "mumu_gps".to_string(),
                    "MuMu 模拟器当前定位".to_string(),
                    None,
                ));
            }
        }
    }

    if let Some((lat, lon, label)) = try_ip_geolocation() {
        return Ok((lat, lon, "ip_geo".to_string(), label, None));
    }

    Err("未能自动获取系统 GPS 或网络定位，请检查定位权限或直接在地图点选/搜索位置".to_string())
}

#[tauri::command]
async fn locate_user_gps(state: State<'_, AppState>) -> Result<LocateGpsResponseDto, String> {
    let client_opt = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        if core.mumu_status.connected {
            core.mumu_status.build_client()
        } else {
            None
        }
    };

    let (lat, lon, source, label, accuracy_m) =
        tokio::task::spawn_blocking(move || resolve_user_location(client_opt))
            .await
            .map_err(|e| format!("自动定位任务异常: {e}"))??;

    let connected_client = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        if core.mumu_status.connected {
            core.engine
                .client()
                .cloned()
                .or_else(|| core.mumu_status.build_client())
        } else {
            None
        }
    };

    let inject_res: Option<Result<(), String>> = if let Some(client) = connected_client {
        if source == "mumu_gps" {
            Some(Ok(()))
        } else {
            Some(
                tokio::task::spawn_blocking(move || client.set_wgs84(lat, lon))
                    .await
                    .map_err(|e| format!("同步模拟器定位异常: {e}"))
                    .and_then(|r| r),
            )
        }
    } else {
        None
    };

    let (gcj_lat, gcj_lon) = wgs84_to_gcj02(lat, lon);
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.set_start(lat, lon);
    let should_reset_trail = !core.engine.has_resumable_progress();
    let _ = core.engine.set_position(lat, lon, false, should_reset_trail);
    let cached = core.cached_route.clone();
    core.sim.set_route(cached, Some(lat), Some(lon), true);
    match inject_res {
        Some(Ok(())) => core.push_log(
            "success",
            format!("已通过 {label} 定位至 ({lat:.6}, {lon:.6}) 并同步至 MuMu12"),
        ),
        Some(Err(err)) => core.push_log(
            "warn",
            format!("已通过 {label} 定位至 ({lat:.6}, {lon:.6})，但同步写入模拟器失败：{err}"),
        ),
        None => core.push_log(
            "success",
            format!("已通过 {label} 定位至 ({lat:.6}, {lon:.6})"),
        ),
    }

    Ok(LocateGpsResponseDto {
        location: LocateGpsResultDto {
            lat,
            lon,
            gcj_lat,
            gcj_lon,
            source,
            label,
            accuracy_m,
        },
        state: core.app_state_dto(),
    })
}

#[tauri::command]
async fn fetch_map_tile(
    layer: String,
    z: u32,
    x: u32,
    y: u32,
) -> Result<TileFetchResultDto, String> {
    tokio::task::spawn_blocking(move || {
        let Some(norm) = normalize_layer(&layer) else {
            return TileFetchResultDto {
                data_url: None,
                from_cache: false,
                failed: true,
            };
        };
        if norm == "offline" {
            return TileFetchResultDto {
                data_url: None,
                from_cache: false,
                failed: false,
            };
        }
        let cache = shared_tile_cache();
        if let Some(png) = cache.get_cached_png(norm, z, x, y) {
            return TileFetchResultDto {
                data_url: Some(format!(
                    "data:image/png;base64,{}",
                    BASE64_STANDARD.encode(png)
                )),
                from_cache: true,
                failed: false,
            };
        }
        match cache.fetch_tile_data_url(norm, z, x, y) {
            Some(url) => TileFetchResultDto {
                data_url: Some(url),
                from_cache: false,
                failed: false,
            },
            None => TileFetchResultDto {
                data_url: None,
                from_cache: false,
                failed: true,
            },
        }
    })
    .await
    .map_err(|e| format!("加载地图瓦片异常: {e}"))
}

#[tauri::command]
fn retry_failed_tiles() -> usize {
    shared_tile_cache().retry_failed()
}

#[tauri::command]
fn clear_tile_cache(state: State<'_, AppState>) -> Result<(), String> {
    let removed = shared_tile_cache().clear_disk_cache();
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.push_log("info", format!("已清空地图瓦片缓存（清理 {removed} 个文件）"));
    Ok(())
}

#[tauri::command]
fn get_road_edges(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
) -> Vec<RoadEdgeDto> {
    let resp = get_road_edges_in_bbox(lat_min, lon_min, lat_max, lon_max, 2500);
    resp.edges
        .into_iter()
        .map(|e| RoadEdgeDto {
            lat1: e.start.lat,
            lon1: e.start.lon,
            lat2: e.end.lat,
            lon2: e.end.lon,
            kind: Some(e.highway),
        })
        .collect()
}

#[tauri::command]
async fn refresh_viewport_roads(
    state: State<'_, AppState>,
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
) -> Result<AppStateDto, String> {
    let res = tokio::task::spawn_blocking(move || {
        snap_refresh_roads(lat_min, lon_min, lat_max, lon_max, true)
    })
    .await
    .map_err(|e| format!("刷新路网任务异常: {e}"))?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    if res.ok {
        core.rebuild_route_cache(true);
        core.push_log(
            "success",
            format!(
                "已刷新视野路网（新增 {} 瓦片 · {} 条道路边）",
                res.fetched_tiles, res.edge_count
            ),
        );
    } else {
        core.push_log("warn", format!("刷新路网未更新：{}", res.error));
    }
    Ok(core.app_state_dto())
}

#[tauri::command]
fn route_add_point(state: State<'_, AppState>, lat: f64, lon: f64) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    if core.route_doc.mode == RouteMode::Stadium {
        core.route_doc.set_mode(RouteMode::Polyline);
    }
    core.route_doc.add_point(lat, lon);
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_insert_point(
    state: State<'_, AppState>,
    index: usize,
    lat: f64,
    lon: f64,
) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.insert_point(index, lat, lon);
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_move_point(
    state: State<'_, AppState>,
    index: usize,
    lat: f64,
    lon: f64,
    record_undo: bool,
) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.move_point(index, lat, lon, record_undo);
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_remove_point(state: State<'_, AppState>, index: usize) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.remove_point(index);
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_toggle_segment_snap(
    state: State<'_, AppState>,
    seg_idx: usize,
) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.toggle_segment_snap(seg_idx)?;
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_undo(state: State<'_, AppState>) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    if core.route_doc.undo() {
        core.rebuild_route_cache(true);
    }
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_redo(state: State<'_, AppState>) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    if core.route_doc.redo() {
        core.rebuild_route_cache(true);
    }
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_clear(state: State<'_, AppState>) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.set_mode(RouteMode::Polyline);
    core.route_doc.clear();
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_set_options(
    state: State<'_, AppState>,
    mode: String,
    loop_type: String,
    snap_road: bool,
    anti_straight: bool,
    target_km: f64,
) -> Result<RouteStateDto, String> {
    let parsed_mode = RouteMode::parse(&mode)?;
    let parsed_loop = LoopType::parse(&loop_type)?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc.set_mode(parsed_mode);
    core.route_doc.set_loop_type(parsed_loop);
    if core.route_doc.snap_road != snap_road {
        core.route_doc.push_undo_snapshot();
        core.route_doc.snap_road = snap_road;
        core.route_doc.snapped_points = None;
        core.route_doc.detour_segments.clear();
        core.route_doc.snap_source = "none".to_string();
    }
    core.route_doc.anti_straight = anti_straight;
    if target_km.is_finite() && target_km > 0.0 {
        core.target_km = target_km.clamp(0.4, 30.0);
    }
    core.rebuild_route_cache(true);
    Ok(core.route_state_dto())
}

#[tauri::command]
async fn route_snap_online(state: State<'_, AppState>) -> Result<RouteStateDto, String> {
    let (waypoints, closed, seg_snap, mode) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let closed = core.route_doc.loop_type == LoopType::Closed
            && core.route_doc.waypoints.len() >= 3;
        (
            core.route_doc.waypoints.clone(),
            closed,
            core.route_doc.segment_snap.clone(),
            core.route_doc.mode,
        )
    };

    if mode == RouteMode::Stadium || waypoints.len() < 2 {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        return Ok(core.route_state_dto());
    }

    let snap_res = tokio::task::spawn_blocking(move || {
        snap_polyline_detailed(&waypoints, closed, Some(&seg_snap), true)
    })
    .await
    .map_err(|e| format!("在线道路吸附异常: {e}"))?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let source_name = snap_res.source.clone();
    let pt_count = snap_res.points.len();
    core.route_doc.apply_snap_result(
        snap_res.points,
        snap_res.detour_segments,
        &snap_res.source,
    );
    core.rebuild_route_cache(true);
    core.push_log(
        "success",
        format!("已完成在线道路吸附（源：{source_name}，{pt_count} 点）"),
    );
    Ok(core.route_state_dto())
}

fn apply_route_load_stadium6(core: &mut CoreState) -> Result<RouteStateDto, String> {
    let anchors = core.campus.stadium_anchors_latlon();
    if anchors.len() != 6 {
        return Err("当前未导入包含 6 点操场坐标的校区侧载文件（.campus.json），请先在「设备与配置」导入校区文件或直接在地图点选路线。".to_string());
    }
    core.route_doc.set_mode(RouteMode::Stadium);
    core.route_doc
        .replace_points(anchors, Some(true), Some(true));
    core.rebuild_route_cache(true);
    let msg = format!("已载入「{}」6点标准操场轨迹", core.campus.short_name);
    core.push_log("success", msg);
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_load_stadium6(state: State<'_, AppState>) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    apply_route_load_stadium6(&mut core)
}

#[tauri::command]
fn route_save_preset(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<RoutePresetInfo>, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let clean_name = if name.trim().is_empty() {
        format!("路线_{}", core.preset_store.list_routes().len() + 1)
    } else {
        name.trim().to_string()
    };
    let mut doc_clone = core.route_doc.clone();
    core.preset_store
        .save_route(&clean_name, &mut doc_clone, CoordSystem::Wgs84)?;
    core.route_doc.source_path = doc_clone.source_path;
    core.push_log("success", format!("已保存预设路线：{clean_name}"));
    Ok(core.preset_store.list_routes())
}

#[tauri::command]
fn route_load_preset(
    state: State<'_, AppState>,
    path: String,
) -> Result<RouteStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let loaded = core.preset_store.load_route(&path)?;
    core.route_doc = loaded;
    core.rebuild_route_cache(true);
    core.push_log("info", format!("已载入预设路线：{path}"));
    Ok(core.route_state_dto())
}

#[tauri::command]
fn route_delete_preset(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<RoutePresetInfo>, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.preset_store.delete_route(&path)?;
    core.push_log("info", format!("已删除预设路线：{path}"));
    Ok(core.preset_store.list_routes())
}

#[tauri::command]
async fn route_import_dialog(
    state: State<'_, AppState>,
) -> Result<Option<RouteStateDto>, String> {
    let picked = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("导入轨迹文件 (track.json)")
            .add_filter("Track JSON", &["json"])
            .pick_file()
    })
    .await
    .map_err(|e| format!("导入弹窗异常: {e}"))?;

    let Some(path) = picked else {
        return Ok(None);
    };
    let loaded = RouteDocument::load_track_json(&path)?;
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.route_doc = loaded;
    core.rebuild_route_cache(true);
    core.push_log("success", format!("已导入轨迹：{}", path.display()));
    Ok(Some(core.route_state_dto()))
}

#[tauri::command]
async fn route_export_dialog(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let mut doc = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.route_doc.clone()
    };
    let picked = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("导出轨迹文件 (track.json)")
            .set_file_name("track.json")
            .add_filter("Track JSON", &["json"])
            .save_file()
    })
    .await
    .map_err(|e| format!("导出弹窗异常: {e}"))?;

    let Some(path) = picked else {
        return Ok(None);
    };
    doc.save_track_json(&path, CoordSystem::Wgs84, true, None)?;
    let path_str = path.to_string_lossy().to_string();
    if let Ok(mut core) = state.lock() {
        core.push_log("success", format!("已导出轨迹文件：{path_str}"));
    }
    Ok(Some(path_str))
}

#[tauri::command]
async fn start_route_cruise(
    state: State<'_, AppState>,
    restart: Option<bool>,
) -> Result<TickStateDto, String> {
    let do_restart = restart.unwrap_or(false);
    let push_opt = {
        let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let active_route = match core.route_doc.build_route(core.target_km, false) {
            Ok(r) => r,
            Err(err) => {
                core.push_log("warn", err);
                return Ok(core.tick_state_dto());
            }
        };
        core.cached_route = Some(active_route.clone());

        let snap_to_start = do_restart;
        let resume = !do_restart;
        let target_km = core.target_km;
        let start = core.engine.start_pos();

        core.sim.clear_mock_alert();
        if matches!(core.engine.hold_reason(), Some("face" | "pause" | "paused")) {
            core.engine.set_hold(None);
        }

        let push = core.engine.start_route_detached(
            active_route.clone(),
            Some(target_km),
            snap_to_start,
            resume,
        )?;

        if do_restart {
            core.sim
                .reset(Some(active_route), Some(start.lat), Some(start.lon));
            core.last_punched_cp_count = 0;
            core.ocr_cp_done = None;
            core.ocr_cp_total = None;
        } else {
            core.sim.set_route(Some(active_route), None, None, true);
        }

        if !core.sim.is_enabled() && !core.mumu_status.connected {
            core.push_log(
                "warn",
                "当前未连接 MuMu12，将以离线轨迹预览模式运行（不会向模拟器写入定位）",
            );
        }

        core.drain_engine_logs();
        core.save_checkpoint_now();
        push
    };

    if let Some((client, lat, lon)) = push_opt {
        let res = tokio::task::spawn_blocking(move || client.set_wgs84(lat, lon))
            .await
            .map_err(|e| format!("起跑推送定位任务异常: {e}"))?;
        if let Err(err) = res {
            if let Ok(mut core) = state.lock() {
                core.engine.stop_motion();
                core.push_log("error", format!("起跑注入模拟器起点定位失败：{err}"));
            }
            return Err(format!("起跑注入模拟器起点定位失败：{err}"));
        }
    }

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn clear_run_checkpoint(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.stop_motion();
    core.engine.clear_route_progress();
    core.engine.clear_trail();
    core.progress_store.clear();
    let start = core.engine.start_pos();
    let cached = core.cached_route.clone();
    core.sim.reset(cached, Some(start.lat), Some(start.lon));
    core.last_punched_cp_count = 0;
    core.ocr_cp_done = None;
    core.ocr_cp_total = None;
    core.push_log("info", "已清除运行断点与历史进度");
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn emergency_stop(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let (dto, old_feeder) = {
        let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let h = core.engine.emergency_stop_detached();
        core.drain_engine_logs();
        core.save_checkpoint_now();
        (core.tick_state_dto(), h)
    };
    if let Some(h) = old_feeder {
        let _ = h.join();
    }
    Ok(dto)
}

#[tauri::command]
fn set_joystick(
    state: State<'_, AppState>,
    bearing_deg: f64,
    strength: f64,
) -> Result<(), String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.set_joystick(Some(bearing_deg), strength);
    core.drain_engine_logs();
    Ok(())
}

#[tauri::command]
fn stop_joystick(state: State<'_, AppState>) -> Result<(), String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.set_joystick(None, 0.0);
    core.drain_engine_logs();
    Ok(())
}

#[tauri::command]
fn set_speed_override(
    state: State<'_, AppState>,
    speed_ms: f64,
) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.set_speed_override(speed_ms);
    core.push_log(
        "info",
        format!("手动覆盖目标速度：{speed_ms:.2} m/s"),
    );
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn update_pace_config(
    state: State<'_, AppState>,
    cfg: PaceConfigDto,
) -> Result<PaceConfigDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let seed = core.engine.pace_profile().config().seed;
    let new_cfg = cfg.into_pace_config(seed);
    core.engine.update_pace_config(new_cfg.clone());
    core.engine.clear_speed_override();
    core.ui_prefs.pace_config = new_cfg.clone();
    let _ = core.ui_prefs.save();
    Ok(PaceConfigDto::from(&new_cfg))
}

#[tauri::command]
fn set_motion_flags(
    state: State<'_, AppState>,
    natural_sway: bool,
    hold_joystick: bool,
) -> Result<(), String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.set_natural_sway(natural_sway);
    core.engine.set_hold_joystick(hold_joystick);
    Ok(())
}

#[tauri::command]
async fn teleport_to_start(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let (start, sim_enabled) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        (core.engine.start_pos(), core.sim.is_enabled())
    };

    let state_clone = Arc::clone(&*state);
    let injected = if !sim_enabled {
        tokio::task::spawn_blocking(move || -> Result<bool, String> {
            match ensure_connected_mumu_client(&state_clone) {
                Ok(client) => {
                    client.set_wgs84(start.lat, start.lon)?;
                    Ok(true)
                }
                Err(_) => Ok(false),
            }
        })
        .await
        .map_err(|e| format!("传送起点任务异常: {e}"))?
    } else {
        Ok(false)
    };

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    match injected {
        Err(err) => {
            core.push_log("error", format!("传送至起跑点失败：{err}"));
            return Err(format!("传送至起跑点失败：{err}"));
        }
        Ok(pushed_to_mumu) => {
            let should_reset_trail = !core.engine.has_resumable_progress();
            core.engine
                .set_position(start.lat, start.lon, false, should_reset_trail)?;
            if pushed_to_mumu {
                core.push_log(
                    "success",
                    format!("已将 MuMu12 定位传送至起跑点 ({:.6}, {:.6})", start.lat, start.lon),
                );
            } else if sim_enabled {
                core.push_log(
                    "info",
                    format!("仿真模式：已将虚拟跑者复位至起跑点 ({:.6}, {:.6})", start.lat, start.lon),
                );
            } else {
                core.push_log(
                    "warn",
                    format!(
                        "未检测到运行中的 MuMu12，仅在本地地图定位至起跑点 ({:.6}, {:.6})",
                        start.lat, start.lon
                    ),
                );
            }
        }
    }
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn clear_trail(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.clear_trail();
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn toggle_sim_mode(state: State<'_, AppState>, enabled: bool) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.sim.set_enabled(enabled);
    if !enabled && matches!(core.engine.hold_reason(), Some("face" | "pause" | "paused")) {
        core.engine.set_hold(None);
    }
    core.push_log(
        "info",
        if enabled {
            "已开启无 MuMu 仿真演练模式（保留进度与打卡状态）"
        } else {
            "已退出仿真演练模式"
        },
    );
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn set_sim_speed(state: State<'_, AppState>, multiplier: f64) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let actual = core.sim.set_speed_multiplier(multiplier);
    core.push_log("info", format!("仿真倍速已切换为 {actual:.0}x"));
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn sim_trigger_face_verify(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.sim.trigger_face_verify();
    core.engine.set_hold(Some("face".to_string()));
    core.save_checkpoint_now();
    core.push_log(
        "error",
        "仿真告警：检测到「人脸验证」弹窗，已自动停表并保留断点",
    );
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn sim_trigger_app_pause(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.sim.trigger_app_pause();
    core.engine.set_hold(Some("pause".to_string()));
    core.save_checkpoint_now();
    core.push_log(
        "warn",
        "仿真告警：App 进入暂停确认状态，已暂停步频脉冲",
    );
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn sim_clear_alert(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.sim.clear_mock_alert();
    if matches!(core.engine.hold_reason(), Some("face" | "pause" | "paused")) {
        core.engine.set_hold(None);
    }
    core.push_log("success", "已清除仿真告警，可直接点击「继续沿路巡航」");
    Ok(core.tick_state_dto())
}

#[tauri::command]
fn sim_reset(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.engine.stop_motion();
    core.engine.set_hold(None);
    core.engine.clear_route_progress();
    core.engine.clear_trail();
    let start = core.engine.start_pos();
    let _ = core.engine.set_position(start.lat, start.lon, false, true);
    let cached = core.cached_route.clone();
    core.sim.reset(cached, Some(start.lat), Some(start.lon));
    core.last_punched_cp_count = 0;
    core.ocr_cp_done = None;
    core.ocr_cp_total = None;
    core.progress_store.clear();
    core.push_log("info", "仿真演练已重置");
    Ok(core.tick_state_dto())
}

#[tauri::command]
async fn reconnect_mumu(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let target_pkg = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.active_app.package_name.clone()
    };
    let (status, client_opt, log_msg) =
        tokio::task::spawn_blocking(move || discover_and_connect_mumu(&target_pkg))
            .await
            .map_err(|e| format!("重连 MuMu12 任务异常: {e}"))?;

    let (dto, old_feeder) = {
        let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        let ok = status.connected;
        core.mumu_status = status;
        let h = core.engine.attach_client_detached(client_opt);
        core.push_log(if ok { "success" } else { "warn" }, log_msg);
        (core.tick_state_dto(), h)
    };
    if let Some(h) = old_feeder {
        let _ = h.join();
    }
    Ok(dto)
}

#[tauri::command]
async fn run_preflight_check(state: State<'_, AppState>) -> Result<PreflightReportDto, String> {
    let (client_opt, active_app) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        (core.mumu_status.build_client(), core.active_app.clone())
    };

    let profile_for_task = active_app.clone();
    let report = tokio::task::spawn_blocking(move || {
        let mut client = client_opt.unwrap_or_else(MumuClient::discover_default);
        let _ = client.connect_adb();
        cli_run_preflight_check_for_app(&client, &profile_for_task)
    })
    .await
    .map_err(|e| format!("环境自检异常: {e}"))?;

    let is_lepao = active_app.package_name == "com.lptiyu.tanke";
    let app_status = if report.app_version.is_empty() {
        "error".to_string()
    } else if is_lepao && report.app_version != "4.3.1" {
        "warn".to_string()
    } else {
        "pass".to_string()
    };

    let items = vec![
        PreflightCheckItemDto {
            id: "android".to_string(),
            label: "1. Android 12 实例强锁".to_string(),
            status: if report.android_version.is_empty() {
                "error".to_string()
            } else if report.android_version.starts_with("12") {
                "pass".to_string()
            } else {
                "warn".to_string()
            },
            detail: if report.android_version.is_empty() {
                "未读取到 Android 系统版本".to_string()
            } else {
                format!("Android {} (实例 #{})", report.android_version, report.vm_index)
            },
        },
        PreflightCheckItemDto {
            id: "adb".to_string(),
            label: "2. 手机竖屏与分辨率比例".to_string(),
            status: match report.screen_size {
                Some((_, _)) if report.portrait => "pass".to_string(),
                _ => "error".to_string(),
            },
            detail: match report.screen_size {
                Some((w, h)) => format!(
                    "{w}×{h} {}",
                    if report.portrait { "标准竖屏" } else { "横屏异常" }
                ),
                None => "无法读取屏幕分辨率（请确认 MuMu12 已开机）".to_string(),
            },
        },
        PreflightCheckItemDto {
            id: "app".to_string(),
            label: format!("3. 「{}」客户端安装", active_app.name),
            status: app_status,
            detail: if report.app_version.is_empty() {
                format!("未检测到 {}", active_app.package_name)
            } else {
                format!("{} v{}", active_app.package_name, report.app_version)
            },
        },
        PreflightCheckItemDto {
            id: "root".to_string(),
            label: "4. ROOT 与 ro.debuggable 隐身".to_string(),
            status: if report.root_detected {
                "warn".to_string()
            } else {
                "pass".to_string()
            },
            detail: if report.root_detected {
                "检测到 su 或 ro.debuggable=1（建议关闭 ROOT）".to_string()
            } else {
                "非 Root 纯净环境 (root_permission=false)".to_string()
            },
        },
        PreflightCheckItemDto {
            id: "mock".to_string(),
            label: "5. 系统 Mock Location 零暴露".to_string(),
            status: if report.mock_location_active {
                "warn".to_string()
            } else {
                "pass".to_string()
            },
            detail: if report.mock_location_active {
                "检测到安卓内开启模拟定位，请关闭并仅用宿主网关注入".to_string()
            } else {
                "mock_location=0 · 宿主 HAL 层直注".to_string()
            },
        },
        PreflightCheckItemDto {
            id: "hooks".to_string(),
            label: "6. 高危 Hook / 虚拟定位包扫描".to_string(),
            status: if report.hook_packages_found.is_empty() {
                "pass".to_string()
            } else {
                "warn".to_string()
            },
            detail: if report.hook_packages_found.is_empty() {
                "未发现 Xposed / LSPosed / Magisk / FakeLocation 包名".to_string()
            } else {
                format!("检出风险包: {}", report.hook_packages_found.join(", "))
            },
        },
        PreflightCheckItemDto {
            id: "fp".to_string(),
            label: "7. 真机硬件指纹与 QEMU 特征".to_string(),
            status: if report.fingerprint_clean {
                "pass".to_string()
            } else {
                "warn".to_string()
            },
            detail: if report.fingerprint_clean {
                "Build.BRAND/MODEL 与硬件标识无模拟器暴露".to_string()
            } else {
                "疑似暴露模拟器特征，建议在 MuMu 机型设置选真机预设".to_string()
            },
        },
        PreflightCheckItemDto {
            id: "dev".to_string(),
            label: "8. 开发者选项开关隐蔽".to_string(),
            status: if active_app.checks_dev_options && report.dev_options_enabled {
                "warn".to_string()
            } else {
                "pass".to_string()
            },
            detail: if report.dev_options_enabled {
                if active_app.checks_dev_options {
                    "已开启（当前软件会检测开发者选项，建议一键伪装隐藏）".to_string()
                } else {
                    "已开启（当前软件不强制拦截）".to_string()
                }
            } else {
                "development_settings_enabled=0".to_string()
            },
        },
        PreflightCheckItemDto {
            id: "cadence".to_string(),
            label: "9. 加速度计与步幅耦合引擎".to_string(),
            status: if report.has_accelerometer {
                "pass".to_string()
            } else {
                "warn".to_string()
            },
            detail: format!(
                "传感器: {} · {}",
                if report.has_accelerometer { "在线" } else { "未检出" },
                active_app.cadence_model.label()
            ),
        },
        PreflightCheckItemDto {
            id: "gps".to_string(),
            label: "10. 模拟器定位服务总开关".to_string(),
            status: if report.location_enabled == Some(true) {
                "pass".to_string()
            } else {
                "warn".to_string()
            },
            detail: match report.location_enabled {
                Some(true) => "GPS 定位服务已开启".to_string(),
                Some(false) => "未开启（起跑前将自动尝试开启）".to_string(),
                None => "离线未知".to_string(),
            },
        },
    ];

    let dto = PreflightReportDto {
        ok: report.ok,
        vm_index: report.vm_index,
        android_version: report.android_version,
        app_version: report.app_version,
        items,
        errors: report.errors,
        warnings: report.warnings,
    };

    if let Ok(mut core) = state.lock() {
        core.push_log(
            if dto.ok { "success" } else { "warn" },
            if dto.ok && dto.warnings.is_empty() {
                format!("「{}」反模拟器 10 项体检全部通过", active_app.name)
            } else {
                format!(
                    "「{}」体检完成：{} 个错误，{} 个警告",
                    active_app.name,
                    dto.errors.len(),
                    dto.warnings.len()
                )
            },
        );
    }

    Ok(dto)
}

#[tauri::command]
async fn provision_mumu12(state: State<'_, AppState>) -> Result<ProvisionActionResultDto, String> {
    let logs_buf = Arc::new(Mutex::new(Vec::<String>::new()));
    let logs_cb = Arc::clone(&logs_buf);
    let state_for_log = Arc::clone(&*state);
    let target_pkg = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.active_app.package_name.clone()
    };

    let res = tokio::task::spawn_blocking(move || {
        let prov_res = install_and_configure_mumu(None, true, true, |msg| {
            if let Ok(mut g) = logs_cb.lock() {
                g.push(msg.to_string());
            }
            if let Ok(mut core) = state_for_log.lock() {
                core.push_log("info", msg.to_string());
            }
        })?;
        let conn = discover_and_connect_mumu(&target_pkg);
        Ok::<_, String>((prov_res, conn))
    })
    .await
    .map_err(|e| format!("配置 MuMu12 任务异常: {e}"))?;

    let collected = logs_buf.lock().map(|g| g.clone()).unwrap_or_default();
    let (res_dto, old_feeder) = {
        let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;

        match res {
            Ok((prov, (status, client_opt, _))) => {
                let detail = format!(
                    "已就绪 Android {} 实例 #{} ({})",
                    prov.android_version, prov.vm_index, prov.serial
                );
                let h = if status.connected {
                    core.mumu_status = status;
                    core.engine.attach_client_detached(client_opt)
                } else {
                    core.mumu_status.vm_index = prov.vm_index;
                    core.mumu_status.gateway_port = status.gateway_port;
                    core.mumu_status.android_version = prov.android_version;
                    core.mumu_status.serial = prov.serial;
                    core.mumu_status.manager_path = Some(prov.manager_path);
                    core.mumu_status.adb_path = prov.adb_path;
                    let built_client = core.mumu_status.build_client();
                    core.engine.attach_client_detached(built_client)
                };
                core.push_log("success", detail.clone());
                (
                    Ok(ProvisionActionResultDto {
                        ok: true,
                        title: "MuMu12 Android 12 部署完成".to_string(),
                        detail,
                        logs: collected,
                    }),
                    h,
                )
            }
            Err(err) => {
                core.push_log("error", format!("一键配 MuMu12 失败：{err}"));
                (
                    Ok(ProvisionActionResultDto {
                        ok: false,
                        title: "MuMu12 部署未完成".to_string(),
                        detail: err,
                        logs: collected,
                    }),
                    None,
                )
            }
        }
    };
    if let Some(h) = old_feeder {
        let _ = h.join();
    }
    res_dto
}

#[tauri::command]
async fn provision_lepao431(state: State<'_, AppState>) -> Result<ProvisionActionResultDto, String> {
    let client_opt = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.mumu_status.build_client()
    };

    let logs_buf = Arc::new(Mutex::new(Vec::<String>::new()));
    let logs_cb = Arc::clone(&logs_buf);
    let state_for_log = Arc::clone(&*state);

    let res = tokio::task::spawn_blocking(move || -> Result<(String, bool), String> {
        let push_live = |msg: &str| {
            if let Ok(mut g) = logs_cb.lock() {
                g.push(msg.to_string());
            }
            if let Ok(mut core) = state_for_log.lock() {
                core.push_log("info", msg.to_string());
            }
        };

        let (apk, downloaded_online) = ensure_lepao_apk(&[], None, &push_live)?;

        let mut client = client_opt.unwrap_or_else(MumuClient::discover_default);
        match (client.adb_path.clone(), client.connect_adb()) {
            (Some(adb), Ok(live_serial)) if adb.is_file() => {
                let status = install_lepao_apk(&adb, &live_serial, &apk, true, &push_live)?;
                Ok((
                    format!(
                        "已{}并安装步道乐跑 v4.3.1 (实例 #{}, versionCode={:?}, 防自动更新={})",
                        if downloaded_online { "联网下载" } else { "校验本地包" },
                        client.vm_index,
                        status.version_code,
                        status.protected
                    ),
                    true,
                ))
            }
            _ => Ok((
                format!(
                    "已{}步道乐跑 v4.3.1 官方包（SHA-256 校验通过，已缓存于 {}）；当前未检测到已启动的 MuMu12 实例，启动模拟器后再点一次即可直接装入。",
                    if downloaded_online { "联网下载" } else { "就绪" },
                    apk.display()
                ),
                false,
            )),
        }
    })
    .await
    .map_err(|e| format!("下载/安装乐跑任务异常: {e}"))?;

    let collected = logs_buf.lock().map(|g| g.clone()).unwrap_or_default();
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;

    match res {
        Ok((detail, installed_into_vm)) => {
            if installed_into_vm {
                core.mumu_status.app_version = "4.3.1".to_string();
            }
            core.push_log("success", detail.clone());
            Ok(ProvisionActionResultDto {
                ok: true,
                title: if installed_into_vm {
                    "步道乐跑 4.3.1 下载并安装完成".to_string()
                } else {
                    "步道乐跑 4.3.1 已下载缓存就绪".to_string()
                },
                detail,
                logs: collected,
            })
        }
        Err(err) => {
            core.push_log("error", format!("获取/安装乐跑 4.3.1 失败：{err}"));
            Ok(ProvisionActionResultDto {
                ok: false,
                title: "获取/安装乐跑 4.3.1 失败".to_string(),
                detail: err,
                logs: collected,
            })
        }
    }
}

#[tauri::command]
async fn apply_anti_update(state: State<'_, AppState>) -> Result<ProvisionActionResultDto, String> {
    let (adb_opt, serial) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        (core.mumu_status.adb_path.clone(), core.mumu_status.serial.clone())
    };

    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let adb = match adb_opt {
            Some(p) if p.is_file() => p,
            _ => {
                let disc = discover_mumu(campus::REQUIRED_ANDROID_VERSION);
                disc.adb.ok_or_else(|| "未找到 adb.exe，请先连接 MuMu12".to_string())?
            }
        };
        let status = apply_anti_auto_update(&adb, &serial)?;
        Ok(format!(
            "REQUEST_INSTALL_PACKAGES={}, auto_update_apps={}, 已禁用商店 {} 个",
            status.request_install_packages,
            status.auto_update_apps,
            status.disabled_stores.len()
        ))
    })
    .await
    .map_err(|e| format!("锁定防更新异常: {e}"))?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    match res {
        Ok(detail) => {
            core.push_log("success", format!("已锁定防自动更新规则：{detail}"));
            Ok(ProvisionActionResultDto {
                ok: true,
                title: "防自动更新已锁定".to_string(),
                detail,
                logs: Vec::new(),
            })
        }
        Err(err) => {
            core.push_log("error", format!("锁定防自动更新失败：{err}"));
            Ok(ProvisionActionResultDto {
                ok: false,
                title: "锁定防自动更新失败".to_string(),
                detail: err,
                logs: Vec::new(),
            })
        }
    }
}

#[tauri::command]
fn select_target_app(
    state: State<'_, AppState>,
    app_id: String,
    apply_recommended_pace: Option<bool>,
) -> Result<AppStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let profile = core.app_profile_store.find_or_default(app_id.trim());
    core.active_app = profile.clone();
    core.ui_prefs.target_app_id = profile.id.clone();
    core.engine
        .set_app_cadence_profile(profile.cadence_model, profile.shake_ratio);

    if apply_recommended_pace.unwrap_or(false) {
        let mut cfg = core.engine.pace_profile().config().clone();
        cfg.min_pace_min = profile.recommended_min_pace_min;
        cfg.max_pace_min = profile.recommended_max_pace_min;
        core.engine.update_pace_config(cfg.clone());
        core.engine.clear_speed_override();
        core.ui_prefs.pace_config = cfg;
    }
    let _ = core.ui_prefs.save();
    core.push_log(
        "success",
        format!(
            "已切换目标软件为「{}」({}) · 步态引擎：{}",
            profile.name,
            profile.package_name,
            profile.cadence_model.label()
        ),
    );
    Ok(core.app_state_dto())
}

#[tauri::command]
fn upsert_custom_app(
    state: State<'_, AppState>,
    input: CustomAppInput,
) -> Result<AppStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let saved = core.app_profile_store.upsert_custom(input)?;
    core.active_app = saved.clone();
    core.ui_prefs.target_app_id = saved.id.clone();
    core.engine
        .set_app_cadence_profile(saved.cadence_model, saved.shake_ratio);
    let _ = core.ui_prefs.save();
    core.push_log(
        "success",
        format!("已保存并启用自定义校园跑软件：「{}」({})", saved.name, saved.package_name),
    );
    Ok(core.app_state_dto())
}

#[tauri::command]
fn remove_custom_app(
    state: State<'_, AppState>,
    app_id: String,
) -> Result<AppStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    let removed = core.app_profile_store.remove_custom(app_id.trim())?;
    if removed && core.active_app.id == app_id.trim() {
        let fallback = core.app_profile_store.find_or_default("zjwh_campus");
        core.active_app = fallback.clone();
        core.ui_prefs.target_app_id = fallback.id;
        core.engine
            .set_app_cadence_profile(fallback.cadence_model, fallback.shake_ratio);
        let _ = core.ui_prefs.save();
    }
    if removed {
        core.push_log("info", "已移除自定义软件配置");
    }
    Ok(core.app_state_dto())
}

#[tauri::command]
async fn scan_installed_apps(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let client_opt = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        core.mumu_status.build_client()
    };
    tokio::task::spawn_blocking(move || {
        let mut client = client_opt.unwrap_or_else(MumuClient::discover_default);
        client.connect_adb()?;
        let raw = client.adb_shell(&["pm", "list", "packages", "-3"])?;
        let mut pkgs: Vec<String> = raw
            .lines()
            .filter_map(|l| l.trim().strip_prefix("package:").map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        pkgs.sort();
        pkgs.dedup();
        Ok(pkgs)
    })
    .await
    .map_err(|e| format!("扫描已安装应用异常: {e}"))?
}

#[tauri::command]
async fn launch_target_app(state: State<'_, AppState>) -> Result<ProvisionActionResultDto, String> {
    let (client_opt, app_name, pkg) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        (
            core.mumu_status.build_client(),
            core.active_app.name.clone(),
            core.active_app.package_name.clone(),
        )
    };

    let app_name_cl = app_name.clone();
    let pkg_cl = pkg.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let mut client = client_opt.unwrap_or_else(MumuClient::discover_default);
        client.connect_adb()?;
        let out = client.adb_shell(&[
            "monkey",
            "-p",
            &pkg_cl,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])?;
        if out.to_ascii_lowercase().contains("no activities found") {
            return Err(format!("模拟器中未安装 {pkg_cl} 或无主启动入口"));
        }
        Ok(format!("已在 MuMu12 实例 #{} 中唤起「{app_name_cl}」({pkg_cl})", client.vm_index))
    })
    .await
    .map_err(|e| format!("启动目标软件异常: {e}"))?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    match res {
        Ok(detail) => {
            core.push_log("success", detail.clone());
            Ok(ProvisionActionResultDto {
                ok: true,
                title: format!("已启动 {app_name}"),
                detail,
                logs: Vec::new(),
            })
        }
        Err(err) => {
            core.push_log("warn", format!("启动「{app_name}」失败：{err}"));
            Ok(ProvisionActionResultDto {
                ok: false,
                title: format!("启动 {app_name} 失败"),
                detail: err,
                logs: Vec::new(),
            })
        }
    }
}

#[tauri::command]
async fn harden_mumu12_stealth(
    state: State<'_, AppState>,
) -> Result<ProvisionActionResultDto, String> {
    let (vm_index, mgr_opt, client_opt, app_name) = {
        let core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
        (
            core.mumu_status.vm_index,
            core.mumu_status.manager_path.clone(),
            core.mumu_status.build_client(),
            core.active_app.name.clone(),
        )
    };

    let res = tokio::task::spawn_blocking(move || -> Result<(String, Vec<String>), String> {
        let disc = discover_mumu(campus::REQUIRED_ANDROID_VERSION);
        let had_mgr = mgr_opt.as_ref().is_some_and(|p| p.is_file());
        let mgr = mgr_opt
            .filter(|p| p.is_file())
            .or(disc.manager.clone())
            .ok_or_else(|| "未检测到 MuMuManager.exe，请先安装 MuMu 模拟器 12".to_string())?;
        let idx = if had_mgr { vm_index } else { disc.vm_index };
        let idx_str = idx.to_string();
        let mut logs = Vec::new();

        for (key, val) in MUMU_ANDROID12_SETTINGS {
            let _ = hidden_command(&mgr)
                .args(["setting", "-v", &idx_str, "--key", key, "--value", val])
                .output();
        }
        logs.push(format!(
            "已写入实例 #{idx} 底层策略：关闭 ROOT / 只读系统盘 / 1080×1920 竖屏锁定"
        ));

        let mut client = client_opt.unwrap_or_else(|| MumuClient::from_discovery(&disc));
        if client.connect_adb().is_ok() {
            let _ = client.adb_shell(&["settings", "put", "secure", "mock_location", "0"]);
            let _ = client.adb_shell(&[
                "settings",
                "put",
                "global",
                "development_settings_enabled",
                "0",
            ]);
            let _ = client.adb_shell(&["settings", "put", "system", "accelerometer_rotation", "0"]);
            let _ = client.adb_shell(&["settings", "put", "system", "user_rotation", "0"]);
            let _ = client.ensure_gps_enabled();
            logs.push(
                "已通过 ADB 清理系统级标志：mock_location=0 / 隐藏开发者选项 / 开启定位服务"
                    .to_string(),
            );
        } else {
            logs.push("实例当前未启动，在线标志将在实例开机后自动生效".to_string());
        }

        let summary = format!(
            "实例 #{idx} 已完成「{app_name}」反模拟器伪装加固（若修改过机型/ROOT，重启模拟器生效）"
        );
        Ok((summary, logs))
    })
    .await
    .map_err(|e| format!("反模拟器加固任务异常: {e}"))?;

    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    match res {
        Ok((detail, logs)) => {
            for l in &logs {
                core.push_log("info", l.clone());
            }
            core.push_log("success", detail.clone());
            Ok(ProvisionActionResultDto {
                ok: true,
                title: "MuMu12 反模拟器伪装加固完成".to_string(),
                detail,
                logs,
            })
        }
        Err(err) => {
            core.push_log("error", format!("反模拟器加固失败：{err}"));
            Ok(ProvisionActionResultDto {
                ok: false,
                title: "反模拟器加固失败".to_string(),
                detail: err,
                logs: Vec::new(),
            })
        }
    }
}

#[tauri::command]
fn save_ui_prefs(state: State<'_, AppState>, prefs: UiPrefsDto) -> Result<UiPrefsDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.ui_prefs.accent = prefs.accent.clone();
    core.ui_prefs.mode = if prefs.color_mode.eq_ignore_ascii_case("light") {
        "light".to_string()
    } else {
        "dark".to_string()
    };
    core.ui_prefs.tile_layer = match prefs.map_layer.as_str() {
        "dark" | "amap_dark" => "amap_dark".to_string(),
        "amap_vec" | "amap" => "amap_vec".to_string(),
        "amap_sat" => "amap_sat".to_string(),
        "osm" => "osm".to_string(),
        "offline" => "offline".to_string(),
        _ => "amap_dark".to_string(),
    };
    core.ui_prefs.show_road_overlay = prefs.show_roads;
    core.ui_prefs.follow_runner = prefs.follow_runner;
    core.ui_prefs.amap_key = prefs.amap_key.clone();
    core.ui_prefs.save()?;
    Ok(UiPrefsDto::from(&core.ui_prefs))
}

#[tauri::command]
fn clear_logs(state: State<'_, AppState>) -> Result<TickStateDto, String> {
    let mut core = state.lock().map_err(|_| "内部状态锁异常".to_string())?;
    core.logs.clear();
    Ok(core.tick_state_dto())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let shared_state: AppState = Arc::new(Mutex::new(CoreState::init_default()));

    // Spawn 160ms background ticker thread + 4s auto-reconnect + 2.5s live OCR popup guard
    spawn_ticker_thread(Arc::clone(&shared_state));
    spawn_mumu_background_threads(Arc::clone(&shared_state));
    spawn_live_ocr_guard_thread(Arc::clone(&shared_state));

    tauri::Builder::default()
        .manage(shared_state)
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                let state = window.state::<AppState>();
                if let Ok(mut core) = state.lock() {
                    core.engine.stop_motion();
                    core.save_checkpoint_now();
                };
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_state,
            get_tick_state,
            search_place,
            set_start_position,
            add_favorite,
            update_favorite,
            remove_favorite,
            remove_campus_landmark,
            restore_campus_landmarks,
            import_campus_dialog,
            export_campus_dialog,
            read_mumu_gps,
            locate_user_gps,
            fetch_map_tile,
            retry_failed_tiles,
            clear_tile_cache,
            get_road_edges,
            refresh_viewport_roads,
            route_add_point,
            route_insert_point,
            route_move_point,
            route_remove_point,
            route_toggle_segment_snap,
            route_undo,
            route_redo,
            route_clear,
            route_set_options,
            route_snap_online,
            route_load_stadium6,
            route_save_preset,
            route_load_preset,
            route_delete_preset,
            route_import_dialog,
            route_export_dialog,
            start_route_cruise,
            clear_run_checkpoint,
            emergency_stop,
            set_joystick,
            stop_joystick,
            set_speed_override,
            update_pace_config,
            set_motion_flags,
            teleport_to_start,
            clear_trail,
            toggle_sim_mode,
            set_sim_speed,
            sim_trigger_face_verify,
            sim_trigger_app_pause,
            sim_clear_alert,
            sim_reset,
            reconnect_mumu,
            run_preflight_check,
            provision_mumu12,
            provision_lepao431,
            apply_anti_update,
            select_target_app,
            upsert_custom_app,
            remove_custom_app,
            scan_installed_apps,
            launch_target_app,
            harden_mumu12_stealth,
            save_ui_prefs,
            clear_logs,
        ])
        .run(tauri::generate_context!())
        .expect("error while running SchoolRun Killer Tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_core_state() -> CoreState {
        let dir = std::env::temp_dir().join(format!(
            "lepao_lib_dto_test_{}_{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let campus = builtin_beijing_default_profile();
        let start = campus.default_start_latlon();
        let pace_cfg = PaceConfig::default();
        let app_profile_store = AppProfileStore::new(&dir);
        let active_app = app_profile_store.find_or_default("zjwh_campus");
        let mut engine = MotionEngine::new(start.lat, start.lon, pace_cfg);
        engine.set_app_cadence_profile(active_app.cadence_model, active_app.shake_ratio);
        let anchors = vec![
            LatLon::new(39.904960, 116.407360),
            LatLon::new(39.904623, 116.407774),
            LatLon::new(39.903800, 116.407822),
            LatLon::new(39.903443, 116.407430),
            LatLon::new(39.903780, 116.407016),
            LatLon::new(39.904603, 116.406968),
        ];
        let route_doc =
            RouteDocument::new(anchors, RouteMode::Stadium, LoopType::Closed, true, true);
        let sim = SimRunDriver::new(3.0, 2, 1.0, start.lat, start.lon);

        let mut core = CoreState {
            engine,
            sim,
            route_doc,
            cached_route: None,
            app_profile_store,
            active_app,
            campus,
            ui_prefs: UiPrefs::default(),
            progress_store: RunProgressStore::new(Some(dir.join("run_checkpoint.json"))),
            preset_store: PresetStore::new(Some(PathBuf::from(&dir))),
            mumu_status: MumuStatusState::default(),
            target_km: 3.0,
            logs: VecDeque::with_capacity(MAX_LOG_LINES),
            next_log_id: 1,
            last_checkpoint_save: Instant::now(),
            was_moving: false,
            last_punched_cp_count: 0,
            ocr_cp_done: None,
            ocr_cp_total: None,
        };
        core.rebuild_route_cache(false);
        core
    }

    #[test]
    fn dto_get_app_state_matches_typescript_contract() {
        let mut core = temp_core_state();
        let app_dto = core.app_state_dto();
        let val = serde_json::to_value(&app_dto).expect("serialize AppStateDto");

        // Top-level AppState keys from src/types.ts
        for key in [
            "appProfiles",
            "activeApp",
            "campus",
            "startPos",
            "favorites",
            "presets",
            "route",
            "paceConfig",
            "naturalSway",
            "holdJoystick",
            "uiPrefs",
            "roadSummary",
            "tick",
        ] {
            assert!(val.get(key).is_some(), "missing AppState.{key}");
        }
        assert_eq!(val["appProfiles"].as_array().unwrap().len(), 8);
        assert_eq!(val["activeApp"]["id"], "zjwh_campus");

        // CampusProfile keys (defaultStart is {lat, lon}, stadiumAnchors is LatLon[])
        let campus = &val["campus"];
        assert_eq!(campus["campusId"], "beijing-default");
        assert!(campus["defaultStart"]["lat"].is_f64());
        assert!(campus["defaultStart"]["lon"].is_f64());
        assert!(campus["stadiumAnchors"].as_array().unwrap().is_empty());
        assert!(campus["landmarks"].as_array().unwrap().is_empty());

        // UiPrefs keys
        let prefs = &val["uiPrefs"];
        assert_eq!(prefs["mapLayer"], "dark");
        assert_eq!(prefs["colorMode"], "dark");
        assert!(prefs["showRoads"].is_boolean());
        assert!(prefs["followRunner"].is_boolean());

        // RouteState keys
        let route = &val["route"];
        assert_eq!(route["mode"], "stadium");
        assert_eq!(route["loopType"], "closed");
        assert!(route["inspect"]["lapDistanceM"].as_f64().unwrap() > 300.0);
        assert!(route["stadiumInnerLoop"].as_array().unwrap().len() > 10);

        // TickState keys
        let tick = &val["tick"];
        for key in [
            "connected",
            "simMode",
            "simSpeedMultiplier",
            "simAlert",
            "running",
            "cruiseActive",
            "hasCheckpoint",
            "pausedAtCheckpoint",
            "routeEditedSincePause",
            "currentPos",
            "currentGcj",
            "headingDeg",
            "speedMs",
            "paceSPerKm",
            "paceStr",
            "cadenceSpm",
            "distanceKm",
            "targetKm",
            "elapsedS",
            "etaS",
            "cpDone",
            "cpTotal",
            "guardState",
            "guardLabel",
            "pacePhase",
            "paceHistory",
            "trail",
            "checkpoints",
            "tileStats",
            "mumu",
            "logs",
        ] {
            assert!(tick.get(key).is_some(), "missing TickState.{key}");
        }
    }

    #[test]
    fn startup_starts_with_empty_route_and_manual_stadium6_loads_6_points() {
        let dir = std::env::temp_dir().join(format!(
            "lepao_lib_empty_startup_{}_{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("LEPAO_CONFIG_DIR", &dir);
        std::env::set_var("LEPAO_PROGRESS_PATH", dir.join("run_checkpoint.json"));
        std::env::set_var("LEPAO_UI_CONFIG_PATH", dir.join("console_ui.json"));

        let mut core = CoreState::init_default();
        std::env::remove_var("LEPAO_CONFIG_DIR");
        std::env::remove_var("LEPAO_PROGRESS_PATH");
        std::env::remove_var("LEPAO_UI_CONFIG_PATH");
        let app_dto = core.app_state_dto();
        assert_eq!(app_dto.route.mode, "polyline");
        assert!(app_dto.route.waypoints.is_empty());
        assert!(app_dto.route.resolved_polyline.is_empty());

        // Default Beijing profile has no 6-point anchors -> friendly guidance error
        assert!(core.campus.stadium_anchors_latlon().is_empty());
        let empty_err = apply_route_load_stadium6(&mut core).unwrap_err();
        assert!(empty_err.contains(".campus.json"));

        // Sideloaded generic Beijing template has 6 stadium anchors -> route_load_stadium6 loads all 6
        let generic_raw = include_str!("../data/campuses/generic_template.campus.json");
        core.campus = campus::parse_campus_json_str(generic_raw, None).unwrap();
        let loaded_dto = apply_route_load_stadium6(&mut core).unwrap();
        assert_eq!(loaded_dto.mode, "stadium");
        assert_eq!(loaded_dto.waypoints.len(), 6);
        assert!(loaded_dto.inspect.lap_distance_m > 300.0);

        // Pre-run start teleport / move resets trail to 1 point (no diagonal line)
        assert!(!core.engine.has_resumable_progress());
        let new_lat = 39.905500;
        let new_lon = 116.408500;
        core.engine.set_start(new_lat, new_lon);
        let should_reset_trail = !core.engine.has_resumable_progress();
        core.engine
            .set_position(new_lat, new_lon, true, should_reset_trail)
            .unwrap();
        assert_eq!(core.engine.snapshot().trail.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dto_update_pace_config_and_start_route_cruise_preserve_progress() {
        let mut core = temp_core_state();

        // Simulate PaceConfigDto roundtrip from frontend JSON
        let incoming = r#"{
            "enabled": true,
            "minPaceMin": 5.2,
            "maxPaceMin": 6.4,
            "style": "wave",
            "cornerSlowdown": true,
            "jitterRatio": 0.08
        }"#;
        let dto: PaceConfigDto = serde_json::from_str(incoming).expect("parse PaceConfigDto");
        let seed = core.engine.pace_profile().config().seed;
        let updated = dto.into_pace_config(seed);
        core.engine.update_pace_config(updated.clone());
        let out_dto = PaceConfigDto::from(core.engine.pace_profile().config());
        let out_json = serde_json::to_value(&out_dto).unwrap();
        assert_eq!(out_json["style"], "wave");
        assert!((out_json["minPaceMin"].as_f64().unwrap() - 5.2).abs() < 1e-6);

        // Start cruise with sim enabled, run a few ticks, pause, edit route, and resume (restart=false)
        core.sim.set_enabled(true);
        let route = core.route_doc.build_route(core.target_km, false).unwrap();
        core.engine
            .start_route(route.clone(), Some(core.target_km), true, false)
            .unwrap();
        core.sim.set_route(Some(route), None, None, false);
        for _ in 0..10 {
            let snap = core.engine.step(0.5);
            core.sim.step(0.5, snap.lat, snap.lon, snap.speed_ms);
        }
        let ran_before = core.engine.snapshot().route_run_m;
        assert!(ran_before > 5.0);
        core.engine.emergency_stop();
        core.save_checkpoint_now();

        // Edit route slightly and resume with snap_to_start=false, resume=true
        core.route_doc.set_mode(RouteMode::Polyline);
        core.route_doc.waypoints[0].lat += 0.0002;
        core.rebuild_route_cache(true);
        let edited_route = core.cached_route.clone().unwrap();
        core.engine
            .start_route(edited_route, Some(core.target_km), false, true)
            .unwrap();
        let tick = core.tick_state_dto();
        assert!(tick.running);
        assert!(tick.cruise_active);
        assert!(tick.distance_km * 1000.0 >= ran_before - 0.1);
        assert_eq!(tick.sim_mode, true);
    }

    #[test]
    fn dto_locate_gps_response_matches_typescript_contract() {
        let mut core = temp_core_state();
        let (glat, glon) = wgs84_to_gcj02(39.9042, 116.4074);
        let resp = LocateGpsResponseDto {
            location: LocateGpsResultDto {
                lat: 39.9042,
                lon: 116.4074,
                gcj_lat: glat,
                gcj_lon: glon,
                source: "windows_gps".to_string(),
                label: "Windows 系统 GPS".to_string(),
                accuracy_m: Some(15.0),
            },
            state: core.app_state_dto(),
        };
        let val = serde_json::to_value(&resp).expect("serialize LocateGpsResponseDto");
        assert!(val.get("state").is_some());
        let loc = &val["location"];
        assert!(loc["lat"].is_f64());
        assert!(loc["lon"].is_f64());
        assert!(loc["gcjLat"].is_f64());
        assert!(loc["gcjLon"].is_f64());
        assert_eq!(loc["source"], "windows_gps");
        assert_eq!(loc["label"], "Windows 系统 GPS");
        assert_eq!(loc["accuracyM"], 15.0);
    }

    #[test]
    fn parse_pconline_gbk_bytes_decodes_chinese_province_and_city() {
        let mut gbk_json = Vec::new();
        gbk_json.extend_from_slice(br#"{"pro":""#);
        gbk_json.extend_from_slice(&[0xBA, 0xFE, 0xB1, 0xB1, 0xCA, 0xA1]);
        gbk_json.extend_from_slice(br#"","city":""#);
        gbk_json.extend_from_slice(&[0xCE, 0xE4, 0xBA, 0xBA, 0xCA, 0xD0]);
        gbk_json.extend_from_slice(br#""}"#);

        let (pro, city) = parse_pconline_geoip_bytes(&gbk_json).expect("decode GBK pconline JSON");
        assert_eq!(pro, "湖北省");
        assert_eq!(city, "武汉市");
    }
}
