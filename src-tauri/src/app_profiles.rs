//! Universal Campus Running App Profile Registry & Anti-Emulator Intelligence.
//!
//! Covers 8 mainstream Chinese university running apps (grounded in open-source
//! reverse-engineering findings) plus user-defined custom app profiles.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CadenceModel {
    /// Empirical stride-dominant model (`spm ≈ 34.4 + 44.5 * speed_ms`), where slower paces
    /// drop cadence faster so `distance / steps` stride length stays in `0.75m..1.15m`.
    #[default]
    StrideDominant,
    /// Responsive linear cadence (`spm = 128.0 + 5.0 * speed_kmh`), suited for apps expecting
    /// `165..185 spm` continuous step detector pulses.
    ClassicLinear,
}

impl CadenceModel {
    pub fn compute_spm(&self, speed_ms: f64) -> f64 {
        if !speed_ms.is_finite() || speed_ms <= 0.05 {
            return 0.0;
        }
        match self {
            Self::StrideDominant => (34.4 + 44.5 * speed_ms).clamp(112.0, 205.0),
            Self::ClassicLinear => (128.0 + (speed_ms * 3.6) * 5.0).clamp(115.0, 210.0),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::StrideDominant => "步幅主导拟合 (34.4 + 44.5v)",
            Self::ClassicLinear => "高频线性步态 (128 + 5km/h)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningAppProfile {
    pub id: String,
    pub name: String,
    pub package_name: String,
    pub vendor: String,
    pub recommended_version: String,
    pub cadence_model: CadenceModel,
    pub shake_ratio: f64,
    pub recommended_min_pace_min: f64,
    pub recommended_max_pace_min: f64,
    pub strict_emulator_check: bool,
    pub checks_dev_options: bool,
    pub checks_hook_maps: bool,
    pub anti_cheat_tags: Vec<String>,
    pub anti_cheat_summary: String,
    pub verify_keywords: Vec<String>,
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAppInput {
    pub id: Option<String>,
    pub name: String,
    pub package_name: String,
    pub cadence_model: Option<CadenceModel>,
    pub shake_ratio: Option<f64>,
    pub recommended_min_pace_min: Option<f64>,
    pub recommended_max_pace_min: Option<f64>,
    pub verify_keywords: Option<Vec<String>>,
}

pub fn builtin_app_profiles() -> Vec<RunningAppProfile> {
    vec![
        RunningAppProfile {
            id: "zjwh_campus".to_string(),
            name: "运动世界校园".to_string(),
            package_name: "com.zjwh.android_wh_physicalfitness".to_string(),
            vendor: "浙江万航信息科技".to_string(),
            recommended_version: "7.4.x (Android 12 非 Root)".to_string(),
            cadence_model: CadenceModel::StrideDominant,
            shake_ratio: 0.46,
            recommended_min_pace_min: 5.25,
            recommended_max_pace_min: 7.20,
            strict_emulator_check: true,
            checks_dev_options: true,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "emulator.c 硬件指纹检测".to_string(),
                "步幅-步频-配速三者耦合校验".to_string(),
                "10秒分桶步数一阶自相关检验".to_string(),
                "Xposed/Frida 内存映射扫描".to_string(),
            ],
            anti_cheat_summary: "内置独立 emulator.c 检测 qemu/ranchu/vbox 与假基带，服务端严查步幅(距离÷步数)与相邻10秒步数自相关性；需关闭 Root/Xposed 并在 MuMu12 启用真机机型伪装 + 步幅主导配速模型。".to_string(),
            verify_keywords: vec![
                "安全验证".to_string(),
                "滑块验证".to_string(),
                "请拖动滑块".to_string(),
                "人脸识别".to_string(),
                "随机终点".to_string(),
                "异常提示".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "budao_lepao".to_string(),
            name: "步道乐跑".to_string(),
            package_name: "com.lptiyu.tanke".to_string(),
            vendor: "乐跑体育".to_string(),
            recommended_version: "4.3.1 (versionCode 231，锁定防升 4.3.3+)".to_string(),
            cadence_model: CadenceModel::ClassicLinear,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.33,
            recommended_max_pace_min: 6.67,
            strict_emulator_check: true,
            checks_dev_options: false,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "4.3.3+ 强模拟器特征闪退".to_string(),
                "Root / MockProvider 严查".to_string(),
                "中途随机人脸活体抽查".to_string(),
                "加速度计与 GPS 位移联动".to_string(),
            ],
            anti_cheat_summary: "严禁开启系统内虚拟定位(MockLocation)与 Root；建议锁定 v4.3.1 配合宿主层 HAL 定位注入、随速摇晃脉冲与 WinRT 离线人脸弹窗急停守卫。".to_string(),
            verify_keywords: vec![
                "需要进行人脸验证".to_string(),
                "验证成功后可继续".to_string(),
                "人脸验证".to_string(),
                "活体检测".to_string(),
                "请眨眼".to_string(),
                "请摇头".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "flash_campus".to_string(),
            name: "闪动校园 / Pro".to_string(),
            package_name: "com.huachenjie.shandong_school".to_string(),
            vendor: "闪动科技".to_string(),
            recommended_version: "8.6.x (Android 12 真机机型)".to_string(),
            cadence_model: CadenceModel::ClassicLinear,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.15,
            recommended_max_pace_min: 6.80,
            strict_emulator_check: true,
            checks_dev_options: true,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "滑块人机验证码拦截".to_string(),
                "SensorEvent 连续步频监测".to_string(),
                "校区电子围栏越界检测".to_string(),
                "LSPosed / 虚拟定位包名扫描".to_string(),
            ],
            anti_cheat_summary: "重点核查校区电子围栏、连续动态步频(165~182 spm)与滑块人机验证，且会扫描手机内已安装的虚拟定位/Hook 模块包名；保持纯净 MuMu12 无多余外挂包即可规避。".to_string(),
            verify_keywords: vec![
                "滑块验证".to_string(),
                "拖动下方滑块".to_string(),
                "人机验证".to_string(),
                "安全验证".to_string(),
                "人脸验证".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "legym".to_string(),
            name: "乐健体育".to_string(),
            package_name: "com.legym.app".to_string(),
            vendor: "乐健科技".to_string(),
            recommended_version: "官方正式版 (Android 12)".to_string(),
            cadence_model: CadenceModel::StrideDominant,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.00,
            recommended_max_pace_min: 7.50,
            strict_emulator_check: false,
            checks_dev_options: false,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "绝对直线轨迹异常判定".to_string(),
                "有效里程步幅比核验".to_string(),
                "MockLocation 标志位检查".to_string(),
            ],
            anti_cheat_summary: "对过直的折线与恒定死板速度敏感，开启「自动吸附道路 + 避免轨迹平直微摆 + 4层随机配速」即可高度拟真通过。".to_string(),
            verify_keywords: vec![
                "人脸识别".to_string(),
                "身份核验".to_string(),
                "异常提醒".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "bxkj_sunshine".to_string(),
            name: "体适能 / 阳光体育".to_string(),
            package_name: "com.bxkj.student".to_string(),
            vendor: "博学科技".to_string(),
            recommended_version: "官方学生端 (Android 12)".to_string(),
            cadence_model: CadenceModel::StrideDominant,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.20,
            recommended_max_pace_min: 7.30,
            strict_emulator_check: true,
            checks_dev_options: false,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "途经点必达与人脸抽检".to_string(),
                "Build.MODEL 模拟器黑名单".to_string(),
                "计步传感器硬件存在性校验".to_string(),
            ],
            anti_cheat_summary: "检查设备型号黑名单与传感器服务，跑步途中可能触发眨眼人脸核验；WinRT 离线守卫识别到核验界面会零延迟停摇保住断点。".to_string(),
            verify_keywords: vec![
                "人脸核验".to_string(),
                "人脸识别".to_string(),
                "请眨眼".to_string(),
                "请张嘴".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "aipao_sunshine".to_string(),
            name: "阳光长跑 / 爱跑".to_string(),
            package_name: "com.aipao.hanmoveschool".to_string(),
            vendor: "汉动体育".to_string(),
            recommended_version: "官方版 (固定设备指纹)".to_string(),
            cadence_model: CadenceModel::StrideDominant,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.10,
            recommended_max_pace_min: 7.20,
            strict_emulator_check: true,
            checks_dev_options: false,
            checks_hook_maps: false,
            anti_cheat_tags: vec![
                "设备 IMEI / Android_ID 绑定".to_string(),
                "超速硬红线 (<3'30\" 秒封)".to_string(),
                "步数与里程比例校验".to_string(),
            ],
            anti_cheat_summary: "绑定设备标识且严查瞬时超速跳变；切勿在同账号频繁重置模拟器实例，中途改线务必使用本工具的「零瞬移步行归队」。".to_string(),
            verify_keywords: vec![
                "身份验证".to_string(),
                "人脸识别".to_string(),
                "作弊警告".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "joyrun_campus".to_string(),
            name: "悦跑圈 (高校版)".to_string(),
            package_name: "co.runner.app".to_string(),
            vendor: "悦跑信息科技".to_string(),
            recommended_version: "官方版 (Android 12)".to_string(),
            cadence_model: CadenceModel::ClassicLinear,
            shake_ratio: 0.46,
            recommended_min_pace_min: 5.10,
            recommended_max_pace_min: 6.80,
            strict_emulator_check: true,
            checks_dev_options: false,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "高精度步频连续性曲线分析".to_string(),
                "GPS 折返弯道加速度平滑校验".to_string(),
                "MockProvider 与传感器一致性".to_string(),
            ],
            anti_cheat_summary: "对配速突变与折返弯道加速度极其敏感；本引擎内置 0.45 m/s² 加速度斜率限幅、>28° 急弯提前降速与 AR(1) 步态自相关可自然贴合。".to_string(),
            verify_keywords: vec![
                "安全验证".to_string(),
                "人脸验证".to_string(),
                "异常轨迹".to_string(),
            ],
            builtin: true,
        },
        RunningAppProfile {
            id: "yunyundong".to_string(),
            name: "云运动".to_string(),
            package_name: "com.yunyundong.app".to_string(),
            vendor: "云运动校园".to_string(),
            recommended_version: "官方版 (Android 12)".to_string(),
            cadence_model: CadenceModel::StrideDominant,
            shake_ratio: 0.45,
            recommended_min_pace_min: 5.20,
            recommended_max_pace_min: 7.20,
            strict_emulator_check: false,
            checks_dev_options: false,
            checks_hook_maps: false,
            anti_cheat_tags: vec![
                "打卡点半径驻留判定".to_string(),
                "MockLocation 与计步器联动".to_string(),
            ],
            anti_cheat_summary: "常规虚拟定位与计步联动校验，配合 MuMu12 网关定位与 StepFeeder 动态摇晃即可稳定运行。".to_string(),
            verify_keywords: vec![
                "人脸识别".to_string(),
                "验证".to_string(),
            ],
            builtin: true,
        },
    ]
}

pub struct AppProfileStore {
    custom_path: PathBuf,
    lock: Mutex<()>,
}

impl AppProfileStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            custom_path: config_dir.join("custom_apps.json"),
            lock: Mutex::new(()),
        }
    }

