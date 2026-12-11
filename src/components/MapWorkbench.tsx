import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Copy,
  Crosshair,
  Loader2,
  LocateFixed,
  MapPin,
  Minus,
  Navigation,
  Plus,
  RefreshCw,
  RotateCcw,
  Route as RouteIcon,
  Star,
  X,
} from 'lucide-react';
import { api, gcj02ToWgs84, haversineM, isTauriRuntime, wgs84ToGcj02 } from '../api';
import type {
  CampusProfile,
  FavoriteSpot,
  LatLon,
  MapLayerId,
  NavTab,
  RejoinGuide,
  RoadEdge,
  RoadSourceSummary,
  RouteState,
  TileStats,
  VirtualCheckpoint,
} from '../types';

const LAYER_OPTIONS: Array<{ id: MapLayerId; label: string }> = [
  { id: 'dark', label: '暗色底图' },
  { id: 'amap_vec', label: '高德矢量' },
  { id: 'amap_sat', label: '卫星影像' },
  { id: 'osm', label: 'OSM 矢量' },
  { id: 'offline', label: '离线网格' },
];

const TILE_SIZE = 256;

function latLonToWorldPx(lat: number, lon: number, zoom: number): { x: number; y: number } {
  const scale = TILE_SIZE * Math.pow(2, zoom);
  const sinLat = Math.sin((lat * Math.PI) / 180);
  const clamped = Math.max(-0.9999, Math.min(0.9999, sinLat));
  const x = ((lon + 180) / 360) * scale;
  const y = (0.5 - Math.log((1 + clamped) / (1 - clamped)) / (4 * Math.PI)) * scale;
  return { x, y };
}

function worldPxToLatLon(wx: number, wy: number, zoom: number): LatLon {
  const scale = TILE_SIZE * Math.pow(2, zoom);
  const lon = (wx / scale) * 360 - 180;
  const n = Math.PI - (2 * Math.PI * wy) / scale;
  const lat = (180 / Math.PI) * Math.atan(0.5 * (Math.exp(n) - Math.exp(-n)));
  return { lat, lon };
}

function tileUrlPreview(layer: MapLayerId, z: number, x: number, y: number): string | null {
  if (layer === 'offline') return null;
  if (layer === 'dark') {
    const sub = ['a', 'b', 'c', 'd'][(x + y) & 3];
    return `https://${sub}.basemaps.cartocdn.com/dark_all/${z}/${x}/${y}.png`;
  }
  if (layer === 'amap_vec') {
    const sub = ((x + y) % 4) + 1;
    return `https://webrd0${sub}.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=1&style=8&x=${x}&y=${y}&z=${z}`;
  }
  if (layer === 'amap_sat') {
    const sub = ((x + y) % 4) + 1;
    return `https://webst0${sub}.is.autonavi.com/appmaptile?style=6&x=${x}&y=${y}&z=${z}`;
  }
  const sub = ['a', 'b', 'c'][(x + y) % 3];
  return `https://${sub}.tile.openstreetmap.org/${z}/${x}/${y}.png`;
}

function chooseScaleBar(metersPerPx: number): { meters: number; px: number; label: string } {
  const candidates = [
    10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000, 50000, 100000, 200000, 500000,
  ];
  const targetPx = 86;
  let best = candidates[2];
  let bestDiff = Infinity;
  for (const m of candidates) {
    const px = m / Math.max(0.01, metersPerPx);
    const diff = Math.abs(px - targetPx);
    if (diff < bestDiff) {
      bestDiff = diff;
      best = m;
    }
  }
  return {
    meters: best,
    px: Math.max(24, Math.min(140, best / Math.max(0.01, metersPerPx))),
    label: best >= 1000 ? `${best / 1000} km` : `${best} m`,
  };
}

interface MapWorkbenchProps {
  activeTab: NavTab;
  campus: CampusProfile;
  favorites: FavoriteSpot[];
  route: RouteState;
  startPos: LatLon;
  currentPos: LatLon;
  isMoving: boolean;
  headingDeg: number;
  trail: LatLon[];
  rejoinGuide: RejoinGuide | null;
  checkpoints: VirtualCheckpoint[];
  simMode: boolean;
  startConfirmed: boolean;
  hasResumableProgress: boolean;
  mapLayer: MapLayerId;
  showRoads: boolean;
  followRunner: boolean;
  tileStats: TileStats;
  roadSummary: RoadSourceSummary;
  focusRequest: { target: LatLon; zoom?: number; seq: number } | null;
  locatingGps?: boolean;
  pickSpotMode?: boolean;
  onLocateUserGps: () => void;
  onPickSpotPos?: (pt: LatLon) => void;
  onCancelPickSpot?: () => void;
  onCopyCoords?: (pt: LatLon) => void;
  onDismissStartGuide?: () => void;
  onChangeLayer: (layer: MapLayerId) => void;
  onToggleShowRoads: (show: boolean) => void;
  onRefreshRoads: (bbox: { latMin: number; lonMin: number; latMax: number; lonMax: number }) => void;
  onRetryTiles: () => void;
  onConfirmStartHere: () => void;
  onPickStartPos: (pt: LatLon) => void;
  onAddPoint: (pt: LatLon) => void;
  onInsertPoint: (index: number, pt: LatLon) => void;
  onMovePoint: (index: number, pt: LatLon, recordUndo: boolean) => void;
  onRemovePoint: (index: number) => void;
  onJoystickMove: (bearingDeg: number, strength: number) => void;
  onJoystickRelease: () => void;
}

