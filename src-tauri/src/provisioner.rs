//! Android 12 mock-location helper, UAC-elevated MuMu12 full offline installer, & multi-source SHA-256 verified APK downloader.

use crate::mumu::{
    discover_mumu, hidden_command, parse_mumu_instances_json, select_preferred_instance,
    MumuInstanceInfo,
};
use crate::storage::detect_system_proxy_url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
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

/// NetEase official 64-bit full offline Android 12 NSIS installer landing page (supports `/S` silent install).
pub const OFFLINE_MUMU_PAGE_URL: &str = "https://adl.netease.com/d/g/a11/c/offline_installer_64";
/// NetEase official online bootstrap downloader API (fallback when offline landing page is unavailable).
pub const DEFAULT_MUMU_DL_API: &str = "https://mumu.nie.netease.com/api/dl/win?channel=gw-win";

/// Immutable SHA-256-verified upstream APK release asset URLs (`versionCode=231`, `v4.3.1`).
pub const LEPAO_APK_ORIGIN_URLS: &[&str] = &[
    "https://github.com/WENlink106795/lepao-killer/releases/download/apk-v4.3.1/budao-lepao-4.3.1.apk",
    "https://github.com/WENlink106795/schoolrun-killer/releases/download/apk-v4.3.1/budao-lepao-4.3.1.apk",
];

/// Direct mainland-China acceleration mirrors (all downloads are cryptographically gated by `EXPECTED_APK_SHA256`).
pub const LEPAO_APK_DIRECT_MIRRORS: &[&str] = &[
    "https://g.blfrp.cn/",
    "https://ghproxy.icu/",
    "https://pull.525301.xyz/",
    "https://cfgh.ikgy.top/",
    "https://ghgo.de5.net/",
];

const OFFLINE_INSTALLER_MIN_BYTES: u64 = 80 * 1024 * 1024;
const ONLINE_BOOTSTRAP_MIN_BYTES: u64 = 2 * 1024 * 1024;
const LEPAO_APK_MIN_BYTES: u64 = 120 * 1024 * 1024;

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
    for key in ["SCHOOLRUN_CACHE_DIR", "LEPAO_CACHE_DIR"] {
        if let Ok(custom) = std::env::var(key) {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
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

fn file_has_magic(path: &Path, magic: &[u8], min_bytes: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < min_bytes {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut head = vec![0u8; magic.len()];
    f.read_exact(&mut head).is_ok() && head.as_slice() == magic
}

fn build_http_clients(prefer_direct: bool, timeout_secs: u64) -> Vec<reqwest::Client> {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 SchoolRunProvisioner/1.0.2";
    let direct = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(ua)
        .build()
        .ok();
    let proxied = detect_system_proxy_url().and_then(|proxy_url| {
        let proxy = reqwest::Proxy::all(&proxy_url).ok()?;
        reqwest::Client::builder()
            .proxy(proxy)
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(timeout_secs))
            .user_agent(ua)
            .build()
            .ok()
    });

    let mut out = Vec::with_capacity(2);
    if prefer_direct {
        if let Some(c) = direct {
            out.push(c);
        }
        if let Some(c) = proxied {
            out.push(c);
        }
    } else {
        if let Some(c) = proxied {
            out.push(c);
        }
        if let Some(c) = direct {
            out.push(c);
        }
    }
    out
}

fn run_blocking_http<F, Fut, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Fut + Send,
    Fut: std::future::Future<Output = Result<T, String>>,
    T: Send,
{
    thread::scope(|s| {
        s.spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("创建 Tokio 运行时失败: {e}"))?;
            rt.block_on(f())
        })
        .join()
        .map_err(|_| "下载线程异常终止".to_string())?
    })
}

