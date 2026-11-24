-- 009 : snapshots versionnés du layout + suivi de réparation des heures GH Archive.

CREATE TABLE IF NOT EXISTS layout_snapshots (
    id bigserial PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    repo_count integer NOT NULL,
    community_count integer NOT NULL,
    cluster_count integer NOT NULL,
    node_count integer NOT NULL,
    relation_count integer NOT NULL,
    note text
);

ALTER TABLE ingest_hours
    ADD COLUMN IF NOT EXISTS repaired boolean NOT NULL DEFAULT TRUE;

-- Les heures rétroactivement marquées 'complete' par la migration 006
-- (heures antérieures à l'idempotence 003) peuvent avoir des compteurs
-- dupliqués : on les signale `repaired = FALSE` pour que `gu-ingest gharchive --repair`
-- puisse les re-télécharger et remplacer proprement.
UPDATE ingest_hours
   SET repaired = FALSE
 WHERE status = 'complete'
   AND hour < '2026-11-23T00:00:00Z';
