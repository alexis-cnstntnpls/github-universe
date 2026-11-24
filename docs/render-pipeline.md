# Pipeline de rendu (wgpu + WGSL)

Tous les shaders sont dans `shaders/` et écrits spécifiquement pour GitHub Universe.

## Ordre des passes (par frame)

```
1. clear targets (scène HDR Rgba16Float + 4 niveaux de bloom + mips LDR)
2. passe scène (target Rgba16Float, profondeur) :
   a. fond spatial procédural (bg.wgsl) — fullscreen triangle, champ d'étoiles profond
      (hash 3D multi-octaves), poussière, vignette douce
   b. liens (links.wgsl) — lignes additives entre repos liés (depth ≥ 3)
   c. agrégats (aggregate.wgsl) — billboards pondérés (centroïde/poids) pour les nœuds
      lointains de l'octree
   d. étoiles (stars.wgsl) — instancing GPU (48 o/instance) : cœur + halo séparés,
      scintillement, pulsation d'activité, clamps anti-NaN
3. post-traitement (post.wgsl) :
   a. bright pass (soft-knee) → bloom[0]
   b. bloom : blur H/V chaîné sur 4 niveaux (downsample + blur 9 taps)
   c. composite → surface finale Bgra8 : ACES tonemap, gamma, vignette, dither,
      ajout du bloom, assainissement NaN
```

## Instancing et buffers

- `StarInstGpu` = 48 o (stride WGSL aligné 16, assert `size_of == 48` à la compilation).
- Un buffer d'instances par tuile (max 768 tuiles), uploadé à l'ingestion.
- Uniformes globaux (192 o) + uniforms par tuile (256 o × slots, `has_dynamic_offset`)
  + post-uniforms (32 slots × 256 o, un par passe) : **un seul `write_buffer` par slot
  avant le submit** (les écritures multiples sur un même buffer avant submit sont
  écrasées — bug contourné par design).

## LOD et culling

- Frustum culling par nœud d'octree (sphere vs 6 plans) côté CPU dans `gu-engine::update`.
- Visibilité hiérarchique : un nœud lointain est dessiné comme agrégat ; ses enfants ne
  sont demandés au serveur que si la caméra s'en approche (distance < k × taille).
- Tailles de billboard clampées côté vertex (1..1024 px étoiles, 1..4096 px agrégats) et
  les instances derrière la caméra sont mises hors écran (`clip.w <= 0.01`).

## Qualité adaptative

`quality.rs` : EMA de la frame-time → ajuste `render_scale` (résolution interne) et le
tier (0..3) : nombre de niveaux de bloom, densité du fond, budget de labels.

## Gestion des erreurs GPU

- `device.on_uncaptured_error` → tampon global exposé à JS (`takeGpuErrors`).
- `set_device_lost_callback` → `onDeviceLost` → bannière UI.
- `read_pixels()` / `read_pixels_async()` : readback GPU pour tests E2E (preuve de rendu,
  indépendante des screenshots qui ne composent pas les canvases WebGPU en headless).
- Redimensionnement : recréation des cibles + `clear_targets()` (WebGPU ne garantit pas
  l'initialisation à zéro).

## Shaders

| Fichier | Contenu |
|---|---|
| `common.wgsl` | hash13/hash33, fbm, ACES borné |
| `bg.wgsl` | fond quasi-noir : bande galactique imperceptible, 2 couches d'étoiles en DISQUES PLEINS stables, météores (storage buffer 16 couloirs CPU), trou noir (ombre 2.598 Rs, lentille, anneau photonique, plasma d'accrétion volumétrique) |
| `stars.wgsl` | vertex cœur/halo (guards w, tailles clampées), fragment : disque plein → limb darkening, hotspot blanc, diffraction, scintillement, supernova/comète |
| `planets.wgsl` | systèmes planétaires : orbites animées GPU, billboard sphérique éclairé par l'étoile hôte, textures procédurales par classe (tellurique/gazeuse/glace), seed = id repo |
| `aggregate.wgsl` | billboards d'amas : noyau + halo, intensité agrégée |
| `links.wgsl` | segments affaiblis aux extrémités, couleur par poids |
| `post.wgsl` | bright (soft-knee), blur 9 taps séparable, downsample, composite ACES + gamma + vignette + dither + sanitize NaN |

## Fond spatial (bg.wgsl) — esthétique « espace réel »

L'espace est NOIR (0.0009, 0.0010, 0.0013). Seuls les objets brillent. Le seul
dither est SPATIAL et FIXE (amplitude 0.6/255, hash de la position écran) : aucun
grain temporel. Les couleurs choisies évitent les néons saturés.

