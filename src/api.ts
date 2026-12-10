import { invoke } from '@tauri-apps/api/core';
import type {
  AppState,
  CampusProfile,
  CustomAppInput,
  FavoriteSpot,
  LatLon,
  LocateGpsResponse,
  LoopType,
  MapLayerId,
  PaceConfig,
  PlaceSearchResult,
  PreflightReport,
  PresetEntry,
  ProvisionActionResult,
  RoadEdge,
  RouteMode,
  RouteState,
  RunningAppProfile,
  TickState,
  TileFetchResult,
  UiPrefs,
  VirtualCheckpoint,
} from './types';

// ---------------------------------------------------------------------------
// Geo & formatting helpers (shared across UI & mock fallback)
// ---------------------------------------------------------------------------

const PI = Math.PI;
const A = 6378245.0;
const EE = 0.00669342162296594323;

function outOfChina(lat: number, lon: number): boolean {
  return lon < 72.004 || lon > 137.8347 || lat < 0.8293 || lat > 55.8271;
}

function transformLat(x: number, y: number): number {
  let ret =
    -100.0 +
    2.0 * x +
    3.0 * y +
    0.2 * y * y +
    0.1 * x * y +
    0.2 * Math.sqrt(Math.abs(x));
  ret += ((20.0 * Math.sin(6.0 * x * PI) + 20.0 * Math.sin(2.0 * x * PI)) * 2.0) / 3.0;
  ret += ((20.0 * Math.sin(y * PI) + 40.0 * Math.sin((y / 3.0) * PI)) * 2.0) / 3.0;
  ret += ((160.0 * Math.sin((y / 12.0) * PI) + 320 * Math.sin((y * PI) / 30.0)) * 2.0) / 3.0;
  return ret;
}

function transformLon(x: number, y: number): number {
  let ret =
    300.0 +
    x +
    2.0 * y +
    0.1 * x * x +
    0.1 * x * y +
    0.1 * Math.sqrt(Math.abs(x));
  ret += ((20.0 * Math.sin(6.0 * x * PI) + 20.0 * Math.sin(2.0 * x * PI)) * 2.0) / 3.0;
  ret += ((20.0 * Math.sin(x * PI) + 40.0 * Math.sin((x / 3.0) * PI)) * 2.0) / 3.0;
  ret += ((150.0 * Math.sin((x / 12.0) * PI) + 300.0 * Math.sin((x / 30.0) * PI)) * 2.0) / 3.0;
  return ret;
}

export function wgs84ToGcj02(lat: number, lon: number): LatLon {
  if (outOfChina(lat, lon)) return { lat, lon };
  let dLat = transformLat(lon - 105.0, lat - 35.0);
  let dLon = transformLon(lon - 105.0, lat - 35.0);
  const radLat = (lat / 180.0) * PI;
  let magic = Math.sin(radLat);
  magic = 1 - EE * magic * magic;
  const sqrtMagic = Math.sqrt(magic);
  dLat = (dLat * 180.0) / (((A * (1 - EE)) / (magic * sqrtMagic)) * PI);
  dLon = (dLon * 180.0) / ((A / sqrtMagic) * Math.cos(radLat) * PI);
  return { lat: lat + dLat, lon: lon + dLon };
}

export function gcj02ToWgs84(lat: number, lon: number): LatLon {
  if (outOfChina(lat, lon)) return { lat, lon };
  const g = wgs84ToGcj02(lat, lon);
  return { lat: lat * 2 - g.lat, lon: lon * 2 - g.lon };
}

export function haversineM(a: LatLon, b: LatLon): number {
  const R = 6371000.0;
  const toRad = PI / 180;
  const dLat = (b.lat - a.lat) * toRad;
  const dLon = (b.lon - a.lon) * toRad;
  const s1 = Math.sin(dLat / 2);
  const s2 = Math.sin(dLon / 2);
  const q = s1 * s1 + Math.cos(a.lat * toRad) * Math.cos(b.lat * toRad) * s2 * s2;
  return 2 * R * Math.asin(Math.min(1, Math.sqrt(q)));
}

export function bearingDeg(a: LatLon, b: LatLon): number {
  const toRad = PI / 180;
  const y = Math.sin((b.lon - a.lon) * toRad) * Math.cos(b.lat * toRad);
  const x =
    Math.cos(a.lat * toRad) * Math.sin(b.lat * toRad) -
    Math.sin(a.lat * toRad) * Math.cos(b.lat * toRad) * Math.cos((b.lon - a.lon) * toRad);
  return ((Math.atan2(y, x) * 180) / PI + 360) % 360;
}

export function offsetMeters(origin: LatLon, northM: number, eastM: number): LatLon {
  const dLat = northM / 111320.0;
  const dLon = eastM / (111320.0 * Math.max(0.2, Math.cos((origin.lat * PI) / 180)));
  return { lat: origin.lat + dLat, lon: origin.lon + dLon };
}

export function formatPaceS(paceSPerKm: number): string {
  if (!Number.isFinite(paceSPerKm) || paceSPerKm <= 0 || paceSPerKm > 3600) return "--'--\"";
  const rounded = Math.round(paceSPerKm);
  const mins = Math.floor(rounded / 60);
  const secs = rounded % 60;
  return `${mins}'${String(secs).padStart(2, '0')}"`;
}

export function formatPaceFromMin(paceMin: number): string {
  return formatPaceS(paceMin * 60);
}

