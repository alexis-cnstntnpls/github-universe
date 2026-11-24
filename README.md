# GitHub Universe

Explorer l'écosystème GitHub comme un **univers spatial 3D** : chaque repository est une étoile,
les communautés similaires forment des amas, et les écosystèmes technologiques forment des galaxies.

Le rendu 3D est produit par un **moteur graphique original écrit en Rust**, compilé en WebAssembly et
exécuté via **WebGPU (`wgpu`) avec des shaders WGSL écrits pour ce projet**. Aucun moteur 3D JavaScript
(Three.js, Babylon.js, Bevy…) n'est utilisé : React ne gère que l'interface, tout le rendu et les calculs
spatiaux vivent dans le moteur Rust.

Toutes les données affichées proviennent de **vraies sources GitHub** (API REST + GH Archive) ;
aucune statistique n'est inventée — un champ indisponible est affiché comme tel (`—` / `null`).

---

## Démarrage rapide

### Prérequis

- Rust ≥ 1.90 (toolchain avec cible `wasm32-unknown-unknown`)
- `wasm-pack`
- Node.js ≥ 20 (frontend Vite/React)
- Docker (PostgreSQL 16) — ou une instance PostgreSQL existante
- Navigateur avec WebGPU (Chrome/Edge 113+, Firefox 141+, Safari 26+)

### 1. Base de données

```bash
docker run -d --name gu-pg -e POSTGRES_PASSWORD=gu-universe -e POSTGRES_USER=gu \
  -e POSTGRES_DB=github_universe -p 5432:5432 postgres:16
# les migrations sont appliquées automatiquement par gu-api-server / gu-ingest au démarrage
```

### 2. Ingestion des données GitHub (réelles)

```bash
# 1) Événements publics GH Archive (28h par défaut : hier + aujourd'hui)
cargo run -p gu-github-ingest --bin gu-ingest -- gharchive --from 2026-11-22 --to 2026-11-24

# 2) Enrichissement via l'API REST GitHub (top repos par stars + extraits de README)
#    GITHUB_TOKEN facultatif (augmente les rate limits)
GITHUB_TOKEN=ghp_... cargo run -p gu-github-ingest --bin gu-ingest -- enrich --target 500 --max-search 20 --readme 50

# 3) Layout spatial : communautés (détection auto), clusters, positions 3D, octree, relations
cargo run -p gu-github-ingest --bin gu-ingest -- layout
```

### 3. API + frontend

```bash
# moteur wasm
wasm-pack build crates/wasm-app --target web --out-dir ../../apps/web/public/pkg --release

# frontend
cd apps/web && npm install && npm run build && cd ../..

# serveur API (sert aussi apps/web/dist)
GU_STATIC_DIR=$PWD/apps/web/dist DATABASE_URL=postgres://gu:gu-universe@127.0.0.1:5432/github_universe \
  cargo run -p gu-api --bin gu-api-server
# → http://127.0.0.1:8080
```

En développement, `npm run dev` (Vite, port 5173) proxifie `/api/*` vers `127.0.0.1:8080`.

---

## Architecture

```
github-universe/
├── Cargo.toml                  # workspace Rust (resolver 3)
├── migrations/                 # schéma PostgreSQL (sqlx migrate)
├── shaders/                    # WGSL originaux (bg, stars, aggregate, links, post)
├── crates/
│   ├── data-model/             # types partagés + format binaire GUR1 + couleurs langages
│   ├── spatial/                # octree f64, codes de Morton, frustum, picking (rayon)
│   ├── camera/                 # rig caméra Atlas/Vol libre, transitions, coordonnées f64
│   ├── universe/               # TF-IDF, kNN, k-means, label propagation, layout 3D
│   ├── renderer/               # pipelines wgpu, instancing, bloom, LOD, readback
│   ├── engine/                 # orchestration : moteur complet, streaming de tuiles, picking
│   ├── wasm-app/               # binding wasm-bindgen (UniverseApp) exposé au navigateur
│   ├── github-ingest/          # GH Archive + API REST GitHub, scoring, layout, persistance
│   └── api/                    # axum : /api/meta|stats|galaxies|languages|region|repo|search|fetch
└── apps/web/                   # Vite + React + TypeScript (UI uniquement)
    ├── src/gu.ts               # pont wasm (GuBridge)
    ├── src/ui/                 # Home, Hud, RepoPanel, Labels
    └── e2e/server.mjs          # serveur E2E headless (proxy /api, collecte résultats)
```

