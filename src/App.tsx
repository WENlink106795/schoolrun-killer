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

  // Initial load
  useEffect(() => {
    let mounted = true;
    void api.get_app_state().then((state) => {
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

  const updateUiPrefs = useCallback((next: UiPrefs) => {
    setApp((prev) => (prev ? { ...prev, uiPrefs: next } : prev));
    void api.save_ui_prefs({ prefs: next }).then((saved) => {
      setApp((prev) => (prev ? { ...prev, uiPrefs: saved } : prev));
    });
  }, []);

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
    void api.emergency_stop().then((tick) => {
      applyTick(tick);
      if (tick.distanceKm * 1000 > 5 || tick.hasCheckpoint) {
        showToast(
          'info',
          '已紧急停表并锁死当前断点！现在可直接拖动地图控制点改线，点「继续沿路巡航」将原地平滑归队。'
        );
      }
    });
  }, [applyTick, showToast]);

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
        void api.route_undo().then(applyRoute);
        return;
      }
      if ((e.ctrlKey && e.key.toLowerCase() === 'y') || (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'z')) {
        e.preventDefault();
        void api.route_redo().then(applyRoute);
        return;
      }

      if (activeTab === 'run') {
        const lower = e.key.toLowerCase();
        if (['w', 'a', 's', 'd', 'arrowup', 'arrowdown', 'arrowleft', 'arrowright'].includes(lower)) {
          e.preventDefault();
          wasdSetRef.current.add(lower);
          const b = computeWasdBearing();
          if (b !== null) void api.set_joystick({ bearingDeg: b, strength: 1 });
        }
      }
    };

    const onKeyUp = (e: KeyboardEvent) => {
      const lower = e.key.toLowerCase();
      if (!wasdSetRef.current.has(lower)) return;
      wasdSetRef.current.delete(lower);
      const b = computeWasdBearing();
      if (b !== null) {
        void api.set_joystick({ bearingDeg: b, strength: 1 });
      } else {
        void api.stop_joystick();
      }
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
    };
  }, [activeTab, applyRoute, guideOpen, handleCloseGuide, handleEmergencyStop]);

  const handleConfirmStartHere = useCallback(() => {
    if (!app) return;
    const target = app.startPos;
    void api
      .set_start_position({ lat: target.lat, lon: target.lon, moveCurrent: true })
      .then(async (nextState) => {
        const tick = await api.teleport_to_start();
        setApp({ ...nextState, tick });
        setStartConfirmed(true);
        requestFocus(tick.currentPos);
      });
  }, [app, requestFocus]);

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
        <div style={{ color: 'var(--text-secondary)', fontSize: '0.85rem' }}>
          正在初始化 SchoolRun Killer · Sotto 工作台...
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
          void api.toggle_sim_mode({ enabled: !app.tick.simMode }).then(applyTick);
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
            void api
              .set_start_position({ lat: pt.lat, lon: pt.lon, moveCurrent })
              .then((nextState) => {
                setApp(nextState);
                setStartConfirmed(true);
                requestFocus(pt);
              });
          }}
          onLocateUserGps={handleLocateUserGps}
          onReadMumuGps={() => {
            void api.read_mumu_gps().then((pt) => {
              if (pt) {
                setStartConfirmed(true);
                requestFocus(pt);
              }
            });
          }}
          onTogglePickSpotMode={setPickSpotMode}
          onAddFavorite={(name, pt) => {
            void api
              .add_favorite({ name, lat: pt.lat, lon: pt.lon })
              .then((favorites) => {
                setApp((prev) => (prev ? { ...prev, favorites } : prev));
                showToast('success', `已添加自定义地点「${name}」`);
              })
              .catch((err: unknown) => {
                showToast('warn', typeof err === 'string' ? err : '添加自定义地点失败');
              });
          }}
          onUpdateFavorite={(id, name, pt) => {
            void api
              .update_favorite({ id, name, lat: pt.lat, lon: pt.lon })
              .then((favorites) => {
                setApp((prev) => (prev ? { ...prev, favorites } : prev));
                showToast('success', `已更新自定义地点「${name}」`);
              })
              .catch((err: unknown) => {
                showToast('warn', typeof err === 'string' ? err : '更新自定义地点失败');
              });
          }}
          onRemoveFavorite={(id) => {
            void api.remove_favorite({ id }).then((favorites) => {
              setApp((prev) => (prev ? { ...prev, favorites } : prev));
            });
          }}
          onRemoveLandmark={(id) => {
            void api.remove_campus_landmark({ id }).then((nextState) => {
              setApp(nextState);
              showToast('info', '已移除该校区地标');
            });
          }}
          onSavePreset={(name) => {
            void api.route_save_preset({ name }).then((presets) => {
              setApp((prev) => (prev ? { ...prev, presets } : prev));
            });
          }}
          onLoadPreset={(path) => {
            void api.route_load_preset({ path }).then((r) => {
              applyRoute(r);
              setStartConfirmed(true);
            });
          }}
          onDeletePreset={(path) => {
            void api.route_delete_preset({ path }).then((presets) => {
              setApp((prev) => (prev ? { ...prev, presets } : prev));
            });
          }}
          onToggleSegSnap={(segIdx) => {
            void api.route_toggle_segment_snap({ segIdx }).then(applyRoute);
          }}
          onRemoveWaypoint={(index) => {
            void api.route_remove_point({ index }).then(applyRoute);
          }}
          onUndo={() => void api.route_undo().then(applyRoute)}
          onRedo={() => void api.route_redo().then(applyRoute)}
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
            void api.refresh_viewport_roads(bbox).then((nextState) => setApp(nextState));
          }}
          onRetryTiles={() => {
            void api.retry_failed_tiles();
          }}
          onConfirmStartHere={handleConfirmStartHere}
          onPickStartPos={(pt) => {
            void api
              .set_start_position({ lat: pt.lat, lon: pt.lon, moveCurrent: true })
              .then(async (nextState) => {
                const tick = await api.teleport_to_start();
                setApp({ ...nextState, tick });
                setStartConfirmed(true);
                requestFocus(tick.currentPos);
              });
          }}
          onAddPoint={(pt) => {
            setStartConfirmed(true);
            void api.route_add_point({ lat: pt.lat, lon: pt.lon }).then(applyRoute);
          }}
          onInsertPoint={(index, pt) => {
            void api.route_insert_point({ index, lat: pt.lat, lon: pt.lon }).then(applyRoute);
          }}
          onMovePoint={(index, pt, recordUndo) => {
            void api
              .route_move_point({ index, lat: pt.lat, lon: pt.lon, recordUndo })
              .then(applyRoute);
          }}
          onRemovePoint={(index) => {
            void api.route_remove_point({ index }).then(applyRoute);
          }}
          onJoystickMove={(bearingDeg, strength) => {
            void api.set_joystick({ bearingDeg, strength });
          }}
          onJoystickRelease={() => {
            void api.stop_joystick();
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
            void api.remove_custom_app({ appId }).then((nextState) => {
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
                  typeof err === 'string' ? err : '扫描包名失败，请先连接并启动 MuMu12 实例'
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
              .finally(() => setBusyAction(null));
          }}
          onHardenStealth={() => {
            setBusyAction('harden');
            void api
              .harden_mumu12_stealth()
              .then((res) => {
                showToast(res.ok ? 'success' : 'warn', res.detail);
              })
              .finally(() => setBusyAction(null));
          }}
          onEmergencyStop={handleEmergencyStop}
          onUpdateRouteOptions={(opts) => {
            void api.route_set_options(opts).then(applyRoute);
          }}
          onSnapOnline={() => {
            void api.route_snap_online().then(applyRoute);
          }}
          onLoadStadium6={() => {
            void api
              .route_load_stadium6()
              .then((r) => {
                applyRoute(r);
                setStartConfirmed(true);
                if (r.waypoints[0]) requestFocus(r.waypoints[0]);
              })
              .catch((err: unknown) => {
                showToast('warn', typeof err === 'string' ? err : err instanceof Error ? err.message : '加载6点操场失败');
              });
          }}
          onClearRoute={() => {
            void api.route_clear().then(applyRoute);
          }}
          onImportRoute={() => {
            void api.route_import_dialog().then((r) => {
              if (r) {
                applyRoute(r);
                setStartConfirmed(true);
              }
            });
          }}
          onExportRoute={() => {
            void api.route_export_dialog();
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
            void api.start_route_cruise({ restart }).then(applyTick);
          }}
          onClearCheckpoint={() => {
            void api.clear_run_checkpoint().then(applyTick);
          }}
          onTeleportToStart={() => {
            void api.teleport_to_start().then((tick) => {
              applyTick(tick);
              requestFocus(tick.currentPos);
            });
          }}
          onClearTrail={() => {
            void api.clear_trail().then(applyTick);
          }}
          onUpdatePaceConfig={(cfg: PaceConfig) => {
            setApp((prev) => (prev ? { ...prev, paceConfig: cfg } : prev));
            void api.update_pace_config({ cfg }).then((saved) => {
              setApp((prev) => (prev ? { ...prev, paceConfig: saved } : prev));
            });
          }}
          onSetSpeedOverride={(speedMs) => {
            void api.set_speed_override({ speedMs }).then(applyTick);
          }}
          onSetMotionFlags={(naturalSway, holdJoystick) => {
            setApp((prev) => (prev ? { ...prev, naturalSway, holdJoystick } : prev));
            void api.set_motion_flags({ naturalSway, holdJoystick });
          }}
          onToggleFollowRunner={(followRunner) =>
            updateUiPrefs({ ...app.uiPrefs, followRunner })
          }
          onDpadDirection={(bearingDeg) => {
            void api.set_joystick({ bearingDeg, strength: 1 });
          }}
          onDpadStop={() => {
            void api.stop_joystick();
          }}
          onSetSimSpeed={(multiplier) => {
            void api.set_sim_speed({ multiplier }).then(applyTick);
          }}
          onSimFaceVerify={() => {
            void api.sim_trigger_face_verify().then(applyTick);
          }}
          onSimAppPause={() => {
            void api.sim_trigger_app_pause().then(applyTick);
          }}
          onSimClearAlert={() => {
            void api.sim_clear_alert().then(applyTick);
          }}
          onSimReset={() => {
            void api.sim_reset().then(applyTick);
          }}
          onImportCampus={() => {
            void api.import_campus_dialog().then((nextState) => {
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
            void api.export_campus_dialog();
          }}
          onRunPreflight={() => {
            setBusyAction('preflight');
            void api
              .run_preflight_check()
              .then(setPreflight)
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
              .finally(() => setBusyAction(null));
          }}
          onSaveAmapKey={(amapKey) => updateUiPrefs({ ...app.uiPrefs, amapKey })}
          onReadMumuGps={() => {
            void api.read_mumu_gps().then((pt) => {
              if (pt) {
                setStartConfirmed(true);
                requestFocus(pt);
              }
            });
          }}
          onClearTileCache={() => {
            void api.clear_tile_cache();
          }}
          onClearLogs={() => {
            void api.clear_logs().then(applyTick);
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
            void api.toggle_sim_mode({ enabled: true }).then(applyTick);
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
          void api
            .route_load_stadium6()
            .then((r) => {
              applyRoute(r);
              setStartConfirmed(true);
              if (r.waypoints[0]) requestFocus(r.waypoints[0]);
              showToast('success', '已生成 6 点标准操场跑道，可拖动控制点贴合你的学校操场！');
            })
            .catch((err: unknown) => {
              showToast('warn', typeof err === 'string' ? err : '加载6点操场失败');
            });
        }}
        onFocusPlanTab={() => setActiveTab('plan')}
        onStartSimCruise={(restart) => {
          void api.toggle_sim_mode({ enabled: true }).then(async () => {
            const tick = await api.start_route_cruise({ restart });
            applyTick(tick);
            showToast('success', '已开启离线仿真模式并启动沿路巡航！');
          });
        }}
        onForceOfflineCruise={(restart) => {
          void api.start_route_cruise({ restart }).then(applyTick);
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
