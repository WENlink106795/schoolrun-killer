export type NavTab = 'plan' | 'run' | 'system';

export type AccentId =
  | 'fog-blue'
  | 'twilight-purple'
  | 'celadon'
  | 'amber'
  | 'sakura'
  | 'moss'
  | 'terracotta'
  | 'graphite';

export type ColorMode = 'dark' | 'light';

export type MapLayerId = 'dark' | 'amap_vec' | 'amap_sat' | 'osm' | 'offline';

export type RouteMode = 'polyline' | 'stadium';

export type LoopType = 'closed' | 'back_and_forth';

export type PaceStyle = 'steady' | 'wave' | 'fade';

export type CadenceModel = 'stride_dominant' | 'classic_linear';

export interface RunningAppProfile {
  id: string;
  name: string;
  packageName: string;
  vendor: string;
  recommendedVersion: string;
  cadenceModel: CadenceModel;
  shakeRatio: number;
  recommendedMinPaceMin: number;
  recommendedMaxPaceMin: number;
  strictEmulatorCheck: boolean;
  checksDevOptions: boolean;
  checksHookMaps: boolean;
  antiCheatTags: string[];
  antiCheatSummary: string;
  verifyKeywords: string[];
  builtin: boolean;
}

export interface CustomAppInput {
  id?: string;
  name: string;
  packageName: string;
  cadenceModel?: CadenceModel;
  shakeRatio?: number;
  recommendedMinPaceMin?: number;
  recommendedMaxPaceMin?: number;
  verifyKeywords?: string[];
}

export type SimAlertKind = 'none' | 'face_verify' | 'app_pause';

export type GuardLevel = 'safe' | 'warn' | 'danger' | 'idle';

export interface LatLon {
  lat: number;
  lon: number;
}

export interface Landmark {
  id: string;
  name: string;
  category: string;
  lat: number;
  lon: number;
  gcjLat: number;
  gcjLon: number;
  note: string;
}

export interface FavoriteSpot {
  id: string;
  name: string;
  lat: number;
  lon: number;
  createdAt?: string;
}

export interface CampusProfile {
  schemaVersion: number;
  campusId: string;
  campusName: string;
  shortName: string;
  address: string;
  defaultStart: LatLon;
  stadiumAnchors: LatLon[];
  bbox: [number, number, number, number];
  landmarks: Landmark[];
}

export interface PlaceSearchResult {
  name: string;
  district: string;
  address: string;
  lat: number;
  lon: number;
  source: string;
}

export interface DetourWarning {
  segIdx: number;
  directM: number;
  snappedM: number;
  ratio: number;
}

export interface RouteInspect {
  pointCount: number;
  resolvedPointCount: number;
  lapDistanceM: number;
  targetDistanceM: number;
  estDurationS: number;
  laps: number;
  snapSource: string;
  detourWarnings: DetourWarning[];
}

export interface RouteState {
  mode: RouteMode;
  loopType: LoopType;
  snapRoad: boolean;
  antiStraight: boolean;
  targetKm: number;
  waypoints: LatLon[];
  segmentSnap: boolean[];
  rawPolyline: LatLon[];
  resolvedPolyline: LatLon[];
  stadiumInnerLoop: LatLon[];
  stadiumOuterLoop: LatLon[];
  detourSegments: DetourWarning[];
  snapSource: string;
  canUndo: boolean;
  canRedo: boolean;
  routeSig: string;
  inspect: RouteInspect;
}

export interface PresetEntry {
  name: string;
  path: string;
  pointCount: number;
  distanceM: number;
  mode: RouteMode;
  updatedAt: string;
}

export interface PaceConfig {
  enabled: boolean;
  minPaceMin: number;
  maxPaceMin: number;
  style: PaceStyle;
  cornerSlowdown: boolean;
  jitterRatio: number;
}

export interface PaceHistoryPoint {
  tS: number;
  paceS: number;
  speedMs: number;
  phase: string;
}

export interface VirtualCheckpoint {
  id: string;
  label: string;
  lat: number;
  lon: number;
  radiusM: number;
  punched: boolean;
}

export interface RejoinGuide {
  active: boolean;
  from: LatLon;
  to: LatLon;
  distanceM: number;
  routeEdited: boolean;
}

export interface TileStats {
  cachedCount: number;
  failedCount: number;
  loadingCount: number;
  memoryCount: number;
}

export interface TileFetchResult {
  dataUrl: string | null;
  fromCache: boolean;
  failed: boolean;
}

export interface RoadEdge {
  lat1: number;
  lon1: number;
  lat2: number;
  lon2: number;
  kind?: string;
}

export interface RoadSourceSummary {
  label: string;
  edgeCount: number;
  sourceType: 'builtin' | 'cache' | 'sideload' | 'none';
}

export interface UiPrefs {
  accent: AccentId;
  colorMode: ColorMode;
  mapLayer: MapLayerId;
  showRoads: boolean;
  followRunner: boolean;
  amapKey: string;
}

export interface MumuStatus {
  connected: boolean;
  offlineMode: boolean;
  vmIndex: number;
  instanceName: string;
  androidVersion: string;
  appVersion: string;
  message: string;
}

export interface PreflightCheckItem {
  id: string;
  label: string;
  status: 'pass' | 'warn' | 'error';
  detail: string;
}

export interface PreflightReport {
  ok: boolean;
  vmIndex: number;
  androidVersion: string;
  appVersion: string;
  items: PreflightCheckItem[];
  errors: string[];
  warnings: string[];
}

export interface ProvisionActionResult {
  ok: boolean;
  title: string;
  detail: string;
  logs: string[];
}

export interface LogEntry {
  id: number;
  time: string;
  level: 'info' | 'warn' | 'error' | 'success';
  message: string;
}

export interface TickState {
  connected: boolean;
  simMode: boolean;
  simSpeedMultiplier: number;
  simAlert: SimAlertKind;
  running: boolean;
  cruiseActive: boolean;
  hasCheckpoint: boolean;
  pausedAtCheckpoint: boolean;
  routeEditedSincePause: boolean;
  currentPos: LatLon;
  currentGcj: LatLon;
  headingDeg: number;
  speedMs: number;
  paceSPerKm: number;
  paceStr: string;
  cadenceSpm: number;
  distanceKm: number;
  targetKm: number;
  elapsedS: number;
  etaS: number;
  cpDone: number;
  cpTotal: number;
  guardState: GuardLevel;
  guardLabel: string;
  pacePhase: string;
  paceHistory: PaceHistoryPoint[];
  trail: LatLon[];
  rejoinGuide: RejoinGuide | null;
  checkpoints: VirtualCheckpoint[];
  tileStats: TileStats;
  mumu: MumuStatus;
  logs: LogEntry[];
}

export interface AppState {
  appProfiles: RunningAppProfile[];
  activeApp: RunningAppProfile;
  campus: CampusProfile;
  startPos: LatLon;
  favorites: FavoriteSpot[];
  presets: PresetEntry[];
  route: RouteState;
  paceConfig: PaceConfig;
  naturalSway: boolean;
  holdJoystick: boolean;
  uiPrefs: UiPrefs;
  roadSummary: RoadSourceSummary;
  tick: TickState;
}

export interface LocateGpsResult {
  lat: number;
  lon: number;
  gcjLat: number;
  gcjLon: number;
  source: string;
  label: string;
  accuracyM?: number | null;
}

export interface LocateGpsResponse {
  location: LocateGpsResult;
  state: AppState;
}
