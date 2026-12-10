//! Offline/online map tile fetcher, memory LRU + persistent disk cache, Fluent Dark filter, and proxy-safe reqwest client.

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use image::codecs::png::PngEncoder;
use image::{imageops, ImageEncoder, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const DEFAULT_MAX_MEM_ENTRIES: usize = 288;
pub const NEGATIVE_COOLDOWN_SECS: f64 = 30.0;
const TILE_TIMEOUT_SECS: u64 = 5;

const AMAP_VEC_URL: &str =
    "https://webrd01.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=1&style=8&x={x}&y={y}&z={z}";
const AMAP_SAT_URL: &str =
    "https://webst01.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}";
const AMAP_SAT_OVERLAY_URL: &str =
    "https://webst01.is.autonavi.com/appmaptile?style=8&x={x}&y={y}&z={z}";
const OSM_TILE_URL: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static SHARED_TILE_CACHE: OnceLock<TileCache> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileStats {
    pub inflight: u32,
    pub mem_hits: u64,
    pub disk_hits: u64,
    pub net_ok: u64,
    pub failed: u64,
    pub last_error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TileKey {
    layer: String,
    z: u32,
    x: u32,
    y: u32,
}

struct MemState {
    lru_order: VecDeque<TileKey>,
    entries: HashMap<TileKey, Vec<u8>>,
    inflight: HashSet<TileKey>,
    failed_until: HashMap<TileKey, Instant>,
    mem_hits: u64,
    disk_hits: u64,
    net_ok: u64,
    failed: u64,
    last_error: String,
}

impl MemState {
    fn new() -> Self {
        Self {
            lru_order: VecDeque::new(),
            entries: HashMap::new(),
            inflight: HashSet::new(),
            failed_until: HashMap::new(),
            mem_hits: 0,
            disk_hits: 0,
            net_ok: 0,
            failed: 0,
            last_error: String::new(),
        }
    }

    fn get(&mut self, key: &TileKey) -> Option<Vec<u8>> {
        let bytes = self.entries.get(key)?.clone();
        if let Some(pos) = self.lru_order.iter().position(|k| k == key) {
            self.lru_order.remove(pos);
        }
        self.lru_order.push_back(key.clone());
        Some(bytes)
    }

    fn insert(&mut self, key: TileKey, png_bytes: Vec<u8>, max_entries: usize) {
        if max_entries == 0 {
            return;
        }
        if let Some(pos) = self.lru_order.iter().position(|k| k == &key) {
            self.lru_order.remove(pos);
        } else {
            while self.entries.len() >= max_entries {
                if let Some(oldest) = self.lru_order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.lru_order.push_back(key.clone());
        self.entries.insert(key, png_bytes);
    }
}

/// Normalize layer alias (`"dark"` -> `"amap_dark"`).
pub fn normalize_layer(layer: &str) -> Option<&'static str> {
    match layer.trim().to_ascii_lowercase().as_str() {
        "amap_dark" | "dark" => Some("amap_dark"),
        "amap_vec" | "amap" => Some("amap_vec"),
        "amap_sat" => Some("amap_sat"),
        "osm" => Some("osm"),
        "offline" => Some("offline"),
        _ => None,
    }
}

/// Apply pure-Rust Fluent Dark (`#0d111a` base, cool water tint, 0.40 saturation) to a light Amap tile.
pub fn apply_dark_map_filter(src: &RgbaImage) -> RgbaImage {
    let mut out = RgbaImage::new(src.width(), src.height());
    for (x, y, px) in src.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        // 1. Invert and swap R <-> B so blue water stays cool-toned after inversion.
        let r_inv = (255 - b) as f64;
        let g_inv = (255 - g) as f64;
        let b_inv = (255 - r) as f64;

        // 2. Desaturate toward ITU-R BT.601 luminance (0.40 saturation factor).
        let luma = 0.299 * r_inv + 0.587 * g_inv + 0.114 * b_inv;
        let r_desat = luma + 0.40 * (r_inv - luma);
        let g_desat = luma + 0.40 * (g_inv - luma);
        let b_desat = luma + 0.40 * (b_inv - luma);

        let r2 = r_desat.round().clamp(0.0, 255.0) as u32;
        let g2 = g_desat.round().clamp(0.0, 255.0) as u32;
        let b2 = b_desat.round().clamp(0.0, 255.0) as u32;

        // 3. Lift black point to #0d111a (13, 17, 26) and cap highlights to soft cool gray (208, 216, 232).
        let r_out = (13 + (r2 * 195) / 255) as u8;
        let g_out = (17 + (g2 * 199) / 255) as u8;
        let b_out = (26 + (b2 * 206) / 255) as u8;
        out.put_pixel(x, y, Rgba([r_out, g_out, b_out, a]));
    }
    out
}

/// Encode an `RgbaImage` as PNG bytes.
pub fn encode_rgba_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    PngEncoder::new(&mut buf)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(buf)
}

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(TILE_TIMEOUT_SECS))
            .timeout(Duration::from_secs(TILE_TIMEOUT_SECS))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LepaoConsole/3.0")
            .build()
            .unwrap_or_else(|_| {
                reqwest::Client::builder()
                    .no_proxy()
                    .connect_timeout(Duration::from_secs(TILE_TIMEOUT_SECS))
                    .timeout(Duration::from_secs(TILE_TIMEOUT_SECS))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LepaoConsole/3.0")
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
    .map_err(|_| "tile http worker thread panicked".to_string())?
}

fn format_tile_url(tpl: &str, z: u32, x: u32, y: u32) -> String {
    tpl.replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string())
}

fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let url_owned = url.to_string();
    let client = http_client().clone();
    run_http_future(async move {
        let resp = client
            .get(&url_owned)
            .timeout(Duration::from_secs(TILE_TIMEOUT_SECS))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        Ok(bytes.to_vec())
    })
}

/// Thread-safe memory LRU + persistent disk cache for map tiles.
pub struct TileCache {
    max_entries: usize,
    cache_dir: PathBuf,
    mem: Mutex<MemState>,
    disk_lock: Mutex<()>,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::new(None)
    }
}

impl TileCache {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            max_entries: DEFAULT_MAX_MEM_ENTRIES,
            cache_dir: cache_dir.unwrap_or_else(|| Self::resolve_cache_dir(None)),
            mem: Mutex::new(MemState::new()),
            disk_lock: Mutex::new(()),
        }
    }

    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    pub fn resolve_cache_dir(override_dir: Option<&Path>) -> PathBuf {
        if let Some(dir) = override_dir {
            return dir.to_path_buf();
        }
        if let Ok(env_dir) = std::env::var("LEPAO_TILE_CACHE_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        directories::BaseDirs::new()
            .map(|b| b.home_dir().join(".cache").join("schoolrun-killer").join("tiles"))
            .unwrap_or_else(|| PathBuf::from(".cache").join("schoolrun-killer").join("tiles"))
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn tile_path(&self, layer: &str, z: u32, x: u32, y: u32) -> PathBuf {
        let norm = normalize_layer(layer).unwrap_or(layer);
        self.cache_dir
            .join(norm)
            .join(z.to_string())
            .join(x.to_string())
            .join(format!("{y}.png"))
    }

    /// Look up PNG bytes from memory LRU or disk cache without performing network I/O.
    pub fn get_cached_png(&self, layer: &str, z: u32, x: u32, y: u32) -> Option<Vec<u8>> {
        let norm = normalize_layer(layer)?;
        if norm == "offline" {
            return None;
        }
        let key = TileKey {
            layer: norm.to_string(),
            z,
            x,
            y,
        };
        {
            let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(bytes) = guard.get(&key) {
                guard.mem_hits += 1;
                return Some(bytes);
            }
        }
        if let Some(disk_bytes) = self.load_from_disk(&key) {
            let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            guard.disk_hits += 1;
            guard.insert(key, disk_bytes.clone(), self.max_entries);
            return Some(disk_bytes);
        }
        None
    }

    /// Store pre-rendered PNG bytes atomically to disk and memory LRU (useful for tests & pre-seeding).
    pub fn put_tile_png(
        &self,
        layer: &str,
        z: u32,
        x: u32,
        y: u32,
        png_bytes: &[u8],
    ) -> Result<(), String> {
        let norm = normalize_layer(layer).ok_or_else(|| format!("不支持的瓦片图层: {layer}"))?;
        let key = TileKey {
            layer: norm.to_string(),
            z,
            x,
            y,
        };
        self.save_to_disk(&key, png_bytes)?;
        let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        guard.failed_until.remove(&key);
        guard.insert(key, png_bytes.to_vec(), self.max_entries);
        Ok(())
    }

    /// Fetch tile PNG bytes (memory LRU -> disk cache -> HTTP download + filter/composite -> atomic disk write).
    pub fn fetch_tile_png(&self, layer: &str, z: u32, x: u32, y: u32) -> Option<Vec<u8>> {
        let norm = normalize_layer(layer)?;
        if norm == "offline" {
            return None;
        }
        if let Some(cached) = self.get_cached_png(norm, z, x, y) {
            return Some(cached);
        }

        let key = TileKey {
            layer: norm.to_string(),
            z,
            x,
            y,
        };
        let now = Instant::now();
        {
            let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&until) = guard.failed_until.get(&key) {
                if until > now {
                    return None;
                }
            }
            if guard.inflight.contains(&key) {
                return None;
            }
            guard.inflight.insert(key.clone());
        }

        let fetched = self.download_and_process(norm, z, x, y);
        match fetched {
            Ok(png_bytes) => {
                let _ = self.save_to_disk(&key, &png_bytes);
                let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
                guard.inflight.remove(&key);
                guard.failed_until.remove(&key);
                guard.net_ok += 1;
                guard.insert(key, png_bytes.clone(), self.max_entries);
                Some(png_bytes)
            }
            Err(err_msg) => {
                let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
                guard.inflight.remove(&key);
                guard.failed += 1;
                guard.last_error = err_msg;
                guard.failed_until.insert(
                    key,
                    Instant::now() + Duration::from_secs_f64(NEGATIVE_COOLDOWN_SECS),
                );
                None
            }
        }
    }

    /// Fetch tile and encode as `data:image/png;base64,...` ready for HTML5 Canvas `Image.src`.
    pub fn fetch_tile_data_url(&self, layer: &str, z: u32, x: u32, y: u32) -> Option<String> {
        let png = self.fetch_tile_png(layer, z, x, y)?;
        Some(format!(
            "data:image/png;base64,{}",
            BASE64_STANDARD.encode(png)
        ))
    }

    fn download_and_process(&self, layer: &str, z: u32, x: u32, y: u32) -> Result<Vec<u8>, String> {
        match layer {
            "amap_dark" => {
                let url = format_tile_url(AMAP_VEC_URL, z, x, y);
                let raw = download_bytes(&url)?;
                let img = image::load_from_memory(&raw)
                    .map_err(|e| format!("解码瓦片失败: {e}"))?
                    .to_rgba8();
                let dark = apply_dark_map_filter(&img);
                encode_rgba_png(&dark)
            }
            "amap_vec" => {
                let url = format_tile_url(AMAP_VEC_URL, z, x, y);
                let raw = download_bytes(&url)?;
                let img = image::load_from_memory(&raw)
                    .map_err(|e| format!("解码瓦片失败: {e}"))?
                    .to_rgba8();
                encode_rgba_png(&img)
            }
            "amap_sat" => {
                let base_url = format_tile_url(AMAP_SAT_URL, z, x, y);
                let raw_base = download_bytes(&base_url)?;
                let mut base = image::load_from_memory(&raw_base)
                    .map_err(|e| format!("解码卫星底图失败: {e}"))?
                    .to_rgba8();
                let overlay_url = format_tile_url(AMAP_SAT_OVERLAY_URL, z, x, y);
                if let Ok(raw_overlay) = download_bytes(&overlay_url) {
                    if let Ok(overlay_dyn) = image::load_from_memory(&raw_overlay) {
                        let overlay = overlay_dyn.to_rgba8();
                        if overlay.dimensions() == base.dimensions() {
                            imageops::overlay(&mut base, &overlay, 0, 0);
                        }
                    }
                }
                encode_rgba_png(&base)
            }
            "osm" => {
                let url = format_tile_url(OSM_TILE_URL, z, x, y);
                let raw = download_bytes(&url)?;
                let img = image::load_from_memory(&raw)
                    .map_err(|e| format!("解码 OSM 瓦片失败: {e}"))?
                    .to_rgba8();
                encode_rgba_png(&img)
            }
            other => Err(format!("不支持的瓦片图层: {other}")),
        }
    }

    fn load_from_disk(&self, key: &TileKey) -> Option<Vec<u8>> {
        let path = self.tile_path(&key.layer, key.z, key.x, key.y);
        let _guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !path.is_file() {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        // Verify valid PNG signature or image payload
        if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
            return None;
        }
        Some(bytes)
    }

    fn save_to_disk(&self, key: &TileKey, png_bytes: &[u8]) -> Result<(), String> {
        let path = self.tile_path(&key.layer, key.z, key.x, key.y);
        let _guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建瓦片缓存目录失败: {e}"))?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("png.tmp.{}.{}", std::process::id(), seq));
        if let Err(e) = fs::write(&tmp, png_bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("写入临时瓦片失败: {e}"));
        }
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("替换瓦片缓存失败: {e}"));
        }
        Ok(())
    }

    /// Clear negative failure cooldown entries so failed tiles can be retried immediately.
    pub fn retry_failed(&self) -> usize {
        let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        let cleared = guard.failed_until.len();
        guard.failed_until.clear();
        cleared
    }

    /// Clear both in-memory LRU and persistent disk cache under `cache_dir`.
    pub fn clear_disk_cache(&self) -> usize {
        {
            let mut guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            guard.lru_order.clear();
            guard.entries.clear();
        }
        let _guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.cache_dir.is_dir() {
            return 0;
        }
        count_and_remove_dir_contents(&self.cache_dir)
    }

    pub fn get_stats(&self) -> TileStats {
        let guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        TileStats {
            inflight: guard.inflight.len() as u32,
            mem_hits: guard.mem_hits,
            disk_hits: guard.disk_hits,
            net_ok: guard.net_ok,
            failed: guard.failed,
            last_error: guard.last_error.clone(),
        }
    }

    pub fn mem_len(&self) -> usize {
        let guard = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.len()
    }
}