export function parsePaceInputMin(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const mmss = trimmed.match(/^(\d{1,2})\s*[:'′]\s*(\d{1,2})\s*["″]?$/);
  if (mmss) {
    const m = Number(mmss[1]);
    const s = Number(mmss[2]);
    if (s >= 0 && s < 60 && m >= 2 && m <= 20) {
      return m + s / 60;
    }
    return null;
  }
  const num = Number(trimmed);
  if (Number.isFinite(num) && num >= 2.5 && num <= 20) {
    return num;
  }
  return null;
}

export function formatDuration(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

async function ipc<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (isTauriRuntime()) {
    return invoke<T>(command, args);
  }
  return mockInvoke<T>(command, args);
}

// ---------------------------------------------------------------------------
// Exported Tauri IPC Contract
// ---------------------------------------------------------------------------

export const api = {
  get_app_state: (): Promise<AppState> => ipc('get_app_state'),
  get_tick_state: (): Promise<TickState> => ipc('get_tick_state'),

  search_place: (args: {
    query: string;
    amapKey?: string;
    regionHint?: string;
    biasLat?: number;
    biasLon?: number;
  }): Promise<PlaceSearchResult[]> => ipc('search_place', args),
  set_start_position: (args: {
    lat: number;
    lon: number;
    moveCurrent: boolean;
  }): Promise<AppState> => ipc('set_start_position', args),
  add_favorite: (args: { name: string; lat: number; lon: number }): Promise<FavoriteSpot[]> =>
    ipc('add_favorite', args),
  update_favorite: (args: {
    id: string;
    name: string;
    lat: number;
    lon: number;
  }): Promise<FavoriteSpot[]> => ipc('update_favorite', args),
  remove_favorite: (args: { id: string }): Promise<FavoriteSpot[]> => ipc('remove_favorite', args),
  remove_campus_landmark: (args: { id: string }): Promise<AppState> =>
    ipc('remove_campus_landmark', args),
  restore_campus_landmarks: (): Promise<AppState> => ipc('restore_campus_landmarks'),
  import_campus_dialog: (): Promise<AppState | null> => ipc('import_campus_dialog'),
  export_campus_dialog: (): Promise<string | null> => ipc('export_campus_dialog'),
  read_mumu_gps: (): Promise<LatLon | null> => ipc('read_mumu_gps'),
  locate_user_gps: (): Promise<LocateGpsResponse> => ipc('locate_user_gps'),

  fetch_map_tile: (args: {
    layer: MapLayerId;
    z: number;
    x: number;
    y: number;
  }): Promise<TileFetchResult> => ipc('fetch_map_tile', args),
  retry_failed_tiles: (): Promise<number> => ipc('retry_failed_tiles'),
  clear_tile_cache: (): Promise<void> => ipc('clear_tile_cache'),
  get_road_edges: (args: {
    latMin: number;
    lonMin: number;
    latMax: number;
    lonMax: number;
  }): Promise<RoadEdge[]> => ipc('get_road_edges', args),
  refresh_viewport_roads: (args: {
    latMin: number;
    lonMin: number;
    latMax: number;
    lonMax: number;
  }): Promise<AppState> => ipc('refresh_viewport_roads', args),

  route_add_point: (args: { lat: number; lon: number }): Promise<RouteState> =>
    ipc('route_add_point', args),
  route_insert_point: (args: { index: number; lat: number; lon: number }): Promise<RouteState> =>
    ipc('route_insert_point', args),
  route_move_point: (args: {
    index: number;
    lat: number;
    lon: number;
    recordUndo: boolean;
  }): Promise<RouteState> => ipc('route_move_point', args),
  route_remove_point: (args: { index: number }): Promise<RouteState> =>
    ipc('route_remove_point', args),
  route_toggle_segment_snap: (args: { segIdx: number }): Promise<RouteState> =>
    ipc('route_toggle_segment_snap', args),
  route_undo: (): Promise<RouteState> => ipc('route_undo'),
  route_redo: (): Promise<RouteState> => ipc('route_redo'),
  route_clear: (): Promise<RouteState> => ipc('route_clear'),
  route_set_options: (args: {
    mode: RouteMode;
    loopType: LoopType;
    snapRoad: boolean;
    antiStraight: boolean;
    targetKm: number;
  }): Promise<RouteState> => ipc('route_set_options', args),
  route_snap_online: (): Promise<RouteState> => ipc('route_snap_online'),
  route_load_stadium6: (): Promise<RouteState> => ipc('route_load_stadium6'),
  route_save_preset: (args: { name: string }): Promise<PresetEntry[]> =>
    ipc('route_save_preset', args),
  route_load_preset: (args: { path: string }): Promise<RouteState> =>
    ipc('route_load_preset', args),
  route_delete_preset: (args: { path: string }): Promise<PresetEntry[]> =>
    ipc('route_delete_preset', args),
  route_import_dialog: (): Promise<RouteState | null> => ipc('route_import_dialog'),
  route_export_dialog: (): Promise<string | null> => ipc('route_export_dialog'),

  start_route_cruise: (args: { restart: boolean }): Promise<TickState> =>
    ipc('start_route_cruise', args),
  clear_run_checkpoint: (): Promise<TickState> => ipc('clear_run_checkpoint'),
  emergency_stop: (): Promise<TickState> => ipc('emergency_stop'),
  set_joystick: (args: { bearingDeg: number; strength: number }): Promise<void> =>
    ipc('set_joystick', args),
  stop_joystick: (): Promise<void> => ipc('stop_joystick'),
  set_speed_override: (args: { speedMs: number }): Promise<TickState> =>
    ipc('set_speed_override', args),
  update_pace_config: (args: { cfg: PaceConfig }): Promise<PaceConfig> =>
    ipc('update_pace_config', args),
  set_motion_flags: (args: { naturalSway: boolean; holdJoystick: boolean }): Promise<void> =>
    ipc('set_motion_flags', args),
  teleport_to_start: (): Promise<TickState> => ipc('teleport_to_start'),
  clear_trail: (): Promise<TickState> => ipc('clear_trail'),

  toggle_sim_mode: (args: { enabled: boolean }): Promise<TickState> =>
    ipc('toggle_sim_mode', args),
  set_sim_speed: (args: { multiplier: number }): Promise<TickState> => ipc('set_sim_speed', args),
  sim_trigger_face_verify: (): Promise<TickState> => ipc('sim_trigger_face_verify'),
  sim_trigger_app_pause: (): Promise<TickState> => ipc('sim_trigger_app_pause'),
  sim_clear_alert: (): Promise<TickState> => ipc('sim_clear_alert'),
  sim_reset: (): Promise<TickState> => ipc('sim_reset'),

  reconnect_mumu: (): Promise<TickState> => ipc('reconnect_mumu'),
  run_preflight_check: (): Promise<PreflightReport> => ipc('run_preflight_check'),
  provision_mumu12: (): Promise<ProvisionActionResult> => ipc('provision_mumu12'),
  provision_lepao431: (): Promise<ProvisionActionResult> => ipc('provision_lepao431'),
  apply_anti_update: (): Promise<ProvisionActionResult> => ipc('apply_anti_update'),
  select_target_app: (args: {
    appId: string;
    applyRecommendedPace?: boolean;
  }): Promise<AppState> => ipc('select_target_app', args),
  upsert_custom_app: (args: { input: CustomAppInput }): Promise<AppState> =>
    ipc('upsert_custom_app', args),
  remove_custom_app: (args: { appId: string }): Promise<AppState> =>
    ipc('remove_custom_app', args),
  scan_installed_apps: (): Promise<string[]> => ipc('scan_installed_apps'),
  launch_target_app: (): Promise<ProvisionActionResult> => ipc('launch_target_app'),
  harden_mumu12_stealth: (): Promise<ProvisionActionResult> => ipc('harden_mumu12_stealth'),
  save_ui_prefs: (args: { prefs: UiPrefs }): Promise<UiPrefs> => ipc('save_ui_prefs', args),
  clear_logs: (): Promise<TickState> => ipc('clear_logs'),
};

// ---------------------------------------------------------------------------
// Browser-Preview Mock Fallback (active ONLY when window.__TAURI_INTERNALS__ absent)
// ---------------------------------------------------------------------------

const MOCK_APP_PROFILES: RunningAppProfile[] = [
  {
    id: 'zjwh_campus',
    name: '运动世界校园',
    packageName: 'com.zjwh.android_wh_physicalfitness',
    vendor: '浙江万航信息科技',
    recommendedVersion: '7.4.x (Android 12 非 Root)',
    cadenceModel: 'stride_dominant',
    shakeRatio: 0.46,
    recommendedMinPaceMin: 5.25,
    recommendedMaxPaceMin: 7.2,
    strictEmulatorCheck: true,
    checksDevOptions: true,
    checksHookMaps: true,
    antiCheatTags: ['emulator.c 硬件指纹检测', '步幅-步频-配速耦合校验', '10秒分桶自相关检验'],
    antiCheatSummary: '检测 qemu/ranchu 与步幅比(距离÷步数)，需关闭 Root 并启用步幅主导配速模型。',
    verifyKeywords: ['安全验证', '滑块验证', '人脸识别'],
    builtin: true,
  },
  {
    id: 'budao_lepao',
    name: '步道乐跑',
    packageName: 'com.lptiyu.tanke',
    vendor: '乐跑体育',
    recommendedVersion: '4.3.1 (锁定防升 4.3.3+)',
    cadenceModel: 'classic_linear',
    shakeRatio: 0.45,
    recommendedMinPaceMin: 5.33,
    recommendedMaxPaceMin: 6.67,
    strictEmulatorCheck: true,
    checksDevOptions: false,
    checksHookMaps: true,
    antiCheatTags: ['4.3.3+ 模拟器闪退', 'Root/MockProvider 严查', '中途人脸活体抽查'],
    antiCheatSummary: '建议锁定 v4.3.1 配合宿主 HAL 定位、随速摇晃脉冲与离线人脸急停守卫。',
    verifyKeywords: ['需要进行人脸验证', '人脸验证', '请眨眼'],
    builtin: true,
  },
  {
    id: 'flash_campus',
    name: '闪动校园 / Pro',
    packageName: 'com.huachenjie.shandong_school',
    vendor: '闪动科技',
    recommendedVersion: '8.6.x (Android 12 真机机型)',
    cadenceModel: 'classic_linear',
    shakeRatio: 0.45,
    recommendedMinPaceMin: 5.15,
    recommendedMaxPaceMin: 6.8,
    strictEmulatorCheck: true,
    checksDevOptions: true,
    checksHookMaps: true,
    antiCheatTags: ['滑块人机验证码拦截', 'SensorEvent 连续步频监测', '外挂包名扫描'],
    antiCheatSummary: '核查电子围栏、连续步频与滑块验证，保持纯净 MuMu12 无多余外挂包即可规避。',
    verifyKeywords: ['滑块验证', '拖动下方滑块', '安全验证'],
    builtin: true,
  },
  {
    id: 'legym',
    name: '乐健体育',
    packageName: 'com.legym.app',
    vendor: '乐健科技',
    recommendedVersion: '官方正式版 (Android 12)',
    cadenceModel: 'stride_dominant',
    shakeRatio: 0.45,
    recommendedMinPaceMin: 5.0,
    recommendedMaxPaceMin: 7.5,
    strictEmulatorCheck: false,
    checksDevOptions: false,
    checksHookMaps: true,
    antiCheatTags: ['绝对直线轨迹异常判定', '有效里程步幅比核验'],
    antiCheatSummary: '开启自动吸附道路 + 避免轨迹平直微摆 + 4层随机配速即可拟真通过。',
    verifyKeywords: ['人脸识别', '身份核验'],
    builtin: true,
  },
];

const BEIJING_DEFAULT_CAMPUS: CampusProfile = {
  schemaVersion: 1,
  campusId: 'beijing-default',
  campusName: '默认区域（北京）',
  shortName: '默认区域（北京）',
  address: '北京市',
  defaultStart: { lat: 39.9042, lon: 116.4074 },
  stadiumAnchors: [],
  bbox: [39.88, 116.25, 40.03, 116.45],
  landmarks: [],
};

interface MockInternals {
  state: AppState;
  undoStack: Array<{ waypoints: LatLon[]; segmentSnap: boolean[]; mode: RouteMode; loopType: LoopType }>;
  redoStack: Array<{ waypoints: LatLon[]; segmentSnap: boolean[]; mode: RouteMode; loopType: LoopType }>;
  joystick: { bearingDeg: number; strength: number } | null;
  manualSpeedMs: number | null;
  routeProgressM: number;
  lastTickAt: number;
  logSeq: number;
  simTimeS: number;
  pausedRouteSig: string | null;
}

const mockRoadEdges: RoadEdge[] = [
  { lat1: 39.9062, lon1: 116.4035, lat2: 39.9062, lon2: 116.4115, kind: 'main_avenue' },
  { lat1: 39.9042, lon1: 116.4035, lat2: 39.9042, lon2: 116.4115, kind: 'main_avenue' },
  { lat1: 39.9018, lon1: 116.4035, lat2: 39.9018, lon2: 116.4115, kind: 'main_avenue' },
  { lat1: 39.9065, lon1: 116.4052, lat2: 39.9012, lon2: 116.4052, kind: 'north_south' },
  { lat1: 39.9065, lon1: 116.4074, lat2: 39.9012, lon2: 116.4074, kind: 'north_south' },
  { lat1: 39.9065, lon1: 116.4096, lat2: 39.9012, lon2: 116.4096, kind: 'north_south' },
];

let _mock: MockInternals | null = null;

function nowTimeStr(): string {
  const d = new Date();
  return d.toTimeString().slice(0, 8);
}

function appendMockLog(m: MockInternals, level: 'info' | 'warn' | 'error' | 'success', message: string) {
  m.logSeq += 1;
  m.state.tick.logs = [
    ...m.state.tick.logs.slice(-79),
    { id: m.logSeq, time: nowTimeStr(), level, message },
  ];
}

function computeStadiumEllipse(anchors: LatLon[]): { inner: LatLon[]; outer: LatLon[]; track: LatLon[] } {
  if (anchors.length < 4) return { inner: [], outer: [], track: anchors };
  const center = anchors.reduce(
    (acc, p) => ({ lat: acc.lat + p.lat / anchors.length, lon: acc.lon + p.lon / anchors.length }),
    { lat: 0, lon: 0 }
  );
  const track: LatLon[] = [];
  const inner: LatLon[] = [];
  const outer: LatLon[] = [];
  const steps = 48;
  for (let i = 0; i <= steps; i++) {
    const t = (i / steps) * Math.PI * 2;
    const north = Math.cos(t) * 86;
    const east = Math.sin(t) * 44;
    track.push(offsetMeters(center, north, east));
    inner.push(offsetMeters(center, north * 0.9, east * 0.84));
    outer.push(offsetMeters(center, north * 1.1, east * 1.16));
  }
  return { inner, outer, track };
}

function rebuildMockRoute(m: MockInternals) {
  const r = m.state.route;
  const wps = r.waypoints;
  if (r.mode === 'stadium') {
    const anchors = wps.length === 6 ? wps : m.state.campus.stadiumAnchors;
    const { inner, outer, track } = computeStadiumEllipse(anchors);
    r.stadiumInnerLoop = inner;
    r.stadiumOuterLoop = outer;
    r.rawPolyline = anchors.length ? [...anchors, anchors[0]] : [];
    r.resolvedPolyline = track;
    r.snapSource = '6点操场参数椭圆';
    r.detourSegments = [];
  } else {
    r.stadiumInnerLoop = [];
    r.stadiumOuterLoop = [];
    if (wps.length >= 2 && r.loopType === 'closed') {
      r.rawPolyline = [...wps, wps[0]];
    } else if (wps.length >= 2 && r.loopType === 'back_and_forth') {
      r.rawPolyline = [...wps, ...wps.slice(0, -1).reverse()];
    } else {
      r.rawPolyline = [...wps];
    }

    const resolved: LatLon[] = [];
    for (let i = 0; i < r.rawPolyline.length; i++) {
      const p = r.rawPolyline[i];
      resolved.push(p);
      if (i + 1 < r.rawPolyline.length) {
        const q = r.rawPolyline[i + 1];
        const segSnap = r.segmentSnap[i % Math.max(1, r.segmentSnap.length)] ?? r.snapRoad;
        if (segSnap && r.snapRoad && haversineM(p, q) > 15) {
          const midLat = (p.lat + q.lat) / 2;
          const midLon = (p.lon + q.lon) / 2;
          const sway = r.antiStraight ? 0.000045 * Math.sin(i * 1.7 + 0.6) : 0;
          resolved.push({ lat: midLat + sway, lon: midLon - sway * 0.8 });
        }
      }
    }
    r.resolvedPolyline = resolved;
    r.snapSource = r.snapRoad ? '本地离线图谱' : '纯直线模式';
    r.detourSegments = [];
  }

  let lapDist = 0;
  for (let i = 1; i < r.resolvedPolyline.length; i++) {
    lapDist += haversineM(r.resolvedPolyline[i - 1], r.resolvedPolyline[i]);
  }
  const targetM = Math.max(100, r.targetKm * 1000);
  const avgPaceS = ((m.state.paceConfig.minPaceMin + m.state.paceConfig.maxPaceMin) / 2) * 60;
  r.routeSig = `${r.mode}:${r.loopType}:${wps.length}:${lapDist.toFixed(1)}`;
  r.inspect = {
    pointCount: wps.length,
    resolvedPointCount: r.resolvedPolyline.length,
    lapDistanceM: lapDist,
    targetDistanceM: targetM,
    estDurationS: (targetM / 1000) * avgPaceS,
    laps: lapDist > 1 ? Math.max(1, Math.round((targetM / lapDist) * 10) / 10) : 0,
    snapSource: r.snapSource,
    detourWarnings: r.detourSegments,
  };

  if (m.pausedRouteSig && m.pausedRouteSig !== r.routeSig && m.state.tick.hasCheckpoint) {
    m.state.tick.routeEditedSincePause = true;
    const closest = findClosestPoint(m.state.tick.currentPos, r.resolvedPolyline);
    if (closest && closest.distM > 2.5) {
      m.state.tick.rejoinGuide = {
        active: true,
        from: m.state.tick.currentPos,
        to: closest.point,
        distanceM: closest.distM,
        routeEdited: true,
      };
    }
  }
}

function findClosestPoint(pos: LatLon, poly: LatLon[]): { point: LatLon; distM: number; alongM: number } | null {
  if (poly.length === 0) return null;
  let bestP = poly[0];
  let bestD = haversineM(pos, poly[0]);
  let bestAlong = 0;
  let acc = 0;
  for (let i = 0; i < poly.length; i++) {
    if (i > 0) acc += haversineM(poly[i - 1], poly[i]);
    const d = haversineM(pos, poly[i]);
    if (d < bestD) {
      bestD = d;
      bestP = poly[i];
      bestAlong = acc;
    }
  }
  return { point: bestP, distM: bestD, alongM: bestAlong };
}

function positionAlongPolyline(poly: LatLon[], distM: number): { pos: LatLon; heading: number } {
  if (poly.length === 0) return { pos: BEIJING_DEFAULT_CAMPUS.defaultStart, heading: 0 };
  if (poly.length === 1) return { pos: poly[0], heading: 0 };
  let total = 0;
  const segLens: number[] = [];
  for (let i = 1; i < poly.length; i++) {
    const l = haversineM(poly[i - 1], poly[i]);
    segLens.push(l);
    total += l;
  }
  if (total < 0.5) return { pos: poly[0], heading: 0 };
  let rem = ((distM % total) + total) % total;
  for (let i = 0; i < segLens.length; i++) {
    const l = segLens[i];
    if (rem <= l || i === segLens.length - 1) {
      const t = l > 0.01 ? rem / l : 0;
      const a = poly[i];
      const b = poly[i + 1];
      return {
        pos: { lat: a.lat + (b.lat - a.lat) * t, lon: a.lon + (b.lon - a.lon) * t },
        heading: bearingDeg(a, b),
      };
    }
    rem -= l;
  }
  return { pos: poly[0], heading: 0 };
}

function buildCheckpoints(poly: LatLon[]): VirtualCheckpoint[] {
  if (poly.length < 2) return [];
  let total = 0;
  for (let i = 1; i < poly.length; i++) total += haversineM(poly[i - 1], poly[i]);
  const cp1 = positionAlongPolyline(poly, total * 0.34).pos;
  const cp2 = positionAlongPolyline(poly, total * 0.72).pos;
  return [
    { id: 'cp1', label: 'CP1', lat: cp1.lat, lon: cp1.lon, radiusM: 18, punched: false },
    { id: 'cp2', label: 'CP2', lat: cp2.lat, lon: cp2.lon, radiusM: 18, punched: false },
  ];
}

function pushUndo(m: MockInternals) {
  const r = m.state.route;
  m.undoStack.push({
    waypoints: r.waypoints.map((p) => ({ ...p })),
    segmentSnap: [...r.segmentSnap],
    mode: r.mode,
    loopType: r.loopType,
  });
  if (m.undoStack.length > 40) m.undoStack.shift();
  m.redoStack = [];
  r.canUndo = m.undoStack.length > 0;
  r.canRedo = false;
}

function getMock(): MockInternals {
  if (_mock) return _mock;
  const start = { ...BEIJING_DEFAULT_CAMPUS.defaultStart };
  const gcj = wgs84ToGcj02(start.lat, start.lon);
  const paceHistory = Array.from({ length: 24 }, (_, idx) => {
    const wave = Math.sin(idx * 0.4) * 14 + Math.cos(idx * 0.17) * 8;
    const paceS = 358 + wave;
    return {
      tS: idx * 2.5,
      paceS,
      speedMs: 1000 / paceS,
      phase: idx < 5 ? '热身启动' : '巡航波段',
    };
  });

  const m: MockInternals = {
    undoStack: [],
    redoStack: [],
    joystick: null,
    manualSpeedMs: null,
    routeProgressM: 0,
    lastTickAt: Date.now(),
    logSeq: 3,
    simTimeS: 60,
    pausedRouteSig: null,
    state: {
      appProfiles: MOCK_APP_PROFILES,
      activeApp: MOCK_APP_PROFILES[0],
      campus: BEIJING_DEFAULT_CAMPUS,
      startPos: start,
      favorites: [
        { id: 'fav-1', name: '中心参考起点', lat: 39.9042, lon: 116.4074 },
        { id: 'fav-2', name: '奥森南园参考点', lat: 40.015, lon: 116.3925 },
      ],
      presets: [
        {
          name: '北京中轴环线示例 (3.0 km)',
          path: 'preset://beijing_demo_loop.json',
          pointCount: 4,
          distanceM: 1650,
          mode: 'polyline',
          updatedAt: '2026-12-10 11:30',
        },
      ],
      route: {
        mode: 'polyline',
        loopType: 'closed',
        snapRoad: true,
        antiStraight: true,
        targetKm: 3.0,
        waypoints: [],
        segmentSnap: [],
        rawPolyline: [],
        resolvedPolyline: [],
        stadiumInnerLoop: [],
        stadiumOuterLoop: [],
        detourSegments: [],
        snapSource: '本地离线图谱',
        canUndo: false,
        canRedo: false,
        routeSig: '',
        inspect: {
          pointCount: 0,
          resolvedPointCount: 0,
          lapDistanceM: 0,
          targetDistanceM: 3000,
          estDurationS: 0,
          laps: 0,
          snapSource: '本地离线图谱',
          detourWarnings: [],
        },
      },
      paceConfig: {
        enabled: true,
        minPaceMin: 5.3333,
        maxPaceMin: 6.6667,
        style: 'steady',
        cornerSlowdown: true,
        jitterRatio: 0.06,
      },
      naturalSway: true,
      holdJoystick: false,
      uiPrefs: {
        accent: 'fog-blue',
        colorMode: 'dark',
        mapLayer: 'dark',
        showRoads: true,
        followRunner: false,
        amapKey: '',
      },
      roadSummary: {
        label: '无本地路网（点刷新路网加载）',
        edgeCount: 0,
        sourceType: 'none',
      },
      tick: {
        connected: false,
        simMode: true,
        simSpeedMultiplier: 1,
        simAlert: 'none',
        running: false,
        cruiseActive: false,
        hasCheckpoint: false,
        pausedAtCheckpoint: false,
        routeEditedSincePause: false,
        currentPos: start,
        currentGcj: gcj,
        headingDeg: 15,
        speedMs: 0,
        paceSPerKm: 360,
        paceStr: "6'00\"",
        cadenceSpm: 0,
        distanceKm: 0,
        targetKm: 3.0,
        elapsedS: 0,
        etaS: 1080,
        cpDone: 0,
        cpTotal: 2,
        guardState: 'safe',
        guardLabel: '仿真演练就绪',
        pacePhase: '巡航波段',
        paceHistory,
        trail: [],
        rejoinGuide: null,
        checkpoints: [],
        tileStats: { cachedCount: 0, failedCount: 0, loadingCount: 0, memoryCount: 0 },
        mumu: {
          connected: false,
          offlineMode: true,
          vmIndex: 0,
          instanceName: 'MuMu12-Android12 (预览模式)',
          androidVersion: '12',
          appVersion: '4.3.1',
          message: '浏览器预览模式 · 已启用仿真演练',
        },
        logs: [
          { id: 1, time: nowTimeStr(), level: 'info', message: 'Sotto 控制台已就绪（浏览器预览沙盒）' },
          { id: 2, time: nowTimeStr(), level: 'success', message: '已载入默认区域（北京），支持 GPS 自动定位或导入 .campus.json' },
          { id: 3, time: nowTimeStr(), level: 'info', message: '可直接在画布规划控制点，或切到「摇杆巡航」体验随机配速与断点续跑' },
        ],
      },
    },
  };
  rebuildMockRoute(m);
  m.state.tick.checkpoints = buildCheckpoints(m.state.route.resolvedPolyline);
  _mock = m;
  return m;
}

function advanceMockTick(m: MockInternals) {
  const now = Date.now();
  const rawDt = Math.min(0.5, Math.max(0.01, (now - m.lastTickAt) / 1000));
  m.lastTickAt = now;
  const tick = m.state.tick;
  const mult = tick.simMode ? tick.simSpeedMultiplier : 1;
  const dt = rawDt * mult;

  if (!tick.running || tick.simAlert !== 'none') {
    if (!tick.running) {
      tick.speedMs = 0;
      tick.cadenceSpm = 0;
    }
    return;
  }

  m.simTimeS += dt;
  const cfg = m.state.paceConfig;
  const minS = Math.min(cfg.minPaceMin, cfg.maxPaceMin) * 60;
  const maxS = Math.max(cfg.minPaceMin, cfg.maxPaceMin) * 60;
  const midS = (minS + maxS) / 2;
  const halfSpan = Math.max(8, (maxS - minS) / 2);

  let targetPaceS = midS;
  let phase = '手动接管';

  if (m.manualSpeedMs !== null) {
    targetPaceS = 1000 / Math.max(0.8, m.manualSpeedMs);
    phase = '手动接管';
  } else if (cfg.enabled) {
    const t = m.simTimeS;
    if (tick.elapsedS < 35 && cfg.style === 'steady') {
      targetPaceS = midS + halfSpan * 0.45;
      phase = '热身启动';
    } else if (cfg.style === 'fade') {
      const progress = Math.min(1, tick.distanceKm / Math.max(0.5, tick.targetKm));
      targetPaceS = minS + (maxS - minS) * (0.25 + 0.6 * progress) + Math.sin(t * 0.19) * 9;
      phase = progress > 0.72 ? '末段续航' : '巡航波段';
    } else if (cfg.style === 'wave') {
      targetPaceS = midS + Math.sin(t * 0.22) * halfSpan * 0.78 + Math.cos(t * 0.53) * 6;
      phase = '巡航波段';
    } else {
      const progress = Math.min(1, tick.distanceKm / Math.max(0.5, tick.targetKm));
      if (progress > 0.85) {
        targetPaceS = minS + halfSpan * 0.25 + Math.sin(t * 0.4) * 5;
        phase = '末段提速';
      } else {
        targetPaceS = midS + Math.sin(t * 0.14) * halfSpan * 0.52 + Math.cos(t * 0.41) * 4;
        phase = '巡航波段';
      }
    }
    if (cfg.cornerSlowdown && Math.sin(m.simTimeS * 0.37) > 0.86) {
      targetPaceS = Math.min(maxS + 14, targetPaceS * 1.11);
      phase = '急弯减速';
    }
  }

  const speedMs = 1000 / Math.max(210, Math.min(480, targetPaceS));
  const stepM = speedMs * dt;
  const poly = m.state.route.resolvedPolyline;

  if (m.joystick && m.joystick.strength > 0.05) {
    const moveM = stepM * m.joystick.strength;
    const rad = (m.joystick.bearingDeg * PI) / 180;
    tick.currentPos = offsetMeters(tick.currentPos, Math.cos(rad) * moveM, Math.sin(rad) * moveM);
    tick.headingDeg = m.joystick.bearingDeg;
    tick.distanceKm += moveM / 1000;
  } else if (tick.cruiseActive && poly.length >= 2) {
    if (tick.rejoinGuide?.active) {
      const dist = haversineM(tick.currentPos, tick.rejoinGuide.to);
      if (dist <= Math.max(2.0, stepM)) {
        tick.currentPos = { ...tick.rejoinGuide.to };
        const proj = findClosestPoint(tick.currentPos, poly);
        if (proj) m.routeProgressM = proj.alongM;
        tick.rejoinGuide = null;
        appendMockLog(m, 'success', '已平滑接入新轨迹，恢复沿路巡航');
      } else {
        const b = bearingDeg(tick.currentPos, tick.rejoinGuide.to);
        const rad = (b * PI) / 180;
        tick.currentPos = offsetMeters(tick.currentPos, Math.cos(rad) * stepM, Math.sin(rad) * stepM);
        tick.headingDeg = b;
        tick.rejoinGuide = {
          ...tick.rejoinGuide,
          from: tick.currentPos,
          distanceM: dist - stepM,
        };
      }
      tick.distanceKm += stepM / 1000;
    } else {
      m.routeProgressM += stepM;
      const next = positionAlongPolyline(poly, m.routeProgressM);
      tick.currentPos = next.pos;
      tick.headingDeg = next.heading;
      tick.distanceKm += stepM / 1000;
    }
  }

  tick.currentGcj = wgs84ToGcj02(tick.currentPos.lat, tick.currentPos.lon);
  tick.elapsedS += dt;
  tick.speedMs = speedMs;
  tick.paceSPerKm = targetPaceS;
  tick.paceStr = formatPaceS(targetPaceS);
  tick.cadenceSpm = Math.round(154 + (speedMs - 2.3) * 14);
  tick.pacePhase = phase;
  tick.hasCheckpoint = tick.distanceKm > 0.002;
  tick.etaS = Math.max(0, ((tick.targetKm - tick.distanceKm) * 1000) / Math.max(0.8, speedMs));

  const lastHist = tick.paceHistory[tick.paceHistory.length - 1];
  if (!lastHist || m.simTimeS - lastHist.tS >= 1.5) {
    tick.paceHistory = [
      ...tick.paceHistory.slice(-39),
      { tS: m.simTimeS, paceS: targetPaceS, speedMs, phase },
    ];
  }

  if (
    tick.trail.length === 0 ||
    haversineM(tick.trail[tick.trail.length - 1], tick.currentPos) > 4
  ) {
    tick.trail = [...tick.trail.slice(-400), { ...tick.currentPos }];
  }

  for (const cp of tick.checkpoints) {
    if (!cp.punched && haversineM(tick.currentPos, { lat: cp.lat, lon: cp.lon }) <= cp.radiusM) {
      cp.punched = true;
      appendMockLog(m, 'success', `虚拟打卡点 ${cp.label} 已触发打卡`);
    }
  }
  tick.cpDone = tick.checkpoints.filter((c) => c.punched).length;
  tick.cpTotal = tick.checkpoints.length;

  if (tick.distanceKm >= tick.targetKm) {
    tick.running = false;
    tick.cruiseActive = false;
    tick.pausedAtCheckpoint = true;
    tick.guardState = 'safe';
    tick.guardLabel = '已完成目标里程';
    appendMockLog(m, 'success', `已达到目标距离 ${tick.targetKm.toFixed(2)} km，自动停表保护`);
  }
}

async function mockInvoke<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  const m = getMock();
  advanceMockTick(m);

  switch (command) {
    case 'get_app_state':
      return structuredClone(m.state) as T;
    case 'get_tick_state':
      return structuredClone(m.state.tick) as T;

    case 'search_place': {
      const q = String(args.query ?? '').trim();
      const coordMatch = q.match(/^(-?\d+(?:\.\d+)?)\s*[,，\s]\s*(-?\d+(?:\.\d+)?)$/);
      if (coordMatch) {
        const lat = Number(coordMatch[1]);
        const lon = Number(coordMatch[2]);
        return [{ name: `指定坐标 ${lat.toFixed(5)}, ${lon.toFixed(5)}`, district: '直接跳转', address: 'WGS-84', lat, lon, source: 'coord' }] as T;
      }
      const hits = m.state.campus.landmarks
        .filter((l) => !q || l.name.includes(q) || l.note.includes(q))
        .map((l) => ({
          name: l.name,
          district: m.state.campus.shortName,
          address: l.note,
          lat: l.lat,
          lon: l.lon,
          source: 'campus',
        }));
      return hits as T;
    }

    case 'set_start_position': {
      const lat = Number(args.lat);
      const lon = Number(args.lon);
      m.state.startPos = { lat, lon };
      if (args.moveCurrent) {
        m.state.tick.currentPos = { lat, lon };
        m.state.tick.currentGcj = wgs84ToGcj02(lat, lon);
      }
      appendMockLog(
        m,
        'success',
        `已确定起点 (${lat.toFixed(5)}, ${lon.toFixed(5)}) 并瞬移到位，可在地图左键点击开始规划路线`
      );
      return structuredClone(m.state) as T;
    }

    case 'add_favorite': {
      const item: FavoriteSpot = {
        id: `fav-${Date.now()}`,
        name: String(args.name || '未命名收藏点'),
        lat: Number(args.lat),
        lon: Number(args.lon),
      };
      m.state.favorites = [...m.state.favorites, item];
      return structuredClone(m.state.favorites) as T;
    }

    case 'update_favorite': {
      const targetId = String(args.id || '');
      m.state.favorites = m.state.favorites.map((f) =>
        f.id === targetId
          ? {
              ...f,
              name: String(args.name || f.name),
              lat: Number(args.lat),
              lon: Number(args.lon),
            }
          : f
      );
      return structuredClone(m.state.favorites) as T;
    }

    case 'remove_favorite': {
      m.state.favorites = m.state.favorites.filter((f) => f.id !== args.id);
      return structuredClone(m.state.favorites) as T;
    }

    case 'remove_campus_landmark': {
      const targetId = String(args.id || '');
      m.state.campus = {
        ...m.state.campus,
        landmarks: m.state.campus.landmarks.filter((lm) => lm.id !== targetId),
      };
      return structuredClone(m.state) as T;
    }

    case 'restore_campus_landmarks':
      return structuredClone(m.state) as T;

    case 'import_campus_dialog':
    case 'route_import_dialog':
      appendMockLog(m, 'info', '浏览器预览模式不支持系统文件框，请在 Tauri 桌面端使用 .campus.json 导入');
      return null as T;

    case 'export_campus_dialog':
    case 'route_export_dialog':
      appendMockLog(m, 'info', '浏览器预览模式跳过导出弹窗');
      return null as T;

    case 'read_mumu_gps':
      return structuredClone(m.state.tick.currentPos) as T;

    case 'locate_user_gps': {
      const pos = { ...m.state.startPos };
      const gcj = wgs84ToGcj02(pos.lat, pos.lon);
      m.state.startPos = pos;
      m.state.tick.currentPos = pos;
      m.state.tick.currentGcj = gcj;
      appendMockLog(
        m,
        'success',
        `已通过 默认位置（预览模式） 定位至 (${pos.lat.toFixed(5)}, ${pos.lon.toFixed(5)})`
      );
      return structuredClone({
        location: {
          lat: pos.lat,
          lon: pos.lon,
          gcjLat: gcj.lat,
          gcjLon: gcj.lon,
          source: 'preview_mock',
          label: '默认位置（预览模式）',
          accuracyM: 25,
        },
        state: m.state,
      }) as T;
    }

    case 'fetch_map_tile':
      return { dataUrl: null, fromCache: false, failed: false } as T;

    case 'retry_failed_tiles':
      m.state.tick.tileStats.failedCount = 0;
      return 0 as T;

    case 'clear_tile_cache':
      m.state.tick.tileStats = { cachedCount: 0, failedCount: 0, loadingCount: 0, memoryCount: 0 };
      appendMockLog(m, 'info', '已清空瓦片缓存');
      return undefined as T;

    case 'get_road_edges':
      return structuredClone(mockRoadEdges) as T;

    case 'refresh_viewport_roads':
      m.state.roadSummary = {
        label: 'OSM 缓存',
        edgeCount: mockRoadEdges.length,
        sourceType: 'cache',
      };
      appendMockLog(m, 'success', '已刷新视野路网（预览模式使用本地离线图谱）');
      return structuredClone(m.state) as T;

    case 'route_add_point': {
      pushUndo(m);
      if (m.state.route.mode === 'stadium') m.state.route.mode = 'polyline';
      m.state.route.waypoints.push({ lat: Number(args.lat), lon: Number(args.lon) });
      m.state.route.segmentSnap.push(m.state.route.snapRoad);
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_insert_point': {
      pushUndo(m);
      const idx = Math.max(0, Math.min(m.state.route.waypoints.length, Number(args.index)));
      m.state.route.waypoints.splice(idx, 0, { lat: Number(args.lat), lon: Number(args.lon) });
      m.state.route.segmentSnap.splice(idx, 0, m.state.route.snapRoad);
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_move_point': {
      if (args.recordUndo) pushUndo(m);
      const idx = Number(args.index);
      if (m.state.route.waypoints[idx]) {
        m.state.route.waypoints[idx] = { lat: Number(args.lat), lon: Number(args.lon) };
        rebuildMockRoute(m);
      }
      return structuredClone(m.state.route) as T;
    }

    case 'route_remove_point': {
      pushUndo(m);
      const idx = Number(args.index);
      m.state.route.waypoints.splice(idx, 1);
      m.state.route.segmentSnap.splice(idx, 1);
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_toggle_segment_snap': {
      pushUndo(m);
      const s = Number(args.segIdx);
      const cur = m.state.route.segmentSnap[s] ?? true;
      m.state.route.segmentSnap[s] = !cur;
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_undo': {
      const prev = m.undoStack.pop();
      if (prev) {
        m.redoStack.push({
          waypoints: m.state.route.waypoints.map((p) => ({ ...p })),
          segmentSnap: [...m.state.route.segmentSnap],
          mode: m.state.route.mode,
          loopType: m.state.route.loopType,
        });
        m.state.route.waypoints = prev.waypoints;
        m.state.route.segmentSnap = prev.segmentSnap;
        m.state.route.mode = prev.mode;
        m.state.route.loopType = prev.loopType;
        rebuildMockRoute(m);
      }
      m.state.route.canUndo = m.undoStack.length > 0;
      m.state.route.canRedo = m.redoStack.length > 0;
      return structuredClone(m.state.route) as T;
    }

    case 'route_redo': {
      const next = m.redoStack.pop();
      if (next) {
        m.undoStack.push({
          waypoints: m.state.route.waypoints.map((p) => ({ ...p })),
          segmentSnap: [...m.state.route.segmentSnap],
          mode: m.state.route.mode,
          loopType: m.state.route.loopType,
        });
        m.state.route.waypoints = next.waypoints;
        m.state.route.segmentSnap = next.segmentSnap;
        m.state.route.mode = next.mode;
        m.state.route.loopType = next.loopType;
        rebuildMockRoute(m);
      }
      m.state.route.canUndo = m.undoStack.length > 0;
      m.state.route.canRedo = m.redoStack.length > 0;
      return structuredClone(m.state.route) as T;
    }

    case 'route_clear': {
      pushUndo(m);
      m.state.route.mode = 'polyline';
      m.state.route.waypoints = [];
      m.state.route.segmentSnap = [];
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_set_options': {
      m.state.route.mode = args.mode as RouteMode;
      m.state.route.loopType = args.loopType as LoopType;
      m.state.route.snapRoad = Boolean(args.snapRoad);
      m.state.route.antiStraight = Boolean(args.antiStraight);
      m.state.route.targetKm = Number(args.targetKm);
      m.state.tick.targetKm = Number(args.targetKm);
      rebuildMockRoute(m);
      return structuredClone(m.state.route) as T;
    }

    case 'route_snap_online':
      m.state.route.snapRoad = true;
      rebuildMockRoute(m);
      appendMockLog(m, 'success', '已完成道路吸附重算');
      return structuredClone(m.state.route) as T;

    case 'route_load_stadium6': {
      if (m.state.campus.stadiumAnchors.length !== 6) {
        throw new Error(
          '当前未导入包含 6 点操场坐标的校区侧载文件（.campus.json），请先在「设备与配置」导入校区文件或直接在地图点选路线。'
        );
      }
      pushUndo(m);
      m.state.route.mode = 'stadium';
      m.state.route.waypoints = m.state.campus.stadiumAnchors.map((p) => ({ ...p }));
      m.state.route.segmentSnap = m.state.route.waypoints.map(() => true);
      rebuildMockRoute(m);
      m.state.tick.checkpoints = buildCheckpoints(m.state.route.resolvedPolyline);
      m.state.tick.cpTotal = m.state.tick.checkpoints.length;
      appendMockLog(m, 'success', `已载入「${m.state.campus.shortName}」6点标准操场轨迹`);
      return structuredClone(m.state.route) as T;
    }

    case 'route_save_preset': {
      const name = String(args.name || `路线_${m.state.presets.length + 1}`);
      const entry: PresetEntry = {
        name,
        path: `preset://${Date.now()}.json`,
        pointCount: m.state.route.waypoints.length,
        distanceM: Math.round(m.state.route.inspect.lapDistanceM),
        mode: m.state.route.mode,
        updatedAt: nowTimeStr(),
      };
      m.state.presets = [entry, ...m.state.presets];
      appendMockLog(m, 'success', `已保存预设路线：${name}`);
      return structuredClone(m.state.presets) as T;
    }

    case 'route_load_preset': {
      const path = String(args.path);
      if (path.includes('stadium6')) {
        return mockInvoke('route_load_stadium6');
      }
      pushUndo(m);
      m.state.route.mode = 'polyline';
      m.state.route.loopType = 'closed';
      m.state.route.waypoints = [
        { lat: 39.9042, lon: 116.4074 },
        { lat: 39.9062, lon: 116.4074 },
        { lat: 39.9062, lon: 116.4102 },
        { lat: 39.9042, lon: 116.4102 },
      ];
      m.state.route.segmentSnap = [true, true, true, true];
      rebuildMockRoute(m);
      appendMockLog(m, 'info', '已载入预设示例路线');
      return structuredClone(m.state.route) as T;
    }

    case 'route_delete_preset': {
      m.state.presets = m.state.presets.filter((p) => p.path !== args.path);
      return structuredClone(m.state.presets) as T;
    }

    case 'start_route_cruise': {
      const restart = Boolean(args.restart);
      const poly = m.state.route.resolvedPolyline;
      if (poly.length < 2) {
        appendMockLog(m, 'warn', '请先在地图上规划至少 2 个控制点或载入 6 点操场');
        return structuredClone(m.state.tick) as T;
      }
      if (restart || !m.state.tick.hasCheckpoint) {
        m.routeProgressM = 0;
        m.state.tick.distanceKm = 0;
        m.state.tick.elapsedS = 0;
        m.state.tick.trail = [];
        m.state.tick.currentPos = { ...poly[0] };
        m.state.tick.currentGcj = wgs84ToGcj02(poly[0].lat, poly[0].lon);
        m.state.tick.checkpoints = buildCheckpoints(poly);
        m.state.tick.cpDone = 0;
        m.state.tick.cpTotal = m.state.tick.checkpoints.length;
        m.state.tick.rejoinGuide = null;
        m.state.tick.routeEditedSincePause = false;
        appendMockLog(m, 'success', '已从起点开始沿路巡航');
      } else {
        const closest = findClosestPoint(m.state.tick.currentPos, poly);
        if (closest && closest.distM > 2.5) {
          m.state.tick.rejoinGuide = {
            active: true,
            from: { ...m.state.tick.currentPos },
            to: closest.point,
            distanceM: closest.distM,
            routeEdited: m.state.tick.routeEditedSincePause,
          };
          appendMockLog(m, 'success', `断点继续：将从当前位置平滑接入轨迹 (${closest.distM.toFixed(1)} m)`);
        } else {
          m.state.tick.rejoinGuide = null;
          appendMockLog(m, 'success', '断点继续沿路巡航（零瞬移）');
        }
      }
      m.state.tick.running = true;
      m.state.tick.cruiseActive = true;
      m.state.tick.pausedAtCheckpoint = false;
      m.state.tick.simAlert = 'none';
      m.state.tick.guardState = 'safe';
      m.state.tick.guardLabel = m.state.tick.simMode ? '仿真巡航中' : '巡航保护中';
      m.pausedRouteSig = m.state.route.routeSig;
      return structuredClone(m.state.tick) as T;
    }

    case 'clear_run_checkpoint':
      m.routeProgressM = 0;
      m.state.tick.hasCheckpoint = false;
      m.state.tick.pausedAtCheckpoint = false;
      m.state.tick.routeEditedSincePause = false;
      m.state.tick.distanceKm = 0;
      m.state.tick.elapsedS = 0;
      m.state.tick.trail = [];
      m.state.tick.rejoinGuide = null;
      m.pausedRouteSig = null;
      appendMockLog(m, 'info', '已清除运行断点');
      return structuredClone(m.state.tick) as T;

    case 'emergency_stop':
      m.state.tick.running = false;
      m.state.tick.cruiseActive = false;
      m.joystick = null;
      m.state.tick.speedMs = 0;
      m.state.tick.cadenceSpm = 0;
      if (m.state.tick.hasCheckpoint) {
        m.state.tick.pausedAtCheckpoint = true;
        m.pausedRouteSig = m.state.route.routeSig;
      }
      m.state.tick.guardState = 'warn';
      m.state.tick.guardLabel = '已急停保留断点';
      appendMockLog(m, 'warn', '紧急停止 (Space)：已保留当前位置与断点进度');
      return structuredClone(m.state.tick) as T;

    case 'set_joystick':
      m.joystick = { bearingDeg: Number(args.bearingDeg), strength: Number(args.strength) };
      m.state.tick.running = true;
      m.state.tick.cruiseActive = false;
      m.state.tick.guardState = 'safe';
      m.state.tick.guardLabel = '摇杆接管中';
      return undefined as T;

    case 'stop_joystick':
      m.joystick = null;
      if (!m.state.holdJoystick && !m.state.tick.cruiseActive) {
        m.state.tick.running = false;
        m.state.tick.speedMs = 0;
      }
      return undefined as T;

    case 'set_speed_override':
      m.manualSpeedMs = Number(args.speedMs);
      m.state.tick.paceSPerKm = 1000 / Math.max(0.8, m.manualSpeedMs);
      m.state.tick.paceStr = formatPaceS(m.state.tick.paceSPerKm);
      return structuredClone(m.state.tick) as T;

    case 'update_pace_config':
      m.state.paceConfig = { ...(args.cfg as PaceConfig) };
      m.manualSpeedMs = null;
      rebuildMockRoute(m);
      return structuredClone(m.state.paceConfig) as T;

    case 'set_motion_flags':
      m.state.naturalSway = Boolean(args.naturalSway);
      m.state.holdJoystick = Boolean(args.holdJoystick);
      return undefined as T;

    case 'teleport_to_start':
      m.state.tick.currentPos = { ...m.state.startPos };
      m.state.tick.currentGcj = wgs84ToGcj02(m.state.startPos.lat, m.state.startPos.lon);
      m.state.tick.rejoinGuide = null;
      appendMockLog(m, 'info', '已将当前虚拟定位传送至起点');
      return structuredClone(m.state.tick) as T;

    case 'clear_trail':
      m.state.tick.trail = [];
      return structuredClone(m.state.tick) as T;

    case 'toggle_sim_mode':
      m.state.tick.simMode = Boolean(args.enabled);
      m.state.tick.guardLabel = m.state.tick.simMode ? '仿真演练就绪' : '离线模式';
      appendMockLog(m, 'info', m.state.tick.simMode ? '已开启无 MuMu 仿真演练模式' : '已退出仿真模式');
      return structuredClone(m.state.tick) as T;

    case 'set_sim_speed':
      m.state.tick.simSpeedMultiplier = Number(args.multiplier);
      return structuredClone(m.state.tick) as T;

    case 'sim_trigger_face_verify':
      m.state.tick.simAlert = 'face_verify';
      m.state.tick.running = false;
      m.state.tick.pausedAtCheckpoint = m.state.tick.hasCheckpoint;
      m.state.tick.guardState = 'danger';
      m.state.tick.guardLabel = '模拟人脸验证拦截';
      appendMockLog(m, 'error', '仿真告警：检测到「人脸验证」弹窗，已自动停表并保断点');
      return structuredClone(m.state.tick) as T;

    case 'sim_trigger_app_pause':
      m.state.tick.simAlert = 'app_pause';
      m.state.tick.running = false;
      m.state.tick.pausedAtCheckpoint = m.state.tick.hasCheckpoint;
      m.state.tick.guardState = 'warn';
      m.state.tick.guardLabel = '模拟 App 暂停';
      appendMockLog(m, 'warn', '仿真告警：App 进入暂停确认状态，已暂停步频脉冲');
      return structuredClone(m.state.tick) as T;

    case 'sim_clear_alert':
      m.state.tick.simAlert = 'none';
      m.state.tick.guardState = 'safe';
      m.state.tick.guardLabel = '仿真演练就绪';
      appendMockLog(m, 'success', '已清除仿真告警，可直接点击「继续沿路巡航」');
      return structuredClone(m.state.tick) as T;

    case 'sim_reset':
      m.routeProgressM = 0;
      m.state.tick.running = false;
      m.state.tick.cruiseActive = false;
      m.state.tick.simAlert = 'none';
      m.state.tick.distanceKm = 0;
      m.state.tick.elapsedS = 0;
      m.state.tick.hasCheckpoint = false;
      m.state.tick.pausedAtCheckpoint = false;
      m.state.tick.trail = [];
      m.state.tick.checkpoints = buildCheckpoints(m.state.route.resolvedPolyline);
      m.state.tick.cpDone = 0;
      m.state.tick.currentPos = { ...m.state.startPos };
      m.state.tick.currentGcj = wgs84ToGcj02(m.state.startPos.lat, m.state.startPos.lon);
      m.state.tick.guardState = 'safe';
      m.state.tick.guardLabel = '仿真演练已重置';
      return structuredClone(m.state.tick) as T;

    case 'reconnect_mumu':
      appendMockLog(m, 'info', '预览沙盒模式：跳过 MuMu ADB 重连');
      return structuredClone(m.state.tick) as T;

    case 'run_preflight_check': {
      const act = m.state.activeApp;
      const report: PreflightReport = {
        ok: true,
        vmIndex: 0,
        androidVersion: '12',
        appVersion: '7.4.2',
        items: [
          { id: 'android', label: '1. Android 12 实例强锁', status: 'pass', detail: 'Android 12 (实例 #0)' },
          { id: 'adb', label: '2. 手机竖屏与分辨率比例', status: 'pass', detail: '1080×1920 标准竖屏' },
          { id: 'app', label: `3. 「${act.name}」客户端安装`, status: 'pass', detail: `${act.packageName} 已就绪` },
          { id: 'root', label: '4. ROOT 与 ro.debuggable 隐身', status: 'pass', detail: '非 Root 纯净环境' },
          { id: 'mock', label: '5. 系统 Mock Location 零暴露', status: 'pass', detail: 'mock_location=0 · 宿主 HAL 直注' },
          { id: 'hooks', label: '6. 高危 Hook / 虚拟定位包扫描', status: 'pass', detail: '未发现 Xposed / LSPosed / FakeLocation' },
          { id: 'fp', label: '7. 真机硬件指纹与 QEMU 特征', status: 'pass', detail: 'Build.BRAND/MODEL 无模拟器暴露' },
          { id: 'dev', label: '8. 开发者选项开关隐蔽', status: 'pass', detail: 'development_settings_enabled=0' },
          { id: 'cadence', label: '9. 加速度计与步幅耦合引擎', status: 'pass', detail: '传感器在线 · AR(1) 步态拟合' },
          { id: 'gps', label: '10. 模拟器定位服务总开关', status: 'pass', detail: 'GPS 定位服务已开启' },
        ],
        errors: [],
        warnings: [],
      };
      appendMockLog(m, 'success', `「${act.name}」反模拟器 10 项体检全部通过`);
      return report as T;
    }

    case 'select_target_app': {
      const found =
        m.state.appProfiles.find((p) => p.id === args.appId) ?? m.state.appProfiles[0];
      m.state.activeApp = found;
      if (args.applyRecommendedPace) {
        m.state.paceConfig.minPaceMin = found.recommendedMinPaceMin;
        m.state.paceConfig.maxPaceMin = found.recommendedMaxPaceMin;
        rebuildMockRoute(m);
      }
      appendMockLog(m, 'success', `已切换目标软件为「${found.name}」(${found.packageName})`);
      return structuredClone(m.state) as T;
    }

    case 'upsert_custom_app': {
      const inp = args.input as CustomAppInput;
      const custom: RunningAppProfile = {
        id: inp.id || `custom_${Date.now()}`,
        name: inp.name,
        packageName: inp.packageName,
        vendor: '自定义高校体育客户端',
        recommendedVersion: 'Android 12 非 Root 环境',
        cadenceModel: inp.cadenceModel ?? 'stride_dominant',
        shakeRatio: inp.shakeRatio ?? 0.45,
        recommendedMinPaceMin: inp.recommendedMinPaceMin ?? 5.2,
        recommendedMaxPaceMin: inp.recommendedMaxPaceMin ?? 7.0,
        strictEmulatorCheck: true,
        checksDevOptions: true,
        checksHookMaps: true,
        antiCheatTags: ['通用硬件指纹伪装', '自定义弹窗急停'],
        antiCheatSummary: `自定义适配包名 ${inp.packageName}。`,
        verifyKeywords: inp.verifyKeywords ?? ['人脸验证', '滑块验证'],
        builtin: false,
      };
      m.state.appProfiles = [
        ...m.state.appProfiles.filter((p) => p.id !== custom.id),
        custom,
      ];
      m.state.activeApp = custom;
      return structuredClone(m.state) as T;
    }

    case 'remove_custom_app': {
      const targetId = String(args.appId || '');
      m.state.appProfiles = m.state.appProfiles.filter((p) => p.id !== targetId || p.builtin);
      if (m.state.activeApp.id === targetId) {
        m.state.activeApp = m.state.appProfiles[0];
      }
      return structuredClone(m.state) as T;
    }

    case 'scan_installed_apps':
      return [
        'com.zjwh.android_wh_physicalfitness',
        'com.lptiyu.tanke',
        'com.huachenjie.shandong_school',
      ] as T;

    case 'launch_target_app':
      return {
        ok: true,
        title: `已启动 ${m.state.activeApp.name}`,
        detail: `预览模式模拟唤起 ${m.state.activeApp.packageName}`,
        logs: [],
      } as T;

    case 'harden_mumu12_stealth':
      appendMockLog(m, 'success', '已完成 MuMu12 反模拟器伪装加固 (预览)');
      return {
        ok: true,
        title: 'MuMu12 反模拟器伪装加固完成',
        detail: '已关闭 ROOT / 隐藏开发者选项 / mock_location=0',
        logs: [],
      } as T;

    case 'provision_mumu12':
      appendMockLog(m, 'info', '一键配 MuMu12 仅在 Tauri Windows 桌面端执行');
      return { ok: true, title: 'MuMu12 配置预览', detail: '预览模式下已模拟 Android 12 强锁配置', logs: [] } as T;

    case 'provision_lepao431':
      appendMockLog(m, 'info', '装乐跑 4.3.1 仅在 Tauri Windows 桌面端执行');
      return { ok: true, title: '乐跑 4.3.1 安装预览', detail: '预览模式下已校验包名 com.lptiyu.tanke 4.3.1', logs: [] } as T;

    case 'apply_anti_update':
      appendMockLog(m, 'success', '已锁定防自动更新规则 (预览)');
      return { ok: true, title: '防自动更新已锁定', detail: 'REQUEST_INSTALL_PACKAGES=deny, auto_update_apps=0', logs: [] } as T;

    case 'save_ui_prefs':
      m.state.uiPrefs = { ...(args.prefs as UiPrefs) };
      return structuredClone(m.state.uiPrefs) as T;

    case 'clear_logs':
      m.state.tick.logs = [];
      return structuredClone(m.state.tick) as T;

    default:
      throw new Error(`Unknown command: ${command}`);
  }
}
