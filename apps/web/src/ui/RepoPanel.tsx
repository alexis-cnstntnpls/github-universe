import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { RepoDetail } from '../types';

interface Props {
  repoId: string | number;
  onClose: () => void;
}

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

export default function RepoPanel({ repoId, onClose }: Props) {
  const [repo, setRepo] = useState<RepoDetail | null>(null);
  const [missing, setMissing] = useState(false);

  useEffect(() => {
    setRepo(null);
    setMissing(false);
    let active = true;
    void api.repo(repoId).then((r) => {
      if (!active) return;
      if (r) setRepo(r);
      else setMissing(true);
    });
    return () => { active = false; };
  }, [repoId]);

  return (
    <div className="panel repo">
      <div className="panel-title">
        Fiche repository
        <button className="close" onClick={onClose}>✕</button>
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
          <div className="repo-grid">
            <div><span>Langage</span><b>{repo.language ?? '—'}</b></div>
            <div><span>Stars</span><b>★ {fmt(repo.stars)}</b></div>
            <div><span>Forks</span><b>{fmt(repo.forks)}</b></div>
            <div><span>Issues ouvertes</span><b>{fmt(repo.open_issues)}</b></div>
            <div><span>Dernière activité</span><b>{rel(repo.last_push_at)}</b></div>
            <div><span>Nouvelles stars 24 h</span><b>{signed(repo.growth_24h)}</b></div>
            <div><span>Nouvelles stars 7 j</span><b>{signed(repo.growth_7d)}</b></div>
            <div><span>Nouvelles stars 30 j</span><b>{signed(repo.growth_30d)}</b></div>
            <div><span>Croissance nette</span><b title="Différence entre deux snapshots des compteurs GitHub — peut être négative. L'intervalle affiché est la fenêtre RÉELLE entre les deux observations, pas un « 7 jours » de convention.">{repo.net_growth_7d !== null ? `${repo.net_growth_7d > 0 ? '+' : ''}${fmt(repo.net_growth_7d)} ★ / ${repo.net_growth_window_h != null ? `${repo.net_growth_window_h}h` : 'fenêtre inconnue'}` : '—'}</b></div>
            <div><span>Licence</span><b>{repo.license ?? '—'}</b></div>
          </div>
          {repo.data_coverage && (
            <div className="coverage" title="Périmètre réel de la collecte GH Archive. Les fenêtres non couvertes s'affichent comme indisponibles plutôt que comme des valeurs faussées.">
              Collecte : {repo.data_coverage.hours_ingested.toLocaleString('fr-FR')} heures couvertes
              {repo.data_coverage.covered_24h ? '' : ' · 24 h non couverte'}
              {repo.data_coverage.covered_7d ? '' : ' · 7 j non couvert'}
              {repo.data_coverage.covered_30d ? '' : ' · 30 j non couvert'}
            </div>
          )}
          {repo.topics.length > 0 && (
            <div className="topics">
              {repo.topics.map((t) => (
                <span key={t} className="topic">{t}</span>
              ))}
            </div>
          )}
          {repo.similar.length > 0 && (
            <>
              <div className="panel-subtitle">Repositories similaires</div>
              <div className="similar">
                {repo.similar.map((s) => (
                  <button
                    key={String(s.id)}
                    className="similar-item"
                    onClick={() => {
                      void gu.navigateRepo(s.id);
                    }}
                  >
                    <span className="hit-name">{s.name}</span>
                    <span className="hit-meta">
                      {s.language ?? '—'} · ★ {fmt(s.stars)} · similarité {(s.score * 100).toFixed(0)}%
                    </span>
                  </button>
                ))}
              </div>
            </>
          )}
          {repo.relations.length > 0 && (
            <>
              <div className="panel-subtitle">Relations ({repo.relations.length})</div>
              <div className="similar">
                {repo.relations.slice(0, 8).map((r) => (
                  <button
                    key={String(r.id)}
                    className="similar-item"
                    onClick={() => {
                      void gu.navigateRepo(r.id);
                    }}
                  >
                    <span className="hit-name">{r.name}</span>
                    <span className="hit-meta">{r.kind} · poids {(r.weight * 100).toFixed(0)}%</span>
                  </button>
                ))}
              </div>
            </>
          )}
          {repo.readme_excerpt && (
            <>
              <div className="panel-subtitle">Aperçu du README</div>
              <pre className="readme">{repo.readme_excerpt}</pre>
            </>
          )}
          {!repo.pos.some(v => v !== 0) && <div className="hint">Repository observé, pas encore positionné dans l’univers.</div>}
          <div className="repo-actions">
            <a className="chip" href={repo.html_url} target="_blank" rel="noreferrer">Voir sur GitHub ↗</a>
            <button
              className="chip"
              disabled={!repo.pos.some(v => v !== 0)}
              title={repo.pos.some(v => v !== 0) ? undefined : 'Repository observé mais pas encore positionné'}
              onClick={() => { void gu.navigateRepo(repo.id, repo.pos); }}
            >
              ✈Aller à sa position
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