/// Extracts the signed `https://...gdl.netease.com/MuMuNG-setup-*.exe?...` link from NetEase's `offline_installer_64` HTML.
pub fn extract_offline_mumu_exe_url(html: &str) -> Option<String> {
    for marker in ["win64_link", "pc_link"] {
        for line in html.lines() {
            if let Some(pos) = line.find(marker) {
                let after = &line[pos + marker.len()..];
                if let Some(eq_pos) = after.find('=') {
                    let rhs = after[eq_pos + 1..].trim();
                    for quote in ['"', '\''] {
                        if let Some(stripped) = rhs.strip_prefix(quote) {
                            if let Some(end_q) = stripped.find(quote) {
                                let url = stripped[..end_q].trim();
                                if url.starts_with("http") && url.to_ascii_lowercase().contains(".exe") {
                                    return Some(url.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // Generic fallback: any https://*.netease.com/*.exe* link in HTML
    let mut rest = html;
    while let Some(idx) = rest.find("https://") {
        let cand_slice = &rest[idx..];
        let end = cand_slice
            .find(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ' ' | '\r' | '\n' | '\t'))
            .unwrap_or(cand_slice.len());
        let url = &cand_slice[..end];
        let lower = url.to_ascii_lowercase();
        if lower.contains("netease.com/") && lower.contains(".exe") {
            return Some(url.to_string());
        }
        rest = &cand_slice[8.min(cand_slice.len())..];
    }
    None
}

fn installer_filename_from_url(url: &str) -> String {
    let clean = url.split('?').next().unwrap_or(url);
    if let Some(last) = clean.rsplit('/').next() {
        let trimmed = last.trim();
        if trimmed.to_ascii_lowercase().ends_with(".exe")
            && !trimmed.is_empty()
            && trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return trimmed.to_string();
        }
    }
    "MuMuPlayer-12-Installer.exe".to_string()
}

/// Streams a binary payload to `dest`, validating magic bytes on the first chunk, reporting progress, and optionally enforcing SHA-256.
fn stream_download_verified(
    url: &str,
    dest: &Path,
    prefer_direct: bool,
    timeout_secs: u64,
    expected_magic: &[u8],
    min_bytes: u64,
    expected_sha256: Option<&str>,
    label: &str,
    log_cb: &(dyn Fn(&str) + Sync),
) -> Result<(PathBuf, u64), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建下载缓存目录失败: {e}"))?;
    }

    run_blocking_http(|| async move {
        let clients = build_http_clients(prefer_direct, timeout_secs);
        if clients.is_empty() {
            return Err("无法初始化 HTTP 下载客户端".to_string());
        }

        let mut last_err = "未知网络错误".to_string();
        for client in clients {
            let resp_res = client.get(url).send().await;
            let mut resp = match resp_res {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("连接失败: {e}");
                    continue;
                }
            };
            if !resp.status().is_success() {
                last_err = format!("HTTP 状态码 {}", resp.status());
                continue;
            }

            let total_opt = resp.content_length().filter(|&n| n > 0);
            let tmp = dest.with_file_name(format!(
                ".{}.{}.part",
                dest.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("download.bin"),
                std::process::id()
            ));

            let dl_attempt: Result<u64, String> = async {
                let file =
                    File::create(&tmp).map_err(|e| format!("创建临时下载文件失败: {e}"))?;
                let mut writer = BufWriter::with_capacity(256 * 1024, file);
                let mut hasher = Sha256::new();
                let mut downloaded: u64 = 0;
                let mut header_buf: Vec<u8> = Vec::with_capacity(expected_magic.len());
                let mut next_pct_report: u64 = 15;
                let mut next_mb_report: u64 = 35 * 1024 * 1024;

                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| format!("读取下载数据流中断: {e}"))?
                {
                    if chunk.is_empty() {
                        continue;
                    }
                    if header_buf.len() < expected_magic.len() {
                        let need = expected_magic.len() - header_buf.len();
                        let take = need.min(chunk.len());
                        header_buf.extend_from_slice(&chunk[..take]);
                        if header_buf.len() == expected_magic.len()
                            && header_buf.as_slice() != expected_magic
                        {
                            return Err("远端返回了非安装包内容（可能为限流或错误网页）".to_string());
                        }
                    }

                    writer
                        .write_all(&chunk)
                        .map_err(|e| format!("写入磁盘失败: {e}"))?;
                    hasher.update(&chunk);
                    downloaded += chunk.len() as u64;

                    if let Some(tot) = total_opt {
                        let pct = (downloaded * 100) / tot;
                        if pct >= next_pct_report && next_pct_report < 100 {
                            log_cb(&format!(
                                "正在下载{label}：{:.1} / {:.1} MB ({pct}%)",
                                downloaded as f64 / 1_048_576.0,
                                tot as f64 / 1_048_576.0
                            ));
                            next_pct_report = ((pct / 15) + 1) * 15;
                        }
                    } else if downloaded >= next_mb_report {
                        log_cb(&format!(
                            "正在下载{label}：已传输 {:.1} MB…",
                            downloaded as f64 / 1_048_576.0
                        ));
                        next_mb_report += 35 * 1024 * 1024;
                    }
                }

                writer
                    .flush()
                    .map_err(|e| format!("刷新磁盘缓冲失败: {e}"))?;
                drop(writer);

                if downloaded < min_bytes {
                    return Err(format!(
                        "下载文件体积过小（仅 {:.2} MB，预期至少 {:.0} MB）",
                        downloaded as f64 / 1_048_576.0,
                        min_bytes as f64 / 1_048_576.0
                    ));
                }

                if let Some(exp_sha) = expected_sha256 {
                    let digest_bytes = hasher.finalize();
                    let mut actual_hex = String::with_capacity(64);
                    for b in digest_bytes {
                        use std::fmt::Write as _;
                        let _ = write!(&mut actual_hex, "{b:02x}");
                    }
                    if !actual_hex.eq_ignore_ascii_case(exp_sha.trim()) {
                        return Err(format!(
                            "SHA-256 完整性校验未通过（期望 {}…，实际 {}…）",
                            &exp_sha[..12.min(exp_sha.len())],
                            &actual_hex[..12]
                        ));
                    }
                }

                Ok(downloaded)
            }
            .await;

            match dl_attempt {
                Ok(bytes_len) => {
                    if dest.exists() {
                        let _ = std::fs::remove_file(dest);
                    }
                    std::fs::rename(&tmp, dest)
                        .map_err(|e| format!("保存下载文件失败: {e}"))?;
                    return Ok((dest.to_path_buf(), bytes_len));
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&tmp);
                    last_err = err;
                }
            }
        }
        Err(last_err)
    })
}

fn resolve_official_offline_mumu_url() -> Result<String, String> {
    run_blocking_http(|| async {
        let clients = build_http_clients(true, 20);
        let mut last_err = "无法连接网易 MuMu 官方下载页".to_string();
        for client in clients {
            match client.get(OFFLINE_MUMU_PAGE_URL).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let final_url = resp.url().to_string();
                    if final_url.to_ascii_lowercase().contains(".exe") {
                        return Ok(final_url);
                    }
                    if let Ok(html) = resp.text().await {
                        if let Some(exe_url) = extract_offline_mumu_exe_url(&html) {
                            return Ok(exe_url);
                        }
                        last_err = "未能从官方离线页解析出 .exe 直链".to_string();
                    }
                }
                Ok(resp) => {
                    last_err = format!("官方离线页返回状态码 {}", resp.status());
                }
                Err(e) => {
                    last_err = format!("请求官方离线页失败: {e}");
                }
            }
        }
        Err(last_err)
    })
}

