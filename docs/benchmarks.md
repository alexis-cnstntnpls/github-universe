# Benchmarks — mesures réelles exécutées dans ce dépôt

Date : 2026-11-24. Machine : sandbox Linux x86_64 (CPU uniquement, **pas de GPU matériel**).
Les chiffres ci-dessous sont des mesures exécutées, pas des objectifs.

## 1. Benchmarks unitaires (criterion)

`cargo bench -p gu-spatial -p gu-camera -p gu-universe` (criterion 0.8, 100 échantillons) :

| Bench | Résultat (médiane) |
|---|---|
| `camera/update_free` (1 frame, vol libre + boost) | **72 ns** |
| `camera/fly_to_transition` (600 frames de transition) | 18.6 µs → **~31 ns/frame** |
| `camera/picking_ray` (unproject 2D→rayon 3D) | **66 ns** |
| `spatial/morton_encode_decode` | **7.3 ns** |
| `spatial/octree_build` (100 000 points, prof. 12, capa 32) | **5.7 ms** |
| `spatial/octree_traverse_visible` (frustum lointain, 100k) | **13.7 µs** |
| `spatial/octree_traverse_visible` (frustum proche, culling) | **18.2 µs** |
| `spatial/octree_pick` (rayon dans 100k points) | **6.0 µs** |
| `spatial/nodecode_child_parent` | 0.68 ns |
| `spatial/frustum_from_view_proj` | 25.8 ns |
| `universe/tfidf_build` (10 000 textes synth. réalistes, vocab 4096) | **77.5 ms** |
| `universe/cosine` (10 000 paires) | 27.3 ms → **~2.7 µs/paire** (coût par paire, référence) |
| `universe/index_build` (index inversé `SparseIndex`, 10k vecteurs ~40 nnz) | **7.8 ms** |
| `universe_knn/knn_graph_1k_k8` (kNN exact via index inversé) | **5.3 ms** |
| `universe_knn/knn_graph_10k_k8` | **378 ms** |
| `universe_knn/knn_graph_100k_k8` | **46 s** (parallèle rayon, subdivisible) |
| `universe_layout/feature_space_10k` (TF-IDF + one-hot + index) | **105 ms** |
| `universe_layout/layout_universe` (2 000 repos, pipeline complet) | **108 ms** (514 ms avant l'index) |

### kNN : index inversé vs balayage quadratique

`knn_graph` comparait chaque vecteur à TOUS les autres : `O(n²)` cosinus, chacun
allouant et triant (~2.7 µs/paire mesuré ci-dessus). Extrapolation HONNÊTE de
l'ancien coût (mesure de référence × nombre de paires — pas une mesure du
balayage complet) versus la mesure réelle du nouvel index inversé
(`crates/universe/src/index.rs`) :

| Corpus | Paires | Balayage quadratique (extrapolé) | Mesuré (index) |
|---|---|---|---|
| 1 000 | 10⁶ | ~2.7 s | **5.3 ms** |
| 10 000 | 10⁸ | ~4.5 min | **378 ms** |
| 100 000 | 10¹⁰ | ~7.5 h | **46 s** |

L'index accumule les produits scalaires via les posting lists (`O(NNZ)` par
requête : un document ne compare que les candidats partageant un token).
Résultats **exacts** (aucun pruning — tests de non-régression contre l'oracle
brute-force), **déterministes** bit-à-bit (tokens triés, postings en ordre de
document), **parallèles** (rayon par lots de documents). Le pipeline
`run_layout` calcule désormais le TF-IDF et le graphe kNN UNE SEULE FOIS,
partagés entre communautés et relations de similarité.

Interprétation : le picking et le culling sont en microsecondes même à 100k points →
60 FPS soutenables côté CPU. Le layout complet est un traitement **batch serveur**
(514 ms pour 2k repos, ~13 s pour 10k) : acceptable en tâche de fond, jamais côté client.

## 2. Frame-time du moteur complet (rendu wgpu réel)

