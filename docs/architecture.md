# Architecture technique

## Principes directeurs

1. **Le moteur 3D est en Rust, compilé en wasm.** React/TypeScript ne gère que l'interface
   (boutons, panneaux, recherche) et parle au moteur via une API wasm-bindgen strictement typée
   (`crates/wasm-app`). Aucun calcul spatial ni rendu n'est fait en JS.
2. **WebGPU uniquement** via `wgpu` 30 + shaders WGSL écrits pour ce projet (`shaders/`).
   Pas de Three.js/Babylon.js/Bevy ni de code tiers réutilisé pour le rendu.
3. **Données réelles uniquement** côté backend (API REST GitHub, GH Archive). Les données
   synthétiques ne servent que les tests/benchmarks du moteur et sont toujours signalées
   (`Stats.synthetic`, en-tête des benches).
4. **Le serveur précalcule, le client stream.** Positions, communautés, clusters, octree et
   relations sont persistés en PostgreSQL ; le client reçoit des tuiles binaires compactes
   (`GUR1`) au fil de la navigation.

## Crates

| Crate | Rôle |
|---|---|
| `gu-data-model` | Types partagés (Star, GalaxyInfo, RepoDetail…), couleurs de langages (GitHub Linguist), format binaire GUR1, structs API serde |
| `gu-spatial` | Octree en coordonnées `f64` (half-extent 2 000 000, profondeur max 21), codes de nœud/Morton, frustum, rayon de picking |
| `gu-camera` | Deux modes (Atlas orbitaire / Vol libre 6-DOF), transitions de vol animées, picking ray, coordonnées globales `f64` + positions relatives caméra en `f32` côté GPU |
| `gu-universe` | Pipeline data : tokenisation, TF-IDF creux, cosinus, graphe kNN, propagation de labels, k-means++, layout 3D déterministe : disques galactiques inclinés, bras spiraux LOGARITHMIQUES portés par les amas sémantiques (k-means), rayon = popularité réelle (bulbe = gros projets), épaisseur fine + bulbe central
| `gu-renderer` | Pipelines `wgpu` : fond stellaire procédural, étoiles instanciées (cœur + halo), agrégats, liens, post-traitement (bright pass, bloom 4 niveaux, composite ACES). Instancing GPU, culling par tuile, LOD hiérarchique, readback |
| `gu-engine` | Orchestration : boucle de frame, ingestion de tuiles (slots GPU limités, LRU), streaming par caméra, picking, qualité adaptative, statistiques de frame, tests headless lavapipe |
| `gu-wasm-app` | `UniverseApp` exposé à JS : `createApp`, `frameManual`, `ingestRegion`, `ingestMeta`, `flyToRepo`, `pick`, `labels`, `stats`, `readPixelsAsync`, callbacks `window.guCallbacks` |
| `gu-github-ingest` | CLI `gu-ingest` : `gharchive` (événements horaires), `enrich` (API REST), `layout` (scoring, communautés, clusters, positions, octree, relations) |
| `gu-api` | Serveur axum : endpoints REST + tuiles GUR1 + fichiers statiques du frontend |

## Coordonnées à grande échelle

- Monde en **`f64`** (positions absolues jusqu'à ±2 000 000), caméra et matrices en `f64`.
- Côté GPU, chaque tuile stocke ses positions en **`f32` relatives à l'ancre du nœud**
  (`anchor`), et le sommet reçoit `cam_pos` en `f64` retranché en `f32` : la précision
  vient du double précision CPU, pas du GPU.
- Projection WebGPU (NDC Z ∈ [0,1]) via `glam::camera::rh::proj::directx::perspective`.

## Streaming et LOD

- L'octree serveur (profondeur 12, capacité 32) est sérialisé dans la table `nodes`.
- Le moteur émet des requêtes de tuiles (`onRegionRequest(depth, code)`) selon la position
  caméra ; le frontend les résout via `/api/region` et renvoie les octets au moteur.
- LOD : à grande distance, seuls les **agrégats** (centroïde + poids) sont dessinés ; en
  approchant, les tuiles profondes remplacent les agrégats par des **étoiles individuelles**,
  puis les **liens** et **noms** apparaissent (depth ≥ 3). Fondu (`slot_fades`) pour éviter
  les pops.
- 768 slots GPU max ; les tuiles les plus anciennes sont recyclées.

## Décisions et compromis

- **Post-traitement en Rgba16Float** avec bloom 4 niveaux + composite ACES. Les sorties
  des fragments sont clampées et le composite assainit les NaN (protection contre les
  dépassements float16 en HDR).
- **Pas de `query!` sqlx** (macros) : requêtes runtime uniquement → compilation sans base
  disponible, migrations appliquées au démarrage.
- **Pas de moteur JS** : le picking est fait côté CPU sur l'octree (rayon caméra), ce qui
  est exact et rapide (voir benchmarks).
- **Qualité adaptative** : `gu-engine/src/quality.rs` ajuste `render_scale` et le tier de
  qualité selon la frame-time EMA.
- **Données manquantes = `null`**, jamais de valeur inventée (ex. `growth_7d` absent si le
  repo n'a pas d'historique GH Archive dans la fenêtre ingérée).
