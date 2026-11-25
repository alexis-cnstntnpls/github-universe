import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { GalaxyInfo, LangInfo, NavEntry, Stats, UniverseMeta } from '../types';
import Topbar from './Topbar';
import Radar from './Radar';

interface Props {
  stats: Stats | null;
  meta: UniverseMeta | null;
  deviceLost: string | null;
  error: string | null;
  selectedGalaxyId: number | null;
  repoName: string | null;
  onCloseRepo: () => void;
  /** Clic sur une galaxie de la liste : ouvre sa vue isolée + sa fiche. */
  onGalaxyPick: (id: number) => void;
  onHome: () => void;
  navHistory: NavEntry[];
  onBack: () => void;
}

const QUALITY_NAMES = ['Basse', 'Moyenne', 'Haute', 'Ultra'];
const DEV_KEY = 'gu-dev-mode';

export default function Hud({ stats, meta, deviceLost, error, selectedGalaxyId, repoName, onGalaxyPick, onHome, navHistory, onBack }: Props) {
  const [mode, setMode] = useState<'atlas' | 'free'>('atlas');
  const [galaxies, setGalaxies] = useState<GalaxyInfo[]>([]);
  const [showGalaxies, setShowGalaxies] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [quality, setQuality] = useState<number | 'auto'>(2);
  const [bloom, setBloom] = useState(true);
  const [bloomStrength, setBloomStrength] = useState(1.0);
  const [exposure, setExposure] = useState(1.0);
  const [langs, setLangs] = useState<number[]>([]);
  const [langInfos, setLangInfos] = useState<LangInfo[]>([]);
  const [minStarsLog, setMinStarsLog] = useState(0); // log10 des étoiles, 0 = tout
  const [devMode, setDevMode] = useState<boolean>(() => {
    try { return localStorage.getItem(DEV_KEY) === '1'; } catch { return false; }
  });

  useEffect(() => {
    void api.galaxies().then((g) => g && setGalaxies(g));
  }, []);

  useEffect(() => {
    void api.languages().then((l) => l && setLangInfos(l));
  }, []);

  // Synchronise le mode caméra affiché avec la source de vérité (moteur).
  useEffect(() => {
    if (stats) setMode(stats.mode === 'free' ? 'free' : 'atlas');
  }, [stats?.mode]);

  const applyFilters = (l: number[], log10stars: number) => {
    const minStars = log10stars <= 0 ? 0 : Math.round(Math.pow(10, log10stars) - 1);
    gu.setFilters(JSON.stringify({ languages: l, min_stars: minStars }));
  };

  const toggleLang = (id: number) => {
    const next = langs.includes(id) ? langs.filter((x) => x !== id) : [...langs, id];
    setLangs(next);
    applyFilters(next, minStarsLog);
  };

  const toggleDev = () => {
    setDevMode((v) => {
      const nv = !v;
      try { localStorage.setItem(DEV_KEY, nv ? '1' : '0'); } catch {}
      return nv;
    });
  };

  const galaxyLabel = selectedGalaxyId != null
    ? galaxies.find((g) => g.id === selectedGalaxyId)?.label ?? null
    : null;

  const level = stats?.focus_id != null ? 'Galaxie' : stats && stats.sel_kind >= 3 ? 'Système' : stats && stats.sel_kind === 1 ? 'Galaxie' : 'Univers';

  return (
    <>
      <Topbar
        stats={stats}
        galaxies={galaxies}
        mode={mode}
        showGalaxies={showGalaxies}
        showSettings={showSettings}
        galaxyLabel={galaxyLabel}
        repoName={repoName}
        onToggleMode={() => {
          gu.toggleMode();
          setMode(mode === 'atlas' ? 'free' : 'atlas');
        }}
        onToggleGalaxies={() => setShowGalaxies(!showGalaxies)}
        onToggleSettings={() => setShowSettings(!showSettings)}
        onHome={onHome}
        onGalaxyPick={onGalaxyPick}
        navHistory={navHistory}
        onBack={onBack}
      />

      {showGalaxies && (
        <div className="panel galaxies">
          <div className="panel-title">
            Explorateur de galaxies ({galaxies.length})
            <button className="close" onClick={() => setShowGalaxies(false)} aria-label="Fermer">✕</button>
          </div>
          <div className="galaxy-list">
            {[...galaxies]
              .sort((a, b) => b.count - a.count)
              .map((g) => (
                <button
                  key={g.id}
                  className={g.id === selectedGalaxyId ? 'galaxy active' : 'galaxy'}
                  onClick={() => {
                    // MÊME comportement qu'un clic 3D sur la galaxie : vol
                    // cinématique + VUE ISOLÉE PAR IDENTITÉ (community_id
                    // stable — pas une sphère) + fiche galaxie.
                    gu.flyToGalaxy(g.id, g.centroid[0], g.centroid[1], g.centroid[2], g.radius);
                    onGalaxyPick(g.id);
                  }}
                >
                  <span
                    className="dot"
                    style={{ background: `#${g.color.map((c) => c.toString(16).padStart(2, '0')).join('')}` }}
                  />
                  <span className="galaxy-name">{g.label}</span>
                  <span className="galaxy-count">{g.count.toLocaleString('fr-FR')}</span>
                </button>
              ))}
          </div>
        </div>
      )}

      <Radar
        camera={stats?.camera ? { pos: [...stats.camera.pos], target: [...stats.camera.target] } : null}
        galaxies={galaxies}
        focusId={stats?.focus_id ?? null}
        onPickGalaxy={(id) => {
          const g = galaxies.find((x) => Number(x.id) === id);
          if (g) gu.flyToGalaxy(g.id, g.centroid[0], g.centroid[1], g.centroid[2], g.radius);
          onGalaxyPick(id);
        }}
      />

      {showSettings && (
        <div className="panel settings">
          <div className="panel-title">
            Filtres & réglages
            <button className="close" onClick={() => setShowSettings(false)} aria-label="Fermer">✕</button>
          </div>
          <label className="row">
            <span>Qualité</span>
            <select
              value={String(quality)}
              onChange={(e) => {
                const raw = e.target.value;
                // mode Auto réel : le moteur remonte seul jusqu'à High
                if (raw === 'auto') {
                  setQuality('auto');
                  gu.setQualityAuto(true, 2);
                } else {
                  const v = Number(raw);
                  setQuality(v);
                  gu.setQuality(v);
                }
              }}
            >
              <option value="auto">Auto (adaptatif)</option>
              {QUALITY_NAMES.map((n, i) => (
                <option key={i} value={String(i)}>
                  {n}
                </option>
              ))}
            </select>
            <span className="hint">
              effectif&nbsp;: {stats ? QUALITY_NAMES[stats.quality] ?? stats.quality : '—'}
            </span>
          </label>
          <label className="row">
            <span>Bloom</span>
            <input
              type="checkbox"
              checked={bloom}
              onChange={(e) => {
                setBloom(e.target.checked);
                gu.setBloom(e.target.checked, bloomStrength);
              }}
            />
          </label>
          <label className="row">
            <span>Intensité bloom ({bloomStrength.toFixed(2)})</span>
            <input
              type="range"
              min={0}
              max={2}
              step={0.05}
              value={bloomStrength}
              onChange={(e) => {
                const v = Number(e.target.value);
                setBloomStrength(v);
                gu.setBloom(bloom, v);
              }}
            />
          </label>
          <label className="row">
            <span>Exposition ({exposure.toFixed(2)})</span>
            <input
              type="range"
              min={0.2}
              max={2.5}
              step={0.05}
              value={exposure}
              onChange={(e) => {
                const v = Number(e.target.value);
                setExposure(v);
                gu.setExposure(v);
              }}
            />
          </label>
          <label className="row">
            <span>Étoiles min. (10^{minStarsLog.toFixed(1)} ≈ {(minStarsLog <= 0 ? 0 : Math.round(Math.pow(10, minStarsLog) - 1)).toLocaleString('fr-FR')} ★)</span>
            <input
              type="range"
              min={0}
              max={6}
              step={0.1}
              value={minStarsLog}
              onChange={(e) => {
                const v = Number(e.target.value);
                setMinStarsLog(v);
                applyFilters(langs, v);
              }}
            />
          </label>
          {langInfos.length > 0 && (
            <div className="lang-filters">
              {langInfos.map((l) => (
                <button
                  key={l.id}
                  className={langs.includes(l.id) ? 'chip active small' : 'chip small'}
                  style={{ borderColor: `#${l.color.map((c) => c.toString(16).padStart(2, '0')).join('')}` }}
                  onClick={() => toggleLang(l.id)}
                  title={`${l.name} — ${l.count.toLocaleString('fr-FR')} repos, ${l.stars.toLocaleString('fr-FR')} ★`}
                >
                  {l.name}
                </button>
              ))}
            </div>
          )}
          <label className="row">
            <span>Mode développeur</span>
            <input type="checkbox" checked={devMode} onChange={toggleDev} />
          </label>
        </div>
      )}

      {/* HUD d'exploration : lisible, sans coordonnées scientifiques.
          Les métriques techniques ne s'affichent qu'en mode développeur. */}
      <div className="statusbar">
        <span className="hud-level">{level}</span>
        {galaxyLabel && <span className="hud-galaxy">{galaxyLabel}</span>}
        {repoName && <span className="hud-repo">{repoName}</span>}
        {stats?.traveling && <span className="hud-travel">voyage…</span>}
        {meta?.data_freshness && <span className="dim hud-fresh">données : {meta.data_freshness}</span>}
        {stats && <span className="hud-fps" title={`Qualité ${QUALITY_NAMES[stats.quality] ?? stats.quality} · résolution ${Math.round(stats.render_scale * 100)} %`}>{stats.fps.toFixed(0)} FPS</span>}
        {devMode && stats && (
          <span className="hud-dev">
            {stats.frame_ms.toFixed(1)} ms CPU · {stats.star_instances.toLocaleString('fr-FR')} étoiles ·{' '}
            {stats.draw_calls} draws · q{stats.quality} · rs{stats.render_scale.toFixed(2)} · vs{stats.view_scale.toFixed(2)} ·{' '}
            ({stats.camera.pos.map((v) => v.toExponential(1)).join(', ')})
          </span>
        )}
      </div>

      {deviceLost && <div className="banner danger">Périphérique GPU perdu : {deviceLost}</div>}
      {error && <div className="banner">{error}</div>}
    </>
  );
}
