import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { GlobalStats, GpuInfo, SearchHit, UniverseMeta } from '../types';

interface Props {
  gpuInfo: GpuInfo | null;
  loading: boolean;
  loadMsg: string;
  stats: GlobalStats | null;
  meta?: UniverseMeta | null;
  onEnter: () => void;
}

function fmt(n: number): string {
  if (n >= 1e9) return (n / 1e9).toFixed(2) + ' Md';
  if (n >= 1e6) return (n / 1e6).toFixed(2) + ' M';
  if (n >= 1e3) return (n / 1e3).toFixed(1) + ' k';
  return String(n);
}

export default function Home({ gpuInfo, loading, loadMsg, stats, meta, onEnter }: Props) {
  const [q, setQ] = useState('');
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [searching, setSearching] = useState(false);

  useEffect(() => {
    if (!q.trim()) {
      setHits(null);
      return;
    }
    setSearching(true);
    const t = setTimeout(async () => {
      const r = await api.search(q.trim());
      setHits(r?.hits ?? []);
      setSearching(false);
    }, 250);
    return () => clearTimeout(t);
  }, [q]);

  const go = (h: SearchHit) => {
    onEnter();
    // petit délai pour laisser le moteur s'initialiser, puis vol vers la position réelle
    setTimeout(() => {
      try {
        const dist = Math.max(1_500, Math.min(150_000, Math.pow(10, 2 + Math.log10(h.stars + 1)) * 30));
        gu.flyToPos(h.pos[0], h.pos[1], h.pos[2], dist);
        gu.select(BigInt(h.id));
      } catch {}
    }, 600);
  };

  return (
    <div className="home">
      <div className="home-card">
        <div className="logo">GitHub&nbsp;Universe</div>
        <div className="tagline">L'écosystème GitHub, cartographié en univers 3D</div>

        <div className="quicksearch">
          <input
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && hits && hits.length > 0) go(hits[0]);
            }}
            placeholder="Rechercher un repository… (ex. torvalds/linux)"
            spellCheck={false}
          />
          {searching && <div className="dropdown dim">recherche…</div>}
          {hits && hits.length > 0 && (
            <div className="dropdown">
              {hits.map((h) => (
                <button key={String(h.id)} className="hit" onClick={() => go(h)}>
                  <span className="hit-name">{h.name}</span>
                  <span className="hit-meta">
                    {h.language ?? '—'} · ★ {fmt(h.stars)}
                  </span>
                  {h.description && <span className="hit-desc">{h.description}</span>}
                </button>
              ))}
            </div>
          )}
          {hits && hits.length === 0 && !searching && <div className="dropdown dim">aucun résultat</div>}
        </div>

        <button className="enter" onClick={onEnter} disabled={loading}>
          {loading ? loadMsg : 'Explorer l’univers'}
        </button>

        <div className="home-stats">
          {stats ? (
            <>
              <div>
                <b>{fmt(stats.population?.positioned ?? stats.repos_indexed)}</b>
                <span>repos dans l’univers</span>
              </div>
              <div>
                <b>{fmt(stats.population?.enriched ?? 0)}</b>
                <span>repos enrichis (API GitHub)</span>
              </div>
              <div>
                <b>{fmt(stats.population?.observed ?? stats.repos_indexed)}</b>
                <span>repos observés (GH Archive)</span>
              </div>
              {stats.events_processed > 0 && (
                <div>
                  <b>{fmt(stats.events_processed)}</b>
                  <span>événements traités</span>
                </div>
              )}
            </>
          ) : meta ? (
            <>
              <div><b>{fmt(meta.total_repos)}</b><span>repos dans l’univers</span></div>
              <div><b>{fmt(meta.total_stars)}</b><span>étoiles cumulées</span></div>
            </>
          ) : (
            <div className="dim">Statistiques globales indisponibles (backend non connecté)</div>
          )}
        </div>

        <div className="home-foot">
          {gpuInfo?.supported && (
            <span className="dim">GPU : {gpuInfo.vendor} {gpuInfo.device} — WebGPU OK</span>
          )}
          {meta?.source && <span className="dim">{meta.source}</span>}
        </div>
      </div>
    </div>
  );
}
