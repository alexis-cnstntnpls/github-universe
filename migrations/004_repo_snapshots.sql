-- Snapshots historiques des compteurs GitHub.
--
-- GH Archive ne voit que les ÉVÉNEMENTS (ex. WatchEvent = nouvelle star
-- observée) : jamais les annulations (unwatch ne produit pas d'événement).
-- La « croissance nette » (qui peut être NÉGATIVE) se mesure donc entre deux
-- instantanés des compteurs réels, relevés à chaque enrich.
--
-- Les observations sont alignées à l'heure : la clé (repo_id, observed_at)
-- déduplique les enrich répétés pendant la même heure.
--
-- Ex. requête typique — étoiles nettes sur 7 jours, signées :
--   s_now.stars - s_7d.stars

CREATE TABLE IF NOT EXISTS repo_snapshots (
    repo_id     BIGINT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    observed_at TIMESTAMPTZ NOT NULL,
    stars       INTEGER,
    forks       INTEGER,
    open_issues INTEGER,
    PRIMARY KEY (repo_id, observed_at)
);

-- dernière observation d'abord (pour les fenêtres 24 h / 7 j / 30 j)
CREATE INDEX IF NOT EXISTS idx_snapshots_repo_time
    ON repo_snapshots (repo_id, observed_at DESC);