pub fn download_mumu_installer(
    dest_dir: Option<&Path>,
    custom_url: Option<&str>,
    log_cb: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    let target_dir = dest_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_root().join("installers"));

    let env_url = std::env::var("LEPAO_MUMU_URL").ok();
    let explicit_url = custom_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string);

    // 1. Reuse any already-cached valid full offline installer (>= 80 MB with MZ header) in target_dir
    if explicit_url.is_none() && target_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&target_dir) {
            let mut cached_offline: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                        && file_has_magic(p, b"MZ", OFFLINE_INSTALLER_MIN_BYTES)
                })
                .collect();
            cached_offline.sort();
            if let Some(hit) = cached_offline.pop() {
                log_cb(&format!(
                    "复用本地已缓存的 MuMu12 离线完整安装包：{}",
                    hit.display()
                ));
                return Ok(hit);
            }
        }
    }

    if let Some(url) = explicit_url {
        let fname = installer_filename_from_url(&url);
        let dest = target_dir.join(fname);
        log_cb(&format!("正在从指定地址下载 MuMu 安装器：{url}"));
        let (saved, len) = stream_download_verified(
            &url,
            &dest,
            true,
            900,
            b"MZ",
            ONLINE_BOOTSTRAP_MIN_BYTES,
            None,
            " MuMu 安装器",
            log_cb,
        )?;
        log_cb(&format!(
            "MuMu 安装器下载完成（{:.1} MB）：{}",
            len as f64 / 1_048_576.0,
            saved.display()
        ));
        return Ok(saved);
    }

    // 2. Primary: NetEase official 64-bit full offline Android 12 NSIS package (supports silent `/S`)
    match resolve_official_offline_mumu_url() {
        Ok(offline_url) => {
            let fname = installer_filename_from_url(&offline_url);
            let dest = target_dir.join(&fname);
            if file_has_magic(&dest, b"MZ", OFFLINE_INSTALLER_MIN_BYTES) {
                log_cb(&format!("复用已缓存的 MuMu12 离线完整包：{}", dest.display()));
                return Ok(dest);
            }
            log_cb(&format!(
                "已解析网易官方 MuMu12 (Android 12) 64位离线完整包直链，开始高速下载：{fname}"
            ));
            match stream_download_verified(
                &offline_url,
                &dest,
                true,
                1200,
                b"MZ",
                OFFLINE_INSTALLER_MIN_BYTES,
                None,
                " MuMu12 离线完整包",
                log_cb,
            ) {
                Ok((saved, len)) => {
                    log_cb(&format!(
                        "MuMu12 离线完整包下载完成（{:.1} MB）",
                        len as f64 / 1_048_576.0
                    ));
                    return Ok(saved);
                }
                Err(e) => {
                    log_cb(&format!(
                        "离线完整包下载未完成（{e}），正在自动切换官方在线引导器备用通道…"
                    ));
                }
            }
        }
        Err(e) => {
            log_cb(&format!(
                "离线完整包直链解析失败（{e}），自动切换官方在线引导器通道…"
            ));
        }
    }

    // 3. Fallback: Official online bootstrap installer
    let fallback_dest = target_dir.join("MuMuPlayer-Online-Bootstrap.exe");
    log_cb(&format!("正在下载官方 MuMu 在线安装引导器：{DEFAULT_MUMU_DL_API}"));
    let (saved, len) = stream_download_verified(
        DEFAULT_MUMU_DL_API,
        &fallback_dest,
        true,
        300,
        b"MZ",
        ONLINE_BOOTSTRAP_MIN_BYTES,
        None,
        " MuMu 在线引导器",
        log_cb,
    )?;
    log_cb(&format!(
        "MuMu 在线安装引导器下载完成（{:.1} MB）",
        len as f64 / 1_048_576.0
    ));
    Ok(saved)
}

