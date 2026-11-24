-- Import GH Archive idempotent.
--
-- Avant : l'upsert ADDITIONNAIT les agrégats à chaque import. Réimporter une
-- heure (relance, reprise après crash, correction de données) doublonnait
-- donc tous les compteurs.
-- Après : chaque heure importée est tracée et ses agrégats sont REMPLACÉS
-- atomiquement (suppression + ré-insertion dans une transaction) ; une heure
-- au statut `complete` n'est plus retéléchargée.

CREATE TABLE IF NOT EXISTS ingest_hours (
    hour        TIMESTAMPTZ PRIMARY KEY,          -- début de l'heure UTC
    status      TEXT NOT NULL,                   -- complete | unavailable | error
    repos       INTEGER NOT NULL DEFAULT 0,      -- repos agrégés pour cette heure
    events      INTEGER NOT NULL DEFAULT 0,      -- événements comptés
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- PushEvent ≠ commits : payload.size d'un PushEvent est le nombre réel de
-- commits poussés (jusqu'à 250). Le colonne `pushes` compte les push EVENT,
-- `commits` le nombre de commits — l'activité utilise la somme des deux.
ALTER TABLE repo_events_hourly ADD COLUMN IF NOT EXISTS commits INTEGER NOT NULL DEFAULT 0;
