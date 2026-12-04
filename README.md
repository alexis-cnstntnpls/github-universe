# GitHub Universe

Explore the GitHub ecosystem as a **3D spatial universe**: every repository is a star,
similar communities form clusters, and technology ecosystems form galaxies.

The 3D rendering is produced by an **original graphics engine written in Rust**, compiled to
WebAssembly and running via **WebGPU (`wgpu`) with WGSL shaders written for this project**.
No JavaScript 3D engine (Three.js, Babylon.js, Bevy...) is used: React only handles the
interface, all rendering and spatial computation live in the Rust engine.

All displayed data comes from **real GitHub sources** (REST API + GH Archive); no statistic
is invented — an unavailable field is displayed as such (`—` / `null`).

---

## Quick start

### Prerequisites

- Rust ≥ 1.90 (toolchain with the `wasm32-unknown-unknown` target)
- `wasm-pack`
- Node.js ≥ 20 (Vite/React frontend)
- Docker (PostgreSQL 16) — or an existing PostgreSQL instance
- Browser with WebGPU (Chrome/Edge 113+, Firefox 141+, Safari 26+)

### 1. Database

```bash
docker run -d --name gu-pg -e POSTGRES_PASSWORD=gu-universe -e POSTGRES_USER=gu \
  -e POSTGRES_DB=github_universe -p 5432:5432 postgres:16
# migrations are applied automatically by gu-api-server / gu-ingest at startup
```

### 2. Ingesting (real) GitHub data

```bash
# 1) Public GH Archive events (28h by default: yesterday + today)
cargo run -p gu-github-ingest --bin gu-ingest -- gharchive --from 2026-11-22 --to 2026-11-24

# 2) Enrichment via the GitHub REST API (top repos by stars + README excerpts)
#    GITHUB_TOKEN optional (raises the rate limits)
GITHUB_TOKEN=ghp_... cargo run -p gu-github-ingest --bin gu-ingest -- enrich --target 500 --max-search 20 --readme 50

# 3) Spatial layout: communities (auto-detected), clusters, 3D positions, octree, relations
cargo run -p gu-github-ingest --bin gu-ingest -- layout
```

Or, as a single command that keeps everything up to date (recommended, see
`docs/deployment.md` for the systemd units shipped in `deploy/`):

```bash
cargo run --release -p gu-github-ingest --bin gu-ingest -- sync --days 30 --every 3600
```

### 3. API + frontend

```bash
# wasm engine + frontend (the WASM MUST go into public/pkg)
cd apps/web && npm install && npm run build:all && cd ../..

# API server (also serves apps/web/dist)
GU_STATIC_DIR=$PWD/apps/web/dist DATABASE_URL=postgres://gu:gu-universe@127.0.0.1:5432/github_universe \
  cargo run -p gu-api --bin gu-api-server
# → http://127.0.0.1:8080
```

In development, `npm run dev` (Vite, port 5173) proxies `/api/*` to `127.0.0.1:8080`.

---

## Architecture

```
github-universe/
├── Cargo.toml                  # Rust workspace (resolver 3)
├── migrations/                 # PostgreSQL schema (sqlx migrate)
├── shaders/                    # original WGSL (bg, stars, aggregate, links, post)
├── crates/
│   ├── data-model/             # shared types + GUR1 binary format + language colors
│   ├── spatial/                # f64 octree, Morton codes, frustum, ray picking
│   ├── camera/                 # Atlas/Free-flight camera rig, transitions, f64 coordinates
│   ├── universe/               # TF-IDF, kNN, k-means, label propagation, 3D layout
│   ├── renderer/               # wgpu pipelines, instancing, bloom, LOD, readback
│   ├── engine/                 # orchestration: full engine, tile streaming, picking
│   ├── wasm-app/               # wasm-bindgen binding (UniverseApp) exposed to the browser
│   ├── github-ingest/          # GH Archive + GitHub REST API, scoring, layout, persistence
│   └── api/                    # axum: /api/meta|stats|galaxies|languages|region|repo|search|fetch
└── apps/web/                   # Vite + React + TypeScript (UI only)
    ├── src/gu.ts               # wasm bridge (GuBridge)
    ├── src/ui/                 # Home, Hud, RepoPanel, Labels
    └── e2e/server.mjs          # headless E2E server (proxies /api, collects results)
```

### Data flow

```
GH Archive ─┐
            ├─► gu-ingest ─► PostgreSQL ─► gu-api ──binary GUR1──► wasm engine (wgpu) ──► canvas
REST API ───┘   (layout: TF-IDF, kNN,     (octree tiles)        (instancing, LOD,     WebGPU
                 k-means, octree, relations)                       bloom)               React (UI only)
```

- The **backend precomputes everything**: persistent spatial positions (`pos` column),
  communities, clusters, octree (`nodes`), relations. No GitHub request per displayed star.
- The client **streams** binary `GUR1` tiles on demand (`onRegionRequest` → `/api/region`),
  with caching and bounded GPU slots (768 tiles max in GPU memory).

### GUR1 binary format (region tiles)

64-byte header (`GUR1`, version, depth, u64 code, f64×3 anchor, counts) then:
- `n_stars × 48 B`: `WireStar { id u64, pos f32×3 (rel. anchor), size f32, color RGBA8 u32, pulse f32, intensity f32, lang u16, stars_log u16, flags u8, pad 7 }`
- `n_aggs × 40 B`: `WireAgg { code u64, depth u8+pad, count u32, centroid f32×3, radius f32, color u32, activity f32 }`
- `n_links × 24 B`: `WireLink { a u64, b u64, kind u8, weight f32, pad }`
- `n_names × (u16 len + utf8)`: aligned with `stars` when present (depth ≥ 3)

Full details: `docs/data-format.md`.

---

## Tests and benchmarks

```bash
# unit tests (26 tests) — no database required
cargo test -p gu-data-model -p gu-spatial -p gu-camera -p gu-universe -p gu-renderer -p gu-engine
# ^ includes 2 headless tests that actually render frames via lavapipe (native WebGPU):
#   VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json cargo test -p gu-engine

# API integration tests against real PostgreSQL
DATABASE_URL=postgres://gu:gu-universe@127.0.0.1:5432/gu_test \
  cargo test -p gu-api --features integration --test api

# criterion benchmarks (100k octree, 10k TF-IDF, 10k layout, camera)
cargo bench -p gu-spatial -p gu-camera -p gu-universe

# engine frame-time benchmark (100k synthetic stars, lavapipe rendering)
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
  cargo run --release -p gu-engine --example bench_frame -- 100000 300 1920 1080

# deterministic visual capture without a browser (PPM output)
cargo run --release -p gu-engine --example capture_frame -- \
  /tmp/github-universe.ppm 1350000 30000 1920 1080

# browser E2E (headless Firefox WebGPU, real data served by the API)
node apps/web/e2e/server.mjs &   # port 8901, proxies /api → 8080
firefox --headless "http://127.0.0.1:8901/?e2e=real"     # result in /tmp/gu-e2e-result.json
firefox --headless "http://127.0.0.1:8901/?autoenter=1"  # full UI run home→explore
```

Measured results in this repository: see `docs/benchmarks.md`.

---

## Detailed documentation

- `docs/architecture.md` — technical architecture and decisions
- `docs/render-pipeline.md` — wgpu/WGSL render pipeline (instancing, bloom, LOD, post)
- `docs/data-format.md` — GUR1 format + PostgreSQL schema
- `docs/api.md` — REST API
- `docs/deployment.md` — deployment
- `docs/roadmap.md` — completed / remaining features
- `docs/benchmarks.md` — real measurements

## License

MIT.
