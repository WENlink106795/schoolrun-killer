//! Road graph snapping, shortest-path A* routing (sideloaded campus roads + OSM/OSRM cache), and anti-straight naturalization.

use crate::geo::{haversine_m, meters_per_degree, offset_meters, LatLon};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const TILE_STEP_DEG: f64 = 0.01;
const TILE_MARGIN_DEG: f64 = 0.002;
const OSRM_TIMEOUT_S: u64 = 4;
const OSM_TIMEOUT_S: u64 = 4;
const OVERPASS_TIMEOUT_S: u64 = 4;
const TILE_FAIL_COOLDOWN_S: f64 = 60.0;
const DEFAULT_MAX_SNAP_M: f64 = 80.0;
const DETOUR_WARN_RATIO: f64 = 1.45;

const OSRM_BASE_URL: &str = "https://router.project-osrm.org";
const OSM_MAP_API_URL: &str = "https://api.openstreetmap.org/api/0.6/map.json";
const OVERPASS_API_URL: &str = "https://overpass-api.de/api/interpreter";

const EXCLUDED_HIGHWAYS: &[&str] = &[
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "construction",
    "proposed",
    "raceway",
    "busway",
];

#[inline]
fn is_excluded_highway(hw: &str) -> bool {
    EXCLUDED_HIGHWAYS.contains(&hw)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetourWarning {
    pub index: usize,
    pub raw_m: f64,
    pub snapped_m: f64,
    pub ratio: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapDetailedResult {
    pub points: Vec<LatLon>,
    pub source: String,
    pub detour_segments: Vec<DetourWarning>,
    pub snapped_count: usize,
    pub fallback_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapPointResult {
    pub point: LatLon,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoadEdgePreview {
    pub start: LatLon,
    pub end: LatLon,
    pub highway: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoadEdgesResponse {
    pub edges: Vec<RoadEdgePreview>,
    pub sources: Vec<String>,
    pub node_count: usize,
    pub edge_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoadSourceSummary {
    pub source: String,
    pub cache_dir: String,
    pub cached_tiles: usize,
    pub edge_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefreshRoadsResult {
    pub ok: bool,
    pub fetched_tiles: usize,
    pub edge_count: usize,
    pub source: String,
    pub error: String,
}

#[derive(Debug, Clone)]
struct RawWay {
    id: i64,
    highway: String,
    name: Option<String>,
    nodes: Vec<String>,
}

#[derive(Debug, Clone)]
struct GraphEdge {
    u: usize,
    v: usize,
    dist_m: f64,
    highway: String,
    bbox: [f64; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct EdgeProjection {
    pub dist_m: f64,
    pub edge_idx: usize,
    pub t: f64,
    pub projected: LatLon,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathMeta {
    pub reason: String,
    pub path_len_m: Option<f64>,
    pub rejected_m: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct RoadGraph {
    pub source: String,
    pub bbox: [f64; 4],
    node_ids: Vec<String>,
    nodes: Vec<LatLon>,
    ways: Vec<RawWay>,
    edges: Vec<GraphEdge>,
    adj: Vec<Vec<(usize, f64, usize)>>,
}

#[derive(Copy, Clone, PartialEq)]
struct OrdF64(f64);

impl Eq for OrdF64 {}

impl Ord for OrdF64 {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for OrdF64 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
struct HeapState {
    f_score: OrdF64,
    node: usize,
}

impl Ord for HeapState {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        other.f_score.cmp(&self.f_score)
    }
}

impl PartialOrd for HeapState {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Default for RoadGraph {
    fn default() -> Self {
        Self {
            source: "none".to_string(),
            bbox: [0.0, 0.0, 0.0, 0.0],
            node_ids: Vec::new(),
            nodes: Vec::new(),
            ways: Vec::new(),
            edges: Vec::new(),
            adj: Vec::new(),
        }
    }
}

impl RoadGraph {
    fn from_raw(raw_nodes: HashMap<String, LatLon>, raw_ways: Vec<RawWay>, source: &str) -> Self {
        let mut node_ids = Vec::with_capacity(raw_nodes.len());
        let mut nodes = Vec::with_capacity(raw_nodes.len());
        let mut node_index = HashMap::with_capacity(raw_nodes.len());

        let mut min_lat = f64::INFINITY;
        let mut min_lon = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut max_lon = f64::NEG_INFINITY;

        for (nid, coord) in raw_nodes {
            let idx = nodes.len();
            min_lat = min_lat.min(coord.lat);
            max_lat = max_lat.max(coord.lat);
            min_lon = min_lon.min(coord.lon);
            max_lon = max_lon.max(coord.lon);
            node_index.insert(nid.clone(), idx);
            node_ids.push(nid);
            nodes.push(coord);
        }

        let mut edges = Vec::new();
        let mut adj = vec![Vec::new(); nodes.len()];
        let mut kept_ways = Vec::new();

        for way in raw_ways {
            let hw = way.highway.trim().to_ascii_lowercase();
            if is_excluded_highway(&hw) {
                continue;
            }
            if way.nodes.len() < 2 {
                continue;
            }
            for pair in way.nodes.windows(2) {
                let Some(&u) = node_index.get(&pair[0]) else {
                    continue;
                };
                let Some(&v) = node_index.get(&pair[1]) else {
                    continue;
                };
                if u == v {
                    continue;
                }
                let p1 = nodes[u];
                let p2 = nodes[v];
                let dist_m = haversine_m(p1.lat, p1.lon, p2.lat, p2.lon);
                if dist_m <= 0.0 || !dist_m.is_finite() {
                    continue;
                }
                let eidx = edges.len();
                edges.push(GraphEdge {
                    u,
                    v,
                    dist_m,
                    highway: hw.clone(),
                    bbox: [
                        p1.lat.min(p2.lat),
                        p1.lon.min(p2.lon),
                        p1.lat.max(p2.lat),
                        p1.lon.max(p2.lon),
                    ],
                });
                adj[u].push((v, dist_m, eidx));
                adj[v].push((u, dist_m, eidx));
            }
            kept_ways.push(way);
        }

        let bbox = if nodes.is_empty() {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            [min_lat, min_lon, max_lat, max_lon]
        };

        Self {
            source: source.to_string(),
            bbox,
            node_ids,
            nodes,
            ways: kept_ways,
            edges,
            adj,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn covers_point(&self, lat: f64, lon: f64, margin_deg: f64) -> bool {
        if self.is_empty() {
            return false;
        }
        lat >= self.bbox[0] - margin_deg
            && lat <= self.bbox[2] + margin_deg
            && lon >= self.bbox[1] - margin_deg
            && lon <= self.bbox[3] + margin_deg
    }

    /// Find up to `limit` nearest road edges within `max_dist_m` of `(lat, lon)`.
    pub fn nearest_edges(
        &self,
        lat: f64,
        lon: f64,
        max_dist_m: f64,
        limit: usize,
    ) -> Vec<EdgeProjection> {
        if self.is_empty() || max_dist_m <= 0.0 || limit == 0 {
            return Vec::new();
        }
        let (mlat, mlon) = meters_per_degree(lat);
        let pad_lat = max_dist_m / mlat + 1e-5;
        let pad_lon = max_dist_m / mlon.max(1.0) + 1e-5;

        let mut hits = Vec::new();
        for (idx, edge) in self.edges.iter().enumerate() {
            let [emin_lat, emin_lon, emax_lat, emax_lon] = edge.bbox;
            if lat < emin_lat - pad_lat
                || lat > emax_lat + pad_lat
                || lon < emin_lon - pad_lon
                || lon > emax_lon + pad_lon
            {
                continue;
            }
            let p1 = self.nodes[edge.u];
            let p2 = self.nodes[edge.v];
            let ax = (p1.lon - lon) * mlon;
            let ay = (p1.lat - lat) * mlat;
            let bx = (p2.lon - lon) * mlon;
            let by = (p2.lat - lat) * mlat;
            let dx = bx - ax;
            let dy = by - ay;
            let len2 = dx * dx + dy * dy;
            let t = if len2 <= 1e-12 {
                0.0
            } else {
                (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
            };
            let px = ax + t * dx;
            let py = ay + t * dy;
            let dist_m = px.hypot(py);
            if dist_m <= max_dist_m {
                let projected = LatLon::new(
                    p1.lat + t * (p2.lat - p1.lat),
                    p1.lon + t * (p2.lon - p1.lon),
                );
                hits.push(EdgeProjection {
                    dist_m,
                    edge_idx: idx,
                    t,
                    projected,
                });
            }
        }

        hits.sort_by(|a, b| a.dist_m.total_cmp(&b.dist_m));
        hits.truncate(limit);
        hits
    }

    fn astar_between_projections(
        &self,
        cand_src: EdgeProjection,
        cand_dst: EdgeProjection,
    ) -> Option<(Vec<LatLon>, f64)> {
        let e1 = &self.edges[cand_src.edge_idx];
        let e2 = &self.edges[cand_dst.edge_idx];
        let s_coord = cand_src.projected;
        let d_coord = cand_dst.projected;

        let n = self.nodes.len();
        let src_id = n;
        let dst_id = n + 1;

        let mut src_neighbors = vec![
            (e1.u, cand_src.t * e1.dist_m),
            (e1.v, (1.0 - cand_src.t) * e1.dist_m),
        ];

        // If both projections land on the same undirected edge, allow direct travel along it.
        let same_edge = cand_src.edge_idx == cand_dst.edge_idx
            || ((e1.u == e2.u && e1.v == e2.v) || (e1.u == e2.v && e1.v == e2.u));
        if same_edge {
            let direct_m = haversine_m(s_coord.lat, s_coord.lon, d_coord.lat, d_coord.lon);
            src_neighbors.push((dst_id, direct_m));
        }

        let dst_u_w = cand_dst.t * e2.dist_m;
        let dst_v_w = (1.0 - cand_dst.t) * e2.dist_m;

        let coord_of = |nid: usize| -> LatLon {
            if nid == src_id {
                s_coord
            } else if nid == dst_id {
                d_coord
            } else {
                self.nodes[nid]
            }
        };

        let mut g_score = vec![f64::INFINITY; n + 2];
        let mut came_from = vec![usize::MAX; n + 2];
        let mut closed = vec![false; n + 2];
        let mut pq = BinaryHeap::new();

        g_score[src_id] = 0.0;
        let h0 = haversine_m(s_coord.lat, s_coord.lon, d_coord.lat, d_coord.lon);
        pq.push(HeapState {
            f_score: OrdF64(h0),
            node: src_id,
        });

        while let Some(HeapState { node: cur, .. }) = pq.pop() {
            if cur == dst_id {
                let mut path_ids = vec![dst_id];
                let mut trace = dst_id;
                while trace != src_id {
                    trace = came_from[trace];
                    if trace == usize::MAX {
                        return None;
                    }
                    path_ids.push(trace);
                }
                path_ids.reverse();
                let coords = path_ids.into_iter().map(coord_of).collect();
                return Some((coords, g_score[dst_id]));
            }
            if closed[cur] {
                continue;
            }
            closed[cur] = true;
            let cur_g = g_score[cur];

            let mut relax = |nxt: usize, w: f64| {
                if closed[nxt] {
                    return;
                }
                let tentative = cur_g + w;
                if tentative < g_score[nxt] {
                    g_score[nxt] = tentative;
                    came_from[nxt] = cur;
                    let nc = coord_of(nxt);
                    let h = haversine_m(nc.lat, nc.lon, d_coord.lat, d_coord.lon);
                    pq.push(HeapState {
                        f_score: OrdF64(tentative + h),
                        node: nxt,
                    });
                }
            };

            if cur == src_id {
                for &(nxt, w) in &src_neighbors {
                    relax(nxt, w);
                }
            } else if cur < n {
                for &(nxt, w, _) in &self.adj[cur] {
                    relax(nxt, w);
                }
                if cur == e2.u {
                    relax(dst_id, dst_u_w);
                }
                if cur == e2.v {
                    relax(dst_id, dst_v_w);
                }
            }
        }

        None
    }

    pub fn shortest_path_with_meta(
        &self,
        p1: LatLon,
        p2: LatLon,
        max_snap_m: f64,
    ) -> (Option<Vec<LatLon>>, PathMeta) {
        let cands1 = self.nearest_edges(p1.lat, p1.lon, max_snap_m, 5);
        let cands2 = self.nearest_edges(p2.lat, p2.lon, max_snap_m, 5);
        if cands1.is_empty() || cands2.is_empty() {
            return (
                None,
                PathMeta {
                    reason: "no_road_near_endpoint".to_string(),
                    path_len_m: None,
                    rejected_m: None,
                },
            );
        }

        let direct = haversine_m(p1.lat, p1.lon, p2.lat, p2.lon);
        let max_allowed_m = detour_limit_m(direct, 3.5, 160.0, 250.0);

        let mut pairs = Vec::with_capacity(cands1.len() * cands2.len());
        for &c1 in &cands1 {
            for &c2 in &cands2 {
                pairs.push((c1.dist_m + c2.dist_m, c1, c2));
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut shortest_rejected: Option<f64> = None;
        for (_, c1, c2) in pairs {
            if let Some((coords, path_len)) = self.astar_between_projections(c1, c2) {
                if path_len <= max_allowed_m {
                    return (
                        Some(dedupe_coords(&coords, 0.3)),
                        PathMeta {
                            reason: "ok".to_string(),
                            path_len_m: Some(path_len),
                            rejected_m: None,
                        },
                    );
                }
                if shortest_rejected.map_or(true, |prev| path_len < prev) {
                    shortest_rejected = Some(path_len);
                }
            }
        }

        if let Some(rej) = shortest_rejected {
            (
                None,
                PathMeta {
                    reason: "detour_limit_exceeded".to_string(),
                    path_len_m: None,
                    rejected_m: Some(rej),
                },
            )
        } else {
            (
                None,
                PathMeta {
                    reason: "disconnected".to_string(),
                    path_len_m: None,
                    rejected_m: None,
                },
            )
        }
    }

    pub fn shortest_path(&self, p1: LatLon, p2: LatLon, max_snap_m: f64) -> Option<Vec<LatLon>> {
        self.shortest_path_with_meta(p1, p2, max_snap_m).0
    }
}

struct RoadCacheState {
    extra_graphs: HashMap<String, Arc<RoadGraph>>,
    tile_mem_cache: HashMap<(String, i32, i32), Option<Arc<RoadGraph>>>,
    tile_fail_cache: HashMap<(String, i32, i32), Instant>,
    osrm_nearest_cache: HashMap<(i64, i64, i64), Option<(LatLon, String)>>,
    osrm_route_cache: HashMap<(i64, i64, i64, i64, i64), Option<Vec<LatLon>>>,
}

impl RoadCacheState {
    fn new() -> Self {
        Self {
            extra_graphs: HashMap::new(),
            tile_mem_cache: HashMap::new(),
            tile_fail_cache: HashMap::new(),
            osrm_nearest_cache: HashMap::new(),
            osrm_route_cache: HashMap::new(),
        }
    }
}

static CACHE_STATE: OnceLock<Mutex<RoadCacheState>> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn cache_state() -> &'static Mutex<RoadCacheState> {
    CACHE_STATE.get_or_init(|| Mutex::new(RoadCacheState::new()))
}

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(OSRM_TIMEOUT_S))
            .timeout(Duration::from_secs(OSM_TIMEOUT_S))
            .user_agent("lepao-killer/1.0")
            .build()
            .unwrap_or_else(|_| {
                reqwest::Client::builder()
                    .no_proxy()
                    .connect_timeout(Duration::from_secs(OSRM_TIMEOUT_S))
                    .timeout(Duration::from_secs(OSM_TIMEOUT_S))
                    .user_agent("lepao-killer/1.0")
                    .build()
                    .expect("reqwest client build")
            })
    })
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

/// Clear in-memory road caches (used in unit tests for isolation).
pub fn clear_memory_cache() {
    if let Ok(mut guard) = cache_state().lock() {
        guard.extra_graphs.clear();
        guard.tile_mem_cache.clear();
        guard.tile_fail_cache.clear();
        guard.osrm_nearest_cache.clear();
        guard.osrm_route_cache.clear();
    }
}

/// Resolve road tile disk cache directory: explicit `cache_dir` > `LEPAO_ROAD_CACHE_DIR` > `~/.cache/budao-lepao/roads`.
pub fn resolve_cache_dir(cache_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = cache_dir {
        if !dir.as_os_str().is_empty() {
            return dir.to_path_buf();
        }
    }
    if let Ok(env_dir) = std::env::var("LEPAO_ROAD_CACHE_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        return base.home_dir().join(".cache").join("schoolrun-killer").join("roads");
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        return PathBuf::from(home).join(".cache").join("schoolrun-killer").join("roads");
    }
    PathBuf::from(".cache").join("schoolrun-killer").join("roads")
}

#[inline]
fn detour_limit_m(direct_m: f64, ratio: f64, min_floor_m: f64, extra_m: f64) -> f64 {
    if direct_m > 20.0 {
        (direct_m * ratio).max(direct_m + extra_m)
    } else {
        (direct_m * (ratio + 1.0)).max(min_floor_m)
    }
}

fn dedupe_coords(pts: &[LatLon], min_dist_m: f64) -> Vec<LatLon> {
    if pts.len() <= 1 {
        return pts.to_vec();
    }
    let mut out = vec![pts[0]];
    for &p in &pts[1..] {
        let last = *out.last().unwrap();
        if haversine_m(last.lat, last.lon, p.lat, p.lon) >= min_dist_m {
            out.push(p);
        }
    }
    if out.len() == 1 && pts.len() >= 2 {
        out.push(*pts.last().unwrap());
    }
    out
}

fn graph_from_json_value(data: &Value, source: &str) -> Option<RoadGraph> {
    let obj = data.as_object()?;
    let raw_nodes_obj = obj.get("nodes")?.as_object()?;
    let raw_ways_arr = obj.get("ways")?.as_array()?;

    let mut nodes = HashMap::with_capacity(raw_nodes_obj.len());
    for (nid, coord_val) in raw_nodes_obj {
        if let Some(arr) = coord_val.as_array() {
            if arr.len() >= 2 {
                if let (Some(lat), Some(lon)) = (arr[0].as_f64(), arr[1].as_f64()) {
                    let pt = LatLon::new(lat, lon);
                    if pt.is_valid() {
                        nodes.insert(nid.clone(), pt);
                    }
                }
            }
        }
    }

    let mut ways = Vec::with_capacity(raw_ways_arr.len());
    for wv in raw_ways_arr {
        let Some(wobj) = wv.as_object() else {
            continue;
        };
        let hw = wobj
            .get("highway")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let id = wobj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let name = wobj
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let nds: Vec<String> = wobj
            .get("nodes")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| {
                        x.as_str()
                            .map(|s| s.to_string())
                            .or_else(|| x.as_i64().map(|n| n.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        ways.push(RawWay {
            id,
            highway: hw,
            name,
            nodes: nds,
        });
    }

    let graph = RoadGraph::from_raw(nodes, ways, source);
    if graph.is_empty() {
        None
    } else {
        Some(graph)
    }
}

fn parse_osm_elements_to_json(elements: &[Value], bbox: [f64; 4], source: &str) -> Value {
    let mut raw_nodes: HashMap<String, LatLon> = HashMap::new();
    let mut raw_ways: Vec<RawWay> = Vec::new();

    for el in elements {
        let Some(obj) = el.as_object() else {
            continue;
        };
        match obj.get("type").and_then(|v| v.as_str()) {
            Some("node") => {
                let id_str = obj
                    .get("id")
                    .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(|s| s.to_string())));
                if let (Some(id), Some(lat), Some(lon)) = (
                    id_str,
                    obj.get("lat").and_then(|v| v.as_f64()),
                    obj.get("lon").and_then(|v| v.as_f64()),
                ) {
                    let pt = LatLon::new(lat, lon);
                    if pt.is_valid() {
                        raw_nodes.insert(id, pt);
                    }
                }
            }
            Some("way") => {
                let Some(tags) = obj.get("tags").and_then(|v| v.as_object()) else {
                    continue;
                };
                let hw = tags
                    .get("highway")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if hw.is_empty() || is_excluded_highway(&hw) {
                    continue;
                }
                let way_id = obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let name = tags
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let nodes: Vec<String> = obj
                    .get("nodes")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| {
                                x.as_str()
                                    .map(|s| s.to_string())
                                    .or_else(|| x.as_i64().map(|n| n.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                raw_ways.push(RawWay {
                    id: way_id,
                    highway: hw,
                    name,
                    nodes,
                });
            }
            _ => {}
        }
    }

    let mut used = HashSet::new();
    let mut kept_ways = Vec::new();
    for w in &raw_ways {
        let nds: Vec<&str> = w
            .nodes
            .iter()
            .filter(|nid| raw_nodes.contains_key(*nid))
            .map(|s| s.as_str())
            .collect();
        if nds.len() < 2 {
            continue;
        }
        for nid in &nds {
            used.insert((*nid).to_string());
        }
        let mut w_obj = serde_json::Map::new();
        w_obj.insert("id".to_string(), Value::from(w.id));
        w_obj.insert("highway".to_string(), Value::from(w.highway.as_str()));
        w_obj.insert("nodes".to_string(), Value::from(nds));
        if let Some(ref nm) = w.name {
            w_obj.insert("name".to_string(), Value::from(nm.as_str()));
        }
        kept_ways.push(Value::Object(w_obj));
    }

    let mut sorted_used: Vec<String> = used.into_iter().collect();
    sorted_used.sort();
    let mut kept_nodes = serde_json::Map::new();
    for nid in sorted_used {
        if let Some(pt) = raw_nodes.get(&nid) {
            let r_lat = (pt.lat * 1e7).round() / 1e7;
            let r_lon = (pt.lon * 1e7).round() / 1e7;
            kept_nodes.insert(nid, serde_json::json!([r_lat, r_lon]));
        }
    }

    serde_json::json!({
        "version": 1,
        "source": source,
        "bbox": bbox,
        "nodes": Value::Object(kept_nodes),
        "ways": Value::Array(kept_ways),
    })
}

/// Return the default built-in empty road graph (sideloaded campus files and OSM tiles populate runtime graphs).
pub fn default_road_graph() -> RoadGraph {
    RoadGraph::default()
}

/// Register an extra sideloaded campus road graph JSON file (idempotent by canonical path).
pub fn register_extra_road_graph(path: &Path) -> Result<usize, String> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key = canonical.to_string_lossy().to_string();

    if let Ok(guard) = cache_state().lock() {
        if let Some(g) = guard.extra_graphs.get(&key) {
            return Ok(g.edge_count());
        }
    }

    let raw = fs::read_to_string(&canonical)
        .map_err(|e| format!("读取路网文件失败 {}: {e}", canonical.display()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("解析路网 JSON 失败: {e}"))?;
    let graph = graph_from_json_value(&val, "campus")
        .ok_or_else(|| "路网文件不包含有效道路边".to_string())?;
    let edges = graph.edge_count();
    let arc_g = Arc::new(graph);
    if let Ok(mut guard) = cache_state().lock() {
        guard.extra_graphs.insert(key, arc_g);
    }
    Ok(edges)
}

#[inline]
fn tile_index(lat: f64, lon: f64) -> (i32, i32) {
    (
        (lat / TILE_STEP_DEG).floor() as i32,
        (lon / TILE_STEP_DEG).floor() as i32,
    )
}

#[inline]
fn tile_bbox(ilat: i32, ilon: i32) -> [f64; 4] {
    let lat0 = (ilat as f64) * TILE_STEP_DEG;
    let lon0 = (ilon as f64) * TILE_STEP_DEG;
    [
        ((lat0 - TILE_MARGIN_DEG) * 1e6).round() / 1e6,
        ((lon0 - TILE_MARGIN_DEG) * 1e6).round() / 1e6,
        ((lat0 + TILE_STEP_DEG + TILE_MARGIN_DEG) * 1e6).round() / 1e6,
        ((lon0 + TILE_STEP_DEG + TILE_MARGIN_DEG) * 1e6).round() / 1e6,
    ]
}

#[inline]
fn tile_path(cache_path: &Path, ilat: i32, ilon: i32) -> PathBuf {
    cache_path.join(format!("osm_tile_{ilat}_{ilon}.json"))
}

fn load_cached_tile(cache_path: &Path, ilat: i32, ilon: i32) -> Option<Arc<RoadGraph>> {
    let key = (cache_path.to_string_lossy().to_string(), ilat, ilon);
    if let Ok(guard) = cache_state().lock() {
        if let Some(cached) = guard.tile_mem_cache.get(&key) {
            return cached.clone();
        }
    }

    let fpath = tile_path(cache_path, ilat, ilon);
    let loaded = if fpath.is_file() {
        fs::read_to_string(&fpath)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
            .and_then(|v| graph_from_json_value(&v, "cache"))
            .map(Arc::new)
    } else {
        None
    };

    if let Ok(mut guard) = cache_state().lock() {
        guard.tile_mem_cache.insert(key, loaded.clone());
    }
    loaded
}

fn save_tile_cache(
    cache_path: &Path,
    ilat: i32,
    ilon: i32,
    payload: &Value,
    source_tag: &str,
) -> Option<Arc<RoadGraph>> {
    let graph = graph_from_json_value(payload, source_tag).map(Arc::new);
    let key = (cache_path.to_string_lossy().to_string(), ilat, ilon);

    if let Ok(serialized) = serde_json::to_string(payload) {
        if fs::create_dir_all(cache_path).is_ok() {
            let fpath = tile_path(cache_path, ilat, ilon);
            let tmp = cache_path.join(format!(
                "osm_tile_{ilat}_{ilon}.{}.tmp",
                std::process::id()
            ));
            if fs::write(&tmp, serialized.as_bytes()).is_ok() {
                let _ = fs::rename(&tmp, &fpath);
            }
            if tmp.exists() {
                let _ = fs::remove_file(&tmp);
            }
        }
    }

    if let Ok(mut guard) = cache_state().lock() {
        guard.tile_mem_cache.insert(key.clone(), graph.clone());
        guard.tile_fail_cache.remove(&key);
    }
    graph
}

fn merge_graphs(graphs: &[Arc<RoadGraph>], source: &str) -> Option<RoadGraph> {
    let mut nodes: HashMap<String, LatLon> = HashMap::new();
    let mut ways: Vec<RawWay> = Vec::new();
    let mut seen_way_ids: HashSet<i64> = HashSet::new();

    for g in graphs {
        if g.is_empty() {
            continue;
        }
        for (idx, nid) in g.node_ids.iter().enumerate() {
            nodes.insert(nid.clone(), g.nodes[idx]);
        }
        for w in &g.ways {
            if w.id != 0 && !seen_way_ids.insert(w.id) {
                continue;
            }
            ways.push(w.clone());
        }
    }

    if nodes.is_empty() || ways.is_empty() {
        return None;
    }
    let merged = RoadGraph::from_raw(nodes, ways, source);
    if merged.is_empty() {
        None
    } else {
        Some(merged)
    }
}

fn tiles_for_points(pts: &[LatLon]) -> Vec<(i32, i32)> {
    if pts.is_empty() {
        return Vec::new();
    }
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;
    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    for p in pts {
        min_lat = min_lat.min(p.lat);
        max_lat = max_lat.max(p.lat);
        min_lon = min_lon.min(p.lon);
        max_lon = max_lon.max(p.lon);
    }
    if (max_lat - min_lat) > 0.05 || (max_lon - min_lon) > 0.05 {
        return Vec::new();
    }
    let (ilat0, ilon0) = tile_index(min_lat, min_lon);
    let (ilat1, ilon1) = tile_index(max_lat, max_lon);
    let mut tiles = Vec::new();
    for ilat in ilat0..=ilat1 {
        for ilon in ilon0..=ilon1 {
            tiles.push((ilat, ilon));
            if tiles.len() >= 4 {
                return tiles;
            }
        }
    }
    tiles
}

fn tiles_for_bbox(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    max_tiles: usize,
) -> Vec<(i32, i32)> {
    let (ilat0, ilon0) = tile_index(lat_min, lon_min);
    let (ilat1, ilon1) = tile_index(lat_max, lon_max);
    let c_lat = (lat_min + lat_max) * 0.5;
    let c_lon = (lon_min + lon_max) * 0.5;
    let mut candidates = Vec::new();
    for ilat in ilat0..=ilat1 {
        for ilon in ilon0..=ilon1 {
            let t_lat = (ilat as f64 + 0.5) * TILE_STEP_DEG;
            let t_lon = (ilon as f64 + 0.5) * TILE_STEP_DEG;
            let dist2 = (t_lat - c_lat).powi(2) + (t_lon - c_lon).powi(2);
            candidates.push((dist2, ilat, ilon));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates
        .into_iter()
        .take(max_tiles)
        .map(|(_, ilat, ilon)| (ilat, ilon))
        .collect()
}

#[inline]
fn bbox_overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    !(a[2] < b[0] || a[0] > b[2] || a[3] < b[1] || a[1] > b[3])
}

fn local_graphs_for_points(pts: &[LatLon], cache_path: &Path) -> Vec<Arc<RoadGraph>> {
    let mut graphs = Vec::new();

    if let Ok(guard) = cache_state().lock() {
        for eg in guard.extra_graphs.values() {
            if pts.iter().any(|p| eg.covers_point(p.lat, p.lon, 0.0015)) {
                graphs.push(Arc::clone(eg));
            }
        }
    }

    let mut tile_graphs = Vec::new();
    for (ilat, ilon) in tiles_for_points(pts) {
        if let Some(g) = load_cached_tile(cache_path, ilat, ilon) {
            tile_graphs.push(g);
        }
    }
    if let Some(merged_tiles) = merge_graphs(&tile_graphs, "cache") {
        graphs.push(Arc::new(merged_tiles));
    }

    graphs
}

fn cached_graphs_in_bbox(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    cache_path: &Path,
) -> Vec<Arc<RoadGraph>> {
    let target_bbox = [lat_min, lon_min, lat_max, lon_max];
    let mut graphs = Vec::new();

    if let Ok(guard) = cache_state().lock() {
        for eg in guard.extra_graphs.values() {
            if !eg.is_empty() && bbox_overlaps(eg.bbox, target_bbox) {
                graphs.push(Arc::clone(eg));
            }
        }
    }

    let (ilat0, ilon0) = tile_index(lat_min, lon_min);
    let (ilat1, ilon1) = tile_index(lat_max, lon_max);
    let span_count = (ilat1 - ilat0 + 1).max(0) as i64 * (ilon1 - ilon0 + 1).max(0) as i64;
    if span_count <= 64 {
        for ilat in ilat0..=ilat1 {
            for ilon in ilon0..=ilon1 {
                if let Some(g) = load_cached_tile(cache_path, ilat, ilon) {
                    if !g.is_empty() && bbox_overlaps(g.bbox, target_bbox) {
                        graphs.push(g);
                    }
                }
            }
        }
    } else if cache_path.is_dir() {
        if let Ok(entries) = fs::read_dir(cache_path) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if let Some(stem) = name_str.strip_prefix("osm_tile_").and_then(|s| s.strip_suffix(".json")) {
                    let mut parts = stem.split('_');
                    if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
                        if let (Ok(ilat), Ok(ilon)) = (a.parse::<i32>(), b.parse::<i32>()) {
                            let tb = tile_bbox(ilat, ilon);
                            if bbox_overlaps(tb, target_bbox) {
                                if let Some(g) = load_cached_tile(cache_path, ilat, ilon) {
                                    if !g.is_empty() && bbox_overlaps(g.bbox, target_bbox) {
                                        graphs.push(g);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    graphs
}

fn fetch_osm_tile(cache_path: &Path, ilat: i32, ilon: i32) -> (Option<Arc<RoadGraph>>, &'static str) {
    let key = (cache_path.to_string_lossy().to_string(), ilat, ilon);
    if let Ok(guard) = cache_state().lock() {
        if let Some(&failed_at) = guard.tile_fail_cache.get(&key) {
            if failed_at.elapsed().as_secs_f64() < TILE_FAIL_COOLDOWN_S {
                return (None, "none");
            }
        }
    }

    let bbox = tile_bbox(ilat, ilon);
    let osm_url = format!(
        "{OSM_MAP_API_URL}?bbox={:.6},{:.6},{:.6},{:.6}",
        bbox[1], bbox[0], bbox[3], bbox[2]
    );
    let client = http_client().clone();
    let osm_res = run_http_future(async move {
        let resp = client
            .get(&osm_url)
            .timeout(Duration::from_secs(OSM_TIMEOUT_S))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok(val)
    });

    if let Ok(data) = osm_res {
        if let Some(elements) = data.get("elements").and_then(|v| v.as_array()) {
            let payload = parse_osm_elements_to_json(elements, bbox, "osm");
            if let Some(g) = save_tile_cache(cache_path, ilat, ilon, &payload, "osm") {
                return (Some(g), "osm");
            }
        }
    }

    // Fallback: Overpass API
    let query = format!(
        "[out:json][timeout:3];way[\"highway\"][\"highway\"!~\"motorway|motorway_link|trunk|trunk_link|construction|proposed\"]({:.6},{:.6},{:.6},{:.6});(._;>;);out body;",
        bbox[0], bbox[1], bbox[2], bbox[3]
    );
    let client2 = http_client().clone();
    let ov_res = run_http_future(async move {
        let resp = client2
            .post(OVERPASS_API_URL)
            .timeout(Duration::from_secs(OVERPASS_TIMEOUT_S))
            .form(&[("data", query)])
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok(val)
    });

    if let Ok(data) = ov_res {
        if let Some(elements) = data.get("elements").and_then(|v| v.as_array()) {
            let payload = parse_osm_elements_to_json(elements, bbox, "overpass");
            if let Some(g) = save_tile_cache(cache_path, ilat, ilon, &payload, "overpass") {
                return (Some(g), "overpass");
            }
        }
    }

    if let Ok(mut guard) = cache_state().lock() {
        if guard.tile_fail_cache.len() > 2048 {
            guard.tile_fail_cache.clear();
        }
        guard.tile_fail_cache.insert(key, Instant::now());
    }
    (None, "none")
}

fn osrm_nearest(lat: f64, lon: f64, max_dist_m: f64) -> Option<(LatLon, String)> {
    let key = (
        (lat * 1e5).round() as i64,
        (lon * 1e5).round() as i64,
        (max_dist_m * 10.0).round() as i64,
    );
    if let Ok(guard) = cache_state().lock() {
        if let Some(cached) = guard.osrm_nearest_cache.get(&key) {
            return cached.clone();
        }
    }

    let url = format!("{OSRM_BASE_URL}/nearest/v1/foot/{lon:.6},{lat:.6}?number=1");
    let client = http_client().clone();
    let res = run_http_future(async move {
        let resp = client
            .get(&url)
            .timeout(Duration::from_secs(OSRM_TIMEOUT_S))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok(val)
    });

    let mut result = None;
    if let Ok(data) = res {
        if data.get("code").and_then(|v| v.as_str()) == Some("Ok") {
            if let Some(loc) = data
                .get("waypoints")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|wp| wp.get("location"))
                .and_then(|v| v.as_array())
            {
                if loc.len() >= 2 {
                    if let (Some(slon), Some(slat)) = (loc[0].as_f64(), loc[1].as_f64()) {
                        let pt = LatLon::new(slat, slon);
                        if pt.is_valid() && haversine_m(lat, lon, slat, slon) <= max_dist_m {
                            result = Some((pt, "osrm".to_string()));
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = cache_state().lock() {
        if guard.osrm_nearest_cache.len() > 2048 {
            guard.osrm_nearest_cache.clear();
        }
        guard.osrm_nearest_cache.insert(key, result.clone());
    }
    result
}

fn osrm_route(p1: LatLon, p2: LatLon, max_snap_m: f64) -> Option<Vec<LatLon>> {
    let key = (
        (p1.lat * 1e5).round() as i64,
        (p1.lon * 1e5).round() as i64,
        (p2.lat * 1e5).round() as i64,
        (p2.lon * 1e5).round() as i64,
        (max_snap_m * 10.0).round() as i64,
    );
    if let Ok(guard) = cache_state().lock() {
        if let Some(cached) = guard.osrm_route_cache.get(&key) {
            return cached.clone();
        }
    }

    let url = format!(
        "{OSRM_BASE_URL}/route/v1/foot/{:.6},{:.6};{:.6},{:.6}?overview=full&geometries=geojson",
        p1.lon, p1.lat, p2.lon, p2.lat
    );
    let client = http_client().clone();
    let res = run_http_future(async move {
        let resp = client
            .get(&url)
            .timeout(Duration::from_secs(OSRM_TIMEOUT_S))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok(val)
    });

    let mut result = None;
    if let Ok(data) = res {
        if data.get("code").and_then(|v| v.as_str()) == Some("Ok") {
            if let Some(coords) = data
                .get("routes")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|r| r.get("geometry"))
                .and_then(|g| g.get("coordinates"))
                .and_then(|c| c.as_array())
            {
                let pts: Vec<LatLon> = coords
                    .iter()
                    .filter_map(|c| {
                        let arr = c.as_array()?;
                        if arr.len() < 2 {
                            return None;
                        }
                        let pt = LatLon::new(arr[1].as_f64()?, arr[0].as_f64()?);
                        pt.is_valid().then_some(pt)
                    })
                    .collect();
                if pts.len() >= 2 {
                    let first = pts[0];
                    let last = *pts.last().unwrap();
                    let d_start = haversine_m(p1.lat, p1.lon, first.lat, first.lon);
                    let d_end = haversine_m(p2.lat, p2.lon, last.lat, last.lon);
                    if d_start <= max_snap_m && d_end <= max_snap_m {
                        let route_dist: f64 = pts
                            .windows(2)
                            .map(|w| haversine_m(w[0].lat, w[0].lon, w[1].lat, w[1].lon))
                            .sum();
                        let direct = haversine_m(p1.lat, p1.lon, p2.lat, p2.lon);
                        let max_allowed = detour_limit_m(direct, 3.0, 140.0, 200.0);
                        if route_dist <= max_allowed {
                            result = Some(dedupe_coords(&pts, 0.3));
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = cache_state().lock() {
        if guard.osrm_route_cache.len() > 2048 {
            guard.osrm_route_cache.clear();
        }
        guard.osrm_route_cache.insert(key, result.clone());
    }
    result
}

/// Snap a single point offline using built-in + extra + disk-cached road graphs (never hits network).
pub fn snap_point_offline(lat: f64, lon: f64, max_dist_m: f64) -> SnapPointResult {
    snap_point_to_road_with_cache(lat, lon, max_dist_m, false, None)
}

/// Snap a single point to the nearest road (`use_online=false` strictly offline).
pub fn snap_point_to_road(lat: f64, lon: f64, max_dist_m: f64, use_online: bool) -> SnapPointResult {
    snap_point_to_road_with_cache(lat, lon, max_dist_m, use_online, None)
}

pub fn snap_point_to_road_with_cache(
    lat: f64,
    lon: f64,
    max_dist_m: f64,
    use_online: bool,
    cache_dir: Option<&Path>,
) -> SnapPointResult {
    let pt = LatLon::new(lat, lon);
    if !pt.is_valid() || max_dist_m <= 0.0 {
        return SnapPointResult {
            point: pt,
            source: "none".to_string(),
        };
    }

    let cache_path = resolve_cache_dir(cache_dir);

    let mut best_local: Option<(f64, LatLon, String)> = None;
    for g in local_graphs_for_points(&[pt], &cache_path) {
        let hits = g.nearest_edges(lat, lon, max_dist_m, 1);
        if let Some(hit) = hits.first() {
            if best_local
                .as_ref()
                .map_or(true, |(best_d, _, _)| hit.dist_m < *best_d)
            {
                best_local = Some((hit.dist_m, hit.projected, g.source.clone()));
            }
        }
    }

    if let Some((dist, proj, ref src)) = best_local {
        if !use_online || dist <= 35.0 {
            return SnapPointResult {
                point: proj,
                source: src.clone(),
            };
        }
    }

    if !use_online {
        return SnapPointResult {
            point: pt,
            source: "none".to_string(),
        };
    }

    if let Some((proj, src)) = osrm_nearest(lat, lon, max_dist_m) {
        return SnapPointResult {
            point: proj,
            source: src,
        };
    }

    let (ilat, ilon) = tile_index(lat, lon);
    if load_cached_tile(&cache_path, ilat, ilon).is_none() {
        let (fetched, src_tag) = fetch_osm_tile(&cache_path, ilat, ilon);
        if let Some(fg) = fetched {
            if let Some(hit) = fg.nearest_edges(lat, lon, max_dist_m, 1).first() {
                if best_local
                    .as_ref()
                    .map_or(true, |(best_d, _, _)| hit.dist_m < *best_d)
                {
                    return SnapPointResult {
                        point: hit.projected,
                        source: src_tag.to_string(),
                    };
                }
            }
        }
    }

    if let Some((_, proj, src)) = best_local {
        return SnapPointResult {
            point: proj,
            source: src,
        };
    }

    SnapPointResult {
        point: pt,
        source: "none".to_string(),
    }
}

fn snap_single_segment(
    pa: LatLon,
    pb: LatLon,
    max_snap_m: f64,
    use_online: bool,
    cache_path: &Path,
    allow_osm_fallback: bool,
) -> (Option<Vec<LatLon>>, String, PathMeta) {
    let mut seg_path = None;
    let mut seg_source = "none".to_string();
    let mut meta = PathMeta {
        reason: "none".to_string(),
        path_len_m: None,
        rejected_m: None,
    };

    let local_graphs = local_graphs_for_points(&[pa, pb], cache_path);
    if let Some(merged_local) = merge_graphs(&local_graphs, "local") {
        let (p, m) = merged_local.shortest_path_with_meta(pa, pb, max_snap_m);
        meta = m;
        if let Some(path) = p {
            let has_campus = local_graphs.iter().any(|g| {
                g.source == "campus"
                    && g.covers_point(pa.lat, pa.lon, 0.0015)
                    && g.covers_point(pb.lat, pb.lon, 0.0015)
            });
            seg_source = if has_campus { "campus" } else { "cache" }.to_string();
            seg_path = Some(path);
        }
    }

    if seg_path.is_none() && use_online {
        if let Some(osrm_path) = osrm_route(pa, pb, max_snap_m) {
            seg_path = Some(osrm_path);
            seg_source = "osrm".to_string();
            meta = PathMeta {
                reason: "ok".to_string(),
                path_len_m: None,
                rejected_m: None,
            };
        } else if allow_osm_fallback {
            let tiles = tiles_for_points(&[pa, pb]);
            let mut fetched_graphs = local_graphs;
            let mut online_tag = "osm";
            let mut did_fetch = false;
            for (ilat, ilon) in tiles {
                if let Some(cached) = load_cached_tile(cache_path, ilat, ilon) {
                    fetched_graphs.push(cached);
                    continue;
                }
                let (fg, tag) = fetch_osm_tile(cache_path, ilat, ilon);
                if let Some(g) = fg {
                    fetched_graphs.push(g);
                    online_tag = tag;
                    did_fetch = true;
                }
            }
            if did_fetch {
                if let Some(combined) = merge_graphs(&fetched_graphs, online_tag) {
                    let (p, m) = combined.shortest_path_with_meta(pa, pb, max_snap_m);
                    meta = m;
                    if let Some(path) = p {
                        seg_path = Some(path);
                        seg_source = online_tag.to_string();
                    }
                }
            }
        }
    }

    (seg_path, seg_source, meta)
}

/// Segment-level road snapping with per-segment snap/straight control and detour warnings.
pub fn snap_polyline_detailed(
    points: &[LatLon],
    closed: bool,
    segment_snap_flags: Option<&[bool]>,
    use_online: bool,
) -> SnapDetailedResult {
    snap_polyline_detailed_with_opts(
        points,
        closed,
        segment_snap_flags,
        use_online,
        DEFAULT_MAX_SNAP_M,
        true,
        None,
    )
}

pub fn snap_polyline_detailed_with_opts(
    points: &[LatLon],
    closed: bool,
    segment_snap_flags: Option<&[bool]>,
    use_online: bool,
    max_snap_m: f64,
    allow_osm_fallback: bool,
    cache_dir: Option<&Path>,
) -> SnapDetailedResult {
    if points.len() < 2 {
        return SnapDetailedResult {
            points: points.to_vec(),
            source: "none".to_string(),
            detour_segments: Vec::new(),
            snapped_count: 0,
            fallback_count: 0,
        };
    }

    let is_closed = closed && points.len() >= 3;
    let mut segments: Vec<(LatLon, LatLon)> = points.windows(2).map(|w| (w[0], w[1])).collect();
    if is_closed {
        segments.push((*points.last().unwrap(), points[0]));
    }

    let cache_path = resolve_cache_dir(cache_dir);
    let mut out_pts: Vec<LatLon> = Vec::new();
    let mut detour_segments: Vec<DetourWarning> = Vec::new();
    let mut snapped_count = 0usize;
    let mut fallback_count = 0usize;
    let mut active_sources: HashSet<String> = HashSet::new();

    for (idx, &(pa, pb)) in segments.iter().enumerate() {
        let raw_m = haversine_m(pa.lat, pa.lon, pb.lat, pb.lon);
        let want_snap = segment_snap_flags
            .and_then(|f| f.get(idx).copied())
            .unwrap_or(true);

        let seg_path = if !want_snap {
            vec![pa, pb]
        } else {
            let (maybe_path, seg_source, meta) = snap_single_segment(
                pa,
                pb,
                max_snap_m,
                use_online,
                &cache_path,
                allow_osm_fallback,
            );
            if let Some(path) = maybe_path {
                snapped_count += 1;
                active_sources.insert(seg_source);
                let snapped_m: f64 = path
                    .windows(2)
                    .map(|w| haversine_m(w[0].lat, w[0].lon, w[1].lat, w[1].lon))
                    .sum();
                let ratio = if raw_m > 1.0 { snapped_m / raw_m } else { 1.0 };
                if raw_m >= 8.0 && (snapped_m - raw_m) >= 5.0 && ratio > DETOUR_WARN_RATIO {
                    detour_segments.push(DetourWarning {
                        index: idx,
                        raw_m: (raw_m * 100.0).round() / 100.0,
                        snapped_m: (snapped_m * 100.0).round() / 100.0,
                        ratio: (ratio * 1000.0).round() / 1000.0,
                        reason: "high_detour".to_string(),
                    });
                }
                path
            } else {
                fallback_count += 1;
                if meta.reason == "detour_limit_exceeded" {
                    let rej_m = meta.rejected_m.unwrap_or(raw_m);
                    detour_segments.push(DetourWarning {
                        index: idx,
                        raw_m: (raw_m * 100.0).round() / 100.0,
                        snapped_m: (rej_m * 100.0).round() / 100.0,
                        ratio: ((rej_m / raw_m.max(1.0)) * 1000.0).round() / 1000.0,
                        reason: "detour_limit_exceeded".to_string(),
                    });
                }
                vec![pa, pb]
            }
        };

        for pt in seg_path {
            let should_push = match out_pts.last() {
                None => true,
                Some(last) => haversine_m(last.lat, last.lon, pt.lat, pt.lon) >= 0.3,
            };
            if should_push {
                out_pts.push(pt);
            }
        }
    }

    if is_closed && out_pts.len() >= 3 {
        let first = out_pts[0];
        let last = *out_pts.last().unwrap();
        if haversine_m(first.lat, first.lon, last.lat, last.lon) < 0.5 {
            out_pts.pop();
        }
    }

    let source = if active_sources.is_empty() {
        "none".to_string()
    } else if active_sources.len() == 1 {
        active_sources.into_iter().next().unwrap()
    } else {
        "mixed".to_string()
    };

    SnapDetailedResult {
        points: out_pts,
        source,
        detour_segments,
        snapped_count,
        fallback_count,
    }
}

fn naturalize_single_pass(
    points: &[LatLon],
    closed: bool,
    step_m: f64,
    sway_amp_m: f64,
    lane_bias_m: f64,
    seed: u64,
) -> Vec<LatLon> {
    if points.len() < 2 {
        return points.to_vec();
    }
    let step_m = step_m.max(1.0);
    let sway_amp_m = sway_amp_m.max(0.0);
    let is_closed = closed && points.len() >= 3;

    let core: &[LatLon] = if is_closed && points.first() == points.last() {
        &points[..points.len() - 1]
    } else {
        points
    };

    let mut edges: Vec<(LatLon, LatLon)> = core.windows(2).map(|w| (w[0], w[1])).collect();
    if is_closed && core.len() >= 2 {
        edges.push((*core.last().unwrap(), core[0]));
    }

    struct Sample {
        lat: f64,
        lon: f64,
        s: f64,
        nx: f64,
        ny: f64,
    }

    let mut samples = Vec::new();
    let mut cum_s = 0.0;
    let edge_count = edges.len();

    for (edge_idx, &(a, b)) in edges.iter().enumerate() {
        let seg_len = haversine_m(a.lat, a.lon, b.lat, b.lon);
        let (mlat, mlon) = meters_per_degree((a.lat + b.lat) * 0.5);
        let dn = (b.lat - a.lat) * mlat;
        let de = (b.lon - a.lon) * mlon;
        let norm_len = de.hypot(dn);
        let (nx, ny) = if norm_len > 1e-9 {
            let tx = de / norm_len;
            let ty = dn / norm_len;
            (ty, -tx)
        } else {
            (0.0, 0.0)
        };

        let n_sub = (seg_len / step_m).ceil().max(1.0) as usize;
        let start_k = if edge_idx == 0 { 0 } else { 1 };
        let end_k = if is_closed && edge_idx + 1 == edge_count {
            n_sub - 1
        } else {
            n_sub
        };
        for k in start_k..=end_k {
            let t = k as f64 / n_sub as f64;
            let lat = a.lat + t * (b.lat - a.lat);
            let lon = a.lon + t * (b.lon - a.lon);
            let s_here = cum_s + t * seg_len;
            samples.push(Sample {
                lat,
                lon,
                s: s_here,
                nx,
                ny,
            });
        }
        cum_s += seg_len;
    }

    let total_len = cum_s;
    if total_len <= 1e-6 || (sway_amp_m == 0.0 && lane_bias_m == 0.0) {
        return samples.into_iter().map(|s| LatLon::new(s.lat, s.lon)).collect();
    }

    // Deterministic splitmix-based phase draw
    use rand::{Rng, SeedableRng};
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let phase1 = rng.gen_range(0.0..(2.0 * std::f64::consts::PI));
    let phase2 = rng.gen_range(0.0..(2.0 * std::f64::consts::PI));

    let k1 = (total_len / 55.0).round().max(2.0);
    let mut k2 = (total_len / 23.0).round().max(3.0);
    if (k2 - k1).abs() < 0.5 {
        k2 = k1 + 1.0;
    }

    let taper_m = step_m.min(total_len * 0.15);
    let max_lat_offset = sway_amp_m + lane_bias_m.abs();
    let mut out = Vec::with_capacity(samples.len());

    for sm in samples {
        let env = if taper_m > 0.0 {
            1.0_f64
                .min(sm.s / taper_m)
                .min((total_len - sm.s) / taper_m)
                .max(0.0)
        } else {
            0.0
        };
        let (w1, w2) = if is_closed {
            (
                2.0 * std::f64::consts::PI * k1 * sm.s / total_len,
                2.0 * std::f64::consts::PI * k2 * sm.s / total_len,
            )
        } else {
            (
                2.0 * std::f64::consts::PI * sm.s / 55.0,
                2.0 * std::f64::consts::PI * sm.s / 23.0,
            )
        };
        let wave = (0.65 * (w1 + phase1).sin() + 0.35 * (w2 + phase2).sin()).clamp(-1.0, 1.0);
        let lat_offset_m =
            (env * (sway_amp_m * wave + lane_bias_m)).clamp(-max_lat_offset, max_lat_offset);
        if lat_offset_m.abs() <= 1e-9 || (sm.nx == 0.0 && sm.ny == 0.0) {
            out.push(LatLon::new(sm.lat, sm.lon));
        } else {
            let (nlat, nlon) =
                offset_meters(sm.lat, sm.lon, lat_offset_m * sm.ny, lat_offset_m * sm.nx);
            out.push(LatLon::new(nlat, nlon));
        }
    }

    out
}

/// Subdivide long straight segments and apply smooth dual-frequency sinusoidal lateral sway & optional lane bias.
///
/// When `back_and_forth` is `true`, generates separated outbound + inbound paths with right-hand lane offset.
pub fn naturalize_polyline(
    points: &[LatLon],
    closed: bool,
    back_and_forth: bool,
    sway_amp_m: f64,
    lane_bias_m: f64,
) -> Vec<LatLon> {
    if points.len() < 2 || !sway_amp_m.is_finite() || !lane_bias_m.is_finite() {
        return points.to_vec();
    }
    let sway = sway_amp_m.max(0.0);
    let seed = ((points[0].lat * 1e5 + points[0].lon * 1e5 + points.last().unwrap().lat * 1e4)
        * 1000.0)
        .round() as i64 as u64;

    if back_and_forth {
        let bias = if lane_bias_m.abs() > 1e-6 {
            lane_bias_m
        } else {
            0.9
        };
        let outbound = naturalize_single_pass(points, false, 12.0, sway, bias, seed);
        let rev: Vec<LatLon> = points.iter().copied().rev().collect();
        let ret_seed = (((rev[0].lat * 1e5 + rev[0].lon * 1e5) * 1000.0).round() as u64)
            ^ 0x9E37_79B9;
        let inbound = naturalize_single_pass(&rev, false, 12.0, sway, bias, ret_seed);
        let mut combined = outbound;
        if inbound.len() > 1 {
            combined.extend_from_slice(&inbound[1..]);
        }
        combined
    } else {
        naturalize_single_pass(points, closed, 12.0, sway, lane_bias_m, seed)
    }
}

/// Extract road edges intersecting the viewport bounding box from local/cached road graphs (never hits network).
pub fn get_road_edges_in_bbox(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    max_edges: usize,
) -> RoadEdgesResponse {
    get_road_edges_in_bbox_with_cache(lat_min, lon_min, lat_max, lon_max, max_edges, None)
}

pub fn get_road_edges_in_bbox_with_cache(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    max_edges: usize,
    cache_dir: Option<&Path>,
) -> RoadEdgesResponse {
    let lat_lo = lat_min.min(lat_max);
    let lat_hi = lat_min.max(lat_max);
    let lon_lo = lon_min.min(lon_max);
    let lon_hi = lon_min.max(lon_max);
    if !LatLon::new(lat_lo, lon_lo).is_valid() || !LatLon::new(lat_hi, lon_hi).is_valid() {
        return RoadEdgesResponse {
            edges: Vec::new(),
            sources: Vec::new(),
            node_count: 0,
            edge_count: 0,
        };
    }

    let cache_path = resolve_cache_dir(cache_dir);
    let target_bbox = [lat_lo, lon_lo, lat_hi, lon_hi];
    let graphs = cached_graphs_in_bbox(lat_lo, lon_lo, lat_hi, lon_hi, &cache_path);

    let mut edges_out = Vec::new();
    let mut seen_edges: HashSet<((i64, i64), (i64, i64))> = HashSet::new();
    let mut used_nodes: HashSet<(i64, i64)> = HashSet::new();
    let mut sources = Vec::new();
    let mut seen_sources = HashSet::new();

    'outer: for g in graphs {
        let mut contributed = false;
        for edge in &g.edges {
            if !bbox_overlaps(edge.bbox, target_bbox) {
                continue;
            }
            let p1 = g.nodes[edge.u];
            let p2 = g.nodes[edge.v];
            let k1 = ((p1.lat * 1e6).round() as i64, (p1.lon * 1e6).round() as i64);
            let k2 = ((p2.lat * 1e6).round() as i64, (p2.lon * 1e6).round() as i64);
            let canon = if k1 <= k2 { (k1, k2) } else { (k2, k1) };
            if !seen_edges.insert(canon) {
                continue;
            }
            edges_out.push(RoadEdgePreview {
                start: p1,
                end: p2,
                highway: edge.highway.clone(),
            });
            used_nodes.insert(k1);
            used_nodes.insert(k2);
            contributed = true;
            if max_edges > 0 && edges_out.len() >= max_edges {
                if seen_sources.insert(g.source.clone()) {
                    sources.push(g.source.clone());
                }
                break 'outer;
            }
        }
        if contributed && seen_sources.insert(g.source.clone()) {
            sources.push(g.source.clone());
        }
    }

    let edge_count = edges_out.len();
    RoadEdgesResponse {
        edges: edges_out,
        sources,
        node_count: used_nodes.len(),
        edge_count,
    }
}

/// Summarize currently available local road network sources and edge count near `(lat, lon)`.
pub fn get_road_source_summary(lat: f64, lon: f64) -> RoadSourceSummary {
    get_road_source_summary_with_cache(lat, lon, None)
}

pub fn get_road_source_summary_with_cache(
    lat: f64,
    lon: f64,
    cache_dir: Option<&Path>,
) -> RoadSourceSummary {
    let cache_path = resolve_cache_dir(cache_dir);
    let cached_tiles = if cache_path.is_dir() {
        fs::read_dir(&cache_path)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| {
                        let n = e.file_name();
                        let s = n.to_string_lossy();
                        s.starts_with("osm_tile_") && s.ends_with(".json")
                    })
                    .count()
            })
            .unwrap_or(0)
    } else {
        0
    };

    let pt = LatLon::new(lat, lon);
    if !pt.is_valid() {
        return RoadSourceSummary {
            source: "none".to_string(),
            cache_dir: cache_path.to_string_lossy().to_string(),
            cached_tiles,
            edge_count: 0,
        };
    }

    let local_graphs = local_graphs_for_points(&[pt], &cache_path);
    let mut source = "none".to_string();
    let mut edge_count = 0usize;
    for g in local_graphs {
        edge_count += g.edge_count();
        if g.source == "campus" {
            source = "campus".to_string();
        } else if source == "none" {
            source = g.source.clone();
        }
    }

    RoadSourceSummary {
        source,
        cache_dir: cache_path.to_string_lossy().to_string(),
        cached_tiles,
        edge_count,
    }
}

/// Download or refresh OSM road tiles inside the viewport bounding box (capped at 4 tiles).
pub fn refresh_viewport_roads(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    force: bool,
) -> RefreshRoadsResult {
    refresh_viewport_roads_with_cache(lat_min, lon_min, lat_max, lon_max, force, None)
}

pub fn refresh_viewport_roads_with_cache(
    lat_min: f64,
    lon_min: f64,
    lat_max: f64,
    lon_max: f64,
    force: bool,
    cache_dir: Option<&Path>,
) -> RefreshRoadsResult {
    let lat_lo = lat_min.min(lat_max);
    let lat_hi = lat_min.max(lat_max);
    let lon_lo = lon_min.min(lon_max);
    let lon_hi = lon_min.max(lon_max);

    if !LatLon::new(lat_lo, lon_lo).is_valid() || !LatLon::new(lat_hi, lon_hi).is_valid() {
        return RefreshRoadsResult {
            ok: false,
            fetched_tiles: 0,
            edge_count: 0,
            source: "none".to_string(),
            error: "视野坐标无效".to_string(),
        };
    }
    if (lat_hi - lat_lo) > 0.15 || (lon_hi - lon_lo) > 0.15 {
        return RefreshRoadsResult {
            ok: false,
            fetched_tiles: 0,
            edge_count: 0,
            source: "none".to_string(),
            error: "视野范围过大，请放大地图后再刷新路网".to_string(),
        };
    }

    let cache_path = resolve_cache_dir(cache_dir);
    let tiles = tiles_for_bbox(lat_lo, lon_lo, lat_hi, lon_hi, 4);
    let mut fetched_tiles = 0usize;
    let mut last_source = "none".to_string();

    for (ilat, ilon) in tiles {
        let key = (cache_path.to_string_lossy().to_string(), ilat, ilon);
        if force {
            if let Ok(mut guard) = cache_state().lock() {
                guard.tile_fail_cache.remove(&key);
            }
        } else if let Some(cached) = load_cached_tile(&cache_path, ilat, ilon) {
            if last_source == "none" {
                last_source = cached.source.clone();
            }
            continue;
        }

        let (fg, src_tag) = fetch_osm_tile(&cache_path, ilat, ilon);
        if fg.is_some() {
            fetched_tiles += 1;
            last_source = src_tag.to_string();
        }
    }

    let summary = get_road_edges_in_bbox_with_cache(lat_lo, lon_lo, lat_hi, lon_hi, 0, Some(&cache_path));
    if fetched_tiles > 0 {
        return RefreshRoadsResult {
            ok: true,
            fetched_tiles,
            edge_count: summary.edge_count,
            source: last_source,
            error: String::new(),
        };
    }
    if !force && !summary.sources.is_empty() {
        return RefreshRoadsResult {
            ok: true,
            fetched_tiles: 0,
            edge_count: summary.edge_count,
            source: summary.sources[0].clone(),
            error: String::new(),
        };
    }

    RefreshRoadsResult {
        ok: false,
        fetched_tiles: 0,
        edge_count: summary.edge_count,
        source: summary
            .sources
            .first()
            .cloned()
            .unwrap_or_else(|| "none".to_string()),
        error: "未能从 OSM/Overpass 获取该区域路网，请检查网络或代理设置".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_beijing_test_tile(dir: &Path) {
        let tile_json = serde_json::json!({
            "version": 1,
            "source": "cache",
            "bbox": [39.900, 116.400, 39.910, 116.410],
            "nodes": {
                "1": [39.9030, 116.4050],
                "2": [39.9050, 116.4050],
                "3": [39.9050, 116.4080],
                "4": [39.9030, 116.4080]
            },
            "ways": [
                { "id": 1001, "highway": "footway", "nodes": ["1", "2", "3", "4", "1"] }
            ]
        });
        let (ilat, ilon) = tile_index(39.9042, 116.4074);
        fs::write(
            dir.join(format!("osm_tile_{ilat}_{ilon}.json")),
            serde_json::to_string(&tile_json).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn test_default_road_graph_starts_empty() {
        let g = default_road_graph();
        assert!(g.is_empty());
        assert_eq!(g.edge_count(), 0);
        assert_eq!(g.source, "none");
        assert!(!g.covers_point(39.9042, 116.4074, 0.001));
    }

    #[test]
    fn test_snap_point_and_polyline_offline_on_beijing_synthetic_graph() {
        let tmp = std::env::temp_dir().join(format!("budao_rs_bj_snap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        write_beijing_test_tile(&tmp);

        let a = LatLon::new(39.90305, 116.40505);
        let snap = snap_point_to_road_with_cache(a.lat, a.lon, 80.0, false, Some(&tmp));
        assert_eq!(snap.source, "cache");
        assert!(haversine_m(a.lat, a.lon, snap.point.lat, snap.point.lon) <= 80.0);

        let b = LatLon::new(39.90495, 116.40505);
        let c = LatLon::new(39.90495, 116.40795);
        let res = snap_polyline_detailed_with_opts(
            &[a, b, c],
            false,
            None,
            false,
            80.0,
            false,
            Some(&tmp),
        );
        assert_eq!(res.source, "cache");
        assert_eq!(res.snapped_count, 2);
        assert_eq!(res.fallback_count, 0);
        assert!(res.points.len() >= 3);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_segment_snap_flags_mix_snapped_and_straight() {
        let tmp = std::env::temp_dir().join(format!("budao_rs_bj_flags_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        write_beijing_test_tile(&tmp);

        let a = LatLon::new(39.90305, 116.40505);
        let b = LatLon::new(39.90495, 116.40505);
        let c = LatLon::new(39.90305, 116.40795);

        let flags = [true, false];
        let res = snap_polyline_detailed_with_opts(
            &[a, b, c],
            false,
            Some(&flags),
            false,
            80.0,
            false,
            Some(&tmp),
        );
        assert_eq!(res.snapped_count, 1);
        assert_eq!(res.fallback_count, 0);
        assert!(res.points.len() >= 3);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_naturalize_polyline_bounds_and_back_and_forth() {
        let a = LatLon::new(39.903000, 116.405000);
        let b = LatLon::new(39.904500, 116.405000);
        let nat = naturalize_polyline(&[a, b], false, true, 1.6, 0.9);
        assert!(nat.len() > 10);
        // Should return close to start at end of back-and-forth
        let end_dist = haversine_m(a.lat, a.lon, nat.last().unwrap().lat, nat.last().unwrap().lon);
        assert!(end_dist < 3.0, "end_dist={end_dist}");
    }

    #[test]
    fn test_road_edges_and_source_summary_with_beijing_cache() {
        let tmp = std::env::temp_dir().join(format!("budao_rs_bj_edges_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        write_beijing_test_tile(&tmp);

        let edges = get_road_edges_in_bbox_with_cache(39.900, 116.400, 39.910, 116.410, 500, Some(&tmp));
        assert_eq!(edges.edge_count, 4);
        assert!(edges.sources.contains(&"cache".to_string()));

        let summary = get_road_source_summary_with_cache(39.9042, 116.4074, Some(&tmp));
        assert_eq!(summary.source, "cache");
        assert_eq!(summary.cached_tiles, 1);
        assert_eq!(summary.edge_count, 4);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_extra_road_graph_and_cached_tile_loading() {
        let tmp = std::env::temp_dir().join(format!("budao_rs_road_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let road_file = tmp.join("beijing_park_roads.json");
        let road_json = serde_json::json!({
            "version": 1,
            "source": "campus",
            "bbox": [40.010, 116.390, 40.020, 116.400],
            "nodes": {
                "1": [40.012, 116.391],
                "2": [40.012, 116.394],
                "3": [40.015, 116.394]
            },
            "ways": [
                { "id": 9001, "highway": "footway", "nodes": ["1", "2", "3"] }
            ]
        });
        fs::write(&road_file, serde_json::to_string(&road_json).unwrap()).unwrap();
        let edge_count = register_extra_road_graph(&road_file).expect("register extra road graph");
        assert_eq!(edge_count, 2);

        let res = snap_polyline_detailed_with_opts(
            &[LatLon::new(40.01205, 116.39105), LatLon::new(40.01495, 116.39395)],
            false,
            None,
            false,
            80.0,
            false,
            Some(&tmp),
        );
        assert_eq!(res.source, "campus");
        assert_eq!(res.snapped_count, 1);
        assert!(res.points.len() >= 3);

        let _ = fs::remove_dir_all(&tmp);
    }
}
