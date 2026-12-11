//! Optional CLI / headless command runner & diagnostics entrypoint.

use crate::app_profiles::{builtin_app_profiles, RunningAppProfile};
use crate::mumu::{meters_per_degree, MumuClient};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

const R_EARTH: f64 = 6_371_008.8;

pub const FLAGGED_HOOK_AND_CHEAT_PACKAGES: &[&str] = &[
    "de.robv.android.xposed.installer",
    "org.lsposed.manager",
    "org.meowcat.edxposed.manager",
    "com.topjohnwu.magisk",
    "io.github.vvb2060.magisk",
    "com.lerist.fakelocation",
    "com.acooldog.toolbox",
    "io.va.exposed",
    "moe.shizuku.privileged.api",
    "com.saurik.substrate",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreflightReport {
    pub ok: bool,
    pub vm_index: u32,
    pub android_version: String,
    pub target_app_name: String,
    pub target_package: String,
    pub app_version: String,
    pub screen_size: Option<(u32, u32)>,
    pub portrait: bool,
    pub root_detected: bool,
    pub mock_location_active: bool,
    pub hook_packages_found: Vec<String>,
    pub dev_options_enabled: bool,
    pub fingerprint_clean: bool,
    pub has_accelerometer: bool,
    pub location_enabled: Option<bool>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SimScenarioResult {
    pub name: String,
    pub passed: bool,
    pub distance_km: f64,
    pub elapsed_s: f64,
    pub avg_pace_str: String,
    pub checkpoints: u32,
}

// ---------- Preflight Check (7-Point Inspection) ----------

#[derive(Debug, Clone, Default)]
pub struct PreflightSnapshot {
    pub release: String,
    pub sdk: Option<u32>,
    pub wm_size: String,
    pub dumpsys_input: String,
    pub brand: String,
    pub model: String,
    pub hardware: String,
    pub fingerprint: String,
    pub baseband: String,
    pub qemu: String,
    pub qemud_probe: String,
    pub debuggable: String,
    pub dev_options: String,
    pub android_id: String,
    pub which_su: String,
    pub mock_location_setting: String,
    pub mock_appops: String,
    pub third_party_packages: String,
    pub sensorservice: String,
    pub package_dump: String,
    pub location_enabled: Option<bool>,
}

pub fn parse_wm_size(text: &str) -> Option<(u32, u32)> {
    let mut last: Option<(u32, u32)> = None;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("size:") {
            if let Some(pair) = parse_wxh(line[pos + 5..].trim()) {
                last = Some(pair);
            }
        } else if let Some(pair) = parse_wxh(line.trim()) {
            last = Some(pair);
        }
    }
    last
}

fn parse_wxh(s: &str) -> Option<(u32, u32)> {
    let lower = s.to_ascii_lowercase();
    let mut parts = lower.split('x');
    let w_s = parts.next()?.trim();
    let h_s = parts.next()?.trim();
    if parts.next().is_some() {
        return None;
    }
    let w: u32 = w_s.parse().ok()?;
    let h: u32 = h_s.parse().ok()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

fn parse_surface_orientation(dumpsys_input: &str) -> Option<u32> {
    for line in dumpsys_input.lines() {
        if let Some(pos) = line.find("SurfaceOrientation:") {
            let rest = line[pos + "SurfaceOrientation:".len()..].trim();
            let digit: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digit.parse::<u32>() {
                return Some(v);
            }
        }
    }
    None
}

fn parse_app_version_info(pkg_dump: &str) -> (Option<String>, Option<u32>) {
    let mut ver_name = None;
    let mut ver_code = None;
    for token in pkg_dump.split_whitespace() {
        if ver_name.is_none() {
            if let Some(v) = token.strip_prefix("versionName=") {
                if !v.is_empty() {
                    ver_name = Some(v.to_string());
                }
            }
        }
        if ver_code.is_none() {
            if let Some(c) = token.strip_prefix("versionCode=") {
                if let Ok(parsed) = c.parse::<u32>() {
                    ver_code = Some(parsed);
                }
            }
        }
    }
    (ver_name, ver_code)
}

fn parse_version_tuple(ver: &str) -> Option<(u32, u32, u32)> {
    let mut nums = ver
        .split('.')
        .filter_map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().ok()
        });
    Some((nums.next()?, nums.next().unwrap_or(0), nums.next().unwrap_or(0)))
}