fn count_and_remove_dir_contents(dir: &Path) -> usize {
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            removed += count_files_recursive(&path);
            let _ = fs::remove_dir_all(&path);
        } else if path.is_file() {
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

fn count_files_recursive(dir: &Path) -> usize {
    let mut count = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            count += count_files_recursive(&p);
        } else if p.is_file() {
            count += 1;
        }
    }
    count
}

/// Process-wide shared `TileCache` instance.
pub fn shared_tile_cache() -> &'static TileCache {
    SHARED_TILE_CACHE.get_or_init(TileCache::default)
}

/// Fetch a map tile as `data:image/png;base64,...` using the shared `TileCache`.
pub fn fetch_tile_data_url(layer: &str, z: u32, x: u32, y: u32) -> Option<String> {
    shared_tile_cache().fetch_tile_data_url(layer, z, x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "budao_rs_tiles_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn test_fluent_dark_filter_tints_white_to_dark_slate_and_preserves_cool_water() {
        let mut img = RgbaImage::new(2, 1);
        // White road/background -> after inversion & lift should land near #0d111a (13, 17, 26)
        img.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        // Light blue water (170, 210, 255) -> inverted (85, 45, 0) -> swapped (0, 45, 85) -> blue stays > red!
        img.put_pixel(1, 0, Rgba([170, 210, 255, 255]));

        let dark = apply_dark_map_filter(&img);
        let bg = dark.get_pixel(0, 0).0;
        assert_eq!(bg, [13, 17, 26, 255]);

        let water = dark.get_pixel(1, 0).0;
        assert!(water[2] > water[0], "expected cool blue water, got {:?}", water);
        assert!(water[2] <= 232 && water[0] >= 13);
    }

    #[test]
    fn test_tile_cache_disk_lru_data_url_and_clear() {
        let dir = temp_cache_dir("lru");
        let cache = TileCache::new(Some(dir.clone())).with_max_entries(2);

        let mut img = RgbaImage::new(4, 4);
        for p in img.pixels_mut() {
            *p = Rgba([240, 240, 240, 255]);
        }
        let dark_png = encode_rgba_png(&apply_dark_map_filter(&img)).unwrap();

        cache.put_tile_png("dark", 17, 100, 200, &dark_png).unwrap();
        // Alias "dark" maps to "amap_dark" on disk
        assert!(cache.tile_path("amap_dark", 17, 100, 200).is_file());

        // Memory hit
        let url = cache.fetch_tile_data_url("amap_dark", 17, 100, 200).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        let stats1 = cache.get_stats();
        assert_eq!(stats1.mem_hits, 1);

        // Fill LRU past max_entries=2 so (100,200) is evicted from memory, then read back from disk
        cache.put_tile_png("amap_dark", 17, 101, 200, &dark_png).unwrap();
        cache.put_tile_png("amap_dark", 17, 102, 200, &dark_png).unwrap();
        assert_eq!(cache.mem_len(), 2);

        let disk_hit_url = cache.fetch_tile_data_url("amap_dark", 17, 100, 200).unwrap();
        assert_eq!(disk_hit_url, url);
        let stats2 = cache.get_stats();
        assert_eq!(stats2.disk_hits, 1);

        // Offline layer never hits network or increments failure count
        assert!(cache.fetch_tile_data_url("offline", 17, 1, 1).is_none());
        assert_eq!(cache.get_stats().failed, 0);

        // Clear disk cache removes all 3 PNG files
        let removed = cache.clear_disk_cache();
        assert_eq!(removed, 3);
        assert_eq!(cache.mem_len(), 0);
        assert!(cache.get_cached_png("amap_dark", 17, 100, 200).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_negative_cooldown_and_retry_failed() {
        let dir = temp_cache_dir("cooldown");
        let cache = TileCache::new(Some(dir.clone()));

        {
            let mut guard = cache.mem.lock().unwrap();
            guard.failed_until.insert(
                TileKey {
                    layer: "osm".to_string(),
                    z: 17,
                    x: 1,
                    y: 2,
                },
                Instant::now() + Duration::from_secs(30),
            );
        }
        // Cooldown blocks fetch immediately
        assert!(cache.fetch_tile_png("osm", 17, 1, 2).is_none());
        assert_eq!(cache.retry_failed(), 1);
        assert_eq!(cache.retry_failed(), 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