- **Étoiles de fond** : disques pleins dont la taille est bornée par leur
  cellule de bruit (une étoile ne change jamais de cellule → aucun popping ni
  déformation pendant la rotation). Deux échelles (grille 52 et 190).
- **Météores** : 16 couloirs célestes fixes calculés CPU (`engine::meteor_lanes`,
  SplitMix64 déterministe) écrits chaque frame dans un storage buffer
  (`renderer::MeteorGpu`). Cycle 6–10 s, tir visible 2–3 s, arc de grand cercle
  0.10–0.18 rad, QUEUE 0.05–0.09 rad, largeur ultra-fine 0.0009–0.0016 rad
  avec **compensation d'énergie sous-pixel** (`intensity ∝ w/pixel`) : une
  traînée plus fine qu'un pixel garde son énergie, pas sa taille → traits fins
  et nets, jamais boudinés.
- **Trou noir** (centre de l'univers, Rs = 55000 — présence visuelle ~2×
  plus grande qu'avant, ombre ~45 px + plasma ~100 px à la vue initiale) : ombre de capture à
  b < 2.598 Rs (sphère de photons, Schwarzschild) ; LENTILLE : le rayon de
  fond est dévié vers le centre avant d'échantillonner bande/étoiles
  (α = 2 Rs/b, cap 1.9, × 0.62) donc le ciel s'écarte du centre à l'approche ;
  anneau photonique fin (σ² = 0.014) avec beaming Doppler (approche → 1.55) ;
  plasma d'accrétion VOLUMÉTRIQUE (pas un disque plat) : rotation
  différentielle ω = 1.5 (Rs/(r+0.35 Rs))^1.5 — visible caméra immobile —
  fbm 3–4 octaves ADVICTÉS par le temps (les nœuds évoluent), scintillement
  d'émission à 5 Hz, gradient thermique ambre → blanc, doppler par vitesse.

## Systèmes planétaires (planets.wgsl)

Quand une étoile est sélectionnée (clic ou recherche), ses relations réelles
(liens pré-calculés par le backend depuis le contenu des repos) deviennent des
planètes en orbite : au plus 16, triées par poids, orbite 2.4 + 0.7× rang fois
le rayon de l'étoile, kepler approx (période 16 → 45 s). Le clic sur une
galaxie n'est PLUS chaîné : il ouvre la VUE ISOLÉE (voir plus bas) et la fiche
galaxie ; visiter son étoile amiral est une action explicite
(`visit_galaxy_flagship`). Cliquer une planète sélectionne le
repo lié et vole vers sa propre étoile dans l'univers.

Tout est animé GPU : la position orbitale est calculée dans le vertex shader
(phase0 + vitesse × time), zéro coût CPU par frame. Le CPU ne fait que
rafraîchir un uniform (étoile hôte cam-relative + base caméra) par frame.
Éclairage : L = direction planète → étoile dans `Sys`, normale billboard
reconstruite en repère monde via (right, up, fwd), diffus + spéculaire + limbe
atmosphérique ; face nuit quasi noire (l'espace est noir).

La sphère SE LIT car la surface tourne : chaque planète a un axe de rotation
propre (seedé par l'id du repo, proche du plan orbital), Rodrigues appliqué au
point de surface dans le fragment — les continents défilent sous le terminateur.
Trois classes de textures (tellurique érodée ridged + océans spéculaires ;
géante gazeuse à bandes de latitude animées + ovale sombre ; monde de glace à
calottes polaires + crevasses), teinte = couleur de langage réelle **dérivée par
repo** (jitter hue/luminance) : deux planètes ne se ressemblent jamais.

**Anneaux d'orbites** : chaque planète dessine son cercle orbital discret (96
segments LineList, alpha 0.008–0.032, pâli avec le rang) via le pipeline links
sur le slot de tuile RÉSERVÉ `SYSTEM_SLOT` (767, exclu de la rotation des
tuiles). Le vert buffer est statique (repère local étoile), seul l'uniform
d'ancre bouge par frame.

Astuce anti-bug : le clic sur une étoile (vue univers) fait un vol cinématique
(approche 130 unités, tout le système visible sans être avalé par le halo)
PUIS ouvre la fiche repo — le « système solaire » du repo apparaît autour de
son étoile avec la fiche sur le côté.

## Vue galaxie isolée (focus)

Clic sur une galaxie (liste HUD ou picking 3D, `fly_to_galaxy`) → l'engine
stocke `focus = (centre monde, rayon)` et l'expose dans l'uniform global
`GlobalsUniform.focus` (vec4 : xyz centre, w rayon, w = 0 ⇒ inactif, 224 o au
total). Toutes les passes de scène lisissent la même sphère :

- **stars.wgsl / aggregate.wgsl / links.wgsl** : fondu
  `1 − smoothstep(R, 1.08·R, |pos_monde − centre|)`, sprite entièrement
  supprimé à fade ≤ 0.02 (off-screen). Tout est additif : pas de tri.
- **stars.wgsl (surbrillance)** : dans la sphère, `base_px ×2.6` (clamp
  étendu à 64 px) et intensité ×1.35 — les « points minuscules » deviennent
  des astres lisibles ; le halo suit (base_px partagé).
- **galaxy.wgsl** : les impostors des AUTRES galaxies passent à opacité 0
  (distance centre > 0.8·R) ; celui de la galaxie visitée est atténué ×0.5
  (les étoiles dominent).
- **bg.wgsl** : le trou noir (point d'intérêt de la vue globale, au centre
  du monde) disparaît, sauf si la galaxie visitée englobe l'origine.
- **labels** : budget étendu (160), seuil de projection abaissé à 2.4 px
  (vs 7) et exclusion des étoiles hors sphère : les noms des repos de la
  galaxie sont TOUJOURS affichés, plus grands côté UI (`.labels.focus`).
- **picking** : hors sphère, ni étoile ni galaxie ne sont cliquables
  (picking et rendu partagent la visibilité).

Un système planétaire sélectionné AVANT le clic et vivant hors de la sphère
est désélectionné (pas de planètes fantômes). `focus` est annulé dès qu'un vol
(`fly_to_pos`/`fly_to_repo`) cible un point hors de la sphère ×1.15 — le
retour à l'univers complet est donc automatique depuis la recherche, un
projet similaire, ou le bouton vue globale.

## Conventions spatiales (audit P0) — à respecter dans TOUT nouveau shader

- `G.view_proj` est SANS TRANSLATION (view = look_at(ZÉRO, regard, Y)) : le
  pipeline rend des positions CAM-RELATIVES (monde − position caméra),
  stockées f64 côté CPU, f32 côté GPU.
- Un objet à position monde ABSOLUE (impostors de galaxies : centres
  statiques ~1e5..1e6) DOIT être converti : `rel = center − G.cam_pos.xyz`,
  quad construit autour de `rel`, matrices appliquées à `rel`.
  (Régression galaxy.wgsl : le quad construit autour du centre absolu était
  projeté « vu depuis l'origine du monde » — voiles décalés dès que la
  caméra bougeait. Corrigé + garde derrière-caméra + garde vue par la
  tranche + phase des bras spiraux clampée comme le layout Rust.)
- Conversion px → monde à la profondeur d de l'objet : `N px ↔ N·d /
  proj_scale` (la marge « 10 px » du billboard d'impostor intègre ×d).
- Normales de billboards sphériques (planets.wgsl) : `SYS.fwd = quat·(−Z)`
  pointant VERS la scène est CORRECT dans `n = bl.x·right + bl.y·up +
  z·fwd` (double négation : l'hémisphère visible a z_vue < 0 et +Z_vue →
  −fwd monde). Voir le test Rust miroir `planet_normal_convention` — ne
  jamais « corriger » ce signe sans relancer la preuve.
- Occlusion sans depth buffer : ordre painter's (anneaux → étoiles →
  halos → planètes opaques), tri des planètes arrière→avant côté CPU,
  masque « derrière le cœur stellaire » par fragment (planets.wgsl).

## Navigation centralisée + vue isolée par IDENTITÉ (audit P0)

- `Selection` typée côté engine (Universe/Galaxy/Cluster/Repository/
  Planet/BlackHole) — `apply_selection()` est le point d'entrée unique ;
  Stats expose sel_kind/sel_id/focus_id(None=globale, 0 = python VALIDE)/
  traveling. `cancel_travel()` (Échap) : arrêt immédiat sur place.
- La vue galaxie isolée filtre par `community_id` RÉEL transporté jusqu'au
  GPU (WireStar.community u16, wire VERSION 2, StarInst.community u32,
  uniform `focus.w = community + 1` car les ids commencent à 0) ;
  les couches décoratives sans identité (agrégats, liens, voile, trou
  noir) utilisent la sphère `focus_geo` (centre + rayon).
- Rendu, labels et picking partagent le MÊME filtre de visibilité.
