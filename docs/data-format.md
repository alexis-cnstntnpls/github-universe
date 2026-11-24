# Format de données GUR1 + schéma PostgreSQL

## GUR1 — tuile binaire de région (streaming client)

Little-endian. Header = 64 octets :

| Offset | Taille | Champ |
|---|---|---|
| 0 | 4 | magic `GUR1` |
| 4 | 4 | version (u32 = 1) |
| 8 | 1 | depth (u8) |
| 9 | 7 | pad |
| 16 | 8 | code du nœud (u64, code octree : `child = code<<3 \| i`) |
| 24 | 24 | anchor (f64 × 3, centre du nœud, monde) |
| 48 | 4 | n_stars (u32) |
| 52 | 4 | n_aggs (u32) |
| 56 | 4 | n_links (u32) |
| 60 | 4 | n_names (u32) |

Puis, dans l'ordre :

- **stars** : `n_stars × 48 o`
  - `id` u64 (id numérique GitHub)
  - `pos` f32 × 3 (**relatif à l'ancre**)
  - `size` f32 (échelle log popularity, ~1..14)
  - `color` u32 RGBA8 (couleur du langage principal, palette Linguist)
  - `pulse` f32 (phase de pulsation = activité × 2π)
  - `intensity` f32 (luminosité = croissance récente)
  - `lang` u16 (id FNV-1a du langage, pour filtres)
  - `stars_log` u16 (log10(stars+1) × 100)
  - `flags` u8 (bits : supernova, actif, etc. — voir `StarFlags`)
  - pad 7 o
- **aggs** : `n_aggs × 40 o` — `code` u64, `depth` u8 + pad, `count` u32, `centroid` f32×3 (rel. ancre), `radius` f32, `color` u32, `activity` f32, pad
- **links** : `n_links × 24 o` — `a` u64, `b` u64, `kind` u8, pad, `weight` f32, pad
- **names** : `n_names × (u16 len + UTF-8)` — alignés sur `stars` quand présents (depth ≥ 3)

Encode/décode : `gu_data_model::wire` (tests de round-trip inclus). Taille typique d'une
tuile profonde : quelques Ko (ex. 3 185 o pour 12 étoiles + 93 liens + 12 noms).

## Schéma PostgreSQL (`migrations/`)

- `repos` — métadonnées GitHub réelles : `id` (PK, id numérique GitHub), `name_with_owner`,
  `description`, `language`, `topics` (jsonb), `stars`, `forks`, `open_issues`,
  `created_at`, `last_push_at`, `html_url`, `owner_avatar`, `readme_excerpt`,
  `activity_score`, `stars_gained_24h/7d/30d`, `pos double precision[3]` (**persistant**),
  `community_id`, `cluster_id`, `size_log`, `flags`, `fetched_at`, `enriched`.
  Index trigram (`pg_trgm`) sur `name_with_owner` pour la recherche floue.
- `repo_events_hourly` — agrégats horaires GH Archive (stars/pushes/commits/forks/prs/issues/releases).
- `ingest_hours` — suivi des imports GH Archive : une heure au statut `complete` n'est
  plus retélée ; un ré-import REMPLACE ses agrégats (jamais d'addition) :
  l'import est idempotent. Statuts : `complete` (importée), `unavailable`
  (404 : pas encore archivée, retentée au prochain import), `error`
  (réseau/décompression, retentée au prochain import).
- `communities` (= galaxies) — `name`, `color`, `center[3]`, `radius`, `shape`, `repo_count`.
- `clusters` (= amas) — idem + `label`.
- `relations` — `(a, b, kind, weight)` : similarité TF-IDF (kNN), dépendances, etc.
- `nodes` — octree aplati : `code` PK, `depth`, `anchor[3]`, `half_size`, `count`,
  `centroid[3]`, `color`, `activity`.
- `languages`, `ingest_state` — suivi d'ingestion.

Notes : les tableaux PostgreSQL sont **1-indexés** (`pos[1..3]`, `pos[0]` est NULL) ;
`stars` est INT4, `sum(stars)`/`count(*)` sont INT8 — le code sqlx caste en conséquence.

## Pipeline de layout (`gu-ingest layout`)

1. Sélection des repos `stars > 0` avec métadonnées.
2. Texte = description + README + topics + langage → **TF-IDF** (vocabulaire capé).
3. **kNN graph** (k=8, min_sim 0.10) → **propagation de labels** → communautés
   (galaxies) nommées automatiquement à partir des tokens dominants.
4. **k-means++** intra-communauté → clusters (amas).
5. Position : phyllotaxis 3D dans la sphère de la galaxie, décalée par similarité
   (les repos proches en TF-IDF sont placés voisins). Persisté dans `repos.pos` —
   **stable entre deux exécutions** (pas de réorganisation complète de l'univers).
6. Octree (profondeur 12, capacité 32) → table `nodes` ; relations → table `relations`.
