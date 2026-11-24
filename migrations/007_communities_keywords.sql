-- 007 : mots-clés des communautés persistés.
-- Avant, layout calculait des mots-clés (mise en avant des galaxies côté UI)
-- mais seuls le premier servait d'étiquette : le reste était perdu à la
-- persistance. Colonne additive, compatibles avec les bases existantes.
ALTER TABLE communities
    ADD COLUMN IF NOT EXISTS keywords text[] NOT NULL DEFAULT '{}';
