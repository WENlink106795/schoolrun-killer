import { useEffect, useRef, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  Activity,
  Copy,
  FlaskConical,
  HelpCircle,
  Minus,
  Moon,
  Palette,
  RefreshCw,
  Smartphone,
  Square,
  Sun,
  X,
} from 'lucide-react';
import { isTauriRuntime } from '../api';
import type { AccentId, ColorMode, MumuStatus, NavTab, RunningAppProfile } from '../types';

export const ACCENT_PRESETS: Array<{ id: AccentId; label: string; color: string }> = [
  { id: 'fog-blue', label: '雾蓝', color: '#4f8df7' },
  { id: 'twilight-purple', label: '暮紫', color: '#8b7cf6' },
  { id: 'celadon', label: '青碧', color: '#2fb8a6' },
  { id: 'amber', label: '琥珀', color: '#e9a23b' },
  { id: 'sakura', label: '绯樱', color: '#ef7d8d' },
  { id: 'moss', label: '苔绿', color: '#6aa86b' },
  { id: 'terracotta', label: '陶红', color: '#d2694f' },
  { id: 'graphite', label: '岩灰', color: '#8fa3b0' },
];

const NAV_LABELS: Record<NavTab, string> = {
  plan: '路线规划',
  run: '摇杆巡航',
  system: '软件与反检测',
};

interface TitleBarProps {
  campusName: string;
  activeTab: NavTab;
  appProfiles: RunningAppProfile[];
  activeApp: RunningAppProfile;
  mumu: MumuStatus;
  simMode: boolean;
  accent: AccentId;
  colorMode: ColorMode;
  reconnecting: boolean;
  onSelectApp: (appId: string) => void;
  onOpenCustomApp: () => void;
  onToggleSimMode: () => void;
  onChangeAccent: (accent: AccentId) => void;
  onToggleColorMode: () => void;
  onReconnect: () => void;
  onOpenGuide: () => void;
}

