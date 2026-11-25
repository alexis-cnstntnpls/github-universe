import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { GalaxyInfo, NavEntry, SearchHit, Stats } from '../types';

interface Props {
  stats: Stats | null;
  galaxies: GalaxyInfo[];
  mode: 'atlas' | 'free';
  showGalaxies: boolean;
  showSettings: boolean;
  galaxyLabel: string | null; // galaxie active (fil d'Ariane)
  repoName: string | null; // repository actif (fil d'Ariane)
  onToggleMode: () => void;
  onToggleGalaxies: () => void;
  onToggleSettings: () => void;
  onHome: () => void;
  onGalaxyPick: (id: number) => void;
  /** Historique de navigation : bouton « retour » rejoue la destination précédente. */
  navHistory: NavEntry[];
  onBack: () => void;
}

const HISTORY_KEY = 'gu-search-history';
const MAX_HISTORY = 8;

function loadHistory(): string[] {
  try {
    const raw = localStorage.getItem(HISTORY_KEY);
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr) ? arr.filter((x) => typeof x === 'string').slice(0, MAX_HISTORY) : [];
  } catch {
    return [];
  }
}

function saveHistory(q: string): string[] {
  const next = [q, ...loadHistory().filter((h) => h !== q)].slice(0, MAX_HISTORY);
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(next));
  } catch {}
  return next;
}

/* Icônes SVG homogènes (stroke 1.7, 17px) — aucun emoji comme icône. */
function Svg({ children, className }: { children: React.ReactNode; className?: string }) {
  return (
    <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7"
      strokeLinecap="round" strokeLinejoin="round" className={className} aria-hidden="true">
      {children}
    </svg>
  );
}
function Icon({ kind, className }: { kind: string; className?: string }) {
  switch (kind) {
    case 'logo':
      return <Svg className={className}><circle cx="12" cy="12" r="9" /><ellipse cx="12" cy="12" rx="9" ry="3.6" transform="rotate(-24 12 12)" /><circle cx="12" cy="12" r="1.6" fill="currentColor" stroke="none" /></Svg>;
    case 'search':
      return <Svg className={className}><circle cx="11" cy="11" r="7" /><path d="M21 21l-4.3-4.3" /></Svg>;
    case 'atlas':
      return <Svg className={className}><circle cx="12" cy="12" r="8.5" /><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none" /><path d="M12 12l5.5-3.5" /></Svg>;
    case 'free':
      return <Svg className={className}><path d="M12 15l-3-3c1.6-4.6 4.6-8 9-9-1 4.4-4.4 7.4-9 9z" /><path d="M9 12H4.5L11 4.5 13 9H9z" /><path d="M5 19c-1.2 1-1.8 3.5-1.8 3.5S5.7 22 7 21" /><path d="M14.5 19.5l4 .5-1.5 3.5-2.5-4z" /></Svg>;
    case 'galaxies':
      return <Svg className={className}><circle cx="12" cy="12" r="2" /><path d="M12 3.5c3.8 1.9 6.6 4.7 8.3 8.3-3.8 1.9-8 1.4-8.3-8.3z" /><path d="M12 20.5c-3.8-1.9-6.6-4.7-8.3-8.3 3.8-1.9 8-1.4 8.3 8.3z" /></Svg>;
    case 'filter':
      return <Svg className={className}><path d="M22 4H2l8 9.2V19l4 2v-7.8L22 4z" /></Svg>;
    case 'settings':
      return <Svg className={className}><circle cx="12" cy="12" r="3" /><path d="M12 2.8v3M12 18.2v3M2.8 12h3M18.2 12h3M5.5 5.5l2.1 2.1M16.4 16.4l2.1 2.1M18.5 5.5l-2.1 2.1M7.6 16.4l-2.1 2.1" /></Svg>;
    case 'home':
      return <Svg className={className}><path d="M3 10.5L12 3l9 7.5" /><path d="M5.5 9.5V21h13V9.5" /><path d="M10 21v-6h4v6" /></Svg>;
    case 'chevron':
      return <Svg className={className}><path d="M9 6l6 6-6 6" /></Svg>;
    case 'star':
      return <Svg className={className}><path d="M12 3.5l2.5 5.2 5.7.8-4.1 4 1 5.7-5.1-2.7-5.1 2.7 1-5.7-4.1-4 5.7-.8z" /></Svg>;
    default:
      return null;
  }
}

