import { useEffect, useState } from 'react';
import { api } from '../api';
import { gu } from '../gu';
import type { GalaxyDetail } from '../types';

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
  onOpenRepo,
  onClose,
}: {
  galaxyId: number;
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
            onClick={() =>
              gu.visitGalaxyFlagship(d.center[0], d.center[1], d.center[2], d.radius)
            }
          >
            Visiter le projet phare ▸
          </button>
          <div className="hint">
            Vol vers le repository le plus populaire de la communauté (action explicite,
            jamais automatique).
          </div>

          {d.languages.length > 0 && (
            <section>
              <h4>Langages dominants</h4>
              <ul className="lang-list">
                {d.languages.map((l) => (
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
                {d.top_repos.slice(0, 8).map((r) => (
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
                {d.growing.slice(0, 6).map((r) => (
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
      ) : err ? (
        <div className="hint">{err}</div>
      ) : (
        <div className="hint">Chargement de la communauté…</div>
      )}
    </aside>
  );
}