export function MapWorkbench({
  activeTab,
  campus,
  favorites,
  route,
  startPos,
  currentPos,
  isMoving,
  headingDeg,
  trail,
  rejoinGuide,
  checkpoints,
  simMode,
  startConfirmed,
  hasResumableProgress,
  mapLayer,
  showRoads,
  followRunner,
  tileStats,
  roadSummary,
  focusRequest,
  locatingGps = false,
  pickSpotMode = false,
  onLocateUserGps,
  onPickSpotPos,
  onCancelPickSpot,
  onCopyCoords,
  onDismissStartGuide,
  onChangeLayer,
  onToggleShowRoads,
  onRefreshRoads,
  onRetryTiles,
  onConfirmStartHere,
  onPickStartPos,
  onAddPoint,
  onInsertPoint,
  onMovePoint,
  onRemovePoint,
  onJoystickMove,
  onJoystickRelease,
}: MapWorkbenchProps) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  const [zoom, setZoom] = useState(17);
  const [center, setCenter] = useState<LatLon>(campus.defaultStart);
  const zoomRef = useRef(17);
  const centerRef = useRef<LatLon>(campus.defaultStart);
  const prevPosRef = useRef<LatLon>(currentPos);
  const userPannedRef = useRef(false);
  const [isPanning, setIsPanning] = useState(false);
  const [pickStartMode, setPickStartMode] = useState(false);
  const [cursorWgs, setCursorWgs] = useState<LatLon>(campus.defaultStart);
  const [roadEdges, setRoadEdges] = useState<RoadEdge[]>([]);
  const [refreshingRoads, setRefreshingRoads] = useState(false);
  const [canvasSize, setCanvasSize] = useState<{ w: number; h: number }>({ w: 720, h: 520 });
  const [hoverHandle, setHoverHandle] = useState(false);
  const [tileTick, setTileTick] = useState(0);
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number; pt: LatLon } | null>(null);

  const applyZoom = useCallback((next: number | ((prev: number) => number)) => {
    const resolved = typeof next === 'function' ? next(zoomRef.current) : next;
    zoomRef.current = resolved;
    setZoom(resolved);
  }, []);

  const applyCenter = useCallback((next: LatLon) => {
    centerRef.current = next;
    setCenter(next);
  }, []);

  // Floating joystick state
  const joyPadRef = useRef<HTMLDivElement>(null);
  const [joyKnob, setJoyKnob] = useState<{ x: number; y: number; active: boolean; bearing: number }>({
    x: 0,
    y: 0,
    active: false,
    bearing: 0,
  });

  // In-memory HTMLImageElement tile cache
  const tileImagesRef = useRef<Map<string, HTMLImageElement | 'loading' | 'error'>>(new Map());

  // Interaction drag refs
  const dragRef = useRef<
    | { kind: 'none' }
    | { kind: 'pan'; startX: number; startY: number; origCenter: LatLon; moved: boolean; suppressClick: boolean }
    | { kind: 'waypoint'; index: number; origPos: LatLon; moved: boolean }
  >({ kind: 'none' });

  // Focus when explicitly requested (region picker, search, GPS locate, landmark, start confirm)
  useEffect(() => {
    if (focusRequest) {
      applyCenter(focusRequest.target);
      if (typeof focusRequest.zoom === 'number') {
        applyZoom(Math.max(4, Math.min(19, focusRequest.zoom)));
      } else if (zoomRef.current < 15) {
        applyZoom(16);
      }
    }
  }, [focusRequest, applyCenter, applyZoom]);

  // Esc cancels active pick mode or right-click menu
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      if (contextMenu) {
        setContextMenu(null);
      }
      if (pickStartMode) {
        setPickStartMode(false);
      }
      if (pickSpotMode && onCancelPickSpot) {
        onCancelPickSpot();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [contextMenu, pickStartMode, pickSpotMode, onCancelPickSpot]);

  // Reset user pan lock when user explicitly re-enables followRunner
  useEffect(() => {
    if (followRunner) {
      userPannedRef.current = false;
      if (activeTab === 'run' && isMoving) {
        applyCenter(currentPos);
      }
    }
    // Only run on followRunner toggle, not on currentPos ticks
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [followRunner]);

  // Follow runner ONLY in run mode, while moving, when coordinate actually changed, and user hasn't panned away
  useEffect(() => {
    const prev = prevPosRef.current;
    const posChanged =
      Math.abs(currentPos.lat - prev.lat) > 1e-6 ||
      Math.abs(currentPos.lon - prev.lon) > 1e-6;
    if (!posChanged) return;
    prevPosRef.current = currentPos;
    if (followRunner && activeTab === 'run' && isMoving && !userPannedRef.current) {
      applyCenter(currentPos);
    }
  }, [followRunner, activeTab, isMoving, currentPos, applyCenter]);

  // Observe container size for crisp HiDPI canvas
  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width, height } = entry.contentRect;
        if (width > 10 && height > 10) {
          setCanvasSize({ w: Math.round(width), h: Math.round(height) });
        }
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const isGcjLayer =
    mapLayer === 'amap_vec' ||
    mapLayer === 'amap_sat' ||
    (mapLayer === 'dark' && isTauriRuntime());

  const toDisplay = useCallback(
    (pt: LatLon): LatLon => (isGcjLayer ? wgs84ToGcj02(pt.lat, pt.lon) : pt),
    [isGcjLayer]
  );

  const fromDisplay = useCallback(
    (pt: LatLon): LatLon => (isGcjLayer ? gcj02ToWgs84(pt.lat, pt.lon) : pt),
    [isGcjLayer]
  );

  const getViewportBbox = useCallback(() => {
    const cw = canvasSize.w;
    const ch = canvasSize.h;
    const dispCenter = toDisplay(center);
    const cPx = latLonToWorldPx(dispCenter.lat, dispCenter.lon, zoom);
    const tl = fromDisplay(worldPxToLatLon(cPx.x - cw / 2, cPx.y - ch / 2, zoom));
    const br = fromDisplay(worldPxToLatLon(cPx.x + cw / 2, cPx.y + ch / 2, zoom));
    return {
      latMin: Math.min(tl.lat, br.lat),
      lonMin: Math.min(tl.lon, br.lon),
      latMax: Math.max(tl.lat, br.lat),
      lonMax: Math.max(tl.lon, br.lon),
    };
  }, [canvasSize, center, zoom, toDisplay, fromDisplay]);

  // Fetch road edges when viewport changes & showRoads is enabled (only at street zoom >= 14)
  useEffect(() => {
    if (!showRoads || zoom < 14) {
      setRoadEdges([]);
      return;
    }
    let cancelled = false;
    const bbox = getViewportBbox();
    void api
      .get_road_edges(bbox)
      .then((edges) => {
        if (!cancelled) setRoadEdges(edges);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [showRoads, zoom, getViewportBbox, roadSummary.edgeCount]);

  // Projection helpers between WGS-84 and canvas CSS px (aligned with active tile CRS)
  const wgsToCanvas = useCallback(
    (pt: LatLon) => {
      const dispCenter = toDisplay(center);
      const dispPt = toDisplay(pt);
      const cPx = latLonToWorldPx(dispCenter.lat, dispCenter.lon, zoom);
      const pPx = latLonToWorldPx(dispPt.lat, dispPt.lon, zoom);
      return {
        x: pPx.x - cPx.x + canvasSize.w / 2,
        y: pPx.y - cPx.y + canvasSize.h / 2,
      };
    },
    [center, zoom, canvasSize, toDisplay]
  );

  const canvasToWgs = useCallback(
    (cx: number, cy: number): LatLon => {
      const dispCenter = toDisplay(center);
      const cPx = latLonToWorldPx(dispCenter.lat, dispCenter.lon, zoom);
      return fromDisplay(
        worldPxToLatLon(cPx.x + (cx - canvasSize.w / 2), cPx.y + (cy - canvasSize.h / 2), zoom)
      );
    },
    [center, zoom, canvasSize, toDisplay, fromDisplay]
  );

  // Midpoint handles for polyline insertion
  const midpointHandles = useMemo(() => {
    if (activeTab !== 'plan' || route.mode !== 'polyline' || route.waypoints.length < 2) return [];
    const pts = route.waypoints;
    const list: Array<{ insertIdx: number; pos: LatLon }> = [];
    for (let i = 0; i + 1 < pts.length; i++) {
      list.push({
        insertIdx: i + 1,
        pos: { lat: (pts[i].lat + pts[i + 1].lat) / 2, lon: (pts[i].lon + pts[i + 1].lon) / 2 },
      });
    }
    if (route.loopType === 'closed' && pts.length > 2) {
      const last = pts[pts.length - 1];
      const first = pts[0];
      list.push({
        insertIdx: pts.length,
        pos: { lat: (last.lat + first.lat) / 2, lon: (last.lon + first.lon) / 2 },
      });
    }
    return list;
  }, [activeTab, route.mode, route.loopType, route.waypoints]);

  // Request map tiles lazily
  const ensureTile = useCallback(
    (layer: MapLayerId, z: number, tx: number, ty: number) => {
      if (layer === 'offline') return null;
      const key = `${layer}/${z}/${tx}/${ty}`;
      const cache = tileImagesRef.current;
      const existing = cache.get(key);
      if (existing && existing !== 'loading' && existing !== 'error') {
        return existing;
      }
      if (existing === 'loading' || existing === 'error') return null;

      cache.set(key, 'loading');
      const loadFromSrc = (src: string) => {
        const img = new Image();
        img.crossOrigin = 'anonymous';
        img.onload = () => {
          cache.set(key, img);
          setTileTick((n) => (n + 1) % 100000);
        };
        img.onerror = () => {
          cache.set(key, 'error');
        };
        img.src = src;
      };

      if (isTauriRuntime()) {
        void api
          .fetch_map_tile({ layer, z, x: tx, y: ty })
          .then((res) => {
            if (res.dataUrl) {
              loadFromSrc(res.dataUrl);
            } else {
              cache.set(key, 'error');
            }
          })
          .catch(() => {
            cache.set(key, 'error');
          });
      } else {
        const url = tileUrlPreview(layer, z, tx, ty);
        if (url) loadFromSrc(url);
        else cache.set(key, 'error');
      }
      return null;
    },
    []
  );

  // Main HiDPI Canvas Draw
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const cw = canvasSize.w;
    const ch = canvasSize.h;
    const pw = Math.round(cw * dpr);
    const ph = Math.round(ch * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const styles = getComputedStyle(document.documentElement);
    const accent = styles.getPropertyValue('--accent').trim() || '#4f8df7';
    const success = styles.getPropertyValue('--success').trim() || '#45b58a';
    const warning = styles.getPropertyValue('--warning').trim() || '#e0a558';
    const danger = styles.getPropertyValue('--danger').trim() || '#e16b6b';
    const isDark = document.documentElement.getAttribute('data-mode') !== 'light';

    ctx.save();
    ctx.scale(dpr, dpr);

    // 1. Background fill
    ctx.fillStyle = isDark ? '#080a0f' : '#e8ecf4';
    ctx.fillRect(0, 0, cw, ch);

    // 2. Map Tiles (align GCJ-02 for Amap layers including Tauri dark filter)
    const tileCenter = toDisplay(center);
    const cPx = latLonToWorldPx(tileCenter.lat, tileCenter.lon, zoom);
    const minTileX = Math.floor((cPx.x - cw / 2) / TILE_SIZE);
    const maxTileX = Math.floor((cPx.x + cw / 2) / TILE_SIZE);
    const minTileY = Math.floor((cPx.y - ch / 2) / TILE_SIZE);
    const maxTileY = Math.floor((cPx.y + ch / 2) / TILE_SIZE);
    const maxIndex = Math.pow(2, zoom);

    let drewAnyTile = false;
    if (mapLayer !== 'offline') {
      for (let tx = minTileX; tx <= maxTileX; tx++) {
        for (let ty = minTileY; ty <= maxTileY; ty++) {
          if (ty < 0 || ty >= maxIndex) continue;
          const wrappedX = ((tx % maxIndex) + maxIndex) % maxIndex;
          const dx = tx * TILE_SIZE - (cPx.x - cw / 2);
          const dy = ty * TILE_SIZE - (cPx.y - ch / 2);
          const img = ensureTile(mapLayer, zoom, wrappedX, ty);
          if (img) {
            ctx.drawImage(img, dx, dy, TILE_SIZE, TILE_SIZE);
            drewAnyTile = true;
          }
        }
      }
    }

    // Subtle Sotto Grid fallback / overlay when offline or tiles pending
    if (!drewAnyTile || mapLayer === 'offline') {
      ctx.strokeStyle = isDark ? 'rgba(255,255,255,0.045)' : 'rgba(15,23,42,0.06)';
      ctx.lineWidth = 1;
      const step = 36;
      const ox = -(((cPx.x - cw / 2) % step) + step) % step;
      const oy = -(((cPx.y - ch / 2) % step) + step) % step;
      ctx.beginPath();
      for (let x = ox; x < cw; x += step) {
        ctx.moveTo(x, 0);
        ctx.lineTo(x, ch);
      }
      for (let y = oy; y < ch; y += step) {
        ctx.moveTo(0, y);
        ctx.lineTo(cw, y);
      }
      ctx.stroke();
    }

    // 3. Road Network Wireframe (only at street zoom >= 14)
    if (showRoads && zoom >= 14 && roadEdges.length > 0) {
      ctx.save();
      ctx.strokeStyle = isDark ? 'rgba(130, 175, 255, 0.24)' : 'rgba(42, 92, 185, 0.28)';
      ctx.lineWidth = 1.4;
      ctx.beginPath();
      for (const edge of roadEdges) {
        const p1 = wgsToCanvas({ lat: edge.lat1, lon: edge.lon1 });
        const p2 = wgsToCanvas({ lat: edge.lat2, lon: edge.lon2 });
        ctx.moveTo(p1.x, p1.y);
        ctx.lineTo(p2.x, p2.y);
      }
      ctx.stroke();
      ctx.restore();
    }

    // 4. Campus Landmarks (subtle reference pins)
    for (const lm of campus.landmarks) {
      const p = wgsToCanvas({ lat: lm.lat, lon: lm.lon });
      if (p.x < -40 || p.x > cw + 40 || p.y < -40 || p.y > ch + 40) continue;
      ctx.beginPath();
      ctx.arc(p.x, p.y, 3.2, 0, Math.PI * 2);
      ctx.fillStyle = isDark ? 'rgba(238,241,247,0.45)' : 'rgba(20,25,37,0.45)';
      ctx.fill();
      ctx.font = '11px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
      ctx.fillStyle = isDark ? 'rgba(238,241,247,0.72)' : 'rgba(20,25,37,0.75)';
      ctx.fillText(lm.name, p.x + 6, p.y + 4);
    }

    // 4b. User Custom Spots (accent diamond pins)
    for (const fav of favorites) {
      const p = wgsToCanvas({ lat: fav.lat, lon: fav.lon });
      if (p.x < -40 || p.x > cw + 40 || p.y < -40 || p.y > ch + 40) continue;
      ctx.save();
      ctx.beginPath();
      ctx.moveTo(p.x, p.y - 5);
      ctx.lineTo(p.x + 5, p.y);
      ctx.lineTo(p.x, p.y + 5);
      ctx.lineTo(p.x - 5, p.y);
      ctx.closePath();
      ctx.fillStyle = accent;
      ctx.fill();
      ctx.strokeStyle = isDark ? '#0e1118' : '#ffffff';
      ctx.lineWidth = 1.4;
      ctx.stroke();
      ctx.font = '600 11px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
      ctx.fillStyle = isDark ? 'rgba(240,244,255,0.9)' : 'rgba(20,25,37,0.9)';
      ctx.fillText(fav.name, p.x + 8, p.y + 4);
      ctx.restore();
    }

    // 5. 6-Point Stadium Inner/Outer Dashed Rings
    const drawLoop = (pts: LatLon[], stroke: string, dash: number[], width: number) => {
      if (pts.length < 2) return;
      ctx.save();
      ctx.setLineDash(dash);
      ctx.strokeStyle = stroke;
      ctx.lineWidth = width;
      ctx.beginPath();
      pts.forEach((pt, idx) => {
        const p = wgsToCanvas(pt);
        if (idx === 0) ctx.moveTo(p.x, p.y);
        else ctx.lineTo(p.x, p.y);
      });
      ctx.stroke();
      ctx.restore();
    };

    if (route.stadiumInnerLoop.length > 1) {
      drawLoop(route.stadiumInnerLoop, 'rgba(139, 124, 246, 0.55)', [5, 5], 1.3);
    }
    if (route.stadiumOuterLoop.length > 1) {
      drawLoop(route.stadiumOuterLoop, 'rgba(139, 124, 246, 0.55)', [5, 5], 1.3);
    }

    // 6. Dual-Layer Non-Destructive Route
    // Layer A: Dashed raw polyline
    if (route.rawPolyline.length >= 2) {
      drawLoop(
        route.rawPolyline,
        isDark ? 'rgba(255,255,255,0.34)' : 'rgba(20,25,37,0.34)',
        [6, 5],
        1.5
      );
    }

    // Layer B: Glowing solid resolved polyline
    if (route.resolvedPolyline.length >= 2) {
      ctx.save();
      ctx.beginPath();
      route.resolvedPolyline.forEach((pt, idx) => {
        const p = wgsToCanvas(pt);
        if (idx === 0) ctx.moveTo(p.x, p.y);
        else ctx.lineTo(p.x, p.y);
      });
      ctx.strokeStyle = accent;
      ctx.lineWidth = 3.2;
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.shadowColor = accent;
      ctx.shadowBlur = 10;
      ctx.stroke();
      ctx.restore();
    }

    // Amber detour warning segment highlight
    if (route.detourSegments.length > 0 && route.waypoints.length >= 2) {
      ctx.save();
      ctx.strokeStyle = warning;
      ctx.lineWidth = 4;
      ctx.setLineDash([4, 4]);
      for (const det of route.detourSegments) {
        const a = route.waypoints[det.segIdx];
        const b = route.waypoints[(det.segIdx + 1) % route.waypoints.length];
        if (!a || !b) continue;
        const pa = wgsToCanvas(a);
        const pb = wgsToCanvas(b);
        ctx.beginPath();
        ctx.moveTo(pa.x, pa.y);
        ctx.lineTo(pb.x, pb.y);
        ctx.stroke();
      }
      ctx.restore();
    }

    // 7. Green Progress Trail
    if (trail.length >= 2) {
      ctx.save();
      ctx.beginPath();
      trail.forEach((pt, idx) => {
        const p = wgsToCanvas(pt);
        if (idx === 0) ctx.moveTo(p.x, p.y);
        else ctx.lineTo(p.x, p.y);
      });
      ctx.strokeStyle = success;
      ctx.lineWidth = 2.6;
      ctx.lineCap = 'round';
      ctx.stroke();
      ctx.restore();
    }

    // 8. Breakpoint Rejoin Guide Line (green dashed line + target dot)
    if (rejoinGuide?.active) {
      const pFrom = wgsToCanvas(rejoinGuide.from);
      const pTo = wgsToCanvas(rejoinGuide.to);
      ctx.save();
      ctx.setLineDash([6, 4]);
      ctx.strokeStyle = success;
      ctx.lineWidth = 2.4;
      ctx.beginPath();
      ctx.moveTo(pFrom.x, pFrom.y);
      ctx.lineTo(pTo.x, pTo.y);
      ctx.stroke();

      ctx.setLineDash([]);
      ctx.beginPath();
      ctx.arc(pTo.x, pTo.y, 5.5, 0, Math.PI * 2);
      ctx.fillStyle = success;
      ctx.fill();
      ctx.lineWidth = 2;
      ctx.strokeStyle = '#ffffff';
      ctx.stroke();
      ctx.restore();
    }

    // 9. Virtual Checkpoints (Sim Mode)
    if (simMode && checkpoints.length > 0) {
      for (const cp of checkpoints) {
        const p = wgsToCanvas({ lat: cp.lat, lon: cp.lon });
        ctx.save();
        ctx.beginPath();
        ctx.arc(p.x, p.y, 13, 0, Math.PI * 2);
        ctx.fillStyle = cp.punched ? 'rgba(69, 181, 138, 0.22)' : 'rgba(224, 165, 88, 0.18)';
        ctx.fill();
        ctx.lineWidth = 1.6;
        ctx.strokeStyle = cp.punched ? success : warning;
        ctx.stroke();
        ctx.font = 'bold 10px "Cascadia Mono", monospace';
        ctx.fillStyle = cp.punched ? success : warning;
        ctx.textAlign = 'center';
        ctx.fillText(cp.label, p.x, p.y - 16);
        ctx.restore();
      }
    }

    // 10. Start Position Flag
    {
      const sp = wgsToCanvas(startPos);
      ctx.save();
      ctx.beginPath();
      ctx.arc(sp.x, sp.y, 6, 0, Math.PI * 2);
      ctx.fillStyle = success;
      ctx.fill();
      ctx.lineWidth = 2;
      ctx.strokeStyle = '#ffffff';
      ctx.stroke();
      ctx.font = '600 10px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
      ctx.fillStyle = success;
      ctx.fillText('起点', sp.x + 9, sp.y + 3);
      ctx.restore();
    }

    // 11. Midpoint '+' Insert Handles & Numbered Draggable Waypoint Handles (in plan mode)
    if (activeTab === 'plan') {
      for (const mid of midpointHandles) {
        const mp = wgsToCanvas(mid.pos);
        ctx.save();
        ctx.beginPath();
        ctx.arc(mp.x, mp.y, 7, 0, Math.PI * 2);
        ctx.fillStyle = isDark ? 'rgba(25, 30, 40, 0.9)' : 'rgba(255, 255, 255, 0.92)';
        ctx.fill();
        ctx.lineWidth = 1.3;
        ctx.strokeStyle = accent;
        ctx.stroke();
        ctx.fillStyle = accent;
        ctx.font = 'bold 11px sans-serif';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('+', mp.x, mp.y + 0.5);
        ctx.restore();
      }
    }

    route.waypoints.forEach((wp, idx) => {
      const p = wgsToCanvas(wp);
      ctx.save();
      ctx.beginPath();
      ctx.arc(p.x, p.y, activeTab === 'plan' ? 9.5 : 7, 0, Math.PI * 2);
      ctx.fillStyle = accent;
      ctx.fill();
      ctx.lineWidth = 2;
      ctx.strokeStyle = '#ffffff';
      ctx.stroke();
      ctx.fillStyle = '#ffffff';
      ctx.font = 'bold 10px "Cascadia Mono", monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(String(idx + 1), p.x, p.y + 0.5);
      ctx.restore();
    });

    // 12. Live Runner Marker + Heading Cone
    {
      const rp = wgsToCanvas(currentPos);
      const rad = ((headingDeg - 90) * Math.PI) / 180;
      ctx.save();
      ctx.translate(rp.x, rp.y);
      // Heading cone
      ctx.beginPath();
      ctx.moveTo(0, 0);
      ctx.arc(0, 0, 26, rad - 0.38, rad + 0.38);
      ctx.closePath();
      ctx.fillStyle = 'rgba(79, 141, 247, 0.25)';
      ctx.fill();

      // Pulse ring
      ctx.beginPath();
      ctx.arc(0, 0, 12, 0, Math.PI * 2);
      ctx.fillStyle = 'rgba(79, 141, 247, 0.2)';
      ctx.fill();

      // Core dot
      ctx.beginPath();
      ctx.arc(0, 0, 6.5, 0, Math.PI * 2);
      ctx.fillStyle = danger;
      ctx.fill();
      ctx.lineWidth = 2.2;
      ctx.strokeStyle = '#ffffff';
      ctx.stroke();
      ctx.restore();
    }

    ctx.restore();
  }, [
    canvasSize,
    center,
    zoom,
    mapLayer,
    showRoads,
    roadEdges,
    campus.landmarks,
    favorites,
    route,
    trail,
    rejoinGuide,
    checkpoints,
    simMode,
    startPos,
    currentPos,
    headingDeg,
    activeTab,
    midpointHandles,
    toDisplay,
    wgsToCanvas,
    ensureTile,
    tileTick,
  ]);

  // Hit-test helper for waypoints and midpoints
  const hitTestPoint = (cx: number, cy: number) => {
    for (let i = route.waypoints.length - 1; i >= 0; i--) {
      const p = wgsToCanvas(route.waypoints[i]);
      if (Math.hypot(p.x - cx, p.y - cy) <= 12) {
        return { kind: 'waypoint' as const, index: i };
      }
    }
    if (activeTab === 'plan') {
      for (const mid of midpointHandles) {
        const p = wgsToCanvas(mid.pos);
        if (Math.hypot(p.x - cx, p.y - cy) <= 9) {
          return { kind: 'midpoint' as const, insertIdx: mid.insertIdx, pos: mid.pos };
        }
      }
    }
    return null;
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const cx = e.clientX - rect.left;
    const cy = e.clientY - rect.top;

    if (e.button === 1) {
      e.preventDefault();
    }
    if (e.button === 2) return; // handled in onContextMenu

    const forcePan = e.button === 1 || (e.button === 0 && e.shiftKey);
    if (!forcePan) {
      const hit = hitTestPoint(cx, cy);
      if (hit?.kind === 'waypoint' && activeTab === 'plan' && e.button === 0) {
        e.currentTarget.setPointerCapture(e.pointerId);
        dragRef.current = {
          kind: 'waypoint',
          index: hit.index,
          origPos: route.waypoints[hit.index],
          moved: false,
        };
        return;
      }

      if (hit?.kind === 'midpoint' && e.button === 0) {
        onInsertPoint(hit.insertIdx, hit.pos);
        return;
      }
    }

    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = {
      kind: 'pan',
      startX: cx,
      startY: cy,
      origCenter: centerRef.current,
      moved: false,
      suppressClick: forcePan,
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const cx = e.clientX - rect.left;
    const cy = e.clientY - rect.top;
    setCursorWgs(canvasToWgs(cx, cy));

    const drag = dragRef.current;
    if (drag.kind === 'waypoint') {
      drag.moved = true;
      const pt = canvasToWgs(cx, cy);
      onMovePoint(drag.index, pt, false);
      return;
    }
    if (drag.kind === 'pan') {
      const dx = cx - drag.startX;
      const dy = cy - drag.startY;
      if (drag.moved || Math.hypot(dx, dy) >= 5) {
        if (!drag.moved) {
          drag.moved = true;
          userPannedRef.current = true;
          setIsPanning(true);
        }
        const z = zoomRef.current;
        const dispOrig = toDisplay(drag.origCenter);
        const origPx = latLonToWorldPx(dispOrig.lat, dispOrig.lon, z);
        applyCenter(fromDisplay(worldPxToLatLon(origPx.x - dx, origPx.y - dy, z)));
      }
      return;
    }

    const hit = hitTestPoint(cx, cy);
    setHoverHandle(Boolean(hit));
    if (hit?.kind === 'waypoint') {
      e.currentTarget.setAttribute('data-tip-title', `路线控制点 #${hit.index + 1}`);
      e.currentTarget.setAttribute(
        'data-tip',
        activeTab === 'plan'
          ? '按住左键拖拽可实时改线；在此点上单击鼠标右键可直接删除（Ctrl+Z 撤销）。'
          : '切回「路线规划 (Ctrl+1)」可拖拽微调或右键删除此控制点。'
      );
    } else if (hit?.kind === 'midpoint') {
      e.currentTarget.setAttribute('data-tip-title', `线段中点插点 (+)`);
      e.currentTarget.setAttribute('data-tip', '单击左键在此两控制点中间插入一个新控制点，用于精细贴合弯道。');
    } else if (e.currentTarget.hasAttribute('data-tip')) {
      e.currentTarget.removeAttribute('data-tip');
      e.currentTarget.removeAttribute('data-tip-title');
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const cx = e.clientX - rect.left;
    const cy = e.clientY - rect.top;
    const drag = dragRef.current;
    dragRef.current = { kind: 'none' };
    setIsPanning(false);

    if (drag.kind === 'waypoint') {
      if (drag.moved) {
        onMovePoint(drag.index, canvasToWgs(cx, cy), true);
      }
      return;
    }

    if (drag.kind === 'pan' && !drag.moved && !drag.suppressClick && e.button === 0 && !e.shiftKey) {
      const pt = canvasToWgs(cx, cy);
      if (pickSpotMode && onPickSpotPos) {
        onPickSpotPos(pt);
      } else if (pickStartMode) {
        setPickStartMode(false);
        onPickStartPos(pt);
      } else if (activeTab === 'plan') {
        onAddPoint(pt);
      }
    }
  };

  const handlePointerCancel = () => {
    dragRef.current = { kind: 'none' };
    setIsPanning(false);
  };

  const handleContextMenu = (e: React.MouseEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    const rect = e.currentTarget.getBoundingClientRect();
    const cx = e.clientX - rect.left;
    const cy = e.clientY - rect.top;
    const hit = hitTestPoint(cx, cy);
    if (hit?.kind === 'waypoint' && activeTab === 'plan') {
      setContextMenu(null);
      onRemovePoint(hit.index);
      return;
    }
    const pt = canvasToWgs(cx, cy);
    const menuW = 190;
    const menuH = 160;
    const x = Math.max(8, Math.min(rect.width - menuW - 8, cx));
    const y = Math.max(8, Math.min(rect.height - menuH - 8, cy));
    setContextMenu({ x, y, pt });
  };

  const handleWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    setContextMenu(null);
    const curZoom = zoomRef.current;
    const curCenter = centerRef.current;
    const delta = e.deltaY < 0 ? 1 : -1;
    const nextZoom = Math.max(4, Math.min(19, curZoom + delta));
    if (nextZoom === curZoom) return;

    const rect = e.currentTarget.getBoundingClientRect();
    const mx = e.clientX - rect.left;
    const my = e.clientY - rect.top;
    const cw = canvasSize.w;
    const ch = canvasSize.h;

    // Cursor-anchored zoom: keep the geographic point under (mx, my) fixed
    const dispCurCenter = toDisplay(curCenter);
    const curCenterPx = latLonToWorldPx(dispCurCenter.lat, dispCurCenter.lon, curZoom);
    const anchorWgs = fromDisplay(
      worldPxToLatLon(curCenterPx.x + (mx - cw / 2), curCenterPx.y + (my - ch / 2), curZoom)
    );

    const dispAnchor = toDisplay(anchorWgs);
    const anchorPxNext = latLonToWorldPx(dispAnchor.lat, dispAnchor.lon, nextZoom);
    const newCenter = fromDisplay(
      worldPxToLatLon(anchorPxNext.x - (mx - cw / 2), anchorPxNext.y - (my - ch / 2), nextZoom)
    );

    applyZoom(nextZoom);
    applyCenter(newCenter);
  };

  // Floating 360° Joystick pointer logic
  const updateJoystickFromPointer = (clientX: number, clientY: number) => {
    const pad = joyPadRef.current;
    if (!pad) return;
    const rect = pad.getBoundingClientRect();
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    const maxR = rect.width / 2 - 16;
    const dx = clientX - cx;
    const dy = clientY - cy;
    const dist = Math.hypot(dx, dy);
    const clampedDist = Math.min(maxR, dist);
    const ratio = dist > 0.01 ? clampedDist / dist : 0;
    const kx = dx * ratio;
    const ky = dy * ratio;
    const bearing = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
    const strength = Math.min(1, clampedDist / maxR);
    setJoyKnob({ x: kx, y: ky, active: true, bearing });
    onJoystickMove(bearing, strength);
  };

  const fitRouteView = () => {
    const pts = route.resolvedPolyline.length > 0 ? route.resolvedPolyline : route.waypoints;
    if (pts.length === 0) {
      applyCenter(startPos);
      return;
    }
    const avgLat = pts.reduce((s, p) => s + p.lat, 0) / pts.length;
    const avgLon = pts.reduce((s, p) => s + p.lon, 0) / pts.length;
    applyCenter({ lat: avgLat, lon: avgLon });
    let maxSpan = 0;
    for (const p of pts) {
      maxSpan = Math.max(maxSpan, haversineM({ lat: avgLat, lon: avgLon }, p));
    }
    if (maxSpan > 900) applyZoom(15);
    else if (maxSpan > 400) applyZoom(16);
    else applyZoom(17);
  };

  const cursorGcj = wgs84ToGcj02(cursorWgs.lat, cursorWgs.lon);
  const showStartGuide =
    !startConfirmed && route.waypoints.length === 0 && !hasResumableProgress;
  const metersPerPx =
    (156543.03392 * Math.cos((center.lat * Math.PI) / 180)) / Math.pow(2, zoom);
  const scaleInfo = chooseScaleBar(metersPerPx);

  return (
    <section className="map-stage" aria-label="交互地图工作区">
      {/* Compact 2-Row Map Toolbar */}
      <div className="map-toolbar">
        <div className="map-toolbar-row">
          <select
            className="select"
            style={{ width: 112, height: 27, fontSize: '0.72rem' }}
            value={mapLayer}
            onChange={(e) => onChangeLayer(e.target.value as MapLayerId)}
            aria-label="底图图层"
            data-tip-title="切换地图底图图层"
            data-tip="支持高德深色 / 高德矢量 / 高德卫星影像 / OpenStreetMap 等多源底图，自动精确处理 GCJ-02 与 WGS-84 坐标偏移。"
          >
            {LAYER_OPTIONS.map((opt) => (
              <option key={opt.id} value={opt.id}>
                {opt.label}
              </option>
            ))}
          </select>

          <label
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 5,
              fontSize: '0.72rem',
              color: 'var(--text-secondary)',
              padding: '0 6px',
              cursor: 'pointer',
            }}
            data-tip-title="显示校园步行路网"
            data-tip="在地图上叠加绘出已缓存的校园道路拓扑线，方便查看哪些小路支持自动贴路吸附。"
          >
            <input
              type="checkbox"
              checked={showRoads}
              onChange={(e) => onToggleShowRoads(e.target.checked)}
            />
            路网
          </label>

          <button
            type="button"
            className="btn btn-secondary btn-xs"
            disabled={refreshingRoads}
            onClick={() => {
              setRefreshingRoads(true);
              void Promise.resolve(onRefreshRoads(getViewportBbox())).finally(() =>
                setRefreshingRoads(false)
              );
            }}
            data-tip-title="拉取并缓存当前视野路网"
            data-tip="从 OpenStreetMap 在线拉取当前屏幕范围内的最新校园步道与操场路径并永久缓存到本地，提升自动贴路准确度。"
          >
            <RefreshCw size={11} className={refreshingRoads ? 'spin' : ''} />
            刷新路网
          </button>

          <button
            type="button"
            className={`btn btn-xs ${pickStartMode ? 'btn-primary' : 'btn-secondary'}`}
            onClick={() => setPickStartMode((v) => !v)}
            data-tip-title="地图点选起跑点"
            data-tip="开启后在地图任意位置点一下左键，即可将该处设为新的起跑点并将虚拟定位瞬移过去（也可随时右键地图设起点）。"
            data-tip-kbd="Esc 取消"
          >
            <Crosshair size={11} />
            {pickStartMode ? '请在地图点击起点' : '设起点'}
          </button>

          <div style={{ marginLeft: 'auto', display: 'flex', alignItems: 'center', gap: 4 }}>
            <span
              className="status-pill"
              style={{ height: 23, fontSize: '0.65rem' }}
              data-tip-title="地图瓦片缓存状态"
              data-tip="显示当前内存与本地磁盘已缓存的地图瓦片数量；本地缓存后即使断网也可流畅浏览。"
            >
              瓦片 {tileStats.memoryCount + tileStats.cachedCount} · 失败 {tileStats.failedCount}
            </span>
            <button
              type="button"
              className="btn btn-secondary btn-xs"
              onClick={() => {
                tileImagesRef.current.clear();
                setTileTick((n) => n + 1);
                onRetryTiles();
              }}
              data-tip-title="重新加载失败瓦片"
              data-tip="清除瓦片冷却状态并重新请求刚才因网络波动未加载成功的地图区块。"
            >
              <RotateCcw size={11} />
              重试
            </button>
          </div>
        </div>

        <div className="map-toolbar-row">
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
            <button
              type="button"
              className="icon-btn"
              style={{ width: 25, height: 25 }}
              onClick={() => applyZoom((z) => Math.max(4, z - 1))}
              title="缩小 (可缩至全国/省级)"
            >
              <Minus size={12} />
            </button>
            <span className="mono" style={{ fontSize: '0.7rem', padding: '0 4px', color: 'var(--text-secondary)' }}>
              Z{zoom}
            </span>
            <button
              type="button"
              className="icon-btn"
              style={{ width: 25, height: 25 }}
              onClick={() => applyZoom((z) => Math.min(19, z + 1))}
              title="放大"
            >
              <Plus size={12} />
            </button>
          </div>

          <button
            type="button"
            className="btn btn-secondary btn-xs"
            onClick={() => {
              userPannedRef.current = false;
              applyCenter(currentPos);
            }}
            data-tip-title="视角对准跑者当前位置"
            data-tip="将地图中心移回红点（当前实时虚拟 GPS 位置），若开启了视角跟随还会恢复自动跟随。"
          >
            <LocateFixed size={11} />
            当前
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-xs"
            onClick={() => applyCenter(startPos)}
            data-tip-title="视角回到起跑点"
            data-tip="将地图中心移至绿色起跑点标记处（仅移动画面视角，不会打断正在进行的跑步）。"
          >
            <MapPin size={11} />
            起点
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-xs"
            onClick={fitRouteView}
            data-tip-title="自适应总览整条路线"
            data-tip="自动计算整条规划轨迹的范围并缩放到最合适的地图视野。"
          >
            <RouteIcon size={11} />
            路线
          </button>

          <span style={{ marginLeft: 'auto', fontSize: '0.68rem', color: pickSpotMode || pickStartMode ? 'var(--accent)' : 'var(--text-tertiary)' }}>
            {pickSpotMode
              ? '点选模式：左键拾取地点坐标 · Esc 取消'
              : pickStartMode
                ? '点选起点：左键点击地图任意位置 · Esc 取消'
                : activeTab === 'plan'
                  ? '左键加点 · 拖拽平移 · 右键菜单/删点 · 滚轮缩放'
                  : '滚轮缩放 · 拖拽平移 · 右键菜单'}
          </span>
        </div>
      </div>

      {/* High-DPI Canvas Viewport */}
      <div className="map-canvas-wrap" ref={wrapRef}>
        <canvas
          ref={canvasRef}
          className={`map-canvas ${
            isPanning
              ? 'is-panning'
              : hoverHandle
                ? 'is-hover-handle'
                : ''
          }`}
          onPointerDown={(e) => {
            if (contextMenu) setContextMenu(null);
            handlePointerDown(e);
          }}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerCancel}
          onContextMenu={handleContextMenu}
          onWheel={handleWheel}
        />

        {/* Sleek Non-Blocking Top Floating Start Bar */}
        {showStartGuide && (
          <div className="start-guide-bar" role="status" aria-label="快速定位起点">
            <span className="start-guide-bar-label">
              <MapPin size={12} style={{ color: 'var(--accent)' }} />
              未锁定起点
            </span>
            <button
              type="button"
              className="btn btn-primary btn-xs"
              disabled={locatingGps}
              onClick={() => {
                setPickStartMode(false);
                onLocateUserGps();
              }}
            >
              {locatingGps ? <Loader2 size={11} className="spin" /> : <Navigation size={11} />}
              {locatingGps ? '定位中...' : 'GPS 定位'}
            </button>
            <button
              type="button"
              className={`btn btn-xs ${pickStartMode ? 'btn-soft' : 'btn-secondary'}`}
              onClick={() => setPickStartMode((v) => !v)}
            >
              <Crosshair size={11} />
              {pickStartMode ? '请点击地图' : '点选起点'}
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-xs"
              onClick={() => {
                setPickStartMode(false);
                applyCenter(startPos);
                onConfirmStartHere();
              }}
              title={`使用当前候选点 (${startPos.lat.toFixed(5)}, ${startPos.lon.toFixed(5)})`}
            >
              <LocateFixed size={11} />
              用此处起步
            </button>
            {onDismissStartGuide && (
              <button
                type="button"
                className="icon-btn"
                style={{ width: 20, height: 20 }}
                title="收起提示条"
                onClick={onDismissStartGuide}
              >
                <X size={11} />
              </button>
            )}
          </div>
        )}

        {/* Modern Right-Click Context Menu */}
        {contextMenu && (
          <div
            className="map-context-menu"
            style={{ left: contextMenu.x, top: contextMenu.y }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="map-context-coord tabular-nums">
              {contextMenu.pt.lat.toFixed(6)}, {contextMenu.pt.lon.toFixed(6)}
            </div>
            <button
              type="button"
              className="map-context-item"
              onClick={() => {
                const pt = contextMenu.pt;
                setContextMenu(null);
                setPickStartMode(false);
                onPickStartPos(pt);
              }}
            >
              <Crosshair size={13} />
              设为起跑点并瞬移到此
            </button>
            <button
              type="button"
              className="map-context-item"
              onClick={() => {
                const pt = contextMenu.pt;
                setContextMenu(null);
                onAddPoint(pt);
              }}
            >
              <Plus size={13} />
              在此添加路线控制点
            </button>
            {onPickSpotPos && (
              <button
                type="button"
                className="map-context-item"
                onClick={() => {
                  const pt = contextMenu.pt;
                  setContextMenu(null);
                  onPickSpotPos(pt);
                }}
              >
                <Star size={13} />
                保存为自定义地点
              </button>
            )}
            <button
              type="button"
              className="map-context-item"
              onClick={() => {
                const pt = contextMenu.pt;
                setContextMenu(null);
                if (onCopyCoords) {
                  onCopyCoords(pt);
                } else {
                  void navigator.clipboard?.writeText(`${pt.lat.toFixed(6)}, ${pt.lon.toFixed(6)}`);
                }
              }}
            >
              <Copy size={13} />
              复制坐标 (WGS-84)
            </button>
          </div>
        )}

        {/* Floating 360° Interactive Joystick in run mode */}
        {activeTab === 'run' && (
          <div className="floating-joystick">
            <div style={{ fontSize: '0.66rem', color: 'var(--text-secondary)', fontWeight: 600 }}>
              360° 浮层摇杆 {joyKnob.active ? `· ${Math.round(joyKnob.bearing)}°` : ''}
            </div>
            <div
              ref={joyPadRef}
              className="joystick-pad"
              onPointerDown={(e) => {
                e.currentTarget.setPointerCapture(e.pointerId);
                updateJoystickFromPointer(e.clientX, e.clientY);
              }}
              onPointerMove={(e) => {
                if (e.buttons > 0) updateJoystickFromPointer(e.clientX, e.clientY);
              }}
              onPointerUp={() => {
                setJoyKnob({ x: 0, y: 0, active: false, bearing: 0 });
                onJoystickRelease();
              }}
              onPointerCancel={() => {
                setJoyKnob({ x: 0, y: 0, active: false, bearing: 0 });
                onJoystickRelease();
              }}
            >
              <span className="joystick-compass n">N</span>
              <span className="joystick-compass s">S</span>
              <span className="joystick-compass w">W</span>
              <span className="joystick-compass e">E</span>
              <div
                className="joystick-knob"
                style={{
                  transform: `translate(calc(-50% + ${joyKnob.x}px), calc(-50% + ${joyKnob.y}px))`,
                }}
              />
            </div>
          </div>
        )}

        {/* Bottom Dual-Coord & Scale HUD */}
        <div className="map-hud-bottom">
          <div className="map-hud-pill">
            <div className="scale-bar-box">
              <span className="scale-bar-label">
                {scaleInfo.label} · Z{zoom}
              </span>
              <div className="scale-bar-line" style={{ width: scaleInfo.px }} />
            </div>
          </div>

          <div className="map-hud-pill mono tabular-nums" style={{ gap: 12 }}>
            <span>
              WGS {cursorWgs.lat.toFixed(5)}, {cursorWgs.lon.toFixed(5)}
            </span>
            <span style={{ color: 'var(--text-tertiary)' }}>|</span>
            <span>
              GCJ {cursorGcj.lat.toFixed(5)}, {cursorGcj.lon.toFixed(5)}
            </span>
          </div>

          <div className="map-hud-pill">
            <span>
              {roadSummary.sourceType === 'none'
                ? '无本地路网（点刷新路网加载）'
                : roadSummary.label}
            </span>
          </div>
        </div>
      </div>
    </section>
  );
}
