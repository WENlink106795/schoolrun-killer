//! Android 12 mock-location helper & environment provisioner.

use crate::mumu::{
    discover_mumu, hidden_command, parse_mumu_instances_json, select_preferred_instance,
    MumuInstanceInfo,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::thread;
use std::time::{Duration, Instant};

pub const REQUIRED_ANDROID_VERSION: &str = "12";
pub const EXPECTED_APK_PACKAGE: &str = "com.lptiyu.tanke";
pub const EXPECTED_APK_VERSION_NAME: &str = "4.3.1";
pub const EXPECTED_APK_VERSION_CODE: u32 = 231;
pub const EXPECTED_APK_FILENAME: &str = "budao-lepao-4.3.1.apk";
pub const EXPECTED_APK_SHA256: &str =
    "48f0b9a90e3844db2fec8e11ec7d7ee836fa5338d12917e7c85023c259a68c5b";
pub const DEFAULT_MUMU_DL_API: &str = "https://mumu.nie.netease.com/api/dl/win?channel=gw-win";

pub const KNOWN_APP_STORE_PACKAGES: &[&str] = &[
    "com.android.vending",
    "com.tencent.android.qqdownloader",
    "com.netease.mumu.store",
    "com.netease.mumu.appstore",
    "com.mumu.store",
    "com.huawei.appmarket",
    "com.xiaomi.market",
];

pub const MUMU_ANDROID12_SETTINGS: &[(&str, &str)] = &[
    ("root_permission", "false"),
    ("window_auto_rotate", "false"),
    ("resolution_mode", "phone.3"),
    ("resolution_width.custom", "1080.000000"),
    ("resolution_height.custom", "1920.000000"),
    ("resolution_dpi.custom", "480.000000"),
    ("system_disk_readonly", "true"),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProvisionResult {
    pub vm_index: u32,
    pub android_version: String,
    pub serial: String,
    pub manager_path: PathBuf,
    pub adb_path: Option<PathBuf>,
    pub downloaded_installer: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AntiUpdateStatus {
    pub version_code: Option<u32>,
    pub version_locked: bool,
    pub request_install_packages: String,
    pub install_blocked: bool,
    pub auto_update_apps: String,
    pub disabled_stores: Vec<String>,
    pub protected: bool,
}

fn decode_output(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

pub fn cache_root() -> PathBuf {
    if let Ok(custom) = std::env::var("LEPAO_CACHE_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        return base.home_dir().join(".cache").join("schoolrun-killer");
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        return PathBuf::from(home).join(".cache").join("schoolrun-killer");
    }
    std::env::temp_dir().join("schoolrun-killer-cache")
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("无法打开文件 {}: {e}", path.display()))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读取文件失败 {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn run_async_on_thread<F, T>(fut_factory: F) -> Result<T, String>
where
    F: FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send>>
        + Send
        + 'static,
    T: Send + 'static,
{
    let handle = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("创建 Tokio 运行时失败: {e}"))?;
        rt.block_on(fut_factory())
    });
    handle
        .join()
        .map_err(|_| "下载线程异常终止".to_string())?
}

fn installer_filename_from_url(url: &str) -> String {
    let clean = url.split('?').next().unwrap_or(url);
    if let Some(last) = clean.rsplit('/').next() {
        if last.to_ascii_lowercase().ends_with(".exe") && !last.is_empty() {
            return last.to_string();
        }
    }
    "MuMuPlayer-12-Installer.exe".to_string()
}

pub fn download_mumu_installer(
    dest_dir: Option<&Path>,
    custom_url: Option<&str>,
    log_cb: &dyn Fn(&str),
) -> Result<PathBuf, String> {
    let target_dir = dest_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_root().join("installers"));

    let env_url = std::env::var("LEPAO_MUMU_URL").ok();
    let seed_url = custom_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_MUMU_DL_API)
        .to_string();

    let resolved_url = if seed_url.to_ascii_lowercase().contains(".exe") {
        seed_url.clone()
    } else {
        let probe = seed_url.clone();
        run_async_on_thread(move || {
            Box::pin(async move {
                let client = reqwest::Client::builder()
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LepaoProvisioner/1.0")
                    .timeout(Duration::from_secs(20))
                    .build()
                    .map_err(|e| format!("构造 HTTP 客户端失败: {e}"))?;
                let resp = client
                    .head(&probe)
                    .send()
                    .await
                    .map_err(|e| format!("解析 MuMu 下载地址失败: {e}"))?;
                let final_url = resp.url().to_string();
                if final_url.to_ascii_lowercase().contains(".exe") {
                    Ok(final_url)
                } else {
                    Ok(probe)
                }
            })
        })
        .unwrap_or_else(|_| seed_url.clone())
    };

    let filename = installer_filename_from_url(&resolved_url);
    let dest = target_dir.join(&filename);
    if dest.is_file() {
        if let Ok(meta) = std::fs::metadata(&dest) {
            if meta.len() >= 2 * 1024 * 1024 {
                log_cb(&format!("复用已缓存的 MuMu 安装器：{}", dest.display()));
                return Ok(dest);
            }
        }
    }

    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("创建安装器缓存目录失败: {e}"))?;
    log_cb(&format!("正在下载官方 MuMu 安装器：{resolved_url}"));

    let dest_clone = dest.clone();
    let url_clone = resolved_url.clone();
    run_async_on_thread(move || {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LepaoProvisioner/1.0")
                .timeout(Duration::from_secs(300))
                .build()
                .map_err(|e| format!("构造下载客户端失败: {e}"))?;
            let mut resp = client
                .get(&url_clone)
                .send()
                .await
                .map_err(|e| format!("下载 MuMu 安装器失败: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("下载 MuMu 安装器返回状态码 {}", resp.status()));
            }
            let tmp = dest_clone.with_file_name(format!(
                ".{}.{}.tmp",
                dest_clone
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("installer.exe"),
                std::process::id()
            ));
            let mut file =
                File::create(&tmp).map_err(|e| format!("创建临时安装文件失败: {e}"))?;
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("读取下载流失败: {e}"))?
            {
                file.write_all(&chunk)
                    .map_err(|e| format!("写入安装包失败: {e}"))?;
            }
            file.flush().map_err(|e| format!("刷新安装包磁盘缓冲失败: {e}"))?;
            drop(file);
            if dest_clone.exists() {
                let _ = std::fs::remove_file(&dest_clone);
            }
            std::fs::rename(&tmp, &dest_clone)
                .map_err(|e| format!("重命名安装包失败: {e}"))?;
            Ok(dest_clone)
        })
    })
}