#[cfg(windows)]
fn run_installer_with_uac(
    installer_path: &Path,
    params: &str,
    wait_timeout: Duration,
) -> Result<i32, String> {
    use std::ffi::c_void;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: isize,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: isize,
        lp_id_list: *mut c_void,
        lp_class: *const u16,
        hkey_class: isize,
        dw_hot_key: u32,
        h_icon_or_monitor: isize,
        h_process: isize,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteExW(p_exec_info: *mut ShellExecuteInfoW) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn GetExitCodeProcess(h_process: isize, lp_exit_code: *mut u32) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SW_SHOWNORMAL: i32 = 1;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_CANCELLED: u32 = 1223;

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let verb_w = to_wide("runas");
    let file_str = installer_path.to_string_lossy();
    let file_w = to_wide(&file_str);
    let params_w = to_wide(params);
    let dir_str = installer_path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir_w = to_wide(&dir_str);

    let mut sei = ShellExecuteInfoW {
        cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
        f_mask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: 0,
        lp_verb: verb_w.as_ptr(),
        lp_file: file_w.as_ptr(),
        lp_parameters: if params.is_empty() {
            std::ptr::null()
        } else {
            params_w.as_ptr()
        },
        lp_directory: if dir_str.is_empty() {
            std::ptr::null()
        } else {
            dir_w.as_ptr()
        },
        n_show: SW_SHOWNORMAL,
        h_inst_app: 0,
        lp_id_list: std::ptr::null_mut(),
        lp_class: std::ptr::null(),
        hkey_class: 0,
        dw_hot_key: 0,
        h_icon_or_monitor: 0,
        h_process: 0,
    };

    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            return Err(
                "已取消 Windows 管理员权限授权（UAC）。安装 MuMu 模拟器必须授予管理员权限，安装包已缓存，请重新点击并在弹出框点「是」。"
                    .to_string(),
            );
        }
        return Err(format!("拉起 MuMu 安装器失败（Win32 错误码 {err}）"));
    }

    if sei.h_process == 0 {
        return Ok(0);
    }

    let timeout_ms = wait_timeout.as_millis().min(u32::MAX as u128) as u32;
    let wait_rc = unsafe { WaitForSingleObject(sei.h_process, timeout_ms) };
    let mut exit_code: u32 = 0;
    if wait_rc == WAIT_OBJECT_0 {
        unsafe {
            GetExitCodeProcess(sei.h_process, &mut exit_code);
            CloseHandle(sei.h_process);
        }
        Ok(exit_code as i32)
    } else if wait_rc == WAIT_TIMEOUT {
        unsafe {
            CloseHandle(sei.h_process);
        }
        Err("等待 MuMu 安装器完成超时，若安装界面仍在运行请等待其完成后再点「一键配 MuMu12」".to_string())
    } else {
        unsafe {
            CloseHandle(sei.h_process);
        }
        Err(format!("等待 MuMu 安装进程异常（状态码 {wait_rc}）"))
    }
}

