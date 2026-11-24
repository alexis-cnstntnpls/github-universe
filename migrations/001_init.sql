-- GitHub Universe — schéma initial (PostgreSQL 16)
-- pg_trgm pour la recherche textuelle
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Toutes les métriques proviennent de données GitHub réelles (API / GH Archive) ;
-- les champs temporels NULL signifient "donnée non disponible", jamais inventée.

CREATE TABLE IF NOT EXISTS repos (
    id              BIGINT PRIMARY KEY,          -- id numérique GitHub (stable)
    name_with_owner TEXT NOT NULL UNIQUE,         -- "owner/repo"
    owner           TEXT NOT NULL,
    name            TEXT NOT NULL,
    description     TEXT,
    language        TEXT,
    language_id     INTEGER,                     -- id de la table languages (résolution couleur)
    topics          JSONB NOT NULL DEFAULT '[]',
    stars           INTEGER NOT NULL DEFAULT 0,
    forks           INTEGER NOT NULL DEFAULT 0,
    open_issues     INTEGER NOT NULL DEFAULT 0,
    watchers        INTEGER NOT NULL DEFAULT 0,
    size_kb         INTEGER,
    created_at      TIMESTAMPTZ,
    last_push_at    TIMESTAMPTZ,                 -- dernière activité connue (push)
    gh_updated_at   TIMESTAMPTZ,                 -- updated_at de l'API GitHub
    homepage        TEXT,
    license         TEXT,
    html_url        TEXT NOT NULL,
    owner_avatar    TEXT,
    readme_excerpt  TEXT,
    -- scores calculés à partir d'événements GH Archive (réels) :
    activity_score  DOUBLE PRECISION,            -- score d'activité récent (0..~100)
    stars_gained_24h  INTEGER,
    stars_gained_7d   INTEGER,
    stars_gained_30d  INTEGER,
    pushes_24h      INTEGER,
    -- classification (pipeline layout) :
    community_id    INTEGER,                     -- galaxie (écosystème)
    cluster_id      INTEGER,                     -- amas stellaire
    pos             DOUBLE PRECISION[3],         -- position spatiale persistante (f64)
    size_log        REAL,                        -- échelle log de popularité pour le rendu
    flags           SMALLINT NOT NULL DEFAULT 0, -- SUPERNOVA/COMET/PULSING/HALO/HUB
    fetched_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    enriched        BOOLEAN NOT NULL DEFAULT FALSE -- métadonnées complètes récupérées
);

CREATE INDEX IF NOT EXISTS idx_repos_name_trgm ON repos USING gin (name_with_owner gin_trgm_ops);
CREATE INDEX IF NOT EXISTS idx_repos_stars ON repos (stars DESC);
CREATE INDEX IF NOT EXISTS idx_repos_last_push ON repos (last_push_at DESC NULLS LAST);
CREATE INDEX IF NOT EXISTS idx_repos_community ON repos (community_id);
CREATE INDEX IF NOT EXISTS idx_repos_cluster ON repos (cluster_id);
CREATE INDEX IF NOT EXISTS idx_repos_pos ON repos (pos);

-- Événements horaires agrégés depuis GH Archive (données brutes réelles)
CREATE TABLE IF NOT EXISTS repo_events_hourly (
    repo_id     BIGINT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    hour        TIMESTAMPTZ NOT NULL,            -- début de l'heure UTC
    stars       INTEGER NOT NULL DEFAULT 0,      -- WatchEvent (star)
    pushes      INTEGER NOT NULL DEFAULT 0,      -- PushEvent
    forks       INTEGER NOT NULL DEFAULT 0,      -- ForkEvent
    prs         INTEGER NOT NULL DEFAULT 0,      -- PullRequestEvent (opened)
    issues      INTEGER NOT NULL DEFAULT 0,      -- IssuesEvent (opened)
    releases    INTEGER NOT NULL DEFAULT 0,      -- ReleaseEvent
    PRIMARY KEY (repo_id, hour)
);
CREATE INDEX IF NOT EXISTS idx_events_hour ON repo_events_hourly (hour);

CREATE TABLE IF NOT EXISTS communities (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    color       TEXT NOT NULL,                   -- hex "#rrggbb"
    center      DOUBLE PRECISION[3] NOT NULL,
    radius      DOUBLE PRECISION NOT NULL,
    shape       TEXT NOT NULL DEFAULT 'spiral',  -- spiral|elliptical|irregular|cloud|cluster
    repo_count  INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS clusters (
    id          INTEGER PRIMARY KEY,
    community_id INTEGER NOT NULL REFERENCES communities(id),
    label       TEXT,
    centroid    DOUBLE PRECISION[3] NOT NULL,
    radius      DOUBLE PRECISION NOT NULL,
    repo_count  INTEGER NOT NULL DEFAULT 0
);

-- Relations réelles entre repos (dépendances, forks, similarité, contributeurs communs)
CREATE TABLE IF NOT EXISTS relations (
    a           BIGINT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    b           BIGINT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,                   -- fork_of|depends_on|similar|same_owner|common_contributors
    weight      REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (a, b)
);
CREATE INDEX IF NOT EXISTS idx_relations_b ON relations (b);

CREATE TABLE IF NOT EXISTS languages (
    id          INTEGER PRIMARY KEY,             -- id interne (hash du nom, stable)
    name        TEXT NOT NULL UNIQUE,
    color       TEXT NOT NULL                    -- couleur linguist GitHub
);

-- Nœuds de l'octree pré-calculés pour le streaming des régions
CREATE TABLE IF NOT EXISTS nodes (
    code        BIGINT PRIMARY KEY,              -- code de Morton (profondeur implicite par config)
    depth       SMALLINT NOT NULL,
    anchor      DOUBLE PRECISION[3] NOT NULL,
    half_size   DOUBLE PRECISION NOT NULL,
    count       INTEGER NOT NULL,
    centroid    DOUBLE PRECISION[3],
    color       INTEGER,                         -- couleur dominante RGBA8
    activity    REAL
);
CREATE INDEX IF NOT EXISTS idx_nodes_depth ON nodes (depth);

CREATE TABLE IF NOT EXISTS ingest_state (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

