import { useEffect, useMemo, useState } from 'react';
import {
  Check,
  Compass,
  Crosshair,
  FolderOpen,
  Gamepad2,
  Link2,
  Loader2,
  LocateFixed,
  MapPin,
  Navigation,
  Pencil,
  Plus,
  Redo2,
  Route,
  Save,
  Search,
  Settings2,
  Star,
  Trash2,
  Undo2,
  Unlink2,
  X,
} from 'lucide-react';
import { api } from '../api';
import chinaRegionsRaw from '../data/chinaRegions.json';
import type {
  CampusProfile,
  FavoriteSpot,
  LatLon,
  NavTab,
  PlaceSearchResult,
  PresetEntry,
  RouteState,
} from '../types';

interface RegionNode {
  n: string;
  a: number;
  o: number;
  c?: RegionNode[];
}

const CHINA_REGIONS = chinaRegionsRaw as RegionNode[];

interface LeftRailProps {
  activeTab: NavTab;
  campus: CampusProfile;
  favorites: FavoriteSpot[];
  presets: PresetEntry[];
  route: RouteState;
  currentPos: LatLon;
  amapKey: string;
  locatingGps?: boolean;
  pickSpotMode?: boolean;
  pickedSpotPos?: { pt: LatLon; seq: number } | null;
  onChangeTab: (tab: NavTab) => void;
  onFocusPoint: (pt: LatLon, label?: string, zoom?: number) => void;
  onSetStartHere: (pt: LatLon, moveCurrent: boolean) => void;
  onLocateUserGps: () => void;
  onReadMumuGps: () => void;
  onTogglePickSpotMode: (active: boolean) => void;
  onAddFavorite: (name: string, pt: LatLon) => void;
  onUpdateFavorite: (id: string, name: string, pt: LatLon) => void;
  onRemoveFavorite: (id: string) => void;
  onRemoveLandmark: (id: string) => void;
  onSavePreset: (name: string) => void;
  onLoadPreset: (path: string) => void;
  onDeletePreset: (path: string) => void;
  onToggleSegSnap: (segIdx: number) => void;
  onRemoveWaypoint: (idx: number) => void;
  onUndo: () => void;
  onRedo: () => void;
}

const CAT_LABEL: Record<string, string> = {
  stadium: '田径场',
  gate: '校门',
  building: '建筑',
  dorm: '公寓',
  landmark: '地标',
};