fn list_mumu_instances(manager_path: &Path) -> Vec<MumuInstanceInfo> {
    let Ok(output) = hidden_command(manager_path).args(["info", "-v", "all"]).output() else {
        return Vec::new();
    };
    let (stdout, _) = decode_output(&output);
    parse_mumu_instances_json(&stdout)
}

fn configure_mumu_android12(
    manager_path: &Path,
    adb_path: Option<&Path>,
    boot: bool,
    log_cb: &dyn Fn(&str),
) -> Result<(u32, String, String), String> {
    let instances = list_mumu_instances(manager_path);
    let mut chosen = select_preferred_instance(&instances, REQUIRED_ANDROID_VERSION, None)
        .filter(|inst| inst.android_version.starts_with(REQUIRED_ANDROID_VERSION));

    if let Some(ref c) = chosen {
        log_cb(&format!(
            "检测到已有 Android 12 实例 #{}（{}）",
            c.index, c.name
        ));
    } else {
        log_cb("未发现 Android 12 实例，正在自动创建 Android 12 实例（--version 12）…");
        let before: HashSet<u32> = instances.iter().map(|i| i.index).collect();
        let out = hidden_command(manager_path)
            .args(["create", "--version", REQUIRED_ANDROID_VERSION])
            .output()
            .map_err(|e| format!("调用 MuMuManager create 失败: {e}"))?;
        if !out.status.success() {
            let (stdout, stderr) = decode_output(&out);
            return Err(format!(
                "创建 Android 12 实例失败：{}",
                format!("{stderr}{stdout}").trim()
            ));
        }

        for _ in 0..30 {
            let current = list_mumu_instances(manager_path);
            if let Some(fresh) = current.into_iter().find(|i| {
                !before.contains(&i.index)
                    && i.android_version.starts_with(REQUIRED_ANDROID_VERSION)
            }) {
                chosen = Some(fresh);
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
        if chosen.is_none() {
            return Err(
                "自动创建 Android 12 实例超时，请在 MuMu 多开器手动新建 Android 12 实例"
                    .to_string(),
            );
        }
    }

    let inst = chosen.expect("chosen must exist");
    let idx = inst.index;
    let idx_str = idx.to_string();

    for (key, val) in MUMU_ANDROID12_SETTINGS {
        let _ = hidden_command(manager_path)
            .args(["setting", "-v", &idx_str, "--key", key, "--value", val])
            .output();
    }
    log_cb(&format!(
        "已对实例 #{idx} 应用 Android 12 规范配置（关闭 ROOT / 关闭自动旋转 / 1080×1920 竖屏）"
    ));

    let serial = if inst.adb_port > 0 {
        format!("{}:{}", inst.adb_host_ip, inst.adb_port)
    } else {
        format!("127.0.0.1:{}", 16384 + idx * 32)
    };

    if boot {
        let current = list_mumu_instances(manager_path);
        let started = current
            .iter()
            .find(|i| i.index == idx)
            .map(|i| i.is_android_started)
            .unwrap_or(false);
        if !started {
            log_cb(&format!("正在启动 Android 12 实例 #{idx}…"));
            let _ = hidden_command(manager_path)
                .args(["control", "-v", &idx_str, "launch"])
                .output();
            let deadline = Instant::now() + Duration::from_secs(180);
            while Instant::now() < deadline {
                let cur = list_mumu_instances(manager_path);
                if cur
                    .iter()
                    .any(|i| i.index == idx && i.is_android_started)
                {
                    break;
                }
                thread::sleep(Duration::from_secs(3));
            }
        }
        if let Some(adb) = adb_path {
            if adb.is_file() {
                let _ = hidden_command(adb).args(["connect", &serial]).output();
                for _ in 0..40 {
                    if let Ok(cp) = hidden_command(adb)
                        .args(["-s", &serial, "shell", "getprop", "sys.boot_completed"])
                        .output()
                    {
                        let (stdout, _) = decode_output(&cp);
                        if cp.status.success() && stdout.trim() == "1" {
                            break;
                        }
                    }
                    thread::sleep(Duration::from_secs(2));
                }
                let _ = hidden_command(adb)
                    .args([
                        "-s",
                        &serial,
                        "shell",
                        "settings",
                        "put",
                        "system",
                        "accelerometer_rotation",
                        "0",
                    ])
                    .output();
                let _ = hidden_command(adb)
                    .args([
                        "-s",
                        &serial,
                        "shell",
                        "settings",
                        "put",
                        "system",
                        "user_rotation",
                        "0",
                    ])
                    .output();
            }
        }
    }

    let ver = if inst.android_version.is_empty() {
        "12.0".to_string()
    } else {
        inst.android_version
    };
    Ok((idx, ver, serial))
}

pub fn install_and_configure_mumu(
    custom_url: Option<&str>,
    download_if_missing: bool,
    boot: bool,
    log_cb: impl Fn(&str),
) -> Result<ProvisionResult, String> {
    let mut disc = discover_mumu(REQUIRED_ANDROID_VERSION);
    let mut downloaded_installer: Option<PathBuf> = None;

    if disc.manager.is_none() {
        if !download_if_missing {
            return Err("未检测到 MuMu 模拟器且未开启自动下载".to_string());
        }
        let installer = download_mumu_installer(None, custom_url, &log_cb)?;
        downloaded_installer = Some(installer.clone());
        log_cb(&format!(
            "正在静默安装 MuMu 模拟器（可能需要 1~3 分钟）：{} /S",
            installer.display()
        ));
        let cp = hidden_command(&installer)
            .arg("/S")
            .output()
            .map_err(|e| format!("运行 MuMu 安装器失败: {e}"))?;
        let code = cp.status.code().unwrap_or(-1);
        if code != 0 && code != 3010 {
            let (stdout, stderr) = decode_output(&cp);
            return Err(format!(
                "MuMu 安装器返回非零退出码 {code}：{}",
                format!("{stderr}{stdout}").trim()
            ));
        }

        for _ in 0..30 {
            disc = discover_mumu(REQUIRED_ANDROID_VERSION);
            if disc.manager.is_some() {
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
    }

    let manager_path = disc
        .manager
        .ok_or_else(|| "安装器执行完成但未检测到 MuMuManager.exe，请手动确认安装路径".to_string())?;
    let adb_path = disc.adb;

    let (vm_index, android_version, serial) =
        configure_mumu_android12(&manager_path, adb_path.as_deref(), boot, &log_cb)?;

    Ok(ProvisionResult {
        vm_index,
        android_version,
        serial,
        manager_path,
        adb_path,
        downloaded_installer,
    })
}

pub fn find_local_lepao_apk(extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    find_local_lepao_apk_with_sha256(extra_dirs, EXPECTED_APK_SHA256)
}

pub fn find_local_lepao_apk_with_sha256(
    extra_dirs: &[PathBuf],
    expected_sha256: &str,
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    for d in extra_dirs {
        if d.is_dir() {
            candidates.push(d.join(EXPECTED_APK_FILENAME));
            candidates.push(d.join("02-安装包").join(EXPECTED_APK_FILENAME));
        } else {
            candidates.push(d.clone());
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(EXPECTED_APK_FILENAME));
            candidates.push(dir.join("02-安装包").join(EXPECTED_APK_FILENAME));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("02-安装包").join(EXPECTED_APK_FILENAME));
                if let Some(grand) = parent.parent() {
                    collect_sibling_installers(grand, &mut candidates);
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("02-安装包").join(EXPECTED_APK_FILENAME));
        if let Some(parent) = cwd.parent() {
            collect_sibling_installers(parent, &mut candidates);
            if let Some(grand) = parent.parent() {
                collect_sibling_installers(grand, &mut candidates);
            }
        }
    }

    candidates.push(cache_root().join("apks").join(EXPECTED_APK_FILENAME));

    let expected_lower = expected_sha256.trim().to_ascii_lowercase();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for cand in candidates {
        if !cand.is_file() {
            continue;
        }
        let canon = std::fs::canonicalize(&cand).unwrap_or_else(|_| cand.clone());
        if !seen.insert(canon.clone()) {
            continue;
        }
        if let Ok(digest) = sha256_file(&canon) {
            if digest == expected_lower {
                return Some(canon);
            }
        }
    }
    None
}

fn collect_sibling_installers(parent: &Path, out: &mut Vec<PathBuf>) {
    out.push(parent.join("02-安装包").join(EXPECTED_APK_FILENAME));
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                out.push(p.join("02-安装包").join(EXPECTED_APK_FILENAME));
            }
        }
    }
}

