import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { RepoDetail, SnapPoint } from '../types';

interface Props {
  repoId: string | number;
  onClose: () => void;
}

type Tab = 'overview' | 'activity' | 'relations' | 'readme';

/** Valeur signée : '+' seulement pour les positifs — jamais '+-12'. */
function signed(v: number | null): string {
  if (v === null) return '—';
  return v > 0 ? `+${fmt(v)} ★` : `${fmt(v)} ★`;
}

function fmt(n: number): string {
  return n.toLocaleString('fr-FR');
}

function rel(iso: string | null): string {
  if (!iso) return '—';
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return '—';
  const d = (Date.now() - t) / 86400000;
  if (d < 1) return `aujourd'hui (il y a ${Math.max(0, Math.round(d * 24))} h)`;
  if (d < 30) return `il y a ${Math.round(d)} j`;
  if (d < 365) return `il y a ${Math.round(d / 30)} mois`;
  return `il y a ${Math.round(d / 365)} ans`;
}

const REL_LABEL: Record<string, string> = {
  fork_of: 'fork de',
  depends_on: 'dépendance',
  same_owner: 'même propriétaire',
  common_contributors: 'contributeurs communs',
  similar: 'similarité sémantique',
};

/** Sparkline SVG de l'historique RÉEL des stars (snapshots observés). */
function Sparkline({ points }: { points: SnapPoint[] }) {
  if (points.length < 2) {
    return <div className="dim">Historique indisponible : moins de deux observations de compteurs pour ce repository.</div>;
  }
  const w = 260;
  const h = 56;
  const pad = 3;
  const xs = points.map((p) => Date.parse(p.at));
  const ys = points.map((p) => p.stars);
  const x0 = Math.min(...xs);
  const x1 = Math.max(...xs);
  const y0 = Math.min(...ys);
  const y1 = Math.max(...ys);
  const sx = (t: number) => pad + ((t - x0) / Math.max(1, x1 - x0)) * (w - 2 * pad);
  const sy = (v: number) => h - pad - ((v - y0) / Math.max(1, y1 - y0)) * (h - 2 * pad);
  const d = points.map((p, i) => `${i === 0 ? 'M' : 'L'}${sx(xs[i]).toFixed(1)},${sy(ys[i]).toFixed(1)}`).join(' ');
  const first = points[0];
  const last = points[points.length - 1];
  return (
    <div className="spark">
      <svg viewBox={`0 0 ${w} ${h}`} width="100%" height={h} preserveAspectRatio="none" role="img"
        aria-label={`Évolution des stars : ${fmt(first.stars)} puis ${fmt(last.stars)}`}>
        <path d={d} fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
      </svg>
      <div className="spark-legend">
        <span>{fmt(first.stars)} ★</span>
        <span className="dim">{new Date(first.at).toLocaleString('fr-FR', { day: 'numeric', month: 'short', hour: '2-digit' })}</span>
        <span className="dim">{points.length} observations</span>
        <span className="dim">{new Date(last.at).toLocaleString('fr-FR', { day: 'numeric', month: 'short', hour: '2-digit' })}</span>
        <span>{fmt(last.stars)} ★</span>
      </div>
    </div>
  );
}

