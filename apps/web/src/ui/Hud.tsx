import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { GalaxyInfo, LangInfo, SearchHit, Stats, UniverseMeta } from '../types';

interface Props {
  stats: Stats | null;
  meta: UniverseMeta | null;
  deviceLost: string | null;
  error: string | null;
  onCloseRepo: () => void;
  /** Clic sur une galaxie de la liste : ouvre sa vue isolée + sa fiche. */
  onGalaxyPick: (id: number) => void;
}

const QUALITY_NAMES = ['Basse', 'Moyenne', 'Haute', 'Ultra'];

export default function Hud({ stats, meta, deviceLost, error, onGalaxyPick }: Props) {
  const [q, setQ] = useState('');
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [searching, setSearching] = useState(false);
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

  useEffect(() => {
    void api.galaxies().then((g) => g && setGalaxies(g));
  }, []);

  useEffect(() => {
    void api.languages().then((l) => l && setLangInfos(l));
  }, []);

  useEffect(() => {
    if (!q.trim()) {
      setHits(null);
      setSearching(false);
      return;
    }
    let active = true;
    setSearching(true);
    const t = setTimeout(async () => {
      const r = await api.search(q.trim());
      if (!active) return;
      setHits(r?.hits ?? []);
      setSearching(false);
    }, 200);
    return () => { active = false; clearTimeout(t); };
  }, [q]);

  const applyFilters = (l: number[], log10stars: number) => {
    const minStars = log10stars <= 0 ? 0 : Math.round(Math.pow(10, log10stars) - 1);
    gu.setFilters(JSON.stringify({ languages: l, min_stars: minStars }));
  };

  const goHit = async (h: SearchHit) => {
    setHits(null);
    setQ('');
    // Position réelle connue (champ pos de l'API) : vol cinématique direct,
    // puis sélection. La tuile contenant l'étoile est streamée pendant le vol.
    const dist = Math.max(1_500, Math.min(150_000, Math.pow(10, 2 + Math.log10(h.stars + 1)) * 30));
    gu.flyToPos(h.pos[0], h.pos[1], h.pos[2], dist);
    gu.select(BigInt(h.id));
    // Si le repo n'était pas indexé (pos = 0,0,0) : récupération à la demande.
    if (h.pos[0] === 0 && h.pos[1] === 0 && h.pos[2] === 0) {
      const r = await api.fetchRepo(h.name);
      if (r?.hit) gu.flyToRepo(BigInt(r.hit.id));
    }
  };

  const toggleLang = (id: number) => {
    const next = langs.includes(id) ? langs.filter((x) => x !== id) : [...langs, id];
    setLangs(next);
    applyFilters(next, minStarsLog);
  };

  const cam = stats?.camera;
  const pos = cam ? cam.pos : [0, 0, 0];

  return (
    <>
      <div className="topbar">
        <div className="brand">GitHub&nbsp;Universe</div>
        <div className="searchwrap">
          <input
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && hits && hits.length > 0) void goHit(hits[0]);
            }}
            placeholder="Rechercher un repository…"
            spellCheck={false}
          />
          {searching && <div className="dropdown dim">recherche…</div>}
          {hits && hits.length > 0 && (
            <div className="dropdown">
              {hits.map((h) => (
                <button key={String(h.id)} className="hit" onClick={() => void goHit(h)}>
                  <span className="hit-name">{h.name}</span>
                  <span className="hit-meta">
                    {h.language ?? '—'} · ★ {h.stars.toLocaleString('fr-FR')}
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>
        <button
          className={mode === 'atlas' ? 'chip active' : 'chip'}
          onClick={() => {
            gu.toggleMode();
            setMode(mode === 'atlas' ? 'free' : 'atlas');
          }}
          title="Basculer Atlas / Exploration libre (Tab)"
        >
          {mode === 'atlas' ? '🗺 Atlas' : '🚀 Vol libre'}
        </button>
        <button className={showGalaxies ? 'chip active' : 'chip'} onClick={() => setShowGalaxies(!showGalaxies)}>
          Galaxies
        </button>
        <button className={showSettings ? 'chip active' : 'chip'} onClick={() => setShowSettings(!showSettings)}>
          Réglages
        </button>
      </div>

      {showGalaxies && (
        <div className="panel galaxies">
          <div className="panel-title">Galaxies ({galaxies.length})</div>
          <div className="galaxy-list">
            {galaxies.map((g) => (
              <button
                key={g.id}
                className="galaxy"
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
                <span className="galaxy-count">{g.count.toLocaleString('fr-FR')} repos</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {showSettings && (
        <div className="panel settings">
          <div className="panel-title">Réglages graphiques</div>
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
        </div>
      )}

      <div className="statusbar">
        <span>
          📍 ({pos[0].toExponential(2)}, {pos[1].toExponential(2)}, {pos[2].toExponential(2)})
          {cam?.transitioning ? ' · ✈ voyage…' : ''}
        </span>
        {stats && (
          <span>
            {stats.fps.toFixed(0)} FPS · {stats.frame_ms.toFixed(1)} ms · {stats.star_instances.toLocaleString('fr-FR')} étoiles ·{' '}
            {stats.draw_calls} draws · qualité {QUALITY_NAMES[stats.quality] ?? stats.quality}
          </span>
        )}
        {meta?.data_freshness && <span className="dim">données : {meta.data_freshness}</span>}
      </div>

      {deviceLost && <div className="banner danger">Périphérique GPU perdu : {deviceLost}</div>}
      {error && <div className="banner">{error}</div>}
    </>
  );
}