export function LeftRail({
  activeTab,
  campus,
  favorites,
  presets,
  route,
  currentPos,
  amapKey,
  locatingGps = false,
  pickSpotMode = false,
  pickedSpotPos = null,
  onChangeTab,
  onFocusPoint,
  onSetStartHere,
  onLocateUserGps,
  onReadMumuGps,
  onTogglePickSpotMode,
  onAddFavorite,
  onUpdateFavorite,
  onRemoveFavorite,
  onRemoveLandmark,
  onSavePreset,
  onLoadPreset,
  onDeletePreset,
  onToggleSegSnap,
  onRemoveWaypoint,
  onUndo,
  onRedo,
}: LeftRailProps) {
  const [query, setQuery] = useState('');
  const [searching, setSearching] = useState(false);
  const [searchTouched, setSearchTouched] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchResults, setSearchResults] = useState<PlaceSearchResult[]>([]);
  const [provName, setProvName] = useState('');
  const [cityName, setCityName] = useState('');
  const [distName, setDistName] = useState('');
  const [presetName, setPresetName] = useState('');
  const [spotFormOpen, setSpotFormOpen] = useState(false);
  const [editingSpotId, setEditingSpotId] = useState<string | null>(null);
  const [spotName, setSpotName] = useState('');
  const [spotCoordText, setSpotCoordText] = useState('');
  const [spotError, setSpotError] = useState<string | null>(null);

  const selectedProvince = useMemo(
    () => CHINA_REGIONS.find((p) => p.n === provName) ?? null,
    [provName]
  );
  const cities = selectedProvince?.c ?? [];
  const selectedCity = useMemo(
    () => cities.find((c) => c.n === cityName) ?? null,
    [cities, cityName]
  );
  const districts = selectedCity?.c ?? [];
  const selectedDistrict = useMemo(
    () => districts.find((d) => d.n === distName) ?? null,
    [districts, distName]
  );

  const activeRegionLabel = useMemo(() => {
    const parts = [provName, cityName !== provName ? cityName : '', distName].filter(Boolean);
    return parts.join(' · ');
  }, [provName, cityName, distName]);

  const activeRegionHint = useMemo(() => {
    const parts = [provName, cityName !== provName ? cityName : '', distName].filter(Boolean);
    return parts.join('');
  }, [provName, cityName, distName]);

  const activeRegionCenter = useMemo<LatLon | null>(() => {
    const node = selectedDistrict ?? selectedCity ?? selectedProvince;
    return node ? { lat: node.a, lon: node.o } : null;
  }, [selectedDistrict, selectedCity, selectedProvince]);

  const handleSelectProvince = (nextProv: string) => {
    setProvName(nextProv);
    setCityName('');
    setDistName('');
    if (!nextProv) return;
    const pNode = CHINA_REGIONS.find((p) => p.n === nextProv);
    if (!pNode) return;
    // Municipalities (e.g. 北京 -> 北京市) only have 1 city: auto-select it for smoother 2-click UX
    if (pNode.c && pNode.c.length === 1) {
      const onlyCity = pNode.c[0];
      setCityName(onlyCity.n);
      onFocusPoint({ lat: onlyCity.a, lon: onlyCity.o }, onlyCity.n, 11);
    } else {
      onFocusPoint({ lat: pNode.a, lon: pNode.o }, pNode.n, 7);
    }
  };

  const handleSelectCity = (nextCity: string) => {
    setCityName(nextCity);
    setDistName('');
    if (!nextCity) return;
    const cNode = cities.find((c) => c.n === nextCity);
    if (cNode) {
      onFocusPoint({ lat: cNode.a, lon: cNode.o }, cNode.n, 11);
    }
  };

  const handleSelectDistrict = (nextDist: string) => {
    setDistName(nextDist);
    if (!nextDist) return;
    const dNode = districts.find((d) => d.n === nextDist);
    if (dNode) {
      onFocusPoint({ lat: dNode.a, lon: dNode.o }, dNode.n, 14);
    }
  };

  const resetRegion = () => {
    setProvName('');
    setCityName('');
    setDistName('');
  };

  useEffect(() => {
    if (!pickedSpotPos) return;
    setSpotFormOpen(true);
    setSpotCoordText(`${pickedSpotPos.pt.lat.toFixed(6)}, ${pickedSpotPos.pt.lon.toFixed(6)}`);
    setSpotError(null);
  }, [pickedSpotPos]);

  const parseCoordText = (raw: string): LatLon | null => {
    const m = raw.trim().match(/^(-?\d+(?:\.\d+)?)\s*[,，\s]\s*(-?\d+(?:\.\d+)?)$/);
    if (!m) return null;
    const lat = Number(m[1]);
    const lon = Number(m[2]);
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null;
    if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return null;
    return { lat, lon };
  };

  const openAddSpotForm = () => {
    setEditingSpotId(null);
    setSpotName(`地点 ${favorites.length + 1}`);
    setSpotCoordText(`${currentPos.lat.toFixed(6)}, ${currentPos.lon.toFixed(6)}`);
    setSpotError(null);
    setSpotFormOpen(true);
  };

  const openEditSpotForm = (fav: FavoriteSpot) => {
    setEditingSpotId(fav.id);
    setSpotName(fav.name);
    setSpotCoordText(`${fav.lat.toFixed(6)}, ${fav.lon.toFixed(6)}`);
    setSpotError(null);
    setSpotFormOpen(true);
  };

  const closeSpotForm = () => {
    setSpotFormOpen(false);
    setEditingSpotId(null);
    setSpotError(null);
    if (pickSpotMode) onTogglePickSpotMode(false);
  };

  const handleSaveSpot = () => {
    const parsed = parseCoordText(spotCoordText);
    if (!parsed) {
      setSpotError('请输入有效坐标：纬度, 经度（如 39.9042, 116.4074）');
      return;
    }
    const cleanName = spotName.trim() || `地点 ${favorites.length + 1}`;
    if (editingSpotId) {
      onUpdateFavorite(editingSpotId, cleanName, parsed);
    } else {
      onAddFavorite(cleanName, parsed);
    }
    closeSpotForm();
  };

  const handleSearch = async () => {
    const q = query.trim();
    if (!q) {
      setSearchResults([]);
      setSearchTouched(false);
      setSearchError(null);
      return;
    }
    const coordMatch = q.match(/^(-?\d+(?:\.\d+)?)\s*[,，\s]\s*(-?\d+(?:\.\d+)?)$/);
    if (coordMatch) {
      const lat = Number(coordMatch[1]);
      const lon = Number(coordMatch[2]);
      if (Number.isFinite(lat) && Number.isFinite(lon)) {
        onFocusPoint({ lat, lon }, '坐标跳转', 17);
      }
    }
    setSearching(true);
    setSearchTouched(true);
    setSearchError(null);
    try {
      const res = await api.search_place({
        query: q,
        amapKey: amapKey || undefined,
        regionHint: activeRegionHint || undefined,
        biasLat: activeRegionCenter?.lat ?? currentPos.lat,
        biasLon: activeRegionCenter?.lon ?? currentPos.lon,
      });
      setSearchResults(res);
    } catch (err: unknown) {
      setSearchResults([]);
      setSearchError(typeof err === 'string' ? err : '地名搜索失败，请检查网络或直接用省-市-区选区');
    } finally {
      setSearching(false);
    }
  };

  return (
    <aside className="app-sidebar" aria-label="主导航与定位库">
      <div className="nav-group">
        <div className="sidebar-heading">工作台导航</div>
        <button
          type="button"
          className={`nav-item ${activeTab === 'plan' ? 'is-active' : ''}`}
          onClick={() => onChangeTab('plan')}
          data-tip-title="路线规划模式"
          data-tip="在地图上左键点选校园道路生成跑步轨迹，配置折线闭合 / 单路往返 / 6点操场与道路吸附参数。"
          data-tip-kbd="Ctrl+1"
        >
          <span className="nav-icon">
            <Route size={15} />
          </span>
          <span>路线规划</span>
          <span className="nav-shortcut">Ctrl+1</span>
        </button>
        <button
          type="button"
          className={`nav-item ${activeTab === 'run' ? 'is-active' : ''}`}
          onClick={() => onChangeTab('run')}
          data-tip-title="摇杆巡航与拟人配速"
          data-tip="实时调节多层随机配速区间、步态波形、急弯减速，或用 360° 浮层摇杆与 WASD 键手动接管方向。"
          data-tip-kbd="Ctrl+2"
        >
          <span className="nav-icon">
            <Gamepad2 size={15} />
          </span>
          <span>摇杆巡航</span>
          <span className="nav-shortcut">Ctrl+2</span>
        </button>
        <button
          type="button"
          className={`nav-item ${activeTab === 'system' ? 'is-active' : ''}`}
          onClick={() => onChangeTab('system')}
          data-tip-title="目标软件与反模拟器加固"
          data-tip="切换 8 款高校校园跑软件或自定义包名，执行 10 项反检测体检、一键伪装加固、一键装 MuMu12 与联网装乐跑 4.3.1。"
          data-tip-kbd="Ctrl+3"
        >
          <span className="nav-icon">
            <Settings2 size={15} />
          </span>
          <span>软件与反检测</span>
          <span className="nav-shortcut">Ctrl+3</span>
        </button>
      </div>

      {/* 定位与选区卡 */}
      <section className="rail-card">
        <div className="rail-card-head">
          <span className="rail-card-title">
            <Compass size={13} />
            定位与选区
          </span>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 5 }}>
          <button
            type="button"
            className="btn btn-soft btn-xs"
            disabled={locatingGps}
            onClick={onLocateUserGps}
            data-tip-title="自动三级 GPS 定位"
            data-tip="依次尝试 Windows 系统定位服务 → MuMu12 实时虚拟定位 → 网络 IP 粗定位，快速飞移到你当前所在城市或校区。"
          >
            {locatingGps ? <Loader2 size={11} className="spin" /> : <LocateFixed size={11} />}
            {locatingGps ? '定位中...' : 'GPS 定位'}
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-xs"
            onClick={onReadMumuGps}
            data-tip-title="读取模拟器当前坐标"
            data-tip="从已连接的 MuMu12 模拟器读取当前 GPS 坐标并跳转地图视野。"
          >
            <Navigation size={11} />
            读取 MuMu
          </button>
        </div>

        {/* 省 → 市 → 区/县 逐级手选区域 */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          <div style={{ fontSize: '0.64rem', color: 'var(--text-tertiary)' }}>
            手选区域（省 → 市 → 区/县，选即缩放）
          </div>
          <div className="region-cascade-grid">
            <select
              className="select region-select"
              value={provName}
              onChange={(e) => handleSelectProvince(e.target.value)}
              data-tip-title="1. 选择省份 / 直辖市"
              data-tip="离线内置全国 35 个省级行政区，选中后地图自动平滑缩放至省级视野 (Z7)。"
            >
              <option value="">省份</option>
              {CHINA_REGIONS.map((p) => (
                <option key={p.n} value={p.n}>
                  {p.n}
                </option>
              ))}
            </select>
            <select
              className="select region-select"
              value={cityName}
              disabled={!selectedProvince || cities.length === 0}
              onChange={(e) => handleSelectCity(e.target.value)}
              data-tip-title="2. 选择地级市"
              data-tip="选中城市后地图自动缩放至城市视野 (Z11)，并将下方地名搜索锁定在该市范围。"
            >
              <option value="">城市</option>
              {cities.map((c) => (
                <option key={c.n} value={c.n}>
                  {c.n}
                </option>
              ))}
            </select>
            <select
              className="select region-select"
              value={distName}
              disabled={!selectedCity || districts.length === 0}
              onChange={(e) => handleSelectDistrict(e.target.value)}
              data-tip-title="3. 选择区 / 县"
              data-tip="覆盖全国 3,341 个区县，选中后直达区县级视野 (Z14)，方便快速找到大学城与校区操场。"
            >
              <option value="">区县</option>
              {districts.map((d) => (
                <option key={d.n} value={d.n}>
                  {d.n}
                </option>
              ))}
            </select>
          </div>
          {activeRegionLabel && (
            <div className="region-crumb">
              <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                已选：{activeRegionLabel}
              </span>
              <button
                type="button"
                className="icon-btn"
                style={{ width: 16, height: 16 }}
                title="清空区域筛选"
                onClick={resetRegion}
              >
                <X size={10} />
              </button>
            </div>
          )}
        </div>

        {/* 智能地名搜索 */}
        <div style={{ display: 'flex', gap: 5 }}>
          <input
            className="input"
            value={query}
            placeholder={
              activeRegionLabel ? `在当前区域搜学校/操场...` : '搜学校、地名或 lat, lon'
            }
            onChange={(e) => {
              setQuery(e.target.value);
              if (!e.target.value.trim()) {
                setSearchResults([]);
                setSearchTouched(false);
                setSearchError(null);
              }
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleSearch();
            }}
          />
          {query && (
            <button
              type="button"
              className="icon-btn"
              onClick={() => {
                setQuery('');
                setSearchResults([]);
                setSearchTouched(false);
                setSearchError(null);
              }}
              title="清空搜索"
            >
              <X size={12} />
            </button>
          )}
          <button
            type="button"
            className="icon-btn"
            onClick={() => void handleSearch()}
            disabled={searching}
            data-tip-title="多源智能地名检索"
            data-tip="支持搜索大学、校区、田径场名称，也支持直接输入「纬度, 经度」回车秒跳（自动识别系统代理与离线行政区）。"
            data-tip-kbd="Enter"
          >
            {searching ? <Loader2 size={13} className="spin" /> : <Search size={13} />}
          </button>
        </div>

        {searchError && (
          <div style={{ fontSize: '0.64rem', color: 'var(--danger)', lineHeight: 1.4 }}>
            {searchError}
          </div>
        )}

        {!searching && searchTouched && !searchError && searchResults.length === 0 && (
          <div style={{ fontSize: '0.64rem', color: 'var(--text-tertiary)', lineHeight: 1.45 }}>
            未找到「{query.trim()}」，可尝试先选上方省/市/区再搜，或直接粘贴「纬度, 经度」。
          </div>
        )}

        {searchResults.length > 0 && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
            {searchResults.slice(0, 6).map((item, idx) => (
              <div key={`${item.name}-${idx}`} className="list-row" style={{ justifyContent: 'space-between' }}>
                <button
                  type="button"
                  style={{ flex: 1, textAlign: 'left', minWidth: 0 }}
                  onClick={() =>
                    onFocusPoint(
                      { lat: item.lat, lon: item.lon },
                      item.name,
                      item.source === 'region' ? 13 : 16
                    )
                  }
                >
                  <div style={{ fontSize: '0.72rem', fontWeight: 550, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    {item.name}
                  </div>
                  <div style={{ fontSize: '0.61rem', color: 'var(--text-tertiary)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    [{item.district}] {item.address}
                  </div>
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 22, height: 22 }}
                  onClick={() => onAddFavorite(item.name, { lat: item.lat, lon: item.lon })}
                  title="保存到自定义地点"
                >
                  <Star size={11} />
                </button>
                <button
                  type="button"
                  className="btn btn-soft btn-xs"
                  onClick={() => onSetStartHere({ lat: item.lat, lon: item.lon }, true)}
                  title="设为起跑点并移至此处"
                >
                  设为起点
                </button>
              </div>
            ))}
          </div>
        )}

        {campus.landmarks.length > 0 && (
          <>
            <div style={{ fontSize: '0.65rem', color: 'var(--text-tertiary)', marginTop: 2 }}>
              校区地标（点 × 可移除）
            </div>
            <div className="chip-grid-2">
              {campus.landmarks.map((lm) => (
                <div key={lm.id} className="landmark-chip-wrap">
                  <button
                    type="button"
                    className="landmark-chip"
                    title={`${lm.name}${lm.note ? ` · ${lm.note}` : ''}（单击定位，双击设为起点）`}
                    onClick={() => onFocusPoint({ lat: lm.lat, lon: lm.lon }, lm.name)}
                    onDoubleClick={() => onSetStartHere({ lat: lm.lat, lon: lm.lon }, true)}
                  >
                    <span className="landmark-chip-name">{lm.name}</span>
                    <span className="landmark-chip-cat">{CAT_LABEL[lm.category] ?? lm.category}</span>
                  </button>
                  <button
                    type="button"
                    className="landmark-chip-del"
                    title={`移除地标「${lm.name}」`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onRemoveLandmark(lm.id);
                    }}
                  >
                    <X size={10} />
                  </button>
                </div>
              ))}
            </div>
          </>
        )}

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginTop: 2 }}>
          <span style={{ fontSize: '0.66rem', color: 'var(--text-tertiary)', display: 'flex', alignItems: 'center', gap: 4 }}>
            <Star size={11} /> 自定义地点 ({favorites.length})
          </span>
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            onClick={() => (spotFormOpen ? closeSpotForm() : openAddSpotForm())}
            data-tip-title="添加自定义常用地点"
            data-tip="将本校操场入口、宿舍楼或打卡点存为自定义书签，支持地图点选拾取坐标，后续双击即可瞬移设起点。"
          >
            <Plus size={11} />
            {spotFormOpen ? '收起' : '添加地点'}
          </button>
        </div>

        {spotFormOpen && (
          <div className="custom-spot-form">
            <input
              className="input"
              value={spotName}
              placeholder="地点名称（如 东操场 / 北门）"
              onChange={(e) => setSpotName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleSaveSpot();
              }}
            />
            <input
              className="input"
              value={spotCoordText}
              placeholder="纬度, 经度（如 39.9042, 116.4074）"
              onChange={(e) => {
                setSpotCoordText(e.target.value);
                setSpotError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleSaveSpot();
              }}
            />
            <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 4 }}>
              <button
                type="button"
                className="btn btn-secondary btn-xs"
                onClick={() => {
                  setSpotCoordText(`${currentPos.lat.toFixed(6)}, ${currentPos.lon.toFixed(6)}`);
                  setSpotError(null);
                }}
                title="填入当前定位坐标"
              >
                <LocateFixed size={10} />
                用当前点
              </button>
              <button
                type="button"
                className={`btn btn-xs ${pickSpotMode ? 'btn-soft' : 'btn-secondary'}`}
                onClick={() => onTogglePickSpotMode(!pickSpotMode)}
                title="在地图上左键点击拾取坐标"
              >
                <Crosshair size={10} />
                {pickSpotMode ? '请点击地图' : '地图点选'}
              </button>
            </div>
            {spotError && (
              <div style={{ fontSize: '0.62rem', color: 'var(--danger)' }}>{spotError}</div>
            )}
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 4 }}>
              <button type="button" className="btn btn-secondary btn-xs" onClick={closeSpotForm}>
                取消
              </button>
              <button type="button" className="btn btn-primary btn-xs" onClick={handleSaveSpot}>
                <Check size={10} />
                {editingSpotId ? '保存修改' : '保存地点'}
              </button>
            </div>
          </div>
        )}

        {favorites.length > 0 ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
            {favorites.map((fav) => (
              <div key={fav.id} className="list-row">
                <MapPin size={11} style={{ color: 'var(--accent)', flexShrink: 0 }} />
                <button
                  type="button"
                  style={{ flex: 1, textAlign: 'left', minWidth: 0 }}
                  title={`${fav.name} (${fav.lat.toFixed(5)}, ${fav.lon.toFixed(5)}) — 单击定位，双击设为起点`}
                  onClick={() => onFocusPoint({ lat: fav.lat, lon: fav.lon }, fav.name)}
                  onDoubleClick={() => onSetStartHere({ lat: fav.lat, lon: fav.lon }, true)}
                >
                  <div style={{ fontSize: '0.71rem', fontWeight: 550, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    {fav.name}
                  </div>
                  <div className="custom-spot-meta">
                    {fav.lat.toFixed(5)}, {fav.lon.toFixed(5)}
                  </div>
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 22, height: 22 }}
                  title="设为起点并瞬移到此"
                  onClick={() => onSetStartHere({ lat: fav.lat, lon: fav.lon }, true)}
                >
                  <Crosshair size={11} />
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 22, height: 22 }}
                  title="编辑名称与坐标"
                  onClick={() => openEditSpotForm(fav)}
                >
                  <Pencil size={11} />
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 22, height: 22 }}
                  title="删除自定义地点"
                  onClick={() => onRemoveFavorite(fav.id)}
                >
                  <Trash2 size={11} />
                </button>
              </div>
            ))}
          </div>
        ) : (
          !spotFormOpen && (
            <div style={{ fontSize: '0.65rem', color: 'var(--text-tertiary)', lineHeight: 1.45 }}>
              暂无自定义地点，点击「添加地点」可用当前位置、地图点选或手动坐标保存常用起跑点。
            </div>
          )
        )}
      </section>

      {/* 预设路线库卡 */}
      <section className="rail-card">
        <div className="rail-card-head">
          <span className="rail-card-title">
            <FolderOpen size={13} />
            预设路线库
          </span>
          <span style={{ fontSize: '0.65rem', color: 'var(--text-tertiary)' }}>{presets.length} 条</span>
        </div>

        <div style={{ display: 'flex', gap: 5 }}>
          <input
            className="input"
            value={presetName}
            placeholder="输入新预设名称..."
            onChange={(e) => setPresetName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && presetName.trim()) {
                onSavePreset(presetName.trim());
                setPresetName('');
              }
            }}
          />
          <button
            type="button"
            className="btn btn-secondary btn-xs"
            onClick={() => {
              onSavePreset(presetName.trim() || `路线 ${presets.length + 1}`);
              setPresetName('');
            }}
            data-tip-title="保存当前路线到预设库"
            data-tip="把地图上画好的控制点与贴路轨迹保存在本地预设库，下次打开一键载入即可直接起跑。"
          >
            <Save size={11} />
            存
          </button>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          {presets.map((p) => (
            <div key={p.path} className="list-row">
              <button
                type="button"
                style={{ flex: 1, textAlign: 'left', minWidth: 0 }}
                onClick={() => onLoadPreset(p.path)}
                title="点击加载该预设路线"
              >
                <div style={{ fontSize: '0.72rem', fontWeight: 550, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {p.name}
                </div>
                <div className="mono" style={{ fontSize: '0.62rem', color: 'var(--text-tertiary)' }}>
                  {p.pointCount} 点 · {Math.round(p.distanceM)} m
                </div>
              </button>
              <button
                type="button"
                className="btn btn-soft btn-xs"
                onClick={() => onLoadPreset(p.path)}
              >
                载入
              </button>
              <button
                type="button"
                className="icon-btn"
                style={{ width: 22, height: 22 }}
                title="删除预设"
                onClick={() => onDeletePreset(p.path)}
              >
                <Trash2 size={11} />
              </button>
            </div>
          ))}
        </div>
      </section>

      {/* 控制点清单卡 (plan 模式) */}
      {activeTab === 'plan' && (
        <section className="rail-card">
          <div className="rail-card-head">
            <span className="rail-card-title">
              <Plus size={13} />
              控制点清单 ({route.waypoints.length})
            </span>
            <div style={{ display: 'flex', gap: 3 }}>
              <button
                type="button"
                className="icon-btn"
                style={{ width: 24, height: 24 }}
                disabled={!route.canUndo}
                onClick={onUndo}
                data-tip-title="撤销上一步路线编辑"
                data-tip="回退刚才添加、移动或删除的控制点操作。"
                data-tip-kbd="Ctrl+Z"
              >
                <Undo2 size={12} />
              </button>
              <button
                type="button"
                className="icon-btn"
                style={{ width: 24, height: 24 }}
                disabled={!route.canRedo}
                onClick={onRedo}
                data-tip-title="重做路线编辑"
                data-tip="恢复刚刚撤销的控制点修改。"
                data-tip-kbd="Ctrl+Y"
              >
                <Redo2 size={12} />
              </button>
            </div>
          </div>

          {route.waypoints.length === 0 ? (
            <div style={{ fontSize: '0.69rem', color: 'var(--text-tertiary)', lineHeight: 1.5 }}>
              在地图左键点击添加控制点，拖动点位微调，或点中点「+」插入控制点。
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 4, maxHeight: 220, overflowY: 'auto' }}>
              {route.waypoints.map((pt, idx) => {
                const segSnapped = route.segmentSnap[idx] ?? route.snapRoad;
                const canToggleSeg =
                  route.mode === 'polyline' &&
                  (idx + 1 < route.waypoints.length || (route.loopType === 'closed' && route.waypoints.length > 2));
                return (
                  <div key={idx} className="list-row">
                    <span
                      className="mono"
                      style={{
                        width: 22,
                        fontSize: '0.68rem',
                        fontWeight: 700,
                        color: 'var(--accent)',
                        flexShrink: 0,
                      }}
                    >
                      #{idx + 1}
                    </span>
                    <button
                      type="button"
                      className="mono"
                      style={{ flex: 1, textAlign: 'left', fontSize: '0.66rem', color: 'var(--text-secondary)' }}
                      onClick={() => onFocusPoint(pt, `控制点 #${idx + 1}`)}
                      title="居中查看此控制点"
                    >
                      {pt.lat.toFixed(5)}, {pt.lon.toFixed(5)}
                    </button>
                    {canToggleSeg && (
                      <button
                        type="button"
                        className={`btn btn-xs ${segSnapped ? 'btn-soft' : 'btn-secondary'}`}
                        style={{ padding: '0 6px', height: 22, fontSize: '0.63rem' }}
                        onClick={() => onToggleSegSnap(idx)}
                        data-tip-title={`第 ${idx + 1} 段连接方式：${segSnapped ? '贴路吸附' : '直线直连'}`}
                        data-tip="若某段校园内部通道无路网导致吸附绕远（地图呈橙色虚线），点击此按钮可将该段单独改为直线通过。"
                      >
                        {segSnapped ? <Link2 size={10} /> : <Unlink2 size={10} />}
                        {segSnapped ? '吸附' : '直线'}
                      </button>
                    )}
                    <button
                      type="button"
                      className="icon-btn"
                      style={{ width: 22, height: 22 }}
                      onClick={() => onRemoveWaypoint(idx)}
                      title="删除控制点"
                    >
                      <Trash2 size={11} />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}
    </aside>
  );
}
