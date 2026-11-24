# API REST (gu-api, axum)

Base : `http://127.0.0.1:8080`. Toutes les réponses sont des JSON réels issus de
PostgreSQL (GitHub) ; les champs inconnus sont `null`.

| Méthode | Route | Description |
|---|---|---|
| GET | `/api/meta` | `UniverseMeta` : format_version, generated_at, data_freshness, total_repos, total_stars, total_galaxies, total_clusters, events_window, source, universe_half_extent, octree_max_depth |
| GET | `/api/stats` | `GlobalStats` : repos_indexed, events_processed, stars_total, top_languages[], fastest_growing_7d[], most_active_24h[], newest_galaxies[] |
| GET | `/api/galaxies` | `GalaxyInfo[]` (tableau nu) : id, label, keywords, color [r,g,b], centroid, radius, count, shape, activity |
| GET | `/api/languages` | `LangInfo[]` : id (FNV-1a, filtre moteur), name, color, count, stars — 30 langages réels les plus pondérés |
| GET | `/api/region?depth=D&code=C` | Tuile binaire **GUR1** (`application/octet-stream`) ; 404 si nœud inconnu |
| GET | `/api/repo/{id}` | `RepoDetail` : métadonnées complètes + growth_24h/7d/30d + pos + similar[] + relations[] + readme_excerpt ; 404 si inconnu |
| GET | `/api/search?q=...&limit=N` | `{hits: SearchHit[]}` — recherche trigram `pg_trgm` + ranking `0.55×similarité + 0.45×log(stars)` |
| GET | `/api/fetch?repo=owner/name` | Récupération à la demande via l'API GitHub (repos non indexés) : `{hit: SearchHit\|null}` |

Le serveur sert aussi les fichiers statiques du frontend (`GU_STATIC_DIR`, défaut
`apps/web/dist`) avec fallback SPA sur `index.html`.

## Exemples (vérifiés contre l'instance de dev)

```bash
curl -s localhost:8080/api/meta
# {"format_version":1,"total_repos":197438,"total_stars":50745393,"total_galaxies":21,
#  "source":"GitHub REST API + GH Archive (451345 événements)", ...}

curl -s "localhost:8080/api/search?q=react" | head
# {"hits":[{"id":10270250,"name":"react/react","stars":252815,"language":"JavaScript","score":1.0,...}]}

curl -s "localhost:8080/api/region?depth=0&code=0" -o region.bin   # binaire GUR1, 384 o
```

## Limites et conditions d'utilisation

- Rate limits GitHub respectés côté ingest : file d'attente interne (`core_remaining`,
  `search_gate`), `GITHUB_TOKEN` optionnel pour 5000 req/h au lieu de 60.
- `/api/fetch` est le seul endpoint qui appelle l'API GitHub en direct (à la demande,
  pour un repo non indexé) ; jamais par étoile affichée.
