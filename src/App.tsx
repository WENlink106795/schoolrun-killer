import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from './api';
import {
  ContextualPromptModal,
  GuideModal,
  type ContextualPromptKind,
} from './components/GuideModal';
import { HoverTipOverlay } from './components/HoverTipOverlay';
import { LeftRail } from './components/LeftRail';
import { MapWorkbench } from './components/MapWorkbench';
import { RightRail } from './components/RightRail';
import { TitleBar } from './components/TitleBar';
import type {
  AccentId,
  AppState,
  CustomAppInput,
  LatLon,
  MapLayerId,
  NavTab,
  PaceConfig,
  PreflightReport,
  RouteState,
  TickState,
  UiPrefs,
} from './types';

function formatErr(err: unknown, fallback = '操作失败'): string {
  if (typeof err === 'string' && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === 'object' && 'message' in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === 'string' && msg.trim()) return msg;
  }
  return fallback;
}

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName.toLowerCase();
  if (tag === 'textarea' || tag === 'select' || target.isContentEditable) return true;
  if (tag === 'input') {
    const type = (target as HTMLInputElement).type.toLowerCase();
    return type !== 'range' && type !== 'checkbox' && type !== 'radio' && type !== 'button';
  }
  return false;
}

export default function App() {
  const [app, setApp] = useState<AppState | null>(null);
  const [initError, setInitError] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<NavTab>('plan');
  const [startConfirmed, setStartConfirmed] = useState(false);
  const [preflight, setPreflight] = useState<PreflightReport | null>(null);
  const [reconnecting, setReconnecting] = useState(false);
  const [locatingGps, setLocatingGps] = useState(false);
  const [pickSpotMode, setPickSpotMode] = useState(false);
  const [pickedSpotPos, setPickedSpotPos] = useState<{ pt: LatLon; seq: number } | null>(null);
  const pickedSpotSeqRef = useRef(0);
  const [toast, setToast] = useState<{
    level: 'success' | 'warn' | 'danger' | 'info';
    message: string;
  } | null>(null);
  const toastTimerRef = useRef<number | undefined>(undefined);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [customAppOpen, setCustomAppOpen] = useState(false);
  const [installedPackages, setInstalledPackages] = useState<string[]>([]);
  const [hideCursorOnTip, setHideCursorOnTip] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem('sotto.hideCursorOnTip') !== '0';
    } catch {
      return true;
    }
  });
  const [guideOpen, setGuideOpen] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem('sotto.guideSeen.sr101') !== '1';
    } catch {
      return false;
    }
  });
  const [contextPrompt, setContextPrompt] = useState<ContextualPromptKind | null>(null);
  const [focusRequest, setFocusRequest] = useState<{
    target: LatLon;
    zoom?: number;
    seq: number;
  } | null>(null);
  const focusSeqRef = useRef(0);
  const wasdSetRef = useRef<Set<string>>(new Set());

  const showToast = useCallback(
    (level: 'success' | 'warn' | 'danger' | 'info', message: string) => {
      setToast({ level, message });
      if (toastTimerRef.current !== undefined) {
        window.clearTimeout(toastTimerRef.current);
      }
      toastTimerRef.current = window.setTimeout(() => {
        setToast(null);
      }, 4500);
    },
    []
  );

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== undefined) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  const requestFocus = useCallback((target: LatLon, zoom?: number) => {
    focusSeqRef.current += 1;
    setFocusRequest({ target, zoom, seq: focusSeqRef.current });
  }, []);

  const runApi = useCallback(
    <T,>(
      promise: Promise<T>,
      fallbackErr: string,
      onSuccess?: (res: T) => void | Promise<void>
    ) => {
      void promise
        .then((res) => onSuccess?.(res))
        .catch((err: unknown) => {
          showToast('warn', formatErr(err, fallbackErr));
        });
    },
    [showToast]
  );

  // Initial load
  useEffect(() => {
    let mounted = true;
    void api
      .get_app_state()
      .then((state) => {
        if (!mounted) return;
        setApp(state);
        const hasResume =
          state.tick.hasCheckpoint ||
          state.tick.distanceKm * 1000 > 5 ||
          Boolean(state.tick.rejoinGuide?.active);
        if (state.route.waypoints.length > 0 || hasResume) {
          setStartConfirmed(true);
        }
        requestFocus(state.startPos);
      })
      .catch((err: unknown) => {
        if (!mounted) return;
        setInitError(formatErr(err, '初始化读取应用状态失败'));
      });
    return () => {
      mounted = false;
    };
  }, [requestFocus]);

  // Apply accent & color mode to <html>
  useEffect(() => {
    if (!app) return;
    const html = document.documentElement;
    html.setAttribute('data-accent', app.uiPrefs.accent);
    html.setAttribute('data-mode', app.uiPrefs.colorMode);
  }, [app?.uiPrefs.accent, app?.uiPrefs.colorMode]);

  // Live tick polling
  useEffect(() => {
    let timer: number | undefined;
    let cancelled = false;
    let inflight = false;

    const poll = async () => {
      if (cancelled || inflight) return;
      inflight = true;
      try {
        const tick = await api.get_tick_state();
        if (!cancelled) {
          setApp((prev) => (prev ? { ...prev, tick } : prev));
        }
      } catch {
        // Ignore transient poll error
      } finally {
        inflight = false;
      }
    };

    const intervalMs = app?.tick.running ? 160 : 380;
    timer = window.setInterval(() => void poll(), intervalMs);
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearInterval(timer);
    };
  }, [app?.tick.running]);

  const applyRoute = useCallback((route: RouteState) => {
    setApp((prev) => (prev ? { ...prev, route } : prev));
  }, []);

  const applyTick = useCallback((tick: TickState) => {
    setApp((prev) => (prev ? { ...prev, tick } : prev));
  }, []);

  const updateUiPrefs = useCallback(
    (next: UiPrefs) => {
      setApp((prev) => (prev ? { ...prev, uiPrefs: next } : prev));
      runApi(api.save_ui_prefs({ prefs: next }), '保存界面偏好失败', (saved) => {
        setApp((prev) => (prev ? { ...prev, uiPrefs: saved } : prev));
      });
    },
    [runApi]
  );

  const handleToggleHideCursorOnTip = useCallback((next: boolean) => {
    setHideCursorOnTip(next);
    try {
      window.localStorage.setItem('sotto.hideCursorOnTip', next ? '1' : '0');
    } catch {
      // Ignore storage error
    }
  }, []);

  const handleCloseGuide = useCallback(() => {
    setGuideOpen(false);
    try {
      window.localStorage.setItem('sotto.guideSeen.sr101', '1');
    } catch {
      // Ignore storage error
    }
  }, []);

  const handleEmergencyStop = useCallback(() => {
    runApi(api.emergency_stop(), '紧急停表失败', (tick) => {
      applyTick(tick);
      if (tick.distanceKm * 1000 > 5 || tick.hasCheckpoint) {
        showToast(
          'info',
          '已紧急停表并锁死当前断点！现在可直接拖动地图控制点改线，点「继续沿路巡航」将原地平滑归队。'
        );
      } else {
        showToast('info', '已紧急停表');
      }
    });
  }, [applyTick, runApi, showToast]);

  // Global keyboard shortcuts (Ctrl+1/2/3, Ctrl+Z/Y, Space emergency stop, WASD in run mode)
  useEffect(() => {
    const computeWasdBearing = (): number | null => {
      const keys = wasdSetRef.current;
      let north = 0;
      let east = 0;
      if (keys.has('w') || keys.has('arrowup')) north += 1;
      if (keys.has('s') || keys.has('arrowdown')) north -= 1;
      if (keys.has('d') || keys.has('arrowright')) east += 1;
      if (keys.has('a') || keys.has('arrowleft')) east -= 1;
      if (north === 0 && east === 0) return null;
      return ((Math.atan2(east, north) * 180) / Math.PI + 360) % 360;
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'F1') {
        e.preventDefault();
        setGuideOpen((v) => !v);
        return;
      }
      if (e.key === 'Escape' && guideOpen) {
        e.preventDefault();
        handleCloseGuide();
        return;
      }
      if (e.ctrlKey && e.key === '1') {
        e.preventDefault();
        setActiveTab('plan');
        return;
      }
      if (e.ctrlKey && e.key === '2') {
        e.preventDefault();
        setActiveTab('run');
        return;
      }
      if (e.ctrlKey && e.key === '3') {
        e.preventDefault();
        setActiveTab('system');
        return;
      }

      if (isEditableTarget(e.target)) return;

      if (e.code === 'Space') {
        e.preventDefault();
        handleEmergencyStop();
        return;
      }

      if (e.ctrlKey && e.key.toLowerCase() === 'z' && !e.shiftKey) {
        e.preventDefault();
        runApi(api.route_undo(), '撤销路线操作失败', applyRoute);
        return;
      }
      if ((e.ctrlKey && e.key.toLowerCase() === 'y') || (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'z')) {
        e.preventDefault();
        runApi(api.route_redo(), '重做路线操作失败', applyRoute);
        return;
      }

      if (activeTab === 'run') {
        const lower = e.key.toLowerCase();
        if (['w', 'a', 's', 'd', 'arrowup', 'arrowdown', 'arrowleft', 'arrowright'].includes(lower)) {
          e.preventDefault();
          wasdSetRef.current.add(lower);
          const b = computeWasdBearing();
          if (b !== null) runApi(api.set_joystick({ bearingDeg: b, strength: 1 }), '摇杆方向控制失败');
        }
      }
    };

    const onKeyUp = (e: KeyboardEvent) => {
      const lower = e.key.toLowerCase();
      if (!wasdSetRef.current.has(lower)) return;
      wasdSetRef.current.delete(lower);
      const b = computeWasdBearing();
      if (b !== null) {
        runApi(api.set_joystick({ bearingDeg: b, strength: 1 }), '摇杆方向控制失败');
      } else {
        runApi(api.stop_joystick(), '停止摇杆失败');
      }
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
    };
  }, [activeTab, applyRoute, guideOpen, handleCloseGuide, handleEmergencyStop, runApi]);

  const handleConfirmStartHere = useCallback(() => {
    if (!app) return;
    const target = app.startPos;
    runApi(
      api.set_start_position({ lat: target.lat, lon: target.lon, moveCurrent: true }),
      '设置起点/传送失败',
      async (nextState) => {
        const tick = await api.teleport_to_start();
        setApp({ ...nextState, tick });
        setStartConfirmed(true);
        requestFocus(tick.currentPos);
      }
    );
  }, [app, requestFocus, runApi]);

  const handleLocateUserGps = useCallback(() => {
    if (locatingGps) return;
    setLocatingGps(true);
    void api
      .locate_user_gps()
      .then((res) => {
        setApp(res.state);
        requestFocus({ lat: res.location.lat, lon: res.location.lon });
        const acc = res.location.accuracyM
          ? ` (±${Math.round(res.location.accuracyM)}m)`
          : '';
        showToast(
          'success',
          `已通过「${res.location.label}」定位至 ${res.location.lat.toFixed(5)}, ${res.location.lon.toFixed(5)}${acc}`
        );
      })
      .catch((err: unknown) => {
        const msg =
          typeof err === 'string'
            ? err
            : err instanceof Error
              ? err.message
              : '自动定位失败，请在地图点选或搜索位置';
        showToast('warn', msg);
      })
      .finally(() => {
        setLocatingGps(false);
      });
  }, [locatingGps, requestFocus, showToast]);

  const hasResumableProgress =
    app !== null &&
    (app.tick.hasCheckpoint ||
      app.tick.distanceKm * 1000 > 5 ||
      Boolean(app.tick.rejoinGuide?.active));

  if (!app) {
    return (
      <div className="app-root" style={{ alignItems: 'center', justifyContent: 'center' }}>
        <div style={{ color: initError ? 'var(--danger, #f87171)' : 'var(--text-secondary)', fontSize: '0.85rem' }}>
          {initError ? `工作台初始化失败：${initError}` : '正在初始化 SchoolRun Killer · Sotto 工作台...'}
        </div>
      </div>
    );
  }

  const handleSelectTargetApp = (appId: string, applyRecommendedPace: boolean) => {
    void api
      .select_target_app({ appId, applyRecommendedPace })
      .then((nextState) => {
        setApp(nextState);
        setPreflight(null);
        showToast(
          'success',
          applyRecommendedPace
            ? `已切换至「${nextState.activeApp.name}」并套用推荐配速`
            : `已切换目标软件为「${nextState.activeApp.name}」`
        );
      })
      .catch((err: unknown) => {
        showToast('warn', typeof err === 'string' ? err : '切换目标软件失败');
      });
  };

  return (
    <div className="app-root">
      <TitleBar
        campusName={app.campus.shortName || app.campus.campusName}
        activeTab={activeTab}
        appProfiles={app.appProfiles}
        activeApp={app.activeApp}
        mumu={app.tick.mumu}
        simMode={app.tick.simMode}
        accent={app.uiPrefs.accent}
        colorMode={app.uiPrefs.colorMode}
        reconnecting={reconnecting}
        onSelectApp={(appId) => handleSelectTargetApp(appId, false)}
        onOpenCustomApp={() => {
          setActiveTab('system');
          setCustomAppOpen(true);
        }}
        onToggleSimMode={() => {
          runApi(api.toggle_sim_mode({ enabled: !app.tick.simMode }), '切换仿真模式失败', applyTick);
        }}
        onChangeAccent={(accent: AccentId) => updateUiPrefs({ ...app.uiPrefs, accent })}
        onToggleColorMode={() =>
          updateUiPrefs({
            ...app.uiPrefs,
            colorMode: app.uiPrefs.colorMode === 'dark' ? 'light' : 'dark',
          })
        }
        onReconnect={() => {
          setReconnecting(true);
          void api
            .reconnect_mumu()
            .then(applyTick)
            .catch((err: unknown) => {
              showToast('warn', formatErr(err, '重连 MuMu12 失败'));
            })
            .finally(() => setReconnecting(false));
        }}
        onOpenGuide={() => setGuideOpen(true)}
      />

      <main className="app-body">
        <LeftRail
          activeTab={activeTab}
          campus={app.campus}
          favorites={app.favorites}
          presets={app.presets}
          route={app.route}
          currentPos={app.tick.currentPos}
          amapKey={app.uiPrefs.amapKey}
          locatingGps={locatingGps}
          pickSpotMode={pickSpotMode}
          pickedSpotPos={pickedSpotPos}
          onChangeTab={setActiveTab}
          onFocusPoint={(pt, _label, zoom) => requestFocus(pt, zoom)}
          onSetStartHere={(pt, moveCurrent) => {
            runApi(
              api.set_start_position({ lat: pt.lat, lon: pt.lon, moveCurrent }),
              '设置起点失败',
              (nextState) => {
                setApp(nextState);
                setStartConfirmed(true);
                requestFocus(pt);
              }
            );
          }}
          onLocateUserGps={handleLocateUserGps}
          onReadMumuGps={() => {
            runApi(api.read_mumu_gps(), '读取模拟器定位失败', (pt) => {
              if (pt) {
                setStartConfirmed(true);
                requestFocus(pt);
              } else {
                showToast('warn', '未能从模拟器读取定位，请确认 MuMu12 已启动');
              }
            });
          }}
          onTogglePickSpotMode={setPickSpotMode}
          onAddFavorite={(name, pt) => {
            runApi(api.add_favorite({ name, lat: pt.lat, lon: pt.lon }), '添加自定义地点失败', (favorites) => {
              setApp((prev) => (prev ? { ...prev, favorites } : prev));
              showToast('success', `已添加自定义地点「${name}」`);
            });
          }}
          onUpdateFavorite={(id, name, pt) => {
            runApi(
              api.update_favorite({ id, name, lat: pt.lat, lon: pt.lon }),
              '更新自定义地点失败',
              (favorites) => {
                setApp((prev) => (prev ? { ...prev, favorites } : prev));
                showToast('success', `已更新自定义地点「${name}」`);
              }
            );
          }}
          onRemoveFavorite={(id) => {
            runApi(api.remove_favorite({ id }), '删除自定义地点失败', (favorites) => {
              setApp((prev) => (prev ? { ...prev, favorites } : prev));
            });
          }}
          onRemoveLandmark={(id) => {
            runApi(api.remove_campus_landmark({ id }), '移除校区地标失败', (nextState) => {
              setApp(nextState);
              showToast('info', '已移除该校区地标');
            });
          }}
          onSavePreset={(name) => {
            runApi(api.route_save_preset({ name }), '保存路线预设失败', (presets) => {
              setApp((prev) => (prev ? { ...prev, presets } : prev));
            });
          }}
          onLoadPreset={(path) => {
            runApi(api.route_load_preset({ path }), '加载路线预设失败', (r) => {
              applyRoute(r);
              setStartConfirmed(true);
            });
          }}
          onDeletePreset={(path) => {
            runApi(api.route_delete_preset({ path }), '删除路线预设失败', (presets) => {
              setApp((prev) => (prev ? { ...prev, presets } : prev));
            });
          }}
          onToggleSegSnap={(segIdx) => {
            runApi(api.route_toggle_segment_snap({ segIdx }), '切换路段吸附失败', applyRoute);
          }}
          onRemoveWaypoint={(index) => {
            runApi(api.route_remove_point({ index }), '删除控制点失败', applyRoute);
          }}
          onUndo={() => runApi(api.route_undo(), '撤销路线操作失败', applyRoute)}
          onRedo={() => runApi(api.route_redo(), '重做路线操作失败', applyRoute)}
        />

        <MapWorkbench
          activeTab={activeTab}
          campus={app.campus}
          favorites={app.favorites}
          route={app.route}
          startPos={app.startPos}
          currentPos={app.tick.currentPos}
          isMoving={app.tick.running || app.tick.speedMs > 0.05}
          headingDeg={app.tick.headingDeg}
          trail={app.tick.trail}
          rejoinGuide={app.tick.rejoinGuide}
          checkpoints={app.tick.checkpoints}
          simMode={app.tick.simMode}
          startConfirmed={startConfirmed}
          hasResumableProgress={hasResumableProgress}
          mapLayer={app.uiPrefs.mapLayer}
          showRoads={app.uiPrefs.showRoads}
          followRunner={app.uiPrefs.followRunner}
          tileStats={app.tick.tileStats}
          roadSummary={app.roadSummary}
          focusRequest={focusRequest}
          locatingGps={locatingGps}
          pickSpotMode={pickSpotMode}
          onLocateUserGps={handleLocateUserGps}
          onPickSpotPos={(pt) => {
            pickedSpotSeqRef.current += 1;
            setPickedSpotPos({ pt, seq: pickedSpotSeqRef.current });
            setPickSpotMode(false);
            showToast('info', `已拾取坐标 ${pt.lat.toFixed(5)}, ${pt.lon.toFixed(5)}，请在左侧确认保存`);
          }}
          onCancelPickSpot={() => setPickSpotMode(false)}
          onCopyCoords={(pt) => {
            const text = `${pt.lat.toFixed(6)}, ${pt.lon.toFixed(6)}`;
            void navigator.clipboard?.writeText(text).catch(() => undefined);
            showToast('success', `已复制坐标 ${text}`);
          }}
          onDismissStartGuide={() => setStartConfirmed(true)}
          onChangeLayer={(mapLayer: MapLayerId) => updateUiPrefs({ ...app.uiPrefs, mapLayer })}
          onToggleShowRoads={(showRoads) => updateUiPrefs({ ...app.uiPrefs, showRoads })}
          onRefreshRoads={(bbox) => {
            runApi(api.refresh_viewport_roads(bbox), '刷新视野路网失败', (nextState) =>
              setApp(nextState)
            );
          }}
          onRetryTiles={() => {
            runApi(api.retry_failed_tiles(), '重试地图瓦片失败');
          }}
          onConfirmStartHere={handleConfirmStartHere}
          onPickStartPos={(pt) => {
            runApi(
              api.set_start_position({ lat: pt.lat, lon: pt.lon, moveCurrent: true }),
              '设置起点/传送失败',
              async (nextState) => {
                const tick = await api.teleport_to_start();
                setApp({ ...nextState, tick });
                setStartConfirmed(true);
                requestFocus(tick.currentPos);
              }
            );
          }}
          onAddPoint={(pt) => {
            setStartConfirmed(true);
            runApi(api.route_add_point({ lat: pt.lat, lon: pt.lon }), '添加控制点失败', applyRoute);
          }}
          onInsertPoint={(index, pt) => {
            runApi(
              api.route_insert_point({ index, lat: pt.lat, lon: pt.lon }),
              '插入控制点失败',
              applyRoute
            );
          }}
          onMovePoint={(index, pt, recordUndo) => {
            runApi(
              api.route_move_point({ index, lat: pt.lat, lon: pt.lon, recordUndo }),
              '移动控制点失败',
              applyRoute
            );
          }}
          onRemovePoint={(index) => {
            runApi(api.route_remove_point({ index }), '删除控制点失败', applyRoute);
          }}
          onJoystickMove={(bearingDeg, strength) => {
            runApi(api.set_joystick({ bearingDeg, strength }), '摇杆方向控制失败');
          }}
          onJoystickRelease={() => {
            runApi(api.stop_joystick(), '停止摇杆失败');
          }}
        />

        <RightRail
          activeTab={activeTab}
          app={app}
          followRunner={app.uiPrefs.followRunner}
          hideCursorOnTip={hideCursorOnTip}
          preflight={preflight}
          busyAction={busyAction}
          customAppOpen={customAppOpen}
          installedPackages={installedPackages}
          onToggleHideCursorOnTip={handleToggleHideCursorOnTip}
          onOpenGuide={() => setGuideOpen(true)}
          onToggleCustomAppForm={setCustomAppOpen}
          onSelectTargetApp={handleSelectTargetApp}
          onUpsertCustomApp={(input: CustomAppInput) => {
            void api
              .upsert_custom_app({ input })
              .then((nextState) => {
                setApp(nextState);
                setCustomAppOpen(false);
                setPreflight(null);
                showToast('success', `已保存并切换至「${nextState.activeApp.name}」`);
              })
              .catch((err: unknown) => {
                showToast(
                  'warn',
                  typeof err === 'string'
                    ? err
                    : err instanceof Error
                      ? err.message
                      : '保存自定义软件失败'
                );
              });
          }}
          onRemoveCustomApp={(appId) => {
            runApi(api.remove_custom_app({ appId }), '移除自定义软件失败', (nextState) => {
              setApp(nextState);
              setPreflight(null);
              showToast('info', '已移除自定义软件配置');
            });
          }}
          onScanInstalledApps={() => {
            setBusyAction('scan_pkgs');
            void api
              .scan_installed_apps()
              .then((pkgs) => {
                setInstalledPackages(pkgs);
                showToast(
                  pkgs.length > 0 ? 'success' : 'info',
                  pkgs.length > 0
                    ? `已扫描到 ${pkgs.length} 个第三方应用包名`
                    : '未扫描到第三方应用包名'
                );
              })
              .catch((err: unknown) => {
                showToast(
                  'warn',
                  formatErr(err, '扫描包名失败，请先连接并启动 MuMu12 实例')
                );
              })
              .finally(() => setBusyAction(null));
          }}
          onLaunchTargetApp={() => {
            setBusyAction('launch_app');
            void api
              .launch_target_app()
              .then((res) => {
                showToast(res.ok ? 'success' : 'warn', res.detail);
              })
              .catch((err: unknown) => {
                showToast('warn', formatErr(err, '唤起目标软件失败'));
              })
              .finally(() => setBusyAction(null));
          }}
          onHardenStealth={() => {
            setBusyAction('harden');
            void api
              .harden_mumu12_stealth()
              .then((res) => {
                showToast(res.ok ? 'success' : 'warn', res.detail);
              })
              .catch((err: unknown) => {
                showToast('warn', formatErr(err, 'MuMu12 伪装加固失败'));
              })
              .finally(() => setBusyAction(null));
          }}
          onEmergencyStop={handleEmergencyStop}
          onUpdateRouteOptions={(opts) => {
            runApi(api.route_set_options(opts), '更新路线选项失败', applyRoute);
          }}
          onSnapOnline={() => {
            runApi(api.route_snap_online(), '在线路网吸附失败', applyRoute);
          }}
          onLoadStadium6={() => {
            runApi(api.route_load_stadium6(), '加载6点操场失败', (r) => {
              applyRoute(r);
              setStartConfirmed(true);
              if (r.waypoints[0]) requestFocus(r.waypoints[0]);
            });
          }}
          onClearRoute={() => {
            runApi(api.route_clear(), '清空路线失败', applyRoute);
          }}
          onImportRoute={() => {
            runApi(api.route_import_dialog(), '导入路线失败', (r) => {
              if (r) {
                applyRoute(r);
                setStartConfirmed(true);
              }
            });
          }}
          onExportRoute={() => {
            runApi(api.route_export_dialog(), '导出路线失败');
          }}
          onStartCruise={(restart) => {
            if (app.route.waypoints.length < 2) {
              setContextPrompt({ kind: 'empty-route' });
              return;
            }
            if (!app.tick.simMode && !app.tick.mumu.connected) {
              setContextPrompt({ kind: 'offline-cruise', restart });
              return;
            }
            runApi(api.start_route_cruise({ restart }), '启动沿路巡航失败', applyTick);
          }}
          onClearCheckpoint={() => {
            runApi(api.clear_run_checkpoint(), '清除运行断点失败', applyTick);
          }}
          onTeleportToStart={() => {
            runApi(api.teleport_to_start(), '传送到起点失败', (tick) => {
              applyTick(tick);
              requestFocus(tick.currentPos);
            });
          }}
          onClearTrail={() => {
            runApi(api.clear_trail(), '清除轨迹失败', applyTick);
          }}
          onUpdatePaceConfig={(cfg: PaceConfig) => {
            setApp((prev) => (prev ? { ...prev, paceConfig: cfg } : prev));
            runApi(api.update_pace_config({ cfg }), '更新配速配置失败', (saved) => {
              setApp((prev) => (prev ? { ...prev, paceConfig: saved } : prev));
            });
          }}
          onSetSpeedOverride={(speedMs) => {
            runApi(api.set_speed_override({ speedMs }), '覆盖手动速度失败', applyTick);
          }}
          onSetMotionFlags={(naturalSway, holdJoystick) => {
            setApp((prev) => (prev ? { ...prev, naturalSway, holdJoystick } : prev));
            runApi(api.set_motion_flags({ naturalSway, holdJoystick }), '更新运动参数失败');
          }}
          onToggleFollowRunner={(followRunner) =>
            updateUiPrefs({ ...app.uiPrefs, followRunner })
          }
          onDpadDirection={(bearingDeg) => {
            runApi(api.set_joystick({ bearingDeg, strength: 1 }), '摇杆方向控制失败');
          }}
          onDpadStop={() => {
            runApi(api.stop_joystick(), '停止摇杆失败');
          }}
          onSetSimSpeed={(multiplier) => {
            runApi(api.set_sim_speed({ multiplier }), '调整仿真倍速失败', applyTick);
          }}
          onSimFaceVerify={() => {
            runApi(api.sim_trigger_face_verify(), '模拟人脸验证失败', applyTick);
          }}
          onSimAppPause={() => {
            runApi(api.sim_trigger_app_pause(), '模拟应用暂停失败', applyTick);
          }}
          onSimClearAlert={() => {
            runApi(api.sim_clear_alert(), '恢复模拟中断失败', applyTick);
          }}
          onSimReset={() => {
            runApi(api.sim_reset(), '重置仿真失败', applyTick);
          }}
          onImportCampus={() => {
            runApi(api.import_campus_dialog(), '导入校区档案失败', (nextState) => {
              if (nextState) {
                setApp(nextState);
                const hasResume =
                  nextState.tick.hasCheckpoint ||
                  nextState.tick.distanceKm * 1000 > 5 ||
                  Boolean(nextState.tick.rejoinGuide?.active);
                setStartConfirmed(nextState.route.waypoints.length > 0 || hasResume);
                requestFocus(nextState.startPos);
              }
            });
          }}
          onExportCampus={() => {
            runApi(api.export_campus_dialog(), '导出校区档案失败');
          }}
          onRunPreflight={() => {
            setBusyAction('preflight');
            void api
              .run_preflight_check()
              .then(setPreflight)
              .catch((err: unknown) => {
                showToast('warn', formatErr(err, '执行环境体检失败'));
              })
              .finally(() => setBusyAction(null));
          }}
          onProvisionMumu12={() => {
            setBusyAction('mumu12');
            setContextPrompt({ kind: 'provision', target: 'mumu12', status: 'running' });
            void api
              .provision_mumu12()
              .then((res) => {
                setContextPrompt((prev) =>
                  prev && prev.kind === 'provision' && prev.target === 'mumu12'
                    ? { ...prev, status: res.ok ? 'ok' : 'error', summary: res.detail }
                    : prev
                );
                showToast(res.ok ? 'success' : 'warn', res.detail);
                return api.get_tick_state().then(applyTick);
              })
              .catch((err: unknown) => {
                const msg = typeof err === 'string' ? err : '配置 MuMu12 异常';
                setContextPrompt((prev) =>
                  prev && prev.kind === 'provision' && prev.target === 'mumu12'
                    ? { ...prev, status: 'error', summary: msg }
                    : prev
                );
                showToast('warn', msg);
              })
              .finally(() => setBusyAction(null));
          }}
          onProvisionLepao431={() => {
            setBusyAction('lepao');
            setContextPrompt({ kind: 'provision', target: 'lepao', status: 'running' });
            void api
              .provision_lepao431()
              .then((res) => {
                setContextPrompt((prev) =>
                  prev && prev.kind === 'provision' && prev.target === 'lepao'
                    ? { ...prev, status: res.ok ? 'ok' : 'error', summary: res.detail }
                    : prev
                );
                showToast(res.ok ? 'success' : 'warn', res.detail);
                return api.get_tick_state().then(applyTick);
              })
              .catch((err: unknown) => {
                const msg = typeof err === 'string' ? err : '下载/安装步道乐跑 v4.3.1 异常';
                setContextPrompt((prev) =>
                  prev && prev.kind === 'provision' && prev.target === 'lepao'
                    ? { ...prev, status: 'error', summary: msg }
                    : prev
                );
                showToast('warn', msg);
              })
              .finally(() => setBusyAction(null));
          }}
          onApplyAntiUpdate={() => {
            setBusyAction('anti');
            void api
              .apply_anti_update()
              .then((res) => {
                showToast(res.ok ? 'success' : 'warn', res.detail);
              })
              .catch((err: unknown) => {
                showToast('warn', formatErr(err, '锁定防更新失败'));
              })
              .finally(() => setBusyAction(null));
          }}
          onSaveAmapKey={(amapKey) => updateUiPrefs({ ...app.uiPrefs, amapKey })}
          onReadMumuGps={() => {
            runApi(api.read_mumu_gps(), '读取模拟器定位失败', (pt) => {
              if (pt) {
                setStartConfirmed(true);
                requestFocus(pt);
              } else {
                showToast('warn', '未能从模拟器读取定位，请确认 MuMu12 已启动');
              }
            });
          }}
          onClearTileCache={() => {
            runApi(api.clear_tile_cache(), '清理瓦片缓存失败');
          }}
          onClearLogs={() => {
            runApi(api.clear_logs(), '清空日志失败', applyTick);
          }}
        />
      </main>

      <GuideModal
        open={guideOpen}
        appName="SchoolRun Killer"
        multiApp={true}
        hideCursorOnTip={hideCursorOnTip}
        onToggleHideCursorOnTip={handleToggleHideCursorOnTip}
        onClose={handleCloseGuide}
        onEnableSimDemo={() => {
          if (!app.tick.simMode) {
            runApi(api.toggle_sim_mode({ enabled: true }), '开启仿真模式失败', applyTick);
          }
          showToast('info', '已开启离线仿真演练模式：在地图上左键点选几个点，再点「开始沿路巡航」即可体验！');
        }}
        onJumpToSystemTab={() => setActiveTab('system')}
      />

      <ContextualPromptModal
        prompt={contextPrompt}
        logs={app.tick.logs}
        onClose={() => setContextPrompt(null)}
        onLoadStadium6={() => {
          runApi(api.route_load_stadium6(), '加载6点操场失败', (r) => {
            applyRoute(r);
            setStartConfirmed(true);
            if (r.waypoints[0]) requestFocus(r.waypoints[0]);
            showToast('success', '已生成 6 点标准操场跑道，可拖动控制点贴合你的学校操场！');
          });
        }}
        onFocusPlanTab={() => setActiveTab('plan')}
        onStartSimCruise={(restart) => {
          runApi(
            api.toggle_sim_mode({ enabled: true }),
            '开启仿真演练失败',
            async () => {
              const tick = await api.start_route_cruise({ restart });
              applyTick(tick);
              showToast('success', '已开启离线仿真模式并启动沿路巡航！');
            }
          );
        }}
        onForceOfflineCruise={(restart) => {
          runApi(api.start_route_cruise({ restart }), '启动巡航失败', applyTick);
        }}
        onJumpToSystemTab={() => setActiveTab('system')}
      />

      <HoverTipOverlay hideCursorOnTip={hideCursorOnTip} />

      {toast && (
        <div
          className={`sotto-toast ${
            toast.level === 'success'
              ? 'is-success'
              : toast.level === 'warn'
                ? 'is-warn'
                : toast.level === 'danger'
                  ? 'is-danger'
                  : ''
          }`}
          role="status"
          onClick={() => setToast(null)}
          style={{ cursor: 'pointer' }}
        >
          <span>{toast.message}</span>
        </div>
      )}
    </div>
  );
}
