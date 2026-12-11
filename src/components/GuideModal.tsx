import { useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Compass,
  Download,
  FlaskConical,
  HelpCircle,
  Keyboard,
  Loader2,
  MousePointer,
  Play,
  Route,
  ShieldCheck,
  Wrench,
  X,
} from 'lucide-react';
import type { LogEntry } from '../types';

type GuideSection = 'quickstart' | 'gestures' | 'faq';

interface GuideModalProps {
  open: boolean;
  appName?: string;
  multiApp?: boolean;
  hideCursorOnTip: boolean;
  onToggleHideCursorOnTip: (next: boolean) => void;
  onClose: () => void;
  onEnableSimDemo: () => void;
  onJumpToSystemTab: () => void;
}

export function GuideModal({
  open,
  appName = 'Lepao Killer',
  multiApp = false,
  hideCursorOnTip,
  onToggleHideCursorOnTip,
  onClose,
  onEnableSimDemo,
  onJumpToSystemTab,
}: GuideModalProps) {
  const [section, setSection] = useState<GuideSection>('quickstart');

  if (!open) return null;

  return (
    <div className="modal-overlay" onClick={onClose}>
      <div
        className="modal modal-wide"
        role="dialog"
        aria-modal="true"
        aria-label="操作指南与快捷提示"
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <HelpCircle size={17} style={{ color: 'var(--accent)' }} />
            <span className="modal-title">{appName} · 快速上手与操作提示</span>
            <span className="kbd-badge">F1</span>
          </div>
          <button
            type="button"
            className="icon-btn"
            onClick={onClose}
            data-tip-title="关闭提示弹窗"
            data-tip="随时可点击顶部标题栏「? 操作提示」或按 F1 重新打开本指南"
            data-tip-kbd="Esc"
          >
            <X size={14} />
          </button>
        </div>

        <div className="segmented">
          <button
            type="button"
            className={`segmented-item ${section === 'quickstart' ? 'is-active' : ''}`}
            onClick={() => setSection('quickstart')}
          >
            <Compass size={12} />
            30 秒四步上手
          </button>
          <button
            type="button"
            className={`segmented-item ${section === 'gestures' ? 'is-active' : ''}`}
            onClick={() => setSection('gestures')}
          >
            <Keyboard size={12} />
            地图手势与快捷键
          </button>
          <button
            type="button"
            className={`segmented-item ${section === 'faq' ? 'is-active' : ''}`}
            onClick={() => setSection('faq')}
          >
            <ShieldCheck size={12} />
            模拟器与防闪退贴士
          </button>
        </div>

        {section === 'quickstart' && (
          <div className="guide-step-list">
            <div className="guide-step-card">
              <span className="guide-step-num">1</span>
              <div>
                <div className="guide-step-title">定位你的学校并设置起跑点</div>
                <div className="guide-step-desc">
                  在左栏「定位与选区」可一键 <b>GPS 定位</b>，或通过 <b>省 → 市 → 区/县</b> 三级下拉逐级缩放到学校附近再搜索校名；在地图任意位置点<b>鼠标右键 → 设为起跑点并瞬移到此</b>即可锁定起点。
                </div>
              </div>
            </div>

            <div className="guide-step-card">
              <span className="guide-step-num">2</span>
              <div>
                <div className="guide-step-title">左键点选画路线（自动贴合校园道路）</div>
                <div className="guide-step-desc">
                  在「路线规划」页直接在地图道路上<b>依次左键点击</b>添加控制点（建议先点地图顶栏「刷新路网」缓存本校道路）；按住空白处拖动可自由平移地图，拖动已有点可微调，点击两节点中间的 <b>+</b> 可插点，<b>右键点击控制点</b>直接删除。
                </div>
              </div>
            </div>

            <div className="guide-step-card">
              <span className="guide-step-num">3</span>
              <div>
                <div className="guide-step-title">
                  {multiApp
                    ? '选择目标软件 & 一键自动部署 MuMu12 环境'
                    : '一键全自动下载部署 MuMu12 与步道乐跑 v4.3.1'}
                </div>
                <div className="guide-step-desc">
                  {multiApp ? (
                    <>
                      在顶栏选择你的校园跑软件（内置 8 款 + 支持自定义包名），切到 <b>Ctrl+3</b> 页可点 <b>「一键配 MuMu12」</b>（自动下载官方 64 位 Android 12 离线包并请求管理员静默安装）、<b>「一键伪装加固」</b>，若跑步道乐跑还可直接点<b>「联网下载并安装步道乐跑 v4.3.1」</b>防闪退。
                    </>
                  ) : (
                    <>
                      电脑没装模拟器也无需到处找安装包：切到 <b>设备与配置 (Ctrl+3)</b> 页，点 <b>「一键配 MuMu12」</b> 会自动联网下载官方 64 位 Android 12 完整离线包并弹出管理员授权静默安装；再点 <b>「下载装乐跑 4.3.1」</b> 自动多源下载并校验 SHA-256 安装防闪退锁定版。
                    </>
                  )}
                </div>
              </div>
            </div>

            <div className="guide-step-card">
              <span className="guide-step-num">4</span>
              <div>
                <div className="guide-step-title">开始巡航、Space 急停改线与零瞬移断点续跑</div>
                <div className="guide-step-desc">
                  在模拟器 App 内点开始跑步后，点击右栏 <b>「开始沿路巡航」</b>。途中遇人脸验证弹窗或临时封路时按 <b>Space 紧急停止</b>，可直接在地图上拖动/修改控制点，随后点 <b>「继续沿路巡航」</b>——跑者将沿绿色虚线从当前位置平滑归队，<b>绝不瞬移回起点或清零里程</b>。
                </div>
              </div>
            </div>
          </div>
        )}

        {section === 'gestures' && (
          <div className="guide-step-list">
            <div style={{ fontSize: '0.71rem', fontWeight: 600, color: 'var(--text-secondary)' }}>
              地图画布鼠标操作
            </div>
            <div className="shortcut-grid">
              <div className="shortcut-row">
                <span>地图道路上点左键</span>
                <span className="kbd-badge">添加控制点</span>
              </div>
              <div className="shortcut-row">
                <span>按住空白地图拖拽</span>
                <span className="kbd-badge">自由平移视野</span>
              </div>
              <div className="shortcut-row">
                <span>按住控制点圆球拖拽</span>
                <span className="kbd-badge">实时挪动改线</span>
              </div>
              <div className="shortcut-row">
                <span>点击线段中点「+」</span>
                <span className="kbd-badge">中间插入节点</span>
              </div>
              <div className="shortcut-row">
                <span>在控制点上点右键</span>
                <span className="kbd-badge">删除该控制点</span>
              </div>
              <div className="shortcut-row">
                <span>在空白地图点右键</span>
                <span className="kbd-badge">设起点 / 存地点</span>
              </div>
            </div>

            <div style={{ fontSize: '0.71rem', fontWeight: 600, color: 'var(--text-secondary)', marginTop: 4 }}>
              全局键盘快捷键
            </div>
            <div className="shortcut-grid">
              <div className="shortcut-row">
                <span>紧急停止并保存断点</span>
                <span className="kbd-badge">Space</span>
              </div>
              <div className="shortcut-row">
                <span>打开/关闭本操作指南</span>
                <span className="kbd-badge">F1</span>
              </div>
              <div className="shortcut-row">
                <span>切换规划 / 巡航 / 设备页</span>
                <span className="kbd-badge">Ctrl + 1/2/3</span>
              </div>
              <div className="shortcut-row">
                <span>撤销 / 重做路线编辑</span>
                <span className="kbd-badge">Ctrl + Z / Y</span>
              </div>
              <div className="shortcut-row">
                <span>巡航页手动摇杆方向</span>
                <span className="kbd-badge">W A S D / 方向键</span>
              </div>
              <div className="shortcut-row">
                <span>取消点选起点/地点模式</span>
                <span className="kbd-badge">Esc</span>
              </div>
            </div>
          </div>
        )}

        {section === 'faq' && (
          <div className="guide-step-list">
            <div className="guide-step-card">
              <span className="guide-step-num">Q1</span>
              <div>
                <div className="guide-step-title">为什么点击「一键配 MuMu12」会弹出 Windows 授权框？</div>
                <div className="guide-step-desc">
                  网易 MuMu 模拟器安装程序必须具备 Windows 管理员权限（UAC）才能写入虚拟网卡与显卡加速驱动。请在弹出的系统框点击<b>「是」</b>，安装完成后程序会自动关闭 ROOT、设置 1080×1920 竖屏并连上 ADB。
                </div>
              </div>
            </div>

            <div className="guide-step-card">
              <span className="guide-step-num">Q2</span>
              <div>
                <div className="guide-step-title">为什么应用商店自己下载的步道乐跑打开会闪退？</div>
                <div className="guide-step-desc">
                  应用宝等商店目前分发的新版（4.3.3+）加强了模拟器拦截。请直接使用软件内置的<b>「下载装乐跑 4.3.1」</b>按钮，它会自动联网拉取并严格校验 SHA-256 签名的 <b>v4.3.1 (231)</b> 官方历史稳定版，如已误装新版还会自动卸载降级并锁定防更新。
                </div>
              </div>
            </div>

            <div className="guide-step-card">
              <span className="guide-step-num">Q3</span>
              <div>
                <div className="guide-step-title">某一段道路吸附绕了远路（出现橙黄色虚线）怎么办？</div>
                <div className="guide-step-desc">
                  可先点地图顶栏<b>「刷新路网」</b>补全最新校园小路；若校园内部连廊无公开路网，可在左栏最下方「控制点清单」里点击该点右侧的链接图标，将该段单独切换为<b>「直线」</b>即可。
                </div>
              </div>
            </div>
          </div>
        )}

        <div
          className="toggle-row"
          style={{
            padding: '8px 10px',
            borderRadius: 'var(--radius-sm)',
            border: '1px solid var(--border-subtle)',
            background: 'var(--bg-input)',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <MousePointer size={14} style={{ color: 'var(--accent)', flexShrink: 0 }} />
            <div>
              <div className="toggle-label">指针悬浮显示注释时自动隐藏鼠标指针</div>
              <div className="toggle-desc">悬停按钮浮现操作注释时临时隐去鼠标箭头防止遮挡文字，微移鼠标立即恢复</div>
            </div>
          </div>
          <button
            type="button"
            role="switch"
            className="switch"
            aria-checked={hideCursorOnTip}
            onClick={() => onToggleHideCursorOnTip(!hideCursorOnTip)}
          />
        </div>

        <div className="modal-actions" style={{ justifyContent: 'space-between' }}>
          <div style={{ display: 'flex', gap: 6 }}>
            <button
              type="button"
              className="btn btn-soft btn-sm"
              onClick={() => {
                onEnableSimDemo();
                onClose();
              }}
            >
              <FlaskConical size={13} />
              开启仿真模式试跑
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => {
                onJumpToSystemTab();
                onClose();
              }}
            >
              <Wrench size={13} />
              去配模拟器 / 装软件
            </button>
          </div>
          <button type="button" className="btn btn-primary btn-sm" onClick={onClose}>
            我知道了，开始使用
          </button>
        </div>
      </div>
    </div>
  );
}

export type ContextualPromptKind =
  | { kind: 'empty-route' }
  | { kind: 'offline-cruise'; restart: boolean }
  | {
      kind: 'provision';
      target: 'mumu12' | 'lepao';
      status: 'running' | 'ok' | 'error';
      summary?: string;
    };

interface ContextualPromptModalProps {
  prompt: ContextualPromptKind | null;
  logs: LogEntry[];
  onClose: () => void;
  onLoadStadium6: () => void;
  onFocusPlanTab: () => void;
  onStartSimCruise: (restart: boolean) => void;
  onForceOfflineCruise: (restart: boolean) => void;
  onJumpToSystemTab: () => void;
}

export function ContextualPromptModal({
  prompt,
  logs,
  onClose,
  onLoadStadium6,
  onFocusPlanTab,
  onStartSimCruise,
  onForceOfflineCruise,
  onJumpToSystemTab,
}: ContextualPromptModalProps) {
  if (!prompt) return null;

  if (prompt.kind === 'empty-route') {
    return (
      <div className="modal-overlay" onClick={onClose}>
        <div className="modal" role="dialog" aria-modal="true" onClick={(e) => e.stopPropagation()}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Route size={17} style={{ color: 'var(--accent)' }} />
            <span className="modal-title">操作提示：请先规划跑步路线</span>
          </div>
          <p className="modal-desc">
            当前地图上还没有足够的路线控制点（至少需要 <b>2 个点</b> 才能生成巡航轨迹）。你可以任选一种方式快速建线：
          </p>
          <div className="guide-step-list" style={{ maxHeight: 220 }}>
            <div className="guide-step-card">
              <span className="guide-step-num">A</span>
              <div className="guide-step-desc">
                <b>地图左键画线</b>：关闭本弹窗后，直接在中央地图的校园道路上依次点击鼠标左键，系统会自动连线并贴合道路。
              </div>
            </div>
            <div className="guide-step-card">
              <span className="guide-step-num">B</span>
              <div className="guide-step-desc">
                <b>一键生成操场跑道</b>：点击下方「一键生成 6 点操场」，在当前起点旁自动生成标准 400 米双圈田径场轨迹。
              </div>
            </div>
          </div>
          <div className="modal-actions">
            <button
              type="button"
              className="btn btn-soft btn-sm"
              onClick={() => {
                onLoadStadium6();
                onClose();
              }}
            >
              一键生成 6 点操场
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => {
                onFocusPlanTab();
                onClose();
              }}
            >
              去地图左键点选
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (prompt.kind === 'offline-cruise') {
    return (
      <div className="modal-overlay" onClick={onClose}>
        <div className="modal" role="dialog" aria-modal="true" onClick={(e) => e.stopPropagation()}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <AlertTriangle size={17} style={{ color: 'var(--warning)' }} />
            <span className="modal-title">操作提示：尚未连接 MuMu12 模拟器</span>
          </div>
          <p className="modal-desc">
            当前未检测到已连接的 MuMu12 (Android 12) 模拟器，且未开启「仿真模式」。若直接启动，仅在桌面地图上空跑演示，不会向手机客户端注入 GPS 与步频数据。
          </p>
          <div className="modal-actions" style={{ flexWrap: 'wrap', justifyContent: 'flex-end' }}>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => {
                const r = prompt.restart;
                onClose();
                onForceOfflineCruise(r);
              }}
            >
              仍以离线空跑
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => {
                onClose();
                onJumpToSystemTab();
              }}
            >
              <Wrench size={12} />
              去配模拟器
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => {
                const r = prompt.restart;
                onClose();
                onStartSimCruise(r);
              }}
            >
              <Play size={12} />
              开启仿真模式试跑
            </button>
          </div>
        </div>
      </div>
    );
  }

  // Provisioning progress & operational guidance modal
  const isMumu = prompt.target === 'mumu12';
  const recentLogs = logs.slice(-10);

  return (
    <div className="modal-overlay" onClick={prompt.status === 'running' ? undefined : onClose}>
      <div className="modal modal-wide" role="dialog" aria-modal="true" onClick={(e) => e.stopPropagation()}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            {prompt.status === 'running' ? (
              <Loader2 size={17} className="spin" style={{ color: 'var(--accent)' }} />
            ) : prompt.status === 'ok' ? (
              <CheckCircle2 size={17} style={{ color: 'var(--success)' }} />
            ) : (
              <AlertTriangle size={17} style={{ color: 'var(--warning)' }} />
            )}
            <span className="modal-title">
              {isMumu
                ? '一键自动下载并配置 MuMu12 (Android 12)'
                : '自动联网下载并安装步道乐跑 v4.3.1 (防闪退锁版)'}
            </span>
          </div>
          <button type="button" className="icon-btn" onClick={onClose}>
            <X size={14} />
          </button>
        </div>

        <div className="callout is-accent">
          <Download size={14} style={{ flexShrink: 0, marginTop: 2 }} />
          <div>
            {isMumu ? (
              <>
                <b>操作须知</b>：若本机未安装 MuMu 模拟器，程序将自动从网易官方拉取 <b>64 位 Android 12 离线完整安装包</b>；下载完成后会弹出 <b>Windows 用户账户控制 (UAC) 授权框</b>，请务必点击<b>「是」</b>，随后程序会自动静默配置 1080×1920 竖屏与非 Root 环境。
              </>
            ) : (
              <>
                <b>操作须知</b>：程序正自动从国内高速镜像 / 系统代理拉取官方历史稳定版 <b>budao-lepao-4.3.1.apk (175.3 MB)</b>，全程强制核验 <b>SHA-256 签名完整性</b>。若模拟器已开机将自动降级/装入并锁定防自动更新；若未开机也会先行校验缓存在本地。
              </>
            )}
          </div>
        </div>

        <div className="provision-log-box">
          {recentLogs.length === 0 ? (
            <span style={{ color: 'var(--text-tertiary)' }}>正在初始化任务通道…</span>
          ) : (
            recentLogs.map((entry) => (
              <div
                key={entry.id}
                style={{
                  color:
                    entry.level === 'error'
                      ? 'var(--danger)'
                      : entry.level === 'warn'
                        ? 'var(--warning)'
                        : entry.level === 'success'
                          ? 'var(--success)'
                          : 'var(--text-secondary)',
                }}
              >
                [{entry.time}] {entry.message}
              </div>
            ))
          )}
        </div>

        {prompt.summary && (
          <div className={`callout ${prompt.status === 'ok' ? 'is-success' : 'is-warn'}`}>
            <span>{prompt.summary}</span>
          </div>
        )}

        <div className="modal-actions">
          {prompt.status === 'running' ? (
            <button type="button" className="btn btn-secondary btn-sm" onClick={onClose}>
              转入后台继续（右下日志可看进度）
            </button>
          ) : (
            <button type="button" className="btn btn-primary btn-sm" onClick={onClose}>
              完成并关闭
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