pub fn parse_version_code(dumpsys_output: &str) -> Option<u32> {
    for token in dumpsys_output.split_whitespace() {
        if let Some(rest) = token.strip_prefix("versionCode=") {
            if let Ok(v) = rest.parse::<u32>() {
                return Some(v);
            }
        }
    }
    None
}

fn adb_version_code(adb: &Path, serial: &str) -> Option<u32> {
    let out = hidden_command(adb)
        .args(["-s", serial, "shell", "dumpsys", "package", EXPECTED_APK_PACKAGE])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let (stdout, _) = decode_output(&out);
    parse_version_code(&stdout)
}

pub fn check_anti_auto_update(adb: &Path, serial: &str) -> AntiUpdateStatus {
    let ver = adb_version_code(adb, serial);
    let op_out = hidden_command(adb)
        .args([
            "-s",
            serial,
            "shell",
            "cmd",
            "appops",
            "get",
            EXPECTED_APK_PACKAGE,
            "REQUEST_INSTALL_PACKAGES",
        ])
        .output()
        .ok()
        .map(|o| decode_output(&o).0.trim().to_string())
        .unwrap_or_default();

    let op_lower = op_out.to_ascii_lowercase();
    let install_blocked = op_lower.contains("deny") || op_lower.contains("ignore");

    let auto_update_apps = hidden_command(adb)
        .args([
            "-s",
            serial,
            "shell",
            "settings",
            "get",
            "global",
            "auto_update_apps",
        ])
        .output()
        .ok()
        .map(|o| decode_output(&o).0.trim().to_string())
        .unwrap_or_default();

    let version_locked = ver == Some(EXPECTED_APK_VERSION_CODE);
    AntiUpdateStatus {
        version_code: ver,
        version_locked,
        request_install_packages: if op_out.is_empty() {
            "unknown".to_string()
        } else {
            op_out
        },
        install_blocked,
        auto_update_apps,
        disabled_stores: Vec::new(),
        protected: version_locked && install_blocked,
    }
}