### Flux de données

```
GH Archive ─┐
            ├─► gu-ingest ─► PostgreSQL ─► gu-api ──GUR1 binaire──► moteur wasm (wgpu) ──► canvas
API REST ───┘   (layout: TF-IDF, kNN,      (tuiles octree)      (instancing, LOD, bloom)    WebGPU
                k-means, octree, relations)                                          React (UI seule)
```

- Le **backend précalcule tout** : positions spatiales persistantes (colonne `pos`), communautés,
  clusters, octree (`nodes`), relations. Aucune requête GitHub par étoile affichée.
- Le client **stream** des tuiles binaires `GUR1` à la demande (`onRegionRequest` → `/api/region`),
  avec cache et slots GPU limités (768 tuiles max en mémoire GPU).

### Format binaire GUR1 (tuiles de région)

Header 64 octets (`GUR1`, version, depth, code u64, anchor f64×3, counts) puis :
- `n_stars × 48 o` : `WireStar { id u64, pos f32×3 (rel. anchor), size f32, color RGBA8 u32, pulse f32, intensity f32, lang u16, stars_log u16, flags u8, pad 7 }`
- `n_aggs × 40 o` : `WireAgg { code u64, depth u8+pad, count u32, centroid f32×3, radius f32, color u32, activity f32 }`
- `n_links × 24 o` : `WireLink { a u64, b u64, kind u8, weight f32, pad }`
- `n_names × (u16 len + utf8)` : alignés sur `stars` quand présents (depth ≥ 3)

Détail complet : `docs/data-format.md`.

---

## Tests et benchmarks

```bash
# tests unitaires (26 tests) — aucune base requise
cargo test -p gu-data-model -p gu-spatial -p gu-camera -p gu-universe -p gu-renderer -p gu-engine
# ^ inclut 2 tests headless qui rendent réellement des frames via lavapipe (WebGPU natif) :
#   VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json cargo test -p gu-engine

# tests d'intégration API contre PostgreSQL réel
DATABASE_URL=postgres://gu:gu-universe@127.0.0.1:5432/gu_test \
  cargo test -p gu-api --features integration --test api

# benchmarks criterion (octree 100k, TF-IDF 10k, layout 10k, caméra)
cargo bench -p gu-spatial -p gu-camera -p gu-universe

# benchmark frame-time du moteur (100k étoiles synthétiques, rendu lavapipe)
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
  cargo run --release -p gu-engine --example bench_frame -- 100000 300 1920 1080

# E2E navigateur (Firefox headless WebGPU, données réelles servies par l'API)
node apps/web/e2e/server.mjs &   # port 8901, proxy /api → 8080
firefox --headless "http://127.0.0.1:8901/?e2e=real"     # résultat dans /tmp/gu-e2e-result.json
firefox --headless "http://127.0.0.1:8901/?autoenter=1"  # parcours UI complet home→explore
```

Résultats mesurés dans ce dépôt : voir `docs/benchmarks.md`.

---

## Documentation détaillée

- `docs/architecture.md` — architecture technique et décisions
- `docs/render-pipeline.md` — pipeline de rendu wgpu/WGSL (instancing, bloom, LOD, post)
- `docs/data-format.md` — format GUR1 + schéma PostgreSQL
- `docs/api.md` — API REST
- `docs/deployment.md` — déploiement
- `docs/roadmap.md` — fonctionnalités terminées / restantes
- `docs/benchmarks.md` — mesures réelles

## Licence

MIT.