export default function RepoPanel({ repoId, onClose }: Props) {
  const [repo, setRepo] = useState<RepoDetail | null>(null);
  const [missing, setMissing] = useState(false);
  const [tab, setTab] = useState<Tab>('overview');
  const [history, setHistory] = useState<SnapPoint[] | null>(null);

  useEffect(() => {
    setRepo(null);
    setMissing(false);
    setHistory(null);
    setTab('overview');
    let active = true;
    // requête concurrente : seul le résultat du repoId courant s'applique
    void api.repo(repoId).then((r) => {
      if (!active) return;
      if (r) setRepo(r);
      else setMissing(true);
    });
    void api.repoHistory(repoId).then((h) => {
      if (active && h) setHistory(h);
    });
    return () => { active = false; };
  }, [repoId]);

  const hasReadme = !!repo?.readme_excerpt;
  const nRel = (repo?.similar.length ?? 0) + (repo?.relations.length ?? 0);

  return (
    <div className="panel repo">
      <div className="panel-title">
        Fiche repository
        <button className="close" onClick={onClose} aria-label="Fermer">✕</button>
      </div>
      {missing && <div className="dim">Métadonnées indisponibles pour ce repository (id {String(repoId)}).</div>}
      {repo && (
        <div className="repo-body">
          <div className="repo-head">
            {repo.owner_avatar && <img src={repo.owner_avatar} alt="" className="avatar" />}
            <div>
              <a className="repo-name" href={repo.html_url} target="_blank" rel="noreferrer">
                {repo.name}
              </a>
              {repo.description && <div className="repo-desc">{repo.description}</div>}
            </div>
          </div>

          <div className={repo.is_fresh ? 'coverage fresh' : 'coverage stale'}>
            {repo.is_fresh ? '● Données GitHub fraîches' : '○ Dernier snapshot disponible'}
            {' · '}{repo.source}
            {' · observé '}{rel(repo.observed_at)}
          </div>

          <div className="tabs" role="tablist">
            <button role="tab" aria-selected={tab === 'overview'} className={tab === 'overview' ? 'tab on' : 'tab'} onClick={() => setTab('overview')}>Vue d'ensemble</button>
            <button role="tab" aria-selected={tab === 'activity'} className={tab === 'activity' ? 'tab on' : 'tab'} onClick={() => setTab('activity')}>Activité</button>
            <button role="tab" aria-selected={tab === 'relations'} className={tab === 'relations' ? 'tab on' : 'tab'} onClick={() => setTab('relations')}>
              Relations{nRel > 0 ? ` (${nRel})` : ''}
            </button>
            <button role="tab" aria-selected={tab === 'readme'} className={tab === 'readme' ? 'tab on' : 'tab'} onClick={() => setTab('readme')} disabled={!hasReadme}>README</button>
          </div>

          {tab === 'overview' && (
            <>
              <div className="repo-grid">
                <div><span>Langage</span><b>{repo.language ?? '—'}</b></div>
                <div><span>Stars</span><b>★ {fmt(repo.stars)}</b></div>
                <div><span>Forks</span><b>{fmt(repo.forks)}</b></div>
                <div><span>Watchers</span><b>{fmt(repo.watchers)}</b></div>
                <div><span>Issues ouvertes</span><b>{fmt(repo.open_issues)}</b></div>
                <div><span>Licence</span><b>{repo.license ?? '—'}</b></div>
                <div><span>Créé</span><b>{rel(repo.created_at)}</b></div>
                <div><span>Dernier push</span><b>{rel(repo.last_push_at)}</b></div>
              </div>
              {repo.topics.length > 0 && (
                <div className="topics">
                  {repo.topics.map((t) => (
                    <span key={t} className="topic">{t}</span>
                  ))}
                </div>
              )}
              {repo.data_coverage && (
                <div className="coverage" title="Périmètre réel de la collecte GH Archive. Les fenêtres non couvertes s'affichent comme indisponibles plutôt que comme des valeurs faussées.">
                  Collecte : {repo.data_coverage.hours_ingested.toLocaleString('fr-FR')} h archivées
                  (du {repo.data_coverage.first_hour ? new Date(repo.data_coverage.first_hour).toLocaleString('fr-FR', { day: 'numeric', month: 'short' }) : '—'}
                  au {repo.data_coverage.last_hour ? new Date(repo.data_coverage.last_hour).toLocaleString('fr-FR', { day: 'numeric', month: 'short' }) : '—'})
                  {repo.data_coverage.covered_24h ? '' : ' · 24 h non couverte'}
                  {repo.data_coverage.covered_7d ? '' : ' · 7 j non couvert'}
                  {repo.data_coverage.covered_30d ? '' : ' · 30 j non couvert'}
                </div>
              )}
              {!repo.pos.some((v) => v !== 0) && <div className="hint">Repository observé, pas encore positionné dans l'univers.</div>}
              <div className="repo-actions">
                <a className="chip" href={repo.html_url} target="_blank" rel="noreferrer">Voir sur GitHub ↗</a>
                <button
                  className="chip"
                  disabled={!repo.pos.some((v) => v !== 0)}
                  title={repo.pos.some((v) => v !== 0) ? undefined : 'Repository observé mais pas encore positionné'}
                  onClick={() => { void gu.navigateRepo(repo.id, repo.pos); }}
                >
                  Aller à sa position
                </button>
              </div>
            </>
          )}

          {tab === 'activity' && (
            <>
              <div className="repo-grid">
                <div><span>Nouvelles stars 24 h</span><b>{signed(repo.growth_24h)}</b></div>
                <div><span>Nouvelles stars 7 j</span><b>{signed(repo.growth_7d)}</b></div>
                <div><span>Nouvelles stars 30 j</span><b>{signed(repo.growth_30d)}</b></div>
                <div>
                  <span title="Différence entre deux snapshots des compteurs GitHub — signée, peut être négative. L'intervalle affiché est la fenêtre RÉELLE entre les deux observations.">
                    Croissance nette
                  </span>
                  <b>{repo.net_growth_7d !== null ? `${repo.net_growth_7d > 0 ? '+' : ''}${fmt(repo.net_growth_7d)} ★ / ${repo.net_growth_window_h != null ? `${repo.net_growth_window_h} h réelles` : 'fenêtre inconnue'}` : '—'}</b>
                </div>
                <div><span>Score d'activité</span><b>{repo.activity_score != null ? repo.activity_score.toFixed(2) : '—'}</b></div>
                <div><span>Dernier push</span><b>{rel(repo.last_push_at)}</b></div>
              </div>
              <div className="panel-subtitle">Évolution des stars (observations réelles)</div>
              {history === null
                ? <div className="dim">Chargement de l'historique…</div>
                : <Sparkline points={history} />}
              {!repo.data_coverage.covered_24h && (
                <div className="coverage">Fenêtre 24 h non couverte par la collecte : les valeurs 24 h ci-dessus sont indisponibles (affichées « — »), pas nulles.</div>
              )}
            </>
          )}

          {tab === 'relations' && (
            <>
              {repo.similar.length > 0 && (
                <>
                  <div className="panel-subtitle">Repositories similaires (similarité sémantique)</div>
                  <div className="similar">
                    {repo.similar.map((s) => (
                      <button
                        key={String(s.id)}
                        className="similar-item"
                        onClick={() => { void gu.navigateRepo(s.id); }}
                      >
                        <span className="hit-name">{s.name}</span>
                        <span className="hit-meta">
                          {s.language ?? '—'} · ★ {fmt(s.stars)} · similarité {(s.score * 100).toFixed(0)} %
                        </span>
                      </button>
                    ))}
                  </div>
                </>
              )}
              {repo.relations.length > 0 && (
                <>
                  <div className="panel-subtitle">Relations factuelles ({repo.relations.length})</div>
                  <div className="similar">
                    {repo.relations.slice(0, 12).map((r) => (
                      <button
                        key={String(r.id)}
                        className="similar-item"
                        onClick={() => { void gu.navigateRepo(r.id); }}
                      >
                        <span className="hit-name">{r.name}</span>
                        <span className="hit-meta">{REL_LABEL[r.kind] ?? r.kind} · poids {(r.weight * 100).toFixed(0)} %</span>
                      </button>
                    ))}
                  </div>
                </>
              )}
              {nRel === 0 && <div className="dim">Aucune relation indexée pour ce repository.</div>}
            </>
          )}

          {tab === 'readme' && hasReadme && (
            <pre className="readme">{repo.readme_excerpt}</pre>
          )}
        </div>
      )}
    </div>
  );
}