export function TitleBar({
  campusName,
  activeTab,
  appProfiles,
  activeApp,
  mumu,
  simMode,
  accent,
  colorMode,
  reconnecting,
  onSelectApp,
  onOpenCustomApp,
  onToggleSimMode,
  onChangeAccent,
  onToggleColorMode,
  onReconnect,
  onOpenGuide,
}: TitleBarProps) {
  const [maximized, setMaximized] = useState(false);
  const [accentOpen, setAccentOpen] = useState(false);
  const popoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    try {
      const win = getCurrentWindow();
      void win.isMaximized().then(setMaximized).catch(() => undefined);
      void win
        .onResized(() => {
          void win.isMaximized().then(setMaximized).catch(() => undefined);
        })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => undefined);
    } catch {
      // Browser preview
    }
    return () => {
      if (unlisten) unlisten();
    };
  }, []);

  useEffect(() => {
    if (!accentOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        setAccentOpen(false);
      }
    };
    window.addEventListener('mousedown', onDocClick);
    return () => window.removeEventListener('mousedown', onDocClick);
  }, [accentOpen]);

  const currentAccent = ACCENT_PRESETS.find((a) => a.id === accent) ?? ACCENT_PRESETS[0];

  const statusTone = simMode
    ? 'is-accent'
    : mumu.connected
      ? 'is-success'
      : 'is-warn';
  const statusText = simMode
    ? '仿真演练'
    : mumu.connected
      ? `已连接 Android ${mumu.androidVersion || '12'}`
      : '离线模式';

  const handleMinimize = () => {
    if (!isTauriRuntime()) return;
    void getCurrentWindow().minimize().catch(() => undefined);
  };
  const handleToggleMaximize = () => {
    if (!isTauriRuntime()) return;
    void getCurrentWindow().toggleMaximize().catch(() => undefined);
  };
  const handleClose = () => {
    if (!isTauriRuntime()) return;
    void getCurrentWindow().close().catch(() => undefined);
  };

  return (
    <header className="app-titlebar" data-tauri-drag-region>
      <div className="titlebar-left" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region>
          <span className="brand-mark" data-tauri-drag-region>
            <Activity size={14} strokeWidth={2.3} />
          </span>
          <span className="brand-word" data-tauri-drag-region>
            SchoolRun Killer<span className="brand-cn">· Sotto</span>
          </span>
        </div>
        <span className="titlebar-divider" />
        <div className="titlebar-crumbs" data-tauri-drag-region>
          <span className="crumbs-campus" title={campusName}>
            {campusName}
          </span>
          <span>·</span>
          <span className="crumbs-view">{NAV_LABELS[activeTab]}</span>
        </div>
      </div>

      <div className="titlebar-actions">
        <div
          className="titlebar-app-pill"
          data-tip-title={`目标校园跑客户端：${activeApp.name}`}
          data-tip={`包名：${activeApp.packageName}\n切换不同软件会自动同步其专属步幅-步频拟合模型与反模拟器风控检测策略。`}
        >
          <Smartphone size={12} className="titlebar-app-icon" />
          <select
            className="titlebar-app-select"
            aria-label="切换目标校园跑软件"
            value={activeApp.id}
            onChange={(e) => {
              const val = e.target.value;
              if (val === '__add_custom__') {
                onOpenCustomApp();
              } else {
                onSelectApp(val);
              }
            }}
          >
            {appProfiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
            <option value="__add_custom__">+ 添加自定义软件…</option>
          </select>
        </div>

        <span
          className={`status-pill ${statusTone}`}
          data-tip-title="模拟器连接状态"
          data-tip={`${mumu.message}\n提示：若已启动 MuMu12 但显示离线，点右侧「重连」自动发现 ADB 端口。`}
        >
          <span className="pill-dot" />
          {statusText}
        </span>

        <button
          type="button"
          className={`status-pill is-clickable ${simMode ? 'is-accent' : ''}`}
          onClick={onToggleSimMode}
          data-tip-title="离线仿真演练模式"
          data-tip="无需安装或启动 MuMu 模拟器，即可在本地以 1x / 5x / 10x 倍速演练路线规划、拟人配速波动与弹窗急停续跑。"
        >
          <FlaskConical size={12} />
          仿真模式
        </button>

        <button
          type="button"
          className="status-pill is-clickable"
          onClick={onOpenGuide}
          data-tip-title="操作指南与快捷提示"
          data-tip="打开四步上手教程、画布鼠标手势、全局快捷键与防闪退说明；也可在此开关「悬浮注释时自动隐藏鼠标指针」。"
          data-tip-kbd="F1"
        >
          <HelpCircle size={12} />
          操作提示
        </button>

        <div className="accent-picker-wrap" ref={popoverRef}>
          <button
            type="button"
            className="accent-trigger"
            onClick={() => setAccentOpen((v) => !v)}
            data-tip-title="Sotto 8 色主题强调色"
            data-tip="切换界面按钮、路线高亮与配速曲线的主题强调色。"
          >
            <span className="accent-swatch-dot" />
            <Palette size={12} />
            <span>{currentAccent.label}</span>
          </button>
          {accentOpen && (
            <div className="accent-popover">
              <div className="accent-grid">
                {ACCENT_PRESETS.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={`accent-option ${item.id === accent ? 'is-active' : ''}`}
                    onClick={() => {
                      onChangeAccent(item.id);
                      setAccentOpen(false);
                    }}
                  >
                    <span className="accent-dot" style={{ background: item.color }} />
                    <span>{item.label}</span>
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>

        <button
          type="button"
          className="icon-btn"
          onClick={onToggleColorMode}
          data-tip-title={colorMode === 'dark' ? '切换为浅色外观' : '切换为深色外观'}
          data-tip="一键切换 Sotto Fluent 深色夜跑护眼主题与明亮日间主题。"
          aria-label="切换深浅主题"
        >
          {colorMode === 'dark' ? <Sun size={14} /> : <Moon size={14} />}
        </button>

        <button
          type="button"
          className="btn btn-secondary btn-xs"
          onClick={onReconnect}
          disabled={reconnecting}
          data-tip-title="重连 MuMu12 模拟器"
          data-tip="自动扫描本机已启动的 MuMu12 (Android 12) 实例并重新连接 ADB。"
        >
          <RefreshCw size={12} className={reconnecting ? 'spin' : ''} />
          重连
        </button>
      </div>

      <div className="window-controls">
        <button
          type="button"
          className="window-control"
          aria-label="最小化"
          title="最小化"
          onClick={handleMinimize}
        >
          <Minus size={14} />
        </button>
        <button
          type="button"
          className="window-control"
          aria-label={maximized ? '还原窗口' : '最大化'}
          title={maximized ? '还原窗口' : '最大化'}
          onClick={handleToggleMaximize}
        >
          {maximized ? <Copy size={12} /> : <Square size={11} />}
        </button>
        <button
          type="button"
          className="window-control close"
          aria-label="关闭"
          title="关闭"
          onClick={handleClose}
        >
          <X size={14} />
        </button>
      </div>
    </header>
  );
}
