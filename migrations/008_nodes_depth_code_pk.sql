-- 008 : PK de `nodes` = (depth, code) — la profondeur fait partie de
-- l'IDENTITÉ d'un nœud Morton.
--
-- BUG (reproduction réelle) : les codes encodent le CHEMIN ((code << 3) | i),
-- donc les codes se chevauchent ENTRE PROFONDEURS : les enfants du nœud
-- (depth=1, code=0) portent les codes 0-7, identiques aux codes des nœuds
-- de profondeur 1. Avec une PK sur `code` seul :
--   - les ON CONFLICT (code) du layout écrasaient des nœuds d'autres
--     profondeurs (count/centroid remplacés, depth/half_size désynchronisés) ;
--   - la racine finissait écrasée par un nœud profond → count=0 ;
--   - build_region voyait une feuille vide à la racine → LE CLIENT NE
--     STREAMAIT PLUS AUCUNE TUILE (stars=0, tiles=1, req=0 : vue galaxie
--     et exploration entièrement mortes).
ALTER TABLE nodes DROP CONSTRAINT IF EXISTS nodes_pkey;
ALTER TABLE nodes ADD PRIMARY KEY (depth, code);
-- requête enfants de build_region : WHERE depth = $1 AND (code >> 3) = $2
CREATE INDEX IF NOT EXISTS idx_nodes_children ON nodes (depth, (code >> 3));