#[cfg(not(windows))]
fn run_installer_with_uac(
    installer_path: &Path,
    params: &str,
    _wait_timeout: Duration,
) -> Result<i32, String> {
    let mut cmd = hidden_command(installer_path);
    if !params.is_empty() {
        cmd.arg(params);
    }
    let cp = cmd
        .output()
        .map_err(|e| format!("运行 MuMu 安装器失败: {e}"))?;
    Ok(cp.status.code().unwrap_or(-1))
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
    log_cb: &(dyn Fn(&str) + Sync),
) -> Result<(u32, String, String), String> {
    let instances = list_mumu_instances(manager_path);
    let mut chosen = select_preferred_instance(&instances, REQUIRED_ANDROID_VERSION, None)
        .filter(|inst| {
            inst.android_version.starts_with(REQUIRED_ANDROID_VERSION)
                || inst.android_version.trim().is_empty()
        });

    if let Some(ref c) = chosen {
        log_cb(&format!(
            "检测到可用 Android 12 实例 #{}（{}）",
            c.index, c.name
        ));
    } else {
        log_cb("未发现 Android 12 实例，正在自动创建 Android 12 实例…");
        let before: HashSet<u32> = instances.iter().map(|i| i.index).collect();
        let mut out = hidden_command(manager_path)
            .args(["create", "--version", REQUIRED_ANDROID_VERSION])
            .output()
            .map_err(|e| format!("调用 MuMuManager create 失败: {e}"))?;
        if !out.status.success() {
            // MuMu Player 12 V4.x uses `MuMuManager.exe create` (native Android 12 without `--version` flag)
            out = hidden_command(manager_path)
                .args(["create"])
                .output()
                .map_err(|e| format!("调用 MuMuManager create 失败: {e}"))?;
        }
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
                    && (i.android_version.starts_with(REQUIRED_ANDROID_VERSION)
                        || i.android_version.trim().is_empty())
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

    let mut serial = if inst.adb_port > 0 {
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
            log_cb(&format!("正在启动 Android 12 实例 #{idx}（首次开机约需 20~60 秒）…"));
            let _ = hidden_command(manager_path)
                .args(["control", "-v", &idx_str, "launch"])
                .output();
            let deadline = Instant::now() + Duration::from_secs(180);
            while Instant::now() < deadline {
                let cur = list_mumu_instances(manager_path);
                if let Some(running_inst) = cur
                    .iter()
                    .find(|i| i.index == idx && i.is_android_started)
                {
                    if running_inst.adb_port > 0 {
                        serial = format!("{}:{}", running_inst.adb_host_ip, running_inst.adb_port);
                    }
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
    log_cb: impl Fn(&str) + Sync,
) -> Result<ProvisionResult, String> {
    let mut disc = discover_mumu(REQUIRED_ANDROID_VERSION);
    let mut downloaded_installer: Option<PathBuf> = None;

    if disc.manager.is_none() {
        if !download_if_missing {
            return Err("未检测到 MuMu 模拟器且未开启自动下载".to_string());
        }
        let installer = download_mumu_installer(None, custom_url, &log_cb)?;
        let is_offline_full = std::fs::metadata(&installer)
            .map(|m| m.len() >= OFFLINE_INSTALLER_MIN_BYTES)
            .unwrap_or(false);
        downloaded_installer = Some(installer.clone());

        if is_offline_full {
            log_cb(&format!(
                "正在请求管理员权限静默安装 MuMu 模拟器 12（请在弹出的 Windows 授权框点「是」，约需 1~3 分钟）：{}",
                installer.display()
            ));
            let code = run_installer_with_uac(&installer, "/S", Duration::from_secs(600))?;
            if code != 0 && code != 3010 {
                log_cb(&format!(
                    "静默安装返回状态码 {code}，尝试以可视化安装界面重试…"
                ));
                let _ = run_installer_with_uac(&installer, "", Duration::from_secs(900))?;
            }
        } else {
            log_cb(
                "已拉起官方 MuMu 在线安装引导器：请在弹出的 Windows 授权框点「是」，并在安装窗口点击「快速安装」，本程序正在后台自动等待安装完成…",
            );
            let _ = run_installer_with_uac(&installer, "", Duration::from_secs(900))?;
        }

        for _ in 0..90 {
            disc = discover_mumu(REQUIRED_ANDROID_VERSION);
            if disc.manager.is_some() {
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
    }

    let manager_path = disc.manager.ok_or_else(|| {
        "安装程序已退出，但在默认路径与注册表中仍未检测到 MuMuManager.exe；若安装到了自定义目录，请先打开一次 MuMu 模拟器后再点击「重连」或「一键配 MuMu12」"
            .to_string()
    })?;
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
        candidates.push(cwd.join(EXPECTED_APK_FILENAME));
        candidates.push(cwd.join("02-安装包").join(EXPECTED_APK_FILENAME));
        if let Some(parent) = cwd.parent() {
            collect_sibling_installers(parent, &mut candidates);
            if let Some(grand) = parent.parent() {
                collect_sibling_installers(grand, &mut candidates);
            }
        }
    }

    candidates.push(cache_root().join("apks").join(EXPECTED_APK_FILENAME));
    if let Some(base) = directories::BaseDirs::new() {
        let dot_cache = base.home_dir().join(".cache");
        candidates.push(dot_cache.join("lepao-killer").join("apks").join(EXPECTED_APK_FILENAME));
        candidates.push(
            dot_cache
                .join("schoolrun-killer")
                .join("apks")
                .join(EXPECTED_APK_FILENAME),
        );
        candidates.push(dot_cache.join("budao-lepao").join("apks").join(EXPECTED_APK_FILENAME));
    }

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

/// Builds the prioritized `(url, prefer_direct, source_label)` download candidates for `budao-lepao-4.3.1.apk`.
pub fn build_lepao_apk_download_sources(
    custom_url: Option<&str>,
    has_system_proxy: bool,
) -> Vec<(String, bool, String)> {
    let mut sources: Vec<(String, bool, String)> = Vec::new();
    let env_url = std::env::var("LEPAO_APK_URL").ok();
    if let Some(explicit) = custom_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    {
        sources.push((
            explicit.to_string(),
            !has_system_proxy,
            "自定义指定源".to_string(),
        ));
    }

    if has_system_proxy {
        for (idx, &origin) in LEPAO_APK_ORIGIN_URLS.iter().enumerate() {
            sources.push((
                origin.to_string(),
                false,
                format!("GitHub 官方发布源 #{} (系统代理通道)", idx + 1),
            ));
        }
        for (idx, &mirror) in LEPAO_APK_DIRECT_MIRRORS.iter().enumerate() {
            sources.push((
                format!("{mirror}{}", LEPAO_APK_ORIGIN_URLS[0]),
                true,
                format!("国内直连加速节点 #{}", idx + 1),
            ));
        }
    } else {
        for (idx, &mirror) in LEPAO_APK_DIRECT_MIRRORS.iter().enumerate() {
            sources.push((
                format!("{mirror}{}", LEPAO_APK_ORIGIN_URLS[0]),
                true,
                format!("国内直连加速节点 #{}", idx + 1),
            ));
        }
        for (idx, &origin) in LEPAO_APK_ORIGIN_URLS.iter().enumerate() {
            sources.push((
                origin.to_string(),
                true,
                format!("GitHub 官方直连源 #{}", idx + 1),
            ));
        }
    }
    sources
}

/// Downloads `budao-lepao-4.3.1.apk` (`versionCode=231`) from multi-source mirrors and strictly verifies `EXPECTED_APK_SHA256`.
pub fn download_lepao_apk(
    dest_dir: Option<&Path>,
    custom_url: Option<&str>,
    log_cb: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, String> {
    let target_dir = dest_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_root().join("apks"));
    let dest = target_dir.join(EXPECTED_APK_FILENAME);

    if dest.is_file() {
        if let Ok(digest) = sha256_file(&dest) {
            if digest == EXPECTED_APK_SHA256 {
                log_cb(&format!(
                    "已复用缓存中 SHA-256 校验通过的步道乐跑 v4.3.1：{}",
                    dest.display()
                ));
                return Ok(dest);
            }
        }
        let _ = std::fs::remove_file(&dest);
    }

    let has_proxy = detect_system_proxy_url().is_some();
    let sources = build_lepao_apk_download_sources(custom_url, has_proxy);
    let mut errors = Vec::new();

    for (url, prefer_direct, source_label) in sources {
        log_cb(&format!(
            "正在从「{source_label}」联网获取步道乐跑 v{EXPECTED_APK_VERSION_NAME} (175.3 MB)…"
        ));
        match stream_download_verified(
            &url,
            &dest,
            prefer_direct,
            600,
            b"PK\x03\x04",
            LEPAO_APK_MIN_BYTES,
            Some(EXPECTED_APK_SHA256),
            "步道乐跑 v4.3.1",
            log_cb,
        ) {
            Ok((saved, bytes_len)) => {
                log_cb(&format!(
                    "✔ 步道乐跑 v{EXPECTED_APK_VERSION_NAME} 下载完成（{:.1} MB）且 SHA-256 官方签名校验 100% 通过！",
                    bytes_len as f64 / 1_048_576.0
                ));
                return Ok(saved);
            }
            Err(err) => {
                log_cb(&format!("「{source_label}」未成功（{err}），自动尝试下一线路…"));
                errors.push(format!("{source_label}: {err}"));
            }
        }
    }

    Err(format!(
        "所有在线下载线路均未能完成步道乐跑 v4.3.1 拉取（{}）。请检查网络连接，或将 {} 手动放入程序同级目录。",
        errors.join("；"),
        EXPECTED_APK_FILENAME
    ))
}

/// Finds a locally cached SHA-256-verified `budao-lepao-4.3.1.apk`, or automatically downloads & verifies it online.
/// Returns `(apk_path, downloaded_online)`.
pub fn ensure_lepao_apk(
    extra_dirs: &[PathBuf],
    custom_url: Option<&str>,
    log_cb: &(dyn Fn(&str) + Sync),
) -> Result<(PathBuf, bool), String> {
    if custom_url.map(str::trim).filter(|s| !s.is_empty()).is_none() {
        if let Some(local) = find_local_lepao_apk(extra_dirs) {
            log_cb(&format!(
                "检测到本地已就绪的步道乐跑 v4.3.1 安装包（SHA-256 已验）：{}",
                local.display()
            ));
            return Ok((local, false));
        }
    }
    let downloaded = download_lepao_apk(None, custom_url, log_cb)?;
    Ok((downloaded, true))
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
    log_cb: impl Fn(&str) + Sync,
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

    let _ = hidden_command(adb).args(["connect", serial]).output();

    let cur = adb_version_code(adb, serial);
    if cur == Some(EXPECTED_APK_VERSION_CODE) {
        log_cb(&format!(
            "检测到模拟器内已安装目标版本 v{EXPECTED_APK_VERSION_NAME} (versionCode={EXPECTED_APK_VERSION_CODE})，跳过重复覆盖。"
        ));
    } else {
        if let Some(c) = cur {
            if c > EXPECTED_APK_VERSION_CODE {
                log_cb(&format!(
                    "检测到过高风控版本 versionCode={c}，正在自动卸载并降级回退至安全版 v{EXPECTED_APK_VERSION_NAME}…"
                ));
                let _ = hidden_command(adb)
                    .args(["-s", serial, "uninstall", EXPECTED_APK_PACKAGE])
                    .output();
            }
        }

        log_cb("正在通过 ADB 向 MuMu12 (Android 12) 推送安装步道乐跑 v4.3.1（约需 10~25 秒）…");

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
        assert!(find_local_lepao_apk_with_sha256(&[sub.clone()], &"0".repeat(64)).is_none());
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
    fn extract_offline_mumu_exe_url_parses_adl_netease_page() {
        let sample_html = r#"
        <script>
          var android_link = "http://mumu.163.com";
          var pc_link = "https://a11.gdl.netease.com/MuMuNG-setup-V4.1.4.3475-1108101437.exe?key1=abc&key2=def";
          var win64_link = "";
        </script>
        "#;
        assert_eq!(
            extract_offline_mumu_exe_url(sample_html),
            Some("https://a11.gdl.netease.com/MuMuNG-setup-V4.1.4.3475-1108101437.exe?key1=abc&key2=def".to_string())
        );
    }

    #[test]
    fn build_lepao_apk_sources_prioritizes_by_proxy_state() {
        let direct_sources = build_lepao_apk_download_sources(None, false);
        assert!(direct_sources.len() >= 6);
        assert!(direct_sources[0].0.starts_with("https://g.blfrp.cn/"));
        assert!(direct_sources[0].1);

        let proxied_sources = build_lepao_apk_download_sources(None, true);
        assert!(proxied_sources[0].0.starts_with("https://github.com/WENlink106795/"));
        assert!(!proxied_sources[0].1);
    }

    #[test]
    fn stream_download_verified_enforces_magic_and_sha256() {
        use std::net::TcpListener;

        let payload = b"PK\x03\x04mock-apk-payload-bytes-v4.3.1";
        let mut hasher = Sha256::new();
        hasher.update(payload);
        let expected_sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();

        // 1) HTML error response must be rejected by magic-byte check
        let listener_bad = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_bad = listener_bad.local_addr().unwrap();
        let h_bad = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut sock, _)) = listener_bad.accept() {
                    let mut req = [0u8; 512];
                    let _ = sock.read(&mut req);
                    let body = b"<html>Rate Limited</html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes());
                    let _ = sock.write_all(body);
                } else {
                    break;
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prov-dl-test-{}", std::process::id()));
        let bad_dest = dir.join("bad.apk");
        let bad_res = stream_download_verified(
            &format!("http://{addr_bad}/bad.apk"),
            &bad_dest,
            true,
            5,
            b"PK\x03\x04",
            8,
            Some(&expected_sha),
            "测试包",
            &|_| {},
        );
        assert!(bad_res.is_err());
        assert!(!bad_dest.exists());
        drop(h_bad);

        // 2) Valid magic + matching SHA-256 succeeds
        let listener_ok = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let payload_vec = payload.to_vec();
        let h_ok = std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener_ok.accept() {
                let mut req = [0u8; 512];
                let _ = sock.read(&mut req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_vec.len()
                );
                let _ = sock.write_all(resp.as_bytes());
                let _ = sock.write_all(&payload_vec);
            }
        });

        let ok_dest = dir.join("good.apk");
        let (saved, size) = stream_download_verified(
            &format!("http://{addr_ok}/good.apk"),
            &ok_dest,
            true,
            5,
            b"PK\x03\x04",
            8,
            Some(&expected_sha),
            "测试包",
            &|_| {},
        )
        .unwrap();
        assert_eq!(size, payload.len() as u64);
        assert_eq!(sha256_file(&saved).unwrap(), expected_sha);
        let _ = h_ok.join();
        let _ = std::fs::remove_dir_all(&dir);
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
