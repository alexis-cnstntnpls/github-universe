# Roadmap — fonctionnalités terminées / restantes

## ✅ Terminé (vérifié par tests exécutés)

### Moteur graphique (Rust → wasm → WebGPU/wgpu, shaders WGSL originaux)
- [x] Initialisation WebGPU + détection navigateur (`checkWebGPU`, message explicite si absent)
- [x] Boucle de rendu, redimensionnement, gestion perte de périphérique (`onDeviceLost`), erreurs non capturées
- [x] Fond spatial « espace réel » — `bg.wgsl` : noir quasi absolu (aucun grain temporel, dither spatial fixe uniquement), étoiles de fond en DISQUES PLEINS stables en rotation, **16 météores** sur couloirs célestes déterministes (cyles 4.5–8.5 s, arcs de grand cercle, compensation sous-pixel), **trou noir gravitationnel** : ombre 2.598 Rs, lentille (le fond s'écarte du centre), anneau photonique Doppler, plasma d'accrétion volumétrique en rotation différentielle
- [x] Étoiles instanciées GPU (48 o/instance) : disque plein → limb darkening une fois résolu, hotspot blanc au centre, couleur langage au bord, diffraction, scintillement, halo — `stars.wgsl` (cœur borné 64 px : même un géant reste une étoile, pas un écran)
- [x] **Systèmes planétaires** — `planets.wgsl` : les relations réelles d'un repo deviennent des planètes en orbite (≤16, tri poids), orbites animées GPU, textures procédurales par classe (tellurique / géante gazeuse / glace, seed = id repo), éclairage par l'étoile hôte (face nuit noire), cliquer une planète sélectionne le repo lié. Clic galaxie → vol chaîné vers l'étoile amiral (repo le plus populaire de la communauté)
- [x] Caméra Atlas : recentrage **continu** (chaque frame, convergence ~1.5 s) sur le trou noir dès que la vue dépasse 1.3e6 (dézoomée) ; jamais pendant les vols cinématiques ni en vue galaxie — régression couverte par le test `atlas_recentre_sur_le_trou_noir_apres_dezoom`
- [x] Galaxies/amas agrégés (billboards pondérés) — `aggregate.wgsl`
- [x] Liens de relations — `links.wgsl`
- [x] Bloom 2 niveaux optimisé + composite ACES/gamma/vignette/dither — `post.wgsl`
- [x] Frustum culling, LOD hiérarchique, streaming de tuiles (768 slots GPU), fondu de slots
- [x] Picking par rayon sur l'octree (CPU, exact)
- [x] Caméra Atlas (orbitale) + Vol libre 6-DOF (WASD/ZQSD, boost, molette), transitions animées fluides entre modes
- [x] Coordonnées f64 monde + f32 relatifs à l'ancre côté GPU
- [x] Qualité adaptative (render_scale, tier), readback GPU, profiling frame (Stats)
- [x] Tests headless natifs (lavapipe) : rendu produit des pixels, picking trouve une étoile, système planétaire construit depuis les relations et rendu
- [x] **36 tests unitaires** (`cargo test`, tous verts) + **3 tests d'intégration API** contre PostgreSQL réel (`cargo test -p gu-api --features integration`, feature `integration`) + benches criterion + E2E navigateur (voir `docs/benchmarks.md`)

### Données réelles + backend
- [x] Ingestion GH Archive (événements horaires agrégés) — 451 345 événements sur 28 h ingérés en conditions réelles
- [x] Enrichissement API REST GitHub (top repos, README) avec gestion des rate limits
- [x] Scoring d'activité, croissance 24h/7d/30d, tendances
- [x] Détection automatique des communautés (TF-IDF + kNN + propagation de labels) → 21 galaxies nommées auto
- [x] Clustering k-means++ → amas ; relations de similarité persistées
- [x] Layout spatial déterministe et **persistant** (positions en base, pas de réorganisation)
- [x] Octree serveur persisté (`nodes`), streaming GUR1
- [x] API REST complète (meta/stats/galaxies/languages/region/repo/search/fetch) + tests d'intégration contre PostgreSQL réel (3 tests)
- [x] Recherche floue pg_trgm + ranking popularité ; récupération à la demande (`/api/fetch`)

### Frontend (React/TS, UI seule)
- [x] Écran d'accueil (stats globales réelles, recherche rapide, indicateur GPU)
- [x] HUD : recherche globale avec voyage cinématique, liste des galaxies (clic → vol), bascule Atlas/Vol libre, filtres (langages réels, étoiles min.), réglages (qualité, bloom, exposition), barre de statut (position, FPS, fraîcheur des données)
- [x] Fiche repository (métadonnées réelles, croissance, topics, similaires, relations, README, lien GitHub, « aller à sa position »)
- [x] Labels contextuels projetés (overlay HTML discret)
- [x] E2E navigateur réels : `?e2e=real` (données API) et `?autoenter=1` (parcours UI complet) — Firefox headless WebGPU, readback GPU : pixels lumineux, 0 erreur GPU

## 🔧 En cours / amélioration prévue (itérations visuelles en cours avec l'utilisateur)ue

- [ ] Benchmarks : résultats détaillés dans `docs/benchmarks.md` (mesures en cours d'exécution)
- [ ] Côté serveur : indexation à 1M de repos (objectif) — aujourd'hui ~197k repos indexés
      (fenêtre GH Archive) + 500 enrichis ; le pipeline est incrémental, le volume est une
      question de volume d'ingestion, pas d'architecture
- [ ] 100 000 étoiles visibles simultanément : banc moteur prévu (`bench_frame`), à mesurer
- [ ] Mode dégradé WebGL2 : étudié, non retenu pour l'instant (coût de maintenance vs. cible WebGPU)

## 📋 Reste à faire (phase 7 + au-delà)

- [ ] Tests multi-navigateurs automatisés (Firefox vérifié ici ; Chrome/Edge/Safari à confirmer)
- [x] Trou noir central : ombre de capture, anneau photonique, arc d'Einstein, **disque d'accrétion en rotation képlérienne** (WGSL analytique original)
- [x] Animation : scintillement à deux composantes, respiration des étoiles actives, **étoiles filantes / météores procéduraux** dans le ciel
- [x] Événements stellaires réels : SUPERNOVA (+20 ★/7j), COMET (≥25 événements/24h), PULSING (activité) — seuils calibrés sur la fenêtre GH Archive
- [x] Galaxies = vraies formes : nuages de points échantillonnés (vraies positions des repos) dans les tuiles peuplées
- [x] Clic/hover confortables : picking écran 16 px (étoiles), disque projeté (galaxies), vol au clic, bulle de nom au survol
- [ ] Événements cosmiques visuels : comètes (événements récents), portails inter-communautés —
      les données existent (flags, events), le rendu reste à brancher
- [ ] Mode sombre/clair UI, accessibilité clavier complète
- [ ] Internationalisation (i18n) au-delà du français
- [ ] Métriques serveur (Prometheus) et alerting
- [ ] CI GitHub Actions : build wasm, tests, benches, E2E headless
### Visuel (itération en cours)
- [ ] Anneaux orbitaux discrets autour des planètes (ellipses de trajectoire)
- [ ] Lunes autour de certaines planètes quand le système est résolu très près
- [ ] Réglage utilisateur « intensité du fond » (météores, bande galactique)