fn default_lepao_profile() -> RunningAppProfile {
    builtin_app_profiles()
        .into_iter()
        .find(|p| p.id == "budao_lepao")
        .expect("budao_lepao builtin profile must exist")
}

pub fn evaluate_preflight_snapshot(vm_index: u32, snap: &PreflightSnapshot) -> PreflightReport {
    let profile = default_lepao_profile();
    evaluate_preflight_snapshot_for_app(vm_index, snap, &profile)
}

pub fn evaluate_preflight_snapshot_for_app(
    vm_index: u32,
    snap: &PreflightSnapshot,
    profile: &RunningAppProfile,
) -> PreflightReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    // 1. Android 12 Lock
    if let Some(sdk) = snap.sdk {
        if sdk >= 35 {
            warnings.push(format!(
                "当前系统为 Android {} (API {sdk})：官方包易因 ART ABI 变更闪退或触发更高风控，强烈建议切换为 MuMu Android 12 实例。",
                snap.release
            ));
        } else if !snap.release.is_empty() && !snap.release.starts_with("12") && sdk != 31 && sdk != 32 {
            warnings.push(format!(
                "当前系统为 Android {} (API {sdk})，建议使用 MuMu Android 12。",
                snap.release
            ));
        }
    }

    // 2. Portrait & wm size / SurfaceOrientation
    let screen_size = parse_wm_size(&snap.wm_size);
    let mut portrait = false;
    match screen_size {
        Some((w, h)) => {
            portrait = h > w;
            if h <= w {
                errors.push(format!(
                    "当前屏幕为横屏或方屏 {w}×{h}，请将 MuMu 切换为手机竖屏后重试。"
                ));
            } else {
                let ratio = h as f64 / w as f64;
                if !(1.4..=2.5).contains(&ratio) {
                    warnings.push(format!(
                        "屏幕比例异常 {w}×{h}（高宽比 {ratio:.2}），建议采用 720×1280、1080×1920 或 1080×2340 竖屏。"
                    ));
                }
            }
            if let Some(rot) = parse_surface_orientation(&snap.dumpsys_input) {
                if rot % 2 == 1 && h > w {
                    portrait = false;
                    errors.push(
                        "屏幕当前已旋转为横屏（SurfaceOrientation），请关闭自动旋转并恢复竖屏。"
                            .to_string(),
                    );
                }
            }
        }
        None => {
            errors.push("无法读取屏幕分辨率（adb shell wm size），请检查模拟器连接和屏幕设置。".to_string());
        }
    }

    // 3. Active Target Campus App Installation & Version Policy
    let (app_ver_opt, app_code) = parse_app_version_info(&snap.package_dump);
    if let Some(ref app_ver) = app_ver_opt {
        if profile.package_name == "com.lptiyu.tanke" {
            let vt = parse_version_tuple(app_ver);
            if app_code.is_some_and(|c| c >= 233) || vt.is_some_and(|t| t >= (4, 3, 3)) {
                warnings.push(format!(
                    "检测到步道乐跑 v{app_ver} (versionCode={app_code:?})：4.3.3+ 含模拟器检测闪退风险，建议安装官方 v4.3.1 (versionCode=231)。"
                ));
            } else if app_code.is_some_and(|c| c <= 226) || vt.is_some_and(|t| t <= (4, 2, 6)) {
                warnings.push(format!(
                    "检测到步道乐跑旧版 v{app_ver} (versionCode={app_code:?})：服务端已强制要求更新，建议安装 v4.3.1 (versionCode=231)。"
                ));
            }
        }
    } else {
        errors.push(format!(
            "未在模拟器中检测到「{}」({})，请先安装对应客户端 APK（推荐 {}）。",
            profile.name, profile.package_name, profile.recommended_version
        ));
    }

    // 4. ROOT / debuggable
    let root_detected = !snap.which_su.trim().is_empty() || snap.debuggable.trim() == "1";
    if root_detected {
        warnings.push(format!(
            "检测到 ROOT 或调试模式（su/ro.debuggable=1），「{}」易触发风控拦截或闪退，请在 MuMu 设置中关闭 ROOT。",
            profile.name
        ));
    }

    // 5. Mock Location
    let mock_ops_lower = snap.mock_appops.trim().to_ascii_lowercase();
    let mock_location_active = snap.mock_location_setting.trim() == "1"
        || (!mock_ops_lower.is_empty()
            && !mock_ops_lower.contains("no operations")
            && !mock_ops_lower.contains("error"));
    if mock_location_active {
        warnings.push("检测到安卓内启用了模拟定位（Mock Location / addTestProvider），请关闭第三方虚拟定位，仅使用宿主层 MuMu 网关定位。".to_string());
    }

    // 6. Hook / Xposed / Magisk / FakeLocation Package Scan
    let mut hook_packages_found = Vec::new();
    for line in snap.third_party_packages.lines() {
        let pkg = line
            .trim()
            .strip_prefix("package:")
            .unwrap_or(line.trim())
            .trim();
        if pkg.is_empty() {
            continue;
        }
        let lower = pkg.to_ascii_lowercase();
        let is_flagged = FLAGGED_HOOK_AND_CHEAT_PACKAGES
            .iter()
            .any(|bad| lower == *bad)
            || lower.contains("xposed")
            || lower.contains("lsposed")
            || lower.contains("fakelocation");
        if is_flagged && !hook_packages_found.contains(&pkg.to_string()) {
            hook_packages_found.push(pkg.to_string());
        }
    }
    if !hook_packages_found.is_empty() {
        warnings.push(format!(
            "检测到高危 Hook / 虚拟定位残留包：{}；校园跑软件扫描应用列表会直接封禁或拒跑，建议卸载。",
            hook_packages_found.join(", ")
        ));
    }

    // 7. Emulator Hardware / Build / QEMU Fingerprint
    let android_id_present = {
        let aid = snap.android_id.trim();
        !aid.is_empty() && !aid.eq_ignore_ascii_case("null")
    };
    let fp_blob = format!(
        "{} {} {} {}",
        snap.brand, snap.model, snap.hardware, snap.fingerprint
    )
    .to_ascii_lowercase();
    let emu_tokens = [
        "generic",
        "goldfish",
        "ranchu",
        "vbox",
        "nox",
        "ttvm",
        "mumu",
        "sdk_gphone",
        "emulator",
        "test-keys",
    ];
    let qemud_exposed = snap
        .qemud_probe
        .lines()
        .any(|l| l.contains("/dev/socket/qemud") || l.contains("qemu-props"));
    let fingerprint_clean = snap.qemu.trim() != "1"
        && !qemud_exposed
        && !emu_tokens.iter().any(|tok| fp_blob.contains(tok))
        && android_id_present;
    if !fingerprint_clean {
        warnings.push(format!(
            "设备特征暴露模拟器标识（brand={:?}, model={:?}, hw={:?}, qemu={:?}），建议在 MuMu「机型设置」切换为小米/华为等主流真机预设。",
            snap.brand, snap.model, snap.hardware, snap.qemu
        ));
    }

    // 8. Developer Options / ADB Settings Check
    let dev_options_enabled = snap.dev_options.trim() == "1";
    if profile.checks_dev_options && dev_options_enabled {
        warnings.push(format!(
            "检测到系统「开发者选项」处于开启状态（development_settings_enabled=1），「{}」可能提示环境异常，可点击「一键伪装加固」自动隐藏。",
            profile.name
        ));
    }

    // 9 & 10. Accelerometer + GPS switch
    let has_accelerometer = snap.sensorservice.to_ascii_lowercase().contains("accelerometer");
    if !has_accelerometer {
        warnings.push("未检测到加速度计传感器（TYPE_ACCELEROMETER）：请确认模拟器传感器正常并保持 StepFeeder 开启。".to_string());
    }
    if snap.location_enabled == Some(false) {
        warnings.push("模拟器定位总开关未开启（运行前将自动尝试开启）。".to_string());
    }

    PreflightReport {
        ok: errors.is_empty(),
        vm_index,
        android_version: snap.release.clone(),
        target_app_name: profile.name.clone(),
        target_package: profile.package_name.clone(),
        app_version: app_ver_opt.unwrap_or_default(),
        screen_size,
        portrait,
        root_detected,
        mock_location_active,
        hook_packages_found,
        dev_options_enabled,
        fingerprint_clean,
        has_accelerometer,
        location_enabled: snap.location_enabled,
        errors,
        warnings,
    }
}