pub fn apply_anti_auto_update(adb: &Path, serial: &str) -> Result<AntiUpdateStatus, String> {
    let _ = hidden_command(adb)
        .args([
            "-s",
            serial,
            "shell",
            "cmd",
            "appops",
            "set",
            EXPECTED_APK_PACKAGE,
            "REQUEST_INSTALL_PACKAGES",
            "deny",
        ])
        .output()
        .map_err(|e| format!("设置 REQUEST_INSTALL_PACKAGES 失败: {e}"))?;

    let _ = hidden_command(adb)
        .args([
            "-s",
            serial,
            "shell",
            "settings",
            "put",
            "global",
            "auto_update_apps",
            "0",
        ])
        .output()
        .map_err(|e| format!("设置 auto_update_apps 失败: {e}"))?;

    let pkgs_out = hidden_command(adb)
        .args(["-s", serial, "shell", "pm", "list", "packages"])
        .output()
        .map_err(|e| format!("列出已安装应用失败: {e}"))?;
    let (pkgs_stdout, _) = decode_output(&pkgs_out);
    let installed: HashSet<String> = pkgs_stdout
        .lines()
        .filter_map(|line| line.trim().strip_prefix("package:"))
        .map(|s| s.trim().to_string())
        .collect();

    let mut disabled_stores = Vec::new();
    for &pkg in KNOWN_APP_STORE_PACKAGES {
        if installed.contains(pkg) {
            if let Ok(res) = hidden_command(adb)
                .args([
                    "-s",
                    serial,
                    "shell",
                    "pm",
                    "disable-user",
                    "--user",
                    "0",
                    pkg,
                ])
                .output()
            {
                if res.status.success() {
                    disabled_stores.push(pkg.to_string());
                }
            }
        }
    }

    let mut status = check_anti_auto_update(adb, serial);
    status.disabled_stores = disabled_stores;
    Ok(status)
}

