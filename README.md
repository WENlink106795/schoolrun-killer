# SchoolRun Killer · Sotto

<p align="center">
  <strong>基于 Rust + Tauri v2 + Sotto Fluent UI 重构的零 Python 依赖通用高校校园跑桌面工作台（MuMu 模拟器 12 · Android 12）</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2021_Edition-DEA584?logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Tauri-v2_Native-24C8DB?logo=tauri&logoColor=white" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/Android_Target-MuMu12_(Android_12)-3DDC84?logo=android&logoColor=white" alt="MuMu12 Android 12" />
  <img src="https://img.shields.io/badge/Apps-8_Built--in_+_Custom-4F8DF7" alt="Multi-App" />
  <img src="https://img.shields.io/badge/Python_Dependency-0%25-success" alt="Zero Python" />
  <img src="https://img.shields.io/badge/License-MIT-blue" alt="MIT License" />
</p>

> [!WARNING]
> **合规与免责声明**：本项目仅用于 **Rust / Tauri v2 跨端桌面架构、地理空间路网吸附算法、人体步态动力学建模以及 Android 反模拟器风控原理** 的学习与安全研究。请勿将本工具用于违反所在高校规章制度或体育考核纪律的用途，一切使用行为及后果由使用者本人承担。

---

## 项目简介

