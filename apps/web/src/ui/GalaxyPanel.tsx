import { useEffect, useState } from 'react';
import { api } from '../api';
import type { GalaxyDetail, GalaxyInfo } from '../types';

const fmtStars = (n: number) => {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)} M`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)} k`;
  return String(n);
};

/**
 * Fiche galaxie — communautés technologiques réelles : langages dominants,
 * projets populaires, projets en croissance (sur la couverture réelle),
 * communautés voisines, et l'action explicite « Visiter le projet phare ».
 * Le clic sur une galaxie ne fait PLUS aucun voyage automatique.
 */
export default function GalaxyPanel({
  galaxyId,
  fallback,
  onOpenRepo,
  onClose,
}: {
  galaxyId: number;
  fallback?: GalaxyInfo;
  onOpenRepo: (id: number) => void;
  onClose: () => void;
}) {
  const [d, setD] = useState<GalaxyDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setD(null);
    setErr(null);
    api.galaxy(galaxyId).then((g) => {
      if (!alive) return;
      if (g) setD(g);
      else setErr("Communauté introuvable (index absent ?)");
    });
    return () => {
      alive = false;
    };
  }, [galaxyId]);

  return (
    <aside className="panel repo-panel">
      {d ? (
        <>
          <div className="panel-head">
            <span className="galaxy-dot" style={{ background: d.color }} />
            <div className="panel-title">
              Galaxie · {d.name}
              <span className="panel-sub">
                {d.shape} · {d.indexed_count.toLocaleString('fr-FR')} repos indexés
                {d.repo_count !== d.indexed_count && ` (sur ${d.repo_count.toLocaleString('fr-FR')} observés)`}
              </span>
            </div>
            <button className="icon-btn" onClick={onClose} aria-label="Fermer">✕</button>
          </div>

          <button
            className="primary-btn"
            disabled={d.top_repos.length === 0}
            onClick={() => { if (d.top_repos[0]) onOpenRepo(d.top_repos[0].id); }}
          >
            Visiter le projet phare ▸
          </button>
          <div className="hint">Explorer le projet le plus populaire.</div>

          {d.languages.length > 0 && (
            <section>
              <h4>Langages dominants</h4>
              <ul className="lang-list">
                {d.languages.slice(0, 5).map((l) => (
                  <li key={l.language}>
                    <span className="lang-name">{l.language}</span>
                    <span className="lang-meta">
                      {l.count.toLocaleString('fr-FR')} repos · {fmtStars(l.stars)} ⭐
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {d.top_repos.length > 0 && (
            <section>
              <h4>Projets populaires</h4>
              <ul className="repo-list">
                {d.top_repos.slice(0, 5).map((r) => (
                  <li key={r.id}>
                    <button className="link-btn" onClick={() => onOpenRepo(r.id)}>
                      {r.name}
                    </button>
                    <span className="lang-meta">
                      {fmtStars(r.stars)} ⭐{r.language ? ` · ${r.language}` : ''}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {d.growing.length > 0 && (
            <section>
              <h4>En croissance</h4>
              <div className="hint">
                Nouvelles étoiles observées sur {d.coverage_hours} h d'archive
                complète{d.covered_24h ? ' (fenêtre 24 h couverte)' : ' — fenêtre 24 h NON couverte : croissance mesurée sur un fragment, périmètre affiché, pas une extrapolation'}.
              </div>
              <ul className="repo-list">
                {d.growing.slice(0, 4).map((r) => (
                  <li key={r.id}>
                    <button className="link-btn" onClick={() => onOpenRepo(r.id)}>
                      {r.name}
                    </button>
                    <span className="lang-meta">
                      +{r.gained_24h ?? 0} ★ observées ({d.coverage_hours} h d'archive)
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {d.neighbors.length > 0 && (
            <section>
              <h4>Communautés voisines</h4>
              <div className="chip-row">
                {d.neighbors.map((n) => (
                  <span key={n.id} className="chip">
                    {n.name}
                  </span>
                ))}
              </div>
            </section>
          )}
        </>
      ) : fallback ? (
        <>
          <div className="panel-head">
            <span
              className="galaxy-dot"
              style={{ background: `rgb(${fallback.color.join(',')})`, boxShadow: `0 0 18px rgba(${fallback.color.join(',')},.55)` }}
            />
            <div className="panel-title">
              {fallback.label}
              <span className="panel-sub">
                Galaxie {fallback.shape} · {fallback.count.toLocaleString('fr-FR')} repositories
              </span>
            </div>
            <button className="icon-btn" onClick={onClose} aria-label="Fermer">✕</button>
          </div>
          <p className="galaxy-intro">
            Un écosystème en mouvement, structuré autour de ses technologies dominantes.
          </p>
          <div className="chip-row">
            {fallback.keywords.filter((k) => k !== 'synthetic demo').map((keyword) => (
              <span className="chip" key={keyword}>{keyword}</span>
            ))}
            <span className="chip">activité {Math.round(fallback.activity * 100)} %</span>
          </div>
          <div className="hint">Sélectionne une étoile pour ouvrir son repository.</div>
        </>
      ) : err ? (
        <div className="hint">{err}</div>
      ) : (
        <div className="hint">Chargement de la communauté…</div>
      )}
    </aside>
  );
}