pub fn install_lepao_apk(
    adb: &Path,
    serial: &str,
    apk_path: &Path,
    prevent_update: bool,
    log_cb: impl Fn(&str),
) -> Result<AntiUpdateStatus, String> {
    if !apk_path.is_file() {
        return Err(format!("APK 文件不存在：{}", apk_path.display()));
    }
    let digest = sha256_file(apk_path)?;
    if digest != EXPECTED_APK_SHA256 {
        return Err(format!(
            "APK SHA256 校验失败：期望 {EXPECTED_APK_SHA256}，实际 {digest}"
        ));
    }

    let cur = adb_version_code(adb, serial);
    if cur == Some(EXPECTED_APK_VERSION_CODE) {
        log_cb(&format!(
            "检测到已安装目标版本 v{EXPECTED_APK_VERSION_NAME} (versionCode={EXPECTED_APK_VERSION_CODE})，跳过重复安装。"
        ));
    } else {
        if let Some(c) = cur {
            if c > EXPECTED_APK_VERSION_CODE {
                log_cb(&format!(
                    "检测到过高版本 versionCode={c}，先卸载后回退到 v{EXPECTED_APK_VERSION_NAME}…"
                ));
                let _ = hidden_command(adb)
                    .args(["-s", serial, "uninstall", EXPECTED_APK_PACKAGE])
                    .output();
            }
        }

        // Handle non-ASCII paths safely by copying to ASCII temp filename when needed
        let raw_str = apk_path.to_string_lossy();
        let mut temp_copy: Option<PathBuf> = None;
        let install_src = if !raw_str.is_ascii() {
            let tmp = std::env::temp_dir().join("budao-lepao-4.3.1-install.apk");
            std::fs::copy(apk_path, &tmp)
                .map_err(|e| format!("复制 APK 到临时路径失败: {e}"))?;
            temp_copy = Some(tmp.clone());
            tmp
        } else {
            apk_path.to_path_buf()
        };

        let install_res = hidden_command(adb)
            .arg("-s")
            .arg(serial)
            .arg("install")
            .arg("-r")
            .arg("-d")
            .arg(&install_src)
            .output();

        if let Some(tmp) = temp_copy {
            let _ = std::fs::remove_file(tmp);
        }

        let cp = install_res.map_err(|e| format!("执行 adb install 失败: {e}"))?;
        let (stdout, stderr) = decode_output(&cp);
        let combined = format!("{stdout}{stderr}");
        if !cp.status.success() || !combined.contains("Success") {
            return Err(format!("APK 安装失败：{}", combined.trim()));
        }

        let new_ver = adb_version_code(adb, serial);
        if new_ver != Some(EXPECTED_APK_VERSION_CODE) {
            return Err(format!(
                "安装后 versionCode={new_ver:?}，预期为 {EXPECTED_APK_VERSION_CODE}"
            ));
        }
    }

    if prevent_update {
        let status = apply_anti_auto_update(adb, serial)?;
        log_cb(&format!(
            "已启用防自动更新保护：versionCode={:?} | REQUEST_INSTALL_PACKAGES={}",
            status.version_code,
            if status.install_blocked {
                "禁止"
            } else {
                &status.request_install_packages
            }
        ));
        Ok(status)
    } else {
        Ok(check_anti_auto_update(adb, serial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_file_computes_exact_lowercase_hex() {
        let dir = std::env::temp_dir().join(format!("lepao-sha-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("sample.bin");
        std::fs::write(&file_path, b"budao-lepao-4.3.1").unwrap();

        let digest = sha256_file(&file_path).unwrap();
        let mut expected = Sha256::new();
        expected.update(b"budao-lepao-4.3.1");
        let exp_hex: String = expected
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(digest, exp_hex);
        assert_eq!(digest.len(), 64);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_local_lepao_apk_verifies_strict_sha256() {
        let dir = std::env::temp_dir().join(format!("lepao-apk-test-{}", std::process::id()));
        let sub = dir.join("02-安装包");
        std::fs::create_dir_all(&sub).unwrap();
        let apk_file = sub.join(EXPECTED_APK_FILENAME);
        std::fs::write(&apk_file, b"fake-apk-bytes-for-test").unwrap();

        let digest = sha256_file(&apk_file).unwrap();
        // Mismatched SHA256 must be rejected
        assert!(find_local_lepao_apk(&[sub.clone()]).is_none());
        // Matching SHA256 must be found
        let found = find_local_lepao_apk_with_sha256(&[dir.clone()], &digest);
        assert!(found.is_some());
        assert_eq!(
            found.unwrap().file_name().and_then(|n| n.to_str()),
            Some(EXPECTED_APK_FILENAME)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_version_code_from_dumpsys() {
        let dump = "  Package [com.lptiyu.tanke] (12345):\n    versionCode=231 minSdk=24 targetSdk=30\n    versionName=4.3.1";
        assert_eq!(parse_version_code(dump), Some(231));
        assert_eq!(parse_version_code("no version here"), None);
    }

    #[test]
    fn constants_match_locked_spec() {
        assert_eq!(EXPECTED_APK_FILENAME, "budao-lepao-4.3.1.apk");
        assert_eq!(
            EXPECTED_APK_SHA256,
            "48f0b9a90e3844db2fec8e11ec7d7ee836fa5338d12917e7c85023c259a68c5b"
        );
        assert_eq!(
            DEFAULT_MUMU_DL_API,
            "https://mumu.nie.netease.com/api/dl/win?channel=gw-win"
        );
    }
}