**SchoolRun Killer** 是在 [`lepao-killer`](https://github.com/WENlink106795/lepao-killer) 原生 Rust 引擎基础上演进而来的**通用多软件高校校园跑研究与路线规划平台**。

无需安装 Python、ADB 环境或任何安卓端 Root / Xposed / 虚拟定位外挂——双击单文件 `SchoolRunKiller.exe` 即可运行。软件严格锁定 **MuMu 模拟器 12（Android 12 非 Root 实例）**，从 Windows 宿主机侧通过底层接口直接注入 WGS-84/GCJ-02/BD-09 坐标与随速耦合的物理加速度计摇晃脉冲，原生适配 **8 款主流校园跑软件**，并支持通过 ADB 扫描包名**自由添加任意自定义高校体育客户端**。

![SchoolRun Killer Sotto 工作台预览](docs/screenshots/workbench-beijing.png)

---

## 核心特性

### 1. 通用多软件档案引擎（8 款内置 + 无限自定义）
- **标题栏与右栏一键切换**：内置 **运动世界校园、步道乐跑、闪动校园 / Pro、乐健体育、体适能 / 阳光体育、阳光长跑 / 爱跑、悦跑圈（高校版）、云运动** 8 套独立参数档案。
- **自定义软件与模拟器包名扫描**：针对各高校自研体育 App，可在「软件与反检测」面板点击 **「扫描包名」** 直接读取 MuMu12 已安装应用，自定义配置步态拟合模型、推荐配速区间与弹窗急停关键词（持久化于 `~/.config/schoolrun-killer/custom_apps.json`）。
- **一键唤起客户端**：选定目标软件后可直接从工作台唤起模拟器内对应 App，无需反复切屏查找。

### 2. 主流校园跑反模拟器风控分析与底层对策
结合开源社区对各高校体育客户端的逆向分析结论，不同软件的反作弊手段主要集中在以下 5 个维度，SchoolRun Killer 均在宿主层给出了针对性工程对策：

| 目标校园跑软件 | Android 包名 | 核心反模拟器 / 反作弊检测点 | 本项目宿主层对策（MuMu12 Android 12） |
| :--- | :--- | :--- | :--- |
| **运动世界校园** | `com.zjwh.android_wh_physicalfitness` | `emulator.c` 扫描 `qemu/ranchu/vbox` 与基带；严查**步幅比（距离÷步数）**与 **10 秒分桶步数一阶自相关性**；扫 `/proc/self/maps` Hook 与开发者选项 | 非 Root + 真机机型预设；启用**步幅主导模型 `34.4 + 44.5v`** + **AR(1) 自相关步频抖动** + 一键隐藏开发者选项 |
| **步道乐跑** | `com.lptiyu.tanke` | `v4.3.3+` 强化模拟器环境闪退；严查 `su` / `MockProvider`；跑步中途随机弹出**人脸活体抽查**；核验加速度计与 GPS 联动 | 锁定 `v4.3.1 (231)` + 防自动更新封锁；宿主 HAL 定位零 `MockLocation` 暴露；WinRT 离线 OCR 毫秒级识脸急停保断点 |
| **闪动校园 / Pro** | `com.huachenjie.shandong_school` | **滑块人机验证码**拦截；`SensorEvent` 连续动态步频核查；校区电子围栏越界判定；扫描已安装的 LSPosed / FakeLocation 包名 | 纯净无外挂包环境（内置第 6 项高危包体检）；**高频线性步态 `128 + 5km/h`**；离线 OCR 扩展识别滑块验证码即时停摇 |
| **乐健体育** | `com.legym.app` | 绝对直线折线轨迹异常判定；有效里程与总步数步幅核验；安卓系统 `ALLOW_MOCK_LOCATION` 标志位检查 | 双层 OSM 路网自动吸附 + **避免轨迹平直微摆** + 4 层拟人随机配速 + 宿主底层网关定位 |
| **体适能 / 阳光体育** | `com.bxkj.student` | 途经必达点打卡与眨眼/张嘴人脸抽检；`Build.MODEL` 模拟器黑名单过滤；计步传感器硬件存在性校验 | Android 12 传感器服务体检 + 真机型号伪装 + 离线视觉守卫捕获核验弹窗自动冻结步频 |
| **阳光长跑 / 爱跑** | `com.aipao.hanmoveschool` | 严格绑定设备 `IMEI / Android_ID`；瞬时超速硬红线（`< 3'30"/km` 直接判定作弊）；里程步数耦合核验 | 固定单一 Android 12 实例不重置指纹；硬性速度安全钳位 `[3'30", 10'30"]` + **中途改线零瞬移平滑步行归队** |
| **悦跑圈（高校版）** | `co.runner.app` | 高精度步频连续曲线分析；GPS 折返与弯道加速度突变分析；`MockProvider` 与传感器时间戳一致性 | **`0.45 m/s²` 加速度斜率限幅** + **`> 28°` 急弯提前降速** + AR(1) 步态脉冲时间间隔平滑过渡 |
| **云运动** | `com.yunyundong.app` | 打卡点半径驻留时长判定；常规虚拟定位标志位与计步传感器联动校验 | 宿主层定位与 StepFeeder 动态摇晃同步输出，支持摇杆随时微调驻留 |

### 3. MuMu12 (Android 12) 10 项反检测体检与一键伪装加固
- **10 项深度自检**：覆盖 Android 12 实例锁、1080×1920 竖屏比例、目标客户端安装状态、ROOT/`ro.debuggable`、系统 `Mock Location` 零暴露、**Xposed/LSPosed/Magisk/FakeLocation 残留包扫描**、`Build.*` 与 `/dev/socket/qemud` 硬件指纹、**开发者选项开关风险**、加速度计传感器与定位服务开关。
- **一键伪装加固**：一键向 MuMu12 写入非 Root、只读系统盘、手机竖屏锁定策略，并通过 ADB 自动清理 `mock_location=0`、隐藏 `development_settings_enabled=0`、开启高精度定位服务。

### 4. 全国省-市-区三级选区、多源地名检索与双层道路吸附
- **零隐私中性默认**：开箱默认定位北京中心参考坐标，绝不硬编码任何高校预设，保护使用者隐私。
- **全国行政区逐级缩放**：内置 **35 个省级、373 个地市、3,341 个区县** 离线坐标库，支持 `省份 → 城市 → 区县` 逐级平滑飞跃，断网亦可 0ms 秒搜全国区县。
- **代理自适应在线检索**：自动读取 Windows 注册表系统代理配置，串联 **离线索引 → 高德 POI（可选）→ ArcGIS 免费全球地理编码 → OSM Nominatim**。
- **双层道路吸附 + 零瞬移断点续跑**：支持 OSM 校园步道/道路拓扑自动贴合与绕路虚线告警；暂停或遇验证急停后，即便修改了后续路线，点击「继续沿路巡航」也会**从当前原地按拟人步速平滑走回新轨迹**，绝不瞬移回起点。

### 5. 双步频耦合模型 + 4 层拟人随机配速
- **双步频动力学模型**：
  - **步幅主导拟合 (`spm = 34.4 + 44.5 × v`)**：慢速配速时自动降低步频以维持真实人类步幅（`0.85m ~ 1.15m`），专为严查 `距离 ÷ 步数` 的客户端设计。
  - **高频线性步态 (`spm = 128 + 5 × km/h`)**：维持 `165 ~ 185 spm` 高响应步频，并按 `shake_ratio (≈0.45)` 映射为 MuMu 摇晃周期，彻底告别固定死板步频。
- **4 层速度演化**：单次基准配速抽样 + 200~400m 余弦呼吸起伏 + `>28°` 弯道提前减速 + AR(1) 自回归微抖动与 `0.45 m/s²` 加速度限幅。

---

## 快速开始

### 方式 A：直接运行便携版（推荐）
1. 前往 [Releases](https://github.com/WENlink106795/schoolrun-killer/releases) 下载最新 `schoolrun-killer-v1.0.2-win64-portable.zip` 并解压。
2. 准备 **MuMu 模拟器 12（Android 12）**：
   - 可直接在 `SchoolRunKiller.exe` 的「软件与反检测 (`Ctrl+3`)」面板点击 **「一键配 MuMu12」**——若本机尚未安装模拟器，程序会自动联网拉取网易官方 64 位 Android 12 离线完整包并请求 Windows UAC 管理员权限完成静默部署与 1080×1920 竖屏非 Root 锁定；
   - 在模拟器「设置 → 机型」中选择任意主流手机品牌预设。
3. 安装目标校园跑客户端：
   - 若目标软件为 **步道乐跑**，无需手动到处找历史安装包：直接在面板点击 **「联网下载并安装步道乐跑 v4.3.1」**，程序将自动从国内直连加速源/系统代理通道拉取官方 `v4.3.1 (versionCode=231)`、严格校验 SHA-256 签名完整性并自动推入模拟器锁定防更新；
   - 其他校园跑软件直接在模拟器内安装官方客户端即可。
4. 双击运行 **`SchoolRunKiller.exe`**：
   - 在顶部标题栏选择你的**目标校园跑软件**（或切到 `软件与反检测` 添加自定义包名）；
   - 点击右栏 **「一键伪装加固」** 与 **「10项反检测体检」** 确认绿灯通过；
   - 在左栏通过 **GPS 定位 / 省市区选区 / 搜索学校名** 找到操场或校园道路，确定起点并在画布左键点选路线；
   - 在模拟器 App 内点击开始跑步，同时点击本软件 **「开始沿路巡航」** 即可。

> 无模拟器体验：点击顶部 **「仿真模式」**，无需安装 MuMu 即可在本地 1x/5x/10x 倍速演练路线规划、随机配速曲线、虚拟 CP 打卡与弹窗急停断点重续。

### 方式 B：命令行诊断模式
```powershell
# 查看命令行帮助与版本
.\SchoolRunKiller.exe --help
.\SchoolRunKiller.exe --version

# 运行非 GUI 烟雾自检
.\SchoolRunKiller.exe --smoke-test

# 运行 11 场景离线配速与打卡仿真测试套件
.\SchoolRunKiller.exe --sim

# 执行 MuMu12 Android 12 反模拟器 10 项体检
.\SchoolRunKiller.exe --check
```

---

## 从源码构建

### 环境要求
- Windows 10 / 11 x64（自带 WebView2 Runtime）
- Node.js 20+ 与 npm
- Rust 1.77+ (`x86_64-pc-windows-msvc`)

### 编译步骤
```powershell
# 1. 安装前端依赖并构建 Sotto Fluent 静态资源
npm install
npm run build

# 2. 运行全部 Rust 单元测试
cargo test --manifest-path src-tauri/Cargo.toml

# 3. 构建原生独立 Release 可执行文件
cargo build --release --manifest-path src-tauri/Cargo.toml
```

---

## 致谢与参考

- 早期模拟器控制与校园跑自动化思路启发自 [wmuj/budao-lepao](https://github.com/wmuj/budao-lepao)（MIT License）。
- 步幅主导步频耦合公式与一阶自相关步态建模参考了开源社区对高校体育客户端步态风控的公开研究（如 `pace-forge` 等项目）。
- 路网与地理编码数据由 OpenStreetMap 贡献者及 ArcGIS / 高德开放接口提供。

## 开源许可

本项目基于 [MIT License](LICENSE) 开源发布。
