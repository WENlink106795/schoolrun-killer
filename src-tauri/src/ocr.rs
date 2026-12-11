//! Windows.Media.Ocr screenshot recognition for Lepao checkpoints & run metrics.

use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Cursor;

pub const CROP_STATS: (f32, f32, f32, f32) = (0.04, 0.055, 0.96, 0.30);
pub const CROP_POINT: (f32, f32, f32, f32) = (0.04, 0.66, 0.98, 0.91);
pub const CROP_DIALOG: (f32, f32, f32, f32) = (0.06, 0.30, 0.94, 0.72);
pub const CROP_CONTROLS: (f32, f32, f32, f32) = (0.04, 0.88, 0.96, 0.99);

const FACE_KEYWORDS: &[&str] = &[
    "需要进行人脸验证",
    "验证成功后可继续",
    "去验证",
    "人脸验证",
    "人脸识别",
    "活体检测",
    "刷脸",
    "请将面部",
    "请正对屏幕",
    "请眨眼",
    "请张嘴",
    "请摇头",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunScreenState {
    pub distance_km: Option<f64>,
    pub elapsed_s: Option<f64>,
    pub pace_s_per_km: Option<f64>,
    pub cp_done: Option<u32>,
    pub cp_total: Option<u32>,
    pub cp_dist_m: Option<f64>,
    pub face_verify: bool,
    pub paused: bool,
    pub raw_lines: Vec<String>,
    pub source: String,
}

impl Default for RunScreenState {
    fn default() -> Self {
        Self {
            distance_km: None,
            elapsed_s: None,
            pace_s_per_km: None,
            cp_done: None,
            cp_total: None,
            cp_dist_m: None,
            face_verify: false,
            paused: false,
            raw_lines: Vec::new(),
            source: String::new(),
        }
    }
}

// ---------- Pixel Helpers ----------

pub fn relative_box(width: u32, height: u32, ratios: (f32, f32, f32, f32)) -> (u32, u32, u32, u32) {
    let w = width as f32;
    let h = height as f32;
    let x1 = (w * ratios.0).round().clamp(0.0, w) as u32;
    let y1 = (h * ratios.1).round().clamp(0.0, h) as u32;
    let x2 = (w * ratios.2).round().clamp(0.0, w) as u32;
    let y2 = (h * ratios.3).round().clamp(0.0, h) as u32;
    (x1.min(width), y1.min(height), x2.max(x1).min(width), y2.max(y1).min(height))
}

fn crop_rgba(img: &RgbaImage, ratios: (f32, f32, f32, f32)) -> RgbaImage {
    let (x1, y1, x2, y2) = relative_box(img.width(), img.height(), ratios);
    let cw = x2.saturating_sub(x1).max(1);
    let ch = y2.saturating_sub(y1).max(1);
    if x1 >= img.width() || y1 >= img.height() {
        return RgbaImage::new(1, 1);
    }
    let w = cw.min(img.width() - x1);
    let h = ch.min(img.height() - y1);
    img.view(x1, y1, w, h).to_image()
}

#[inline]
fn rgb_luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

fn sample_region_mean_luma(
    img: &RgbaImage,
    ratios: (f32, f32, f32, f32),
    max_sx: u32,
    max_sy: u32,
) -> f32 {
    let (x1, y1, x2, y2) = relative_box(img.width(), img.height(), ratios);
    let rw = x2.saturating_sub(x1);
    let rh = y2.saturating_sub(y1);
    if rw == 0 || rh == 0 {
        return 255.0;
    }
    let sx = rw.min(max_sx).max(1);
    let sy = rh.min(max_sy).max(1);
    let mut sum = 0.0f64;
    let mut count = 0u64;
    for iy in 0..sy {
        let py = y1 + (iy * rh) / sy;
        for ix in 0..sx {
            let px = x1 + (ix * rw) / sx;
            let p = img.get_pixel(px, py);
            sum += rgb_luma(p[0], p[1], p[2]) as f64;
            count += 1;
        }
    }
    if count == 0 {
        255.0
    } else {
        (sum / count as f64) as f32
    }
}

fn sample_region_bright_ratio(
    img: &RgbaImage,
    ratios: (f32, f32, f32, f32),
    threshold: f32,
    max_sx: u32,
    max_sy: u32,
) -> f32 {
    let (x1, y1, x2, y2) = relative_box(img.width(), img.height(), ratios);
    let rw = x2.saturating_sub(x1);
    let rh = y2.saturating_sub(y1);
    if rw == 0 || rh == 0 {
        return 0.0;
    }
    let sx = rw.min(max_sx).max(1);
    let sy = rh.min(max_sy).max(1);
    let mut bright = 0u64;
    let mut count = 0u64;
    for iy in 0..sy {
        let py = y1 + (iy * rh) / sy;
        for ix in 0..sx {
            let px = x1 + (ix * rw) / sx;
            let p = img.get_pixel(px, py);
            if rgb_luma(p[0], p[1], p[2]) >= threshold {
                bright += 1;
            }
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        bright as f32 / count as f32
    }
}

/// Detects dimmed top stats card + bright centered modal dialog.
pub fn has_dimmed_dialog(img: &RgbaImage) -> bool {
    let top_luma = sample_region_mean_luma(img, (0.10, 0.06, 0.90, 0.12), 64, 32);
    if top_luma >= 175.0 {
        return false;
    }
    sample_region_bright_ratio(img, (0.16, 0.36, 0.84, 0.66), 175.0, 64, 48) >= 0.15
}

/// Detects right-bottom red "结束" button when run is paused.
pub fn has_pause_red_button(img: &RgbaImage) -> bool {
    let (x1, y1, x2, y2) = relative_box(img.width(), img.height(), (0.52, 0.88, 0.96, 0.98));
    let rw = x2.saturating_sub(x1);
    let rh = y2.saturating_sub(y1);
    if rw == 0 || rh == 0 {
        return false;
    }
    let sx = rw.min(48).max(1);
    let sy = rh.min(24).max(1);
    let mut red = 0u64;
    let mut total = 0u64;
    for iy in 0..sy {
        let py = y1 + (iy * rh) / sy;
        for ix in 0..sx {
            let px = x1 + (ix * rw) / sx;
            let p = img.get_pixel(px, py);
            let r = p[0] as i32;
            let g = p[1] as i32;
            let b = p[2] as i32;
            if r >= 170 && (r - g) >= 50 && (r - b) >= 40 {
                red += 1;
            }
            total += 1;
        }
    }
    total > 0 && (red as f32 / total as f32) >= 0.08
}

/// Counts compact green checkmarks in the left icon strip of the checkpoint panel (`CROP_POINT`).
pub fn count_green_checkmarks(img: &RgbaImage) -> u32 {
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return 0;
    }
    let left = ((w as f32) * 0.04).round() as u32;
    let right = ((w as f32) * 0.16).round().min(w as f32) as u32;
    let top = ((h as f32) * 0.66).round() as u32;
    let bottom = ((h as f32) * 0.91).round().min(h as f32) as u32;
    if right <= left || bottom <= top {
        return 0;
    }

    let factor = (540.0 / w as f32).min(1.0);
    let rw = (((right - left) as f32) * factor).round().max(1.0) as usize;
    let rh = (((bottom - top) as f32) * factor).round().max(1.0) as usize;
    let icon_scale = (w as f32) * factor;

    let mut grid = vec![false; rw * rh];
    for sy in 0..rh {
        let py = top + ((sy as u32) * (bottom - top)) / (rh as u32);
        for sx in 0..rw {
            let px = left + ((sx as u32) * (right - left)) / (rw as u32);
            let p = img.get_pixel(px.min(w - 1), py.min(h - 1));
            let r = p[0] as i32;
            let g = p[1] as i32;
            let b = p[2] as i32;
            if g > 75 && (g - r) > 30 && (g - b) > 12 {
                grid[sy * rw + sx] = true;
            }
        }
    }

    let mut visited = vec![false; rw * rh];
    let mut count = 0u32;
    let mut queue = VecDeque::new();

    for sy in 0..rh {
        for sx in 0..rw {
            let idx = sy * rw + sx;
            if !grid[idx] || visited[idx] {
                continue;
            }
            visited[idx] = true;
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut area = 0usize;

            while let Some((cx, cy)) = queue.pop_front() {
                area += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let neighbors = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx < rw && ny < rh {
                        let nidx = ny * rw + nx;
                        if grid[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let cw = (max_x - min_x + 1) as f32;
            let ch = (max_y - min_y + 1) as f32;
            let min_dim = cw.min(ch);
            let max_dim = cw.max(ch);
            let ratio = cw / ch.max(1.0);
            if area >= 8
                && min_dim >= 0.008 * icon_scale
                && max_dim <= 0.055 * icon_scale
                && (0.5..=2.0).contains(&ratio)
            {
                count += 1;
            }
        }
    }
    count.min(5)
}

fn has_visual_content(img: &RgbaImage) -> bool {
    let mut lo = 255u8;
    let mut hi = 0u8;
    let step_x = (img.width() / 64).max(1);
    let step_y = (img.height() / 64).max(1);
    let mut y = 0;
    while y < img.height() {
        let mut x = 0;
        while x < img.width() {
            let p = img.get_pixel(x, y);
            let l = rgb_luma(p[0], p[1], p[2]).round() as u8;
            lo = lo.min(l);
            hi = hi.max(l);
            if hi - lo >= 16 {
                return true;
            }
            x += step_x;
        }
        y += step_y;
    }
    false
}

// ---------- Text Normalization & Parsers ----------

fn normalize_nfkc_basic(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{3000}' => out.push(' '),
            '\u{FF01}'..='\u{FF5E}' => {
                if let Some(ascii) = char::from_u32(ch as u32 - 0xFEE0) {
                    out.push(ascii);
                }
            }
            '′' | '’' | '‘' => out.push('\''),
            '″' | '“' | '”' => out.push('"'),
            _ => out.push(ch),
        }
    }
    out
}

fn strip_whitespace(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn strip_face_badge(s: &str) -> String {
    let mut current = s.to_string();
    let needle = "还需人脸验证";
    while let Some(pos) = current.find(needle) {
        let after = &current[pos + needle.len()..];
        let mut skip_bytes = 0;
        for ch in after.chars() {
            if ch.is_ascii_digit() {
                skip_bytes += ch.len_utf8();
            } else {
                if ch == '次' {
                    skip_bytes += ch.len_utf8();
                }
                break;
            }
        }
        let mut next = String::with_capacity(current.len());
        next.push_str(&current[..pos]);
        next.push_str(&after[skip_bytes..]);
        current = next;
    }
    current
}

/// Detects face-verification prompt/liveness text, excluding the permanent `还需人脸验证X次` badge.
pub fn is_face_verify_text(text: &str) -> bool {
    is_verify_dialog_text_with_extra(text, &[])
}

/// Detects face/slider/captcha verification prompt text using both built-in keywords and app-specific keywords.
pub fn is_verify_dialog_text_with_extra(text: &str, extra_keywords: &[String]) -> bool {
    let normalized = normalize_nfkc_basic(text);
    let cleaned = strip_whitespace(&normalized);
    if cleaned.is_empty() {
        return false;
    }
    let without_badge = strip_face_badge(&cleaned);
    if FACE_KEYWORDS.iter().any(|kw| without_badge.contains(kw)) {
        return true;
    }
    extra_keywords.iter().any(|kw| {
        let norm_kw = strip_whitespace(&normalize_nfkc_basic(kw));
        !norm_kw.is_empty() && without_badge.contains(&norm_kw)
    })
}

/// Detects paused bottom bar (`继续` / `结束`), excluding active running (`长按暂停`) and home (`开始乐跑`).
pub fn is_pause_controls_text(text: &str) -> bool {
    let normalized = normalize_nfkc_basic(text);
    let cleaned = strip_whitespace(&normalized);
    if cleaned.is_empty() || cleaned.contains("长按暂停") || cleaned.contains("开始乐跑") {
        return false;
    }
    (cleaned.contains("继续") && cleaned.contains("结束"))
        || cleaned == "继续"
        || cleaned.contains("结束")
}

fn parse_number_prefix(s: &str) -> Option<(f64, usize)> {
    let mut end = 0;
    let mut seen_dot = false;
    let mut seen_digit = false;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() {
            seen_digit = true;
            end = idx + 1;
        } else if ch == '.' && !seen_dot && seen_digit {
            seen_dot = true;
            end = idx + 1;
        } else {
            break;
        }
    }
    if !seen_digit || s[..end].ends_with('.') {
        return None;
    }
    let val = s[..end].parse::<f64>().ok()?;
    Some((val, end))
}

fn parse_elapsed_token(s: &str) -> Option<f64> {
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len() {
        if !chars[i].is_ascii_digit() {
            continue;
        }
        // Scan candidate HH:MM:SS or MM:SS at i
        if i > 0 && (chars[i - 1].is_ascii_digit() || chars[i - 1] == ':') {
            continue;
        }
        let slice: String = chars[i..].iter().collect();
        let parts: Vec<&str> = slice.split(':').collect();
        if parts.len() >= 3 {
            let h_s = parts[0];
            let m_s = parts[1];
            let sec_digits: String = parts[2].chars().take_while(|c| c.is_ascii_digit()).collect();
            if (1..=2).contains(&h_s.len())
                && h_s.chars().all(|c| c.is_ascii_digit())
                && m_s.len() == 2
                && m_s.chars().all(|c| c.is_ascii_digit())
                && sec_digits.len() == 2
            {
                let h: u32 = h_s.parse().ok()?;
                let m: u32 = m_s.parse().ok()?;
                let sec: u32 = sec_digits.parse().ok()?;
                if m < 60 && sec < 60 {
                    return Some((h * 3600 + m * 60 + sec) as f64);
                }
            }
        }
        if parts.len() >= 2 {
            let m_s = parts[0];
            let sec_digits: String = parts[1].chars().take_while(|c| c.is_ascii_digit()).collect();
            if (1..=2).contains(&m_s.len())
                && m_s.chars().all(|c| c.is_ascii_digit())
                && sec_digits.len() == 2
            {
                let m: u32 = m_s.parse().ok()?;
                let sec: u32 = sec_digits.parse().ok()?;
                if m < 60 && sec < 60 {
                    return Some((m * 60 + sec) as f64);
                }
            }
        }
    }
    None
}

fn parse_pace_token(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if !bytes[i].is_ascii_digit() {
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_digit() {
            continue;
        }
        let rest = &s[i..];
        let min_digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if min_digits.is_empty() || min_digits.len() > 2 {
            continue;
        }
        let after_min = &rest[min_digits.len()..];
        let sep_len = if after_min.starts_with('\'') {
            1
        } else if after_min.starts_with("分") {
            "分".len()
        } else {
            continue;
        };
        let after_sep = &after_min[sep_len..];
        let sec_digits: String = after_sep.chars().take_while(|c| c.is_ascii_digit()).collect();
        if sec_digits.len() == 2 {
            let min_val: u32 = min_digits.parse().ok()?;
            let sec_val: u32 = sec_digits.parse().ok()?;
            if (1..=25).contains(&min_val) && sec_val < 60 {
                return Some((min_val * 60 + sec_val) as f64);
            }
        }
    }
    None
}

fn parse_meters_after(cleaned: &str, triggers: &[&str]) -> Option<f64> {
    for trig in triggers {
        if let Some(pos) = cleaned.find(trig) {
            let after = &cleaned[pos + trig.len()..];
            if let Some((val, consumed)) = parse_number_prefix(after) {
                let unit = after[consumed..].to_ascii_lowercase();
                if unit.starts_with('米') || (unit.starts_with('m') && !unit[1..].starts_with(|c: char| c.is_ascii_alphabetic())) {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn parse_distance_km_line(cleaned: &str) -> Option<f64> {
    // Exclude meter-based checkpoint lines or pace tokens
    if cleaned.contains("距你")
        || cleaned.contains("距您")
        || cleaned.contains("距离")
        || cleaned.contains("再跑")
        || cleaned.contains('\'')
        || cleaned.contains("米")
    {
        return None;
    }
    // Check explicit km suffix or standalone decimal like "0.40", "2.15公里", "1.59km"
    for (idx, ch) in cleaned.char_indices() {
        if !ch.is_ascii_digit() {
            continue;
        }
        if idx > 0 && cleaned.as_bytes()[idx - 1].is_ascii_digit() {
            continue;
        }
        if let Some((val, consumed)) = parse_number_prefix(&cleaned[idx..]) {
            let token = &cleaned[idx..idx + consumed];
            if !token.contains('.') {
                continue;
            }
            let suffix = cleaned[idx + consumed..].to_ascii_lowercase();
            let has_km_unit = suffix.starts_with("公里") || suffix.starts_with("km");
            let standalone = idx == 0 && suffix.is_empty();
            // Lepao dashboard formats distance to 2 decimals (e.g., 0.40, 2.05)
            let decimals = token.split('.').nth(1).map(|d| d.len()).unwrap_or(0);
            if (has_km_unit || standalone || decimals == 2) && (0.0..=50.0).contains(&val) {
                return Some(val);
            }
        }
    }
    None
}

fn parse_cp_progress_token(cleaned: &str) -> Option<(u32, Option<u32>)> {
    // Format: "已打卡1/2" or "已打卡:1/2" or "1/2" adjacent to 已打卡
    if let Some(pos) = cleaned.find("已打卡") {
        let after = cleaned[pos + "已打卡".len()..].trim_start_matches([':', '：']);
        let d1: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !d1.is_empty() {
            let rest = &after[d1.len()..];
            if let Some(after_slash) = rest.strip_prefix('/') {
                let d2: String = after_slash.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let (Ok(done), Ok(tot)) = (d1.parse::<u32>(), d2.parse::<u32>()) {
                    return Some((done, Some(tot)));
                }
            } else if rest.is_empty() || rest.starts_with('个') {
                if let Ok(done) = d1.parse::<u32>() {
                    return Some((done, None));
                }
            }
        }
        // Prefix form: "2已打卡" or "2个已打卡"
        let prefix = cleaned[..pos].trim_end_matches('个');
        let rev_digits: String = prefix
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !rev_digits.is_empty() {
            let digits: String = rev_digits.chars().rev().collect();
            if let Ok(done) = digits.parse::<u32>() {
                return Some((done, None));
            }
        }
    }
    None
}

fn parse_metrics_lines_with_keywords(
    lines: &[String],
    extra_keywords: &[String],
) -> RunScreenState {
    let mut state = RunScreenState {
        raw_lines: lines.to_vec(),
        source: "lines".to_string(),
        ..Default::default()
    };

    let mut completed_rows = 0u32;
    let mut saw_punched_label = false;

    for raw in lines {
        let norm = normalize_nfkc_basic(raw);
        let cleaned = strip_whitespace(&norm);
        if cleaned.is_empty() {
            continue;
        }

        if state.distance_km.is_none() {
            state.distance_km = parse_distance_km_line(&cleaned);
        }
        if state.elapsed_s.is_none() {
            state.elapsed_s = parse_elapsed_token(&cleaned);
        }
        if state.pace_s_per_km.is_none() {
            state.pace_s_per_km = parse_pace_token(&cleaned);
        }

        if let Some((done, total)) = parse_cp_progress_token(&cleaned) {
            state.cp_done = Some(done);
            if total.is_some() {
                state.cp_total = total;
            }
        } else if cleaned == "已打卡" || cleaned == "已打卡(个)" {
            saw_punched_label = true;
        } else if (cleaned.contains("已打卡")
            || cleaned.starts_with('✓')
            || cleaned.starts_with('✔')
            || cleaned.starts_with('√')
            || cleaned.starts_with('☑'))
            && !cleaned.contains("未打卡")
        {
            completed_rows += 1;
        }

        if state.cp_dist_m.is_none() {
            if let Some(d) = parse_meters_after(
                &cleaned,
                &["距离你", "距离您", "距你", "距您", "再跑"],
            ) {
                state.cp_dist_m = Some(d);
            }
        }
    }

    if state.cp_done.is_none() && saw_punched_label {
        for raw in lines {
            let trimmed = strip_whitespace(&normalize_nfkc_basic(raw));
            if let Some((a, b)) = trimmed.split_once('/') {
                if !a.is_empty()
                    && !b.is_empty()
                    && a.chars().all(|c| c.is_ascii_digit())
                    && b.chars().all(|c| c.is_ascii_digit())
                {
                    if let (Ok(done), Ok(tot)) = (a.parse::<u32>(), b.parse::<u32>()) {
                        state.cp_done = Some(done);
                        state.cp_total = Some(tot);
                        break;
                    }
                }
            }
            if trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(d) = trimmed.parse::<u32>() {
                    state.cp_done = Some(d);
                    break;
                }
            }
        }
    }
    if state.cp_done.is_none() && completed_rows > 0 {
        state.cp_done = Some(completed_rows.min(5));
    }

    let joined = lines.join(" ");
    state.face_verify = is_verify_dialog_text_with_extra(&joined, extra_keywords);
    state
}

/// Parses recognized OCR text lines into a structured `RunScreenState`.
pub fn parse_run_lines(lines: &[String]) -> RunScreenState {
    parse_run_lines_with_keywords(lines, &[])
}

/// Parses recognized OCR text lines with additional app-specific verification keywords.
pub fn parse_run_lines_with_keywords(
    lines: &[String],
    extra_keywords: &[String],
) -> RunScreenState {
    let mut state = parse_metrics_lines_with_keywords(lines, extra_keywords);
    let joined = lines.join(" ");
    state.paused = is_pause_controls_text(&joined);
    state
}

/// Parses region-isolated OCR text lines so `is_pause_controls_text` ONLY inspects `CROP_CONTROLS`.
pub fn parse_run_regions_with_keywords(
    stats_lines: &[String],
    point_lines: &[String],
    dialog_lines: &[String],
    ctrl_lines: &[String],
    extra_keywords: &[String],
) -> RunScreenState {
    let mut metrics_lines =
        Vec::with_capacity(stats_lines.len() + point_lines.len() + dialog_lines.len());
    metrics_lines.extend_from_slice(dialog_lines);
    metrics_lines.extend_from_slice(stats_lines);
    metrics_lines.extend_from_slice(point_lines);

    let mut state = parse_metrics_lines_with_keywords(&metrics_lines, extra_keywords);
    state.paused = !ctrl_lines.is_empty() && is_pause_controls_text(&ctrl_lines.join(" "));
    if !ctrl_lines.is_empty() {
        state.raw_lines.extend_from_slice(ctrl_lines);
    }
    state
}

// ---------- Windows Native WinRT Offline OCR ----------

#[cfg(windows)]
pub fn recognize_image_winrt(img: &RgbaImage) -> Result<Vec<String>, String> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    let mut png_bytes = Vec::new();
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {e}"))?;

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| format!("创建内存流失败: {e}"))?;
    let writer = DataWriter::CreateDataWriter(&stream)
        .map_err(|e| format!("创建 DataWriter 失败: {e}"))?;
    writer
        .WriteBytes(&png_bytes)
        .map_err(|e| format!("写入 PNG 字节失败: {e}"))?;
    writer
        .StoreAsync()
        .map_err(|e| format!("StoreAsync 调用失败: {e}"))?
        .get()
        .map_err(|e| format!("StoreAsync 等待失败: {e}"))?;
    writer
        .FlushAsync()
        .map_err(|e| format!("FlushAsync 调用失败: {e}"))?
        .get()
        .map_err(|e| format!("FlushAsync 等待失败: {e}"))?;
    let _ = writer.DetachStream();
    stream
        .Seek(0)
        .map_err(|e| format!("流 Seek 失败: {e}"))?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| format!("BitmapDecoder::CreateAsync 失败: {e}"))?
        .get()
        .map_err(|e| format!("BitmapDecoder 解码失败: {e}"))?;
    let raw_bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(|e| format!("GetSoftwareBitmapAsync 失败: {e}"))?
        .get()
        .map_err(|e| format!("获取 SoftwareBitmap 失败: {e}"))?;

    let bitmap = if raw_bitmap
        .BitmapPixelFormat()
        .map_err(|e| format!("读取像素格式失败: {e}"))?
        != BitmapPixelFormat::Bgra8
    {
        SoftwareBitmap::Convert(&raw_bitmap, BitmapPixelFormat::Bgra8)
            .map_err(|e| format!("转换 SoftwareBitmap 为 Bgra8 失败: {e}"))?
    } else {
        raw_bitmap
    };

    let engine = Language::CreateLanguage(&HSTRING::from("zh-Hans-CN"))
        .ok()
        .filter(|lang| OcrEngine::IsLanguageSupported(lang).unwrap_or(false))
        .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok())
        .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
        .ok_or_else(|| "Windows WinRT OCR 引擎不可用（未安装简体中文语言包）".to_string())?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("RecognizeAsync 调用失败: {e}"))?
        .get()
        .map_err(|e| format!("RecognizeAsync 识别失败: {e}"))?;

    let lines = result
        .Lines()
        .map_err(|e| format!("读取 OCR 行结果失败: {e}"))?;
    let count = lines
        .Size()
        .map_err(|e| format!("读取 OCR 行数失败: {e}"))?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(txt) = line.Text() {
                let s = txt.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    out.push(s);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(not(windows))]
pub fn recognize_image_winrt(_img: &RgbaImage) -> Result<Vec<String>, String> {
    Err("WinRT OCR 仅在 Windows 平台可用".to_string())
}

/// Analyzes a PNG screenshot using pixel detectors + WinRT OCR crops (gracefully degrading to pixel-only).
pub fn analyze_screenshot_png(png_bytes: &[u8]) -> Result<RunScreenState, String> {
    analyze_screenshot_png_with_keywords(png_bytes, &[])
}

/// Analyzes a PNG screenshot with target-app specific verification popup keywords.
pub fn analyze_screenshot_png_with_keywords(
    png_bytes: &[u8],
    extra_keywords: &[String],
) -> Result<RunScreenState, String> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("解码 PNG 截图失败: {e}"))?
        .to_rgba8();

    let dimmed_dialog = has_dimmed_dialog(&img);
    let pause_red = has_pause_red_button(&img);
    let green_checks = count_green_checkmarks(&img);

    let mut dialog_lines: Vec<String> = Vec::new();
    let mut stats_lines: Vec<String> = Vec::new();
    let mut point_lines: Vec<String> = Vec::new();
    let mut ctrl_lines: Vec<String> = Vec::new();
    let mut ocr_ok = false;

    if dimmed_dialog {
        let dialog_crop = crop_rgba(&img, CROP_DIALOG);
        if let Ok(lines) = recognize_image_winrt(&dialog_crop) {
            ocr_ok = true;
            dialog_lines.extend(lines);
        }
    }

    let stats_crop = crop_rgba(&img, CROP_STATS);
    if let Ok(lines) = recognize_image_winrt(&stats_crop) {
        ocr_ok = true;
        stats_lines.extend(lines);
    }

    let point_crop = crop_rgba(&img, CROP_POINT);
    if let Ok(lines) = recognize_image_winrt(&point_crop) {
        ocr_ok = true;
        point_lines.extend(lines);
    }

    if pause_red {
        let ctrl_crop = crop_rgba(&img, CROP_CONTROLS);
        if let Ok(lines) = recognize_image_winrt(&ctrl_crop) {
            ocr_ok = true;
            ctrl_lines.extend(lines);
        }
    }

    // Fallback: if stats couldn't be read and visual content exists, check dialog region for face verify
    let mut state = if ocr_ok {
        let mut s = parse_run_regions_with_keywords(
            &stats_lines,
            &point_lines,
            &dialog_lines,
            &ctrl_lines,
            extra_keywords,
        );
        if s.distance_km.is_none() && s.elapsed_s.is_none() && !dimmed_dialog && has_visual_content(&img) {
            let dialog_crop = crop_rgba(&img, CROP_DIALOG);
            if let Ok(d_lines) = recognize_image_winrt(&dialog_crop) {
                let d_joined = d_lines.join(" ");
                if is_verify_dialog_text_with_extra(&d_joined, extra_keywords) {
                    s.face_verify = true;
                }
                s.raw_lines.extend(d_lines);
            }
        }
        s.source = "winrt-ocr".to_string();
        s
    } else {
        RunScreenState {
            source: "pixel-fallback".to_string(),
            ..Default::default()
        }
    };

    if ctrl_lines.is_empty() {
        state.paused = false;
    }

    if state.cp_done.is_none() && green_checks > 0 {
        state.cp_done = Some(green_checks);
    }
    if state.pace_s_per_km.is_none() {
        if let (Some(km), Some(el)) = (state.distance_km, state.elapsed_s) {
            if km > 0.02 && el > 0.0 {
                state.pace_s_per_km = Some(el / km);
            }
        }
    }

    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn fill_rect(img: &mut RgbaImage, x1: u32, y1: u32, x2: u32, y2: u32, color: Rgba<u8>) {
        for y in y1..y2.min(img.height()) {
            for x in x1..x2.min(img.width()) {
                img.put_pixel(x, y, color);
            }
        }
    }

    #[test]
    fn dimmed_dialog_and_pause_red_button_pixel_detectors() {
        // Dimmed overlay (90,90,90) + centered bright modal (250,250,250)
        let mut dim = RgbaImage::from_pixel(540, 960, Rgba([90, 90, 90, 255]));
        fill_rect(&mut dim, 60, 380, 480, 600, Rgba([250, 250, 250, 255]));
        assert!(has_dimmed_dialog(&dim));
        assert!(!has_pause_red_button(&dim));

        // Bright run screen + red "结束" button on bottom right
        let mut paused = RgbaImage::from_pixel(540, 960, Rgba([245, 245, 245, 255]));
        fill_rect(&mut paused, 290, 860, 510, 940, Rgba([235, 75, 75, 255]));
        assert!(!has_dimmed_dialog(&paused));
        assert!(has_pause_red_button(&paused));
    }

    #[test]
    fn count_green_checkmarks_filters_noise_and_counts_icons() {
        let mut img = RgbaImage::from_pixel(1080, 1920, Rgba([255, 255, 255, 255]));
        // Two green checkmarks at x=80..108, y=1400..1428 and y=1490..1518 (inside CROP_POINT left strip)
        fill_rect(&mut img, 80, 1400, 108, 1428, Rgba([20, 180, 100, 255]));
        fill_rect(&mut img, 80, 1490, 108, 1518, Rgba([20, 180, 100, 255]));
        // Green line in map area (y=900..1250) and bottom button (y=1780..1850) must be ignored
        fill_rect(&mut img, 70, 900, 80, 1250, Rgba([20, 180, 100, 255]));
        fill_rect(&mut img, 70, 1780, 800, 1850, Rgba([20, 180, 100, 255]));

        assert_eq!(count_green_checkmarks(&img), 2);
    }

    #[test]
    fn face_verify_and_pause_text_rules() {
        assert!(is_face_verify_text("本次跑步需要进行人脸验证 验证成功后可继续跑步 去验证"));
        assert!(is_face_verify_text("请将面部移入框内"));
        // Permanent badge on running screen must NEVER trigger face_verify!
        assert!(!is_face_verify_text("还需人脸验证0次"));
        assert!(!is_face_verify_text("还需人脸验证1次"));
        assert!(!is_face_verify_text("5号学生公寓入口处(距你340.05米)"));

        assert!(is_pause_controls_text("继续 结束"));
        assert!(is_pause_controls_text("维续 结束"));
        assert!(!is_pause_controls_text("长按暂停"));
        assert!(!is_pause_controls_text("开始乐跑"));

        let slider_kws = vec!["拖动下方滑块".to_string(), "安全验证".to_string()];
        assert!(is_verify_dialog_text_with_extra("请拖动下方滑块完成拼图", &slider_kws));
        assert!(!is_verify_dialog_text_with_extra("正在跑步中 1.25公里", &slider_kws));
    }

    #[test]
    fn parse_run_lines_extracts_all_metrics() {
        let lines = vec![
            "2.15公里".to_string(),
            "00:12:30".to_string(),
            "5'48\"".to_string(),
            "已打卡 1/2".to_string(),
            "图书馆(距你126.58米)".to_string(),
        ];
        let st = parse_run_lines(&lines);
        assert_eq!(st.distance_km, Some(2.15));
        assert_eq!(st.elapsed_s, Some(750.0));
        assert_eq!(st.pace_s_per_km, Some(348.0));
        assert_eq!(st.cp_done, Some(1));
        assert_eq!(st.cp_total, Some(2));
        assert_eq!(st.cp_dist_m, Some(126.58));
        assert!(!st.face_verify);
        assert!(!st.paused);

        let pending_lines = vec![
            "0.12".to_string(),
            "00:45".to_string(),
            "待分配（再跑 130 米后分配打卡点）".to_string(),
        ];
        let st2 = parse_run_lines(&pending_lines);
        assert_eq!(st2.distance_km, Some(0.12));
        assert_eq!(st2.elapsed_s, Some(45.0));
        assert_eq!(st2.cp_dist_m, Some(130.0));

        let split_lines = vec![
            "１．５９".to_string(),
            "09:30".to_string(),
            "已打卡".to_string(),
            "2/2".to_string(),
            "图书馆（距您 ２６．４ 米）".to_string(),
            "还需人脸验证1次".to_string(),
        ];
        let st3 = parse_run_lines(&split_lines);
        assert_eq!(st3.distance_km, Some(1.59));
        assert_eq!(st3.elapsed_s, Some(570.0));
        assert_eq!(st3.cp_done, Some(2));
        assert_eq!(st3.cp_total, Some(2));
        assert_eq!(st3.cp_dist_m, Some(26.4));
        assert!(!st3.face_verify);
    }

    #[test]
    fn analyze_screenshot_png_gracefully_handles_synthetic_png() {
        let mut paused = RgbaImage::from_pixel(540, 960, Rgba([245, 245, 245, 255]));
        fill_rect(&mut paused, 290, 860, 510, 940, Rgba([235, 75, 75, 255]));
        fill_rect(&mut paused, 40, 700, 56, 716, Rgba([20, 180, 100, 255]));

        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(paused)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let state = analyze_screenshot_png(&png_bytes).expect("analyze_screenshot_png should succeed");
        assert!(!state.paused);
        assert_eq!(state.cp_done, Some(1));
        assert!(!state.face_verify);

        // Also ensure CROP_CONTROLS isolation prevents stats/dialog "结束" from pausing
        let st = parse_run_regions_with_keywords(
            &["跑步结束后查看".to_string()],
            &[],
            &[],
            &["长按暂停".to_string()],
            &[],
        );
        assert!(!st.paused);
    }
}