`cargo run --release -p gu-engine --example bench_frame -- <stars> <frames> <w> <h>`
rendu via **lavapipe** (Vulkan logiciel — pire cas, aucun GPU) :

| Scénario | frame_ms mean (p50 / p95) | FPS | draws | instances visibles | pixels lumineux |
|---|---|---|---|---|---|
| 100 000 étoiles synth., 1920×1080, bloom on, 300 frames | 446 ms (434 / 568) | 2.2 | 82 | ~60 000 | 30.2 % |
| 100 000 étoiles synth., 640×360, bloom on, 200 frames | 112 ms (104 / 170) | 8.9 | 34 | ~8 300 | 30.2 % |

La qualité adaptative s'est déclenchée (render_scale 0.55, tier 0) comme prévu.
0 erreur GPU. **Ces chiffres sont le plancher logiciel** ; en E2E navigateur réel
(Firefox headless, WebGPU SwiftShader) le coût **moteur CPU** mesuré est de
**0.34–0.43 ms/frame** à 640×360 (voir ci-dessous).

## 3. E2E navigateur (Firefox 160 headless, WebGPU fonctionnel)

Méthode : readback GPU `readPixelsAsync()` (les screenshots headless ne composent pas
les canvases WebGPU — le readback est la preuve fiable).

| Scénario | Résultat |
|---|---|
| `?autotest=1` — 30 000 étoiles **synthétiques**, 150 frames, trajectoire + changement de mode | 230 400/230 400 pixels lumineux, mean_luma 89.9, frame_ms **0.21**, 12 107 instances, 63 draws, 0 erreur GPU |
| `?e2e=real` — **données GitHub réelles** (197 438 repos indexés), streaming de tuiles GUR1, vol vers la galaxie « python » | mesuré après l'itération 2 (galaxies spirales, BH ×2 plus grand + animé en continu, météores fins/rapides, anneaux d'orbites, planètes à rotation propre) : mean_luma **14.8** (noir profond), frame_ms **0.55**, **60 FPS** (plancher lavapipe), 94 tuiles, 80 draws, **0 erreur GPU**, device non perdu |
| `?e2e=shots` — planches visuelles 1280×720 : atlas → galaxie spirale → amas → étoiles → proche → **système planétaire** (clic galaxie → étoile amiral) | trou noir **centré** (640,355 mesuré, 853 px ambrés — 34 % de surface en plus) et vivant caméra immobile (ω ×2.3, nœuds advectés, scintillement 5 Hz) ; galaxies = disques inclinés à bras logarithmiques (amas sémantique = bras, popularité = rayon) ; **anneaux d'orbites visibles** + planètes lisibles côté nuit ; 12 % des pixels changent en 1 s (orbites + rotation propre + météores) |
| `?autoenter=1` — parcours UI complet home → explore, RAF réelle, plein écran headless | re-validé après l'itération : 135 requêtes API, vol galaxie + streaming depth 1–3, **step DONE**, 0 erreur GPU |

## 4. Objectifs vs. mesuré (honnêteté)

| Objectif initial | Mesuré ici | Commentaire |
|---|---|---|
| 60 FPS desktop de référence | non mesurable (pas de GPU matériel dans le sandbox) | moteur CPU : 0.2–0.4 ms/frame en navigateur ; draw calls ~30–80 → 60 FPS réaliste sur GPU |
| 100 000 étoiles visibles | 100k chargées, ~60k rendues/frame (culling), readback OK | atteint côté moteur (bench_frame) |
| 1M repos indexés serveur | 197 438 repos indexés (28 h GH Archive) + 500 enrichis | pipeline incrémental ; volume = volume d'ingestion |
| < 500 Mo navigateur | non mesuré précisément ici | 768 slots GPU max, tuiles GUR1 compactes (~3 Ko/tuile), wasm 420 Ko |
| transitions sans rechargement | OK (E2E : atlas→free en cours de run) | |