pub fn run_preflight_check(client: &MumuClient) -> PreflightReport {
    let profile = default_lepao_profile();
    run_preflight_check_for_app(client, &profile)
}

pub fn run_preflight_check_for_app(
    client: &MumuClient,
    profile: &RunningAppProfile,
) -> PreflightReport {
    let release = match client.adb_shell(&["getprop", "ro.build.version.release"]) {
        Ok(r) => r.trim().to_string(),
        Err(e) => {
            return PreflightReport {
                ok: false,
                vm_index: client.vm_index,
                android_version: String::new(),
                target_app_name: profile.name.clone(),
                target_package: profile.package_name.clone(),
                app_version: String::new(),
                screen_size: None,
                portrait: false,
                root_detected: false,
                mock_location_active: false,
                hook_packages_found: Vec::new(),
                dev_options_enabled: false,
                fingerprint_clean: false,
                has_accelerometer: false,
                location_enabled: None,
                errors: vec![format!(
                    "无法通过 ADB 连接到 MuMu 实例 #{}（{e}），请确认该实例已启动完成。",
                    client.vm_index
                )],
                warnings: Vec::new(),
            };
        }
    };

    let safe = |args: &[&str]| -> String { client.adb_shell(args).unwrap_or_default().trim().to_string() };
    let sdk = safe(&["getprop", "ro.build.version.sdk"]).parse::<u32>().ok();
    let snap = PreflightSnapshot {
        release,
        sdk,
        wm_size: safe(&["wm", "size"]),
        dumpsys_input: safe(&["dumpsys", "input"]),
        brand: safe(&["getprop", "ro.product.brand"]),
        model: safe(&["getprop", "ro.product.model"]),
        hardware: safe(&["getprop", "ro.hardware"]),
        fingerprint: safe(&["getprop", "ro.build.fingerprint"]),
        baseband: safe(&["getprop", "gsm.version.baseband"]),
        qemu: safe(&["getprop", "ro.kernel.qemu"]),
        qemud_probe: safe(&["ls", "/dev/socket/qemud", "/system/bin/qemu-props"]),
        debuggable: safe(&["getprop", "ro.debuggable"]),
        dev_options: safe(&["settings", "get", "global", "development_settings_enabled"]),
        android_id: safe(&["settings", "get", "secure", "android_id"]),
        which_su: safe(&["which", "su"]),
        mock_location_setting: safe(&["settings", "get", "secure", "mock_location"]),
        mock_appops: safe(&["cmd", "appops", "query-op", "--user", "0", "MOCK_LOCATION", "allow"]),
        third_party_packages: safe(&["pm", "list", "packages", "-3"]),
        sensorservice: safe(&["dumpsys", "sensorservice"]),
        package_dump: safe(&["dumpsys", "package", &profile.package_name]),
        location_enabled: client.location_enabled().ok(),
    };

    evaluate_preflight_snapshot_for_app(client.vm_index, &snap, profile)
}

