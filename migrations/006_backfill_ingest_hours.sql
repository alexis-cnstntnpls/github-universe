-- BACKFILL des heures historiques vers ingest_hours (audit P1 historique).
--
-- CONTEXTE : les imports d'événements antérieurs au correctif d'idempotence
-- (003) n'écrivaient PAS dans ingest_hours : la table était vide alors que
-- repo_events_hourly contenait ~38 h d'agrégats. La couverture calculée
-- depuis ingest_hours (source de vérité de 003) était donc faussement nulle.
--
-- PRINCIPE : une heure PRÉSENTE dans repo_events_hourly a été importée au
-- moins une fois → statut 'complete' rétroactif.
--
-- RÉSERVE DOCUMENTÉE (données potentiellement corrompues par le bug
-- d'idempotence antérieur) : pour les heures importées AVANT 003, les
-- agrégats de repo_events_hourly peuvent contenir un DOUBLON si l'heure a
-- été réimportée avant le correctif. Ce backfill ne répare PAS ces compteurs,
-- il répare la MÉMOIRE de couverture.
--
-- PROCÉDURE DE RÉPARATION recommandée pour la plage concernée
-- (l'import idempotent de 003 REMPLACE les agrégats de chaque heure) :
--   gu-ingest gharchive --from 2026-11-22 --to 2026-11-23
--
-- Les compteurs correpos/events sont reconstitués a posteriori depuis les
-- agrégats horaires (DISTINCT repos, somme des événements de la ligne).

INSERT INTO ingest_hours (hour, status, repos, events, imported_at)
SELECT
    h.hour,
    'complete',
    h.repos,
    h.events,
    now()
FROM (
    SELECT
        hour,
        count(DISTINCT repo_id)::integer AS repos,
        (sum(stars) + sum(pushes) + sum(commits) + sum(forks)
         + sum(prs) + sum(issues) + sum(releases))::integer AS events
    FROM repo_events_hourly
    GROUP BY hour
) AS h
ON CONFLICT (hour) DO NOTHING;  -- n'écrase JAMAIS un statut existant