    pub fn list_all(&self) -> Vec<RunningAppProfile> {
        let mut all = builtin_app_profiles();
        all.extend(self.read_custom());
        all
    }

    pub fn find_or_default(&self, id: &str) -> RunningAppProfile {
        let all = self.list_all();
        all.iter()
            .find(|p| p.id == id)
            .cloned()
            .unwrap_or_else(|| all.into_iter().next().expect("at least one builtin profile"))
    }

    fn read_custom(&self) -> Vec<RunningAppProfile> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(raw) = fs::read_to_string(&self.custom_path) else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<RunningAppProfile>>(raw.trim_start_matches('\u{feff}'))
            .unwrap_or_default()
            .into_iter()
            .map(|mut p| {
                p.builtin = false;
                p
            })
            .collect()
    }

    pub fn upsert_custom(&self, input: CustomAppInput) -> Result<RunningAppProfile, String> {
        let name = input.name.trim();
        let pkg = input.package_name.trim();
        if name.is_empty() {
            return Err("应用名称不能为空".to_string());
        }
        if pkg.is_empty() || !pkg.contains('.') || pkg.chars().any(|c| c.is_whitespace()) {
            return Err("请输入合法的 Android 包名（例如 com.example.campusrun）".to_string());
        }

        let clean_slug: String = pkg
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect();
        let id = input
            .id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.starts_with("custom_"))
            .unwrap_or_else(|| format!("custom_{clean_slug}"));

        let min_p = input.recommended_min_pace_min.unwrap_or(5.20).clamp(3.5, 10.3);
        let max_p = input.recommended_max_pace_min.unwrap_or(7.00).clamp((min_p + 0.2).min(10.5), 10.5);
        let ratio = input.shake_ratio.unwrap_or(0.45).clamp(0.28, 0.85);
        let keywords: Vec<String> = input
            .verify_keywords
            .unwrap_or_else(|| vec!["人脸验证".to_string(), "滑块验证".to_string(), "安全验证".to_string()])
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let profile = RunningAppProfile {
            id: id.clone(),
            name: name.to_string(),
            package_name: pkg.to_string(),
            vendor: "自定义高校体育客户端".to_string(),
            recommended_version: "Android 12 非 Root 环境".to_string(),
            cadence_model: input.cadence_model.unwrap_or(CadenceModel::StrideDominant),
            shake_ratio: ratio,
            recommended_min_pace_min: min_p,
            recommended_max_pace_min: max_p,
            strict_emulator_check: true,
            checks_dev_options: true,
            checks_hook_maps: true,
            anti_cheat_tags: vec![
                "通用硬件指纹伪装检查".to_string(),
                "自定义包名与传感器联动".to_string(),
                "自定义弹窗关键词急停".to_string(),
            ],
            anti_cheat_summary: format!("自定义适配包名 {pkg}，复用 MuMu12 宿主 HAL 定位、步频自相关注入与离线 OCR 守卫。"),
            verify_keywords: keywords,
            builtin: false,
        };

        let mut list = self.read_custom();
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = list.iter().position(|p| p.id == id || p.package_name == pkg) {
            list[pos] = profile.clone();
        } else {
            list.push(profile.clone());
        }
        if let Some(parent) = self.custom_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
        fs::write(&self.custom_path, json.as_bytes()).map_err(|e| format!("保存自定义应用失败: {e}"))?;
        Ok(profile)
    }

    pub fn remove_custom(&self, id: &str) -> Result<bool, String> {
        let target = id.trim();
        let list = self.read_custom();
        let prev = list.len();
        let kept: Vec<RunningAppProfile> = list.into_iter().filter(|p| p.id != target).collect();
        if kept.len() == prev {
            return Ok(false);
        }
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let json = serde_json::to_string_pretty(&kept).map_err(|e| e.to_string())?;
        fs::write(&self.custom_path, json.as_bytes()).map_err(|e| format!("更新自定义应用失败: {e}"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_profiles_cover_8_apps_and_cadence_models_behave_realistically() {
        let builtins = builtin_app_profiles();
        assert_eq!(builtins.len(), 8);
        assert!(builtins.iter().any(|p| p.package_name == "com.zjwh.android_wh_physicalfitness"));
        assert!(builtins.iter().any(|p| p.package_name == "com.huachenjie.shandong_school"));
        assert!(builtins.iter().any(|p| p.package_name == "com.lptiyu.tanke"));

        // At 6'40"/km (2.5 m/s), StrideDominant gives ~145.6 spm (stride ~1.03m), lower than 5'30"/km (3.03 m/s -> ~169.2 spm)
        let slow_spm = CadenceModel::StrideDominant.compute_spm(2.5);
        let fast_spm = CadenceModel::StrideDominant.compute_spm(3.03);
        assert!((142.0..=150.0).contains(&slow_spm));
        assert!((166.0..=173.0).contains(&fast_spm));
        assert!(fast_spm - slow_spm > 20.0);
    }

    #[test]
    fn custom_app_store_crud_and_validation() {
        let tmp = std::env::temp_dir().join(format!("srk_apps_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let store = AppProfileStore::new(&tmp);
        assert!(store
            .upsert_custom(CustomAppInput {
                id: None,
                name: "BadPkg".to_string(),
                package_name: "not_a_package".to_string(),
                cadence_model: None,
                shake_ratio: None,
                recommended_min_pace_min: None,
                recommended_max_pace_min: None,
                verify_keywords: None,
            })
            .is_err());

        let created = store
            .upsert_custom(CustomAppInput {
                id: None,
                name: "某校智慧体育".to_string(),
                package_name: "edu.univ.smartpe".to_string(),
                cadence_model: Some(CadenceModel::StrideDominant),
                shake_ratio: Some(0.44),
                recommended_min_pace_min: Some(5.3),
                recommended_max_pace_min: Some(7.1),
                verify_keywords: Some(vec!["人脸核验".to_string()]),
            })
            .expect("create custom app");
        assert!(created.id.starts_with("custom_"));
        assert_eq!(store.list_all().len(), 9);
        assert!(store.remove_custom(&created.id).unwrap());
        assert_eq!(store.list_all().len(), 8);
        let _ = fs::remove_dir_all(&tmp);
    }
}