// ---------- Offline 11-Scenario Simulation Suite ----------

fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R_EARTH * (a.sqrt().min(1.0)).asin()
}

fn offset_meters(lat: f64, lon: f64, dn: f64, de: f64) -> (f64, f64) {
    let (mlat, mlon) = meters_per_degree(lat);
    (lat + dn / mlat, lon + de / mlon)
}

fn step_toward(from: (f64, f64), to: (f64, f64), step_m: f64) -> (f64, f64) {
    let dist = haversine_m(from.0, from.1, to.0, to.1);
    if dist <= step_m || dist < 1e-6 {
        return to;
    }
    let ratio = step_m / dist;
    (
        from.0 + (to.0 - from.0) * ratio,
        from.1 + (to.1 - from.1) * ratio,
    )
}

#[derive(Clone, Copy)]
enum SimTrackKind {
    Free,
    Stadium,
    PolylineClosed,
    PolylineBackAndForth,
}

struct SimScenarioSpec {
    name: &'static str,
    start: (f64, f64),
    cps_offsets: Vec<(f64, f64)>,
    idle_s: f64,
    target_km: f64,
    track: SimTrackKind,
    seed: u64,
}

fn build_stadium_loop(start: (f64, f64), angle_deg: f64) -> Vec<(f64, f64)> {
    let theta = angle_deg.to_radians();
    let raw = [
        (80.0, 0.0),
        (50.0, 30.0),
        (-50.0, 30.0),
        (-80.0, 0.0),
        (-50.0, -30.0),
        (50.0, -30.0),
    ];
    let anchors: Vec<(f64, f64)> = raw
        .iter()
        .map(|&(n, e)| {
            let rn = n * theta.cos() - e * theta.sin();
            let re = n * theta.sin() + e * theta.cos();
            offset_meters(start.0, start.1, rn, re)
        })
        .collect();
    // Smooth closed loop (Catmull/midpoint dense sampling)
    let mut dense = Vec::new();
    let n = anchors.len();
    for i in 0..n {
        let a = anchors[i];
        let b = anchors[(i + 1) % n];
        let seg_m = haversine_m(a.0, a.1, b.0, b.1);
        let sub = (seg_m / 4.0).ceil().max(4.0) as usize;
        for s in 0..sub {
            let t = s as f64 / sub as f64;
            dense.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    dense
}

fn build_polyline_loop(start: (f64, f64), back_and_forth: bool) -> Vec<(f64, f64)> {
    let p0 = start;
    let p1 = offset_meters(start.0, start.1, 160.0, 0.0);
    let p2 = offset_meters(start.0, start.1, 160.0, 120.0);
    let pts = if back_and_forth {
        vec![p0, p1, p2, p1, p0]
    } else {
        vec![p0, p1, p2, p0]
    };
    let mut dense = Vec::new();
    for w in pts.windows(2) {
        let seg_m = haversine_m(w[0].0, w[0].1, w[1].0, w[1].1);
        let sub = (seg_m / 4.0).ceil().max(4.0) as usize;
        for s in 0..sub {
            let t = s as f64 / sub as f64;
            dense.push((w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t));
        }
    }
    dense
}

fn run_single_sim_scenario(spec: &SimScenarioSpec) -> SimScenarioResult {
    let mut rng = StdRng::seed_from_u64(spec.seed);
    let track_pts: Vec<(f64, f64)> = match spec.track {
        SimTrackKind::Free => Vec::new(),
        SimTrackKind::Stadium => build_stadium_loop(spec.start, 37.0),
        SimTrackKind::PolylineClosed => build_polyline_loop(spec.start, false),
        SimTrackKind::PolylineBackAndForth => build_polyline_loop(spec.start, true),
    };

    let mut pos = if track_pts.is_empty() {
        spec.start
    } else {
        track_pts[0]
    };

    let mut pending_cps: Vec<(f64, f64)> = spec
        .cps_offsets
        .iter()
        .map(|&(dn, de)| offset_meters(spec.start.0, spec.start.1, dn, de))
        .collect();
    let cp_needed = pending_cps.len() as u32;

    let mut clock_s = spec.idle_s;
    let mut total_dist_m = 0.0;
    let mut punched = 0u32;
    let mut active_cp: Option<(f64, f64)> = None;
    let mut dwell_s = 0.0;
    let mut track_idx = 0usize;
    let mut cruise_heading_rad = 0.0f64;
    let mut max_step_m = 0.0f64;
    let mut finish_confirm = 0u32;

    // Target pace range: 5'20" (320 s/km) to 6'40" (400 s/km), avg ~6'00"/km (2.78 m/s)
    // Catch-up speed allowed up to 4.40 m/s if idle_s > 0.
    let target_m = spec.target_km * 1000.0;
    let dt = 1.0f64;

    for tick in 0..8000 {
        if active_cp.is_none() && !pending_cps.is_empty() && total_dist_m >= 250.0 {
            active_cp = Some(pending_cps.remove(0));
            dwell_s = 0.0;
        }

        // Compute desired speed with randomized pace bounds + idle catch-up
        let desired_avg_pace_s = if spec.idle_s > 0.0 { 355.0 } else { 360.0 };
        let expected_dist_m = (clock_s * 1000.0 / desired_avg_pace_s).max(0.0);
        let deficit_m = expected_dist_m - total_dist_m;
        let base_pace_s = rng.gen_range(320.0..=400.0);
        let mut speed_ms = 1000.0 / base_pace_s;
        if deficit_m > 10.0 {
            speed_ms = (speed_ms + (deficit_m / 60.0).min(1.6)).clamp(2.30, 4.40);
        } else if deficit_m < -15.0 {
            speed_ms = (speed_ms - 0.35).clamp(2.30, 4.40);
        }
        // Smooth wave modulation
        let wave = 1.0 + 0.05 * ((tick as f64) * 0.12).sin();
        speed_ms = (speed_ms * wave).clamp(2.30, 4.40);

        let next_pos = if let Some(cp) = active_cp {
            let d_cp = haversine_m(pos.0, pos.1, cp.0, cp.1);
            if d_cp <= 20.0 {
                dwell_s += dt;
                if dwell_s >= 2.0 {
                    punched += 1;
                    active_cp = None;
                    dwell_s = 0.0;
                }
                pos
            } else {
                step_toward(pos, cp, speed_ms * dt)
            }
        } else if !track_pts.is_empty() {
            let mut rem = speed_ms * dt;
            let mut cur = pos;
            while rem > 0.2 {
                let target_pt = track_pts[(track_idx + 1) % track_pts.len()];
                let d = haversine_m(cur.0, cur.1, target_pt.0, target_pt.1);
                if d <= rem {
                    cur = target_pt;
                    track_idx = (track_idx + 1) % track_pts.len();
                    rem -= d;
                } else {
                    cur = step_toward(cur, target_pt, rem);
                    rem = 0.0;
                }
            }
            cur
        } else {
            // Smooth curved free cruise around start area
            cruise_heading_rad += 0.025 + rng.gen_range(-0.01..=0.01);
            let dn = speed_ms * dt * cruise_heading_rad.cos();
            let de = speed_ms * dt * cruise_heading_rad.sin();
            offset_meters(pos.0, pos.1, dn, de)
        };

        let step = haversine_m(pos.0, pos.1, next_pos.0, next_pos.1);
        max_step_m = max_step_m.max(step);
        total_dist_m += step;
        pos = next_pos;
        clock_s += dt;

        if punched >= cp_needed && total_dist_m >= target_m {
            finish_confirm += 1;
            if finish_confirm >= 2 {
                break;
            }
        } else {
            finish_confirm = 0;
        }
    }

    let distance_km = total_dist_m / 1000.0;
    let avg_pace_s = if distance_km > 0.0 {
        clock_s / distance_km
    } else {
        0.0
    };
    let pace_min = (avg_pace_s as u32) / 60;
    let pace_sec = (avg_pace_s as u32) % 60;
    let avg_pace_str = format!("{pace_min}'{pace_sec:02}\"");

    let passed = punched >= cp_needed
        && total_dist_m >= target_m - 5.0
        && total_dist_m < target_m + 100.0
        && (180.0..=660.0).contains(&avg_pace_s)
        && finish_confirm >= 2
        && max_step_m < 10.0;

    SimScenarioResult {
        name: spec.name.to_string(),
        passed,
        distance_km,
        elapsed_s: clock_s,
        avg_pace_str,
        checkpoints: punched,
    }
}

pub fn run_offline_sim_suite() -> Vec<SimScenarioResult> {
    let default_start = (39.904200, 116.407400);
    let mid_start = (31.230400, 121.473700);
    let five_cps = vec![
        (200.0, 160.0),
        (-120.0, 250.0),
        (100.0, -160.0),
        (-100.0, -200.0),
        (220.0, 60.0),
    ];

    let specs = [
        SimScenarioSpec {
            name: "常规：两个打卡点分布在起点两侧",
            start: default_start,
            cps_offsets: vec![(260.0, 240.0), (-180.0, 330.0)],
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 101,
        },
        SimScenarioSpec {
            name: "起步拖延 60 秒：配速需要追回",
            start: default_start,
            cps_offsets: vec![(260.0, 240.0), (-180.0, 330.0)],
            idle_s: 60.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 102,
        },
        SimScenarioSpec {
            name: "打卡点在正东 520 米：方位需探测",
            start: default_start,
            cps_offsets: vec![(20.0, 520.0), (-300.0, 80.0)],
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 103,
        },
        SimScenarioSpec {
            name: "单打卡点",
            start: mid_start,
            cps_offsets: five_cps[..1].to_vec(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 104,
        },
        SimScenarioSpec {
            name: "三个打卡点",
            start: mid_start,
            cps_offsets: five_cps[..3].to_vec(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 105,
        },
        SimScenarioSpec {
            name: "五个打卡点",
            start: mid_start,
            cps_offsets: five_cps.clone(),
            idle_s: 0.0,
            target_km: 3.05,
            track: SimTrackKind::Free,
            seed: 106,
        },
        SimScenarioSpec {
            name: "纯操场椭圆跑",
            start: mid_start,
            cps_offsets: Vec::new(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Stadium,
            seed: 107,
        },
        SimScenarioSpec {
            name: "马路折返跑",
            start: mid_start,
            cps_offsets: Vec::new(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::PolylineBackAndForth,
            seed: 108,
        },
        SimScenarioSpec {
            name: "马路闭合跑",
            start: mid_start,
            cps_offsets: Vec::new(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::PolylineClosed,
            seed: 109,
        },
        SimScenarioSpec {
            name: "跨校坐标（北方）",
            start: (40.0, 116.0),
            cps_offsets: five_cps[..2].to_vec(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 110,
        },
        SimScenarioSpec {
            name: "跨校坐标（南方）",
            start: (23.0, 113.0),
            cps_offsets: five_cps[..2].to_vec(),
            idle_s: 0.0,
            target_km: 2.05,
            track: SimTrackKind::Free,
            seed: 111,
        },
    ];

    specs.iter().map(run_single_sim_scenario).collect()
}

// ---------- CLI Dispatch ----------

pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let skip_first = args
        .first()
        .map(|s| !s.starts_with('-'))
        .unwrap_or(false);
    let flags: Vec<&str> = args
        .iter()
        .skip(if skip_first { 1 } else { 0 })
        .map(|s| s.as_str())
        .collect();

    if flags.is_empty() {
        return None;
    }

    for &arg in &flags {
        match arg {
            "--help" | "-h" => {
                println!(
                    "schoolrun-killer v{}\n\
                     用法: SchoolRunKiller.exe [选项]\n\
                     选项:\n  \
                       -h, --help        显示帮助信息\n  \
                       -V, --version     显示版本号\n  \
                           --smoke-test  运行烟雾自检\n  \
                           --sim         运行 11 场景离线仿真套件\n  \
                           --check       执行 MuMu12 反模拟器 10 项体检",
                    env!("CARGO_PKG_VERSION")
                );
                return Some(0);
            }
            "--version" | "-V" => {
                println!("schoolrun-killer {}", env!("CARGO_PKG_VERSION"));
                return Some(0);
            }
            "--smoke-test" => {
                println!("SCHOOLRUN_KILLER_SMOKE_OK");
                return Some(0);
            }
            "--sim" => {
                let results = run_offline_sim_suite();
                println!(
                    "{:<34} {:>8} {:>8} {:>8} {:>4} {:>6}",
                    "场景", "里程(km)", "用时(s)", "均速", "打卡", "结果"
                );
                println!("{}", "-".repeat(74));
                let mut all_ok = true;
                for r in &results {
                    if !r.passed {
                        all_ok = false;
                    }
                    println!(
                        "{:<34} {:>8.2} {:>8.0} {:>8} {:>4} {:>6}",
                        r.name,
                        r.distance_km,
                        r.elapsed_s,
                        r.avg_pace_str,
                        r.checkpoints,
                        if r.passed { "通过" } else { "失败" }
                    );
                }
                return Some(if all_ok { 0 } else { 1 });
            }
            "--check" => {
                let mut client = MumuClient::discover_default();
                let _ = client.connect_adb();
                let report = run_preflight_check(&client);
                println!(
                    "=== MuMu12 反模拟器 10 项体检 (实例 #{} · {}) ===",
                    report.vm_index, report.target_app_name
                );
                println!(
                    "Android: {} | App: {} ({}) | 屏幕: {:?} | 竖屏: {} | ROOT: {} | Mock: {} | Hook包: {} | 指纹干净: {} | 加速度计: {} | GPS: {:?}",
                    if report.android_version.is_empty() { "?" } else { &report.android_version },
                    report.target_app_name,
                    if report.app_version.is_empty() { "未安装" } else { &report.app_version },
                    report.screen_size,
                    report.portrait,
                    report.root_detected,
                    report.mock_location_active,
                    report.hook_packages_found.len(),
                    report.fingerprint_clean,
                    report.has_accelerometer,
                    report.location_enabled
                );
                for err in &report.errors {
                    println!("[错误] {err}");
                }
                for warn in &report.warnings {
                    println!("[警告] {warn}");
                }
                if report.ok && report.warnings.is_empty() {
                    println!("[通过] 全部 10 项反模拟器与传感器检查正常");
                }
                return Some(if report.ok { 0 } else { 1 });
            }
            _ => {}
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy_snapshot() -> PreflightSnapshot {
        PreflightSnapshot {
            release: "12".to_string(),
            sdk: Some(31),
            wm_size: "Physical size: 1080x1920".to_string(),
            dumpsys_input: "SurfaceOrientation: 0".to_string(),
            brand: "Xiaomi".to_string(),
            model: "2201123C".to_string(),
            hardware: "qcom".to_string(),
            fingerprint: "Xiaomi/thor/thor:12/SKQ1".to_string(),
            baseband: "4.0.c2-00124".to_string(),
            qemu: "0".to_string(),
            qemud_probe: String::new(),
            debuggable: "0".to_string(),
            dev_options: "0".to_string(),
            android_id: "a1b2c3d4e5f60708".to_string(),
            which_su: String::new(),
            mock_location_setting: "0".to_string(),
            mock_appops: "No operations.".to_string(),
            third_party_packages: "package:com.lptiyu.tanke\npackage:com.zjwh.android_wh_physicalfitness".to_string(),
            sensorservice: "0x00000001) Goldfish Accelerometer | TYPE_ACCELEROMETER".to_string(),
            package_dump: "versionName=4.3.1 versionCode=231".to_string(),
            location_enabled: Some(true),
        }
    }

    #[test]
    fn preflight_healthy_snapshot_passes_with_zero_warnings() {
        let report = evaluate_preflight_snapshot(0, &healthy_snapshot());
        assert!(report.ok);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(report.warnings.is_empty(), "warnings: {:?}", report.warnings);
        assert_eq!(report.screen_size, Some((1080, 1920)));
        assert!(report.portrait);
        assert!(!report.root_detected);
        assert!(!report.mock_location_active);
        assert!(report.has_accelerometer);
    }

    #[test]
    fn preflight_detects_landscape_root_mock_and_android15() {
        let mut bad = healthy_snapshot();
        bad.release = "15".to_string();
        bad.sdk = Some(35);
        bad.wm_size = "Physical size: 1920x1080\nOverride size: 1080x1920".to_string();
        bad.dumpsys_input = "SurfaceOrientation: 1".to_string();
        bad.which_su = "/system/xbin/su".to_string();
        bad.mock_location_setting = "1".to_string();
        bad.package_dump = "versionName=4.3.3 versionCode=233".to_string();

        let report = evaluate_preflight_snapshot(1, &bad);
        assert!(!report.ok);
        assert!(!report.portrait);
        assert!(report.root_detected);
        assert!(report.mock_location_active);
        assert!(!report.errors.is_empty());
        assert!(report.warnings.len() >= 4);
    }

    #[test]
    fn offline_sim_suite_passes_all_11_scenarios() {
        let results = run_offline_sim_suite();
        assert_eq!(results.len(), 11);
        for res in &results {
            assert!(
                res.passed,
                "scenario '{}' failed: km={:.2}, s={}, pace={}, cp={}",
                res.name, res.distance_km, res.elapsed_s, res.avg_pace_str, res.checkpoints
            );
            assert!(res.distance_km >= 2.04);
        }
    }

    #[test]
    fn preflight_for_zjwh_detects_hook_packages_and_dev_options() {
        let zjwh = builtin_app_profiles()
            .into_iter()
            .find(|p| p.id == "zjwh_campus")
            .unwrap();
        let mut snap = healthy_snapshot();
        snap.package_dump = "versionName=7.4.2 versionCode=742".to_string();
        snap.dev_options = "1".to_string();
        snap.third_party_packages = "package:com.zjwh.android_wh_physicalfitness\npackage:com.lerist.fakelocation\npackage:org.lsposed.manager".to_string();

        let report = evaluate_preflight_snapshot_for_app(0, &snap, &zjwh);
        assert!(report.ok);
        assert_eq!(report.target_package, "com.zjwh.android_wh_physicalfitness");
        assert!(report.dev_options_enabled);
        assert_eq!(report.hook_packages_found.len(), 2);
        assert!(report.warnings.iter().any(|w| w.contains("开发者选项")));
        assert!(report.warnings.iter().any(|w| w.contains("com.lerist.fakelocation")));
    }

    #[test]
    fn cli_args_dispatch_handles_flags_and_gui_passthrough() {
        assert_eq!(handle_cli_args(&[]), None);
        assert_eq!(handle_cli_args(&["SchoolRunKiller.exe".to_string()]), None);
        assert_eq!(
            handle_cli_args(&["SchoolRunKiller.exe".to_string(), "--smoke-test".to_string()]),
            Some(0)
        );
        assert_eq!(handle_cli_args(&["--help".to_string()]), Some(0));
        assert_eq!(handle_cli_args(&["--version".to_string()]), Some(0));
        assert_eq!(handle_cli_args(&["--sim".to_string()]), Some(0));
    }
}