export default function Topbar({
  stats, galaxies, mode, showGalaxies, showSettings, galaxyLabel, repoName,
  onToggleMode, onToggleGalaxies, onToggleSettings, onHome, onGalaxyPick, navHistory, onBack,
}: Props) {
  const [q, setQ] = useState('');
  const [open, setOpen] = useState(false);
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [active, setActive] = useState(0);
  const [history, setHistory] = useState<string[]>(loadHistory);
  const inputRef = useRef<HTMLInputElement>(null);
  const epochRef = useRef(0);

  // Ctrl+K / Cmd+K : focus la recherche. Échap : ferme la palette.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setOpen(true);
        inputRef.current?.focus();
        inputRef.current?.select();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // Recherche avec epoch (une vieille réponse ne remplace jamais la nouvelle).
  useEffect(() => {
    const query = q.trim();
    if (!query) {
      setHits(null);
      setSearching(false);
      setActive(0);
      return;
    }
    const epoch = ++epochRef.current;
    setSearching(true);
    const t = setTimeout(async () => {
      try {
        const r = await api.search(query);
        if (epoch !== epochRef.current) return;
        setHits(r?.hits ?? []);
      } catch {
        if (epoch === epochRef.current) setHits([]);
      } finally {
        if (epoch === epochRef.current) setSearching(false);
      }
    }, 180);
    return () => clearTimeout(t);
  }, [q]);

  const goHit = useCallback(async (h: SearchHit) => {
    setHistory(saveHistory(q.trim()));
    setOpen(false);
    setQ('');
    setHits(null);
    await gu.navigateRepo(h.id, h.pos);
  }, [q]);

  const items = useMemo(() => hits ?? [], [hits]);

  const breadcrumb = (
    <nav className="breadcrumb" aria-label="Fil d'Ariane">
      <button
        className="crumb back"
        onClick={onBack}
        disabled={navHistory.length < 2}
        title={navHistory.length >= 2 ? `Retour : ${navHistory[navHistory.length - 2].label}` : 'Historique vide'}
        aria-label="Retour à la destination précédente"
      >‹</button>
      <button className="crumb" onClick={onHome}>Univers</button>
      {galaxyLabel && (
        <>
          <Icon kind="chevron" className="crumb-sep" />
          <span className="crumb current">{galaxyLabel}</span>
        </>
      )}
      {repoName && (
        <>
          <Icon kind="chevron" className="crumb-sep" />
          <span className="crumb current repo">{repoName}</span>
        </>
      )}
    </nav>
  );

  return (
    <div className="topbar-wrap">
      <div className="topbar">
        <div className="brand" title="GitHub Universe">
          <span className="brand-logo"><Icon kind="logo" /></span>
          <span className="brand-name">GitHub&nbsp;Universe</span>
        </div>

        <div className={`searchwrap ${open ? 'open' : ''}`}>
          <span className="search-icon"><Icon kind="search" /></span>
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => { setQ(e.target.value); setOpen(true); setActive(0); }}
            onFocus={() => setOpen(true)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') { setOpen(false); inputRef.current?.blur(); }
              else if (e.key === 'ArrowDown') { e.preventDefault(); setActive((a) => Math.min(a + 1, items.length - 1)); }
              else if (e.key === 'ArrowUp') { e.preventDefault(); setActive((a) => Math.max(a - 1, 0)); }
              else if (e.key === 'Enter' && items[active]) void goHit(items[active]);
            }}
            placeholder="Rechercher un repository, un langage, une galaxie…"
            spellCheck={false}
            aria-label="Recherche globale (Ctrl+K)"
          />
          <kbd className="kbd">Ctrl K</kbd>
          {open && (
            <div className="dropdown palette">
              {searching && <div className="palette-status">recherche…</div>}
              {!searching && hits !== null && hits.length === 0 && q.trim() && (
                <div className="palette-status">Aucun résultat pour « {q.trim()} »</div>
              )}
              {!searching && q.trim() === '' && history.length > 0 && (
                <>
                  <div className="palette-title">Récent</div>
                  {history.map((h) => (
                    <button key={h} className="hit" onClick={() => { setQ(h); setOpen(true); }}>
                      <span className="hit-name">{h}</span>
                    </button>
                  ))}
                </>
              )}
              {items.map((h, i) => (
                <button
                  key={String(h.id)}
                  className={i === active ? 'hit active' : 'hit'}
                  onMouseEnter={() => setActive(i)}
                  onClick={() => void goHit(h)}
                >
                  <span className="hit-name">{h.name}</span>
                  <span className="hit-meta">
                    <Icon kind="star" className="hit-star" />
                    {h.stars.toLocaleString('fr-FR')} · {h.language ?? '—'}
                  </span>
                  {h.description && <span className="hit-desc">{h.description}</span>}
                </button>
              ))}
            </div>
          )}
        </div>

        <div className="topbar-actions">
          <button
            className={mode === 'atlas' ? 'chip icon active' : 'chip icon'}
            onClick={onToggleMode}
            title={mode === 'atlas' ? 'Mode Atlas (orbite autour de la cible)' : 'Passer en mode Atlas'}
          >
            <Icon kind="atlas" /><span>{mode === 'atlas' ? 'Atlas' : 'Atlas'}</span>
          </button>
          <button
            className={mode === 'free' ? 'chip icon active' : 'chip icon'}
            onClick={onToggleMode}
            title={mode === 'free' ? 'Mode Vol libre (WASD/ZQSD)' : 'Passer en vol libre'}
          >
            <Icon kind="free" /><span>Vol libre</span>
          </button>
          <button
            className={showGalaxies ? 'chip icon active' : 'chip icon'}
            onClick={onToggleGalaxies}
            title="Explorateur de galaxies"
          >
            <Icon kind="galaxies" /><span>Galaxies</span>
          </button>
          <button
            className={showSettings ? 'chip icon active' : 'chip icon'}
            onClick={onToggleSettings}
            title="Filtres et réglages"
          >
            <Icon kind="filter" /><span>Filtres</span>
          </button>
          <button className="chip icon" onClick={onToggleSettings} title="Réglages graphiques">
            <Icon kind="settings" />
          </button>
          <button className="chip icon" onClick={onHome} title="Retour à la vue globale de l'univers">
            <Icon kind="home" /><span>Univers</span>
          </button>
        </div>
      </div>
      {breadcrumb}
      {stats?.traveling && <div className="travel-hint">voyage en cours — Échap pour annuler</div>}
    </div>
  );
}
