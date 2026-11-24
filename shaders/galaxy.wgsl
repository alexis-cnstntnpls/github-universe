// GitHub Universe — impostors de galaxies (vue lointaine).
// Chaque galaxie est un quad instancié à rayon projeté ; le disque est
// RECONSTRUIT par intersection rayon/plan dans la base réelle de la galaxie
// (celle du layout) : l'impostor est ALIGNÉ sur les bras où vivent
// réellement les repositories.
// Densités procédurales par type : spirale logarithmique (même équation de
// wind que le layout), elliptique, anneau, nuage irrégulier. La luminosité
// suit l'activité RÉELLE de la communauté.
// Crossfade honnête : l'impostor s'estompe dès que les points-agrégats
// résolvent la structure (rayon projeté > ~150 px) — le voile laisse la
// place aux vraies étoiles, jamais les deux en pleine superposition.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    time: f32,
    dt: f32,
    exposure: f32,
    proj_scale: f32,
    cam_pos: vec4<f32>,
    resolution: vec2<f32>,
    star_scale: f32,
    density: f32,
    flags: u32,
    bloom_strength: f32,
    quality: f32,
    filter_count: u32,
    min_stars_log: f32,
    focus: vec4<f32>,      // xyz centre, w = COMMUNITY_ID de la vue isolée (0 = off)
    focus_geo: vec4<f32>, // sphère de la vue isolée : xyz centre, w rayon (couches décoratives)
};

@group(0) @binding(0) var<uniform> G: Globals;

// instance statique (uploadée au chargement du méta — jamais par frame)
struct GalaxyInst {
    center_size: vec4<f32>,  // xyz centre monde, w rayon
    color: vec4<f32>,        // rgb teinte (langage dominant réel), w = id de forme
    eu: vec4<f32>,           // axe du plan disque (θ=0) ; w = constante de wind (2.6)
    ev: vec4<f32>,           // second axe du plan ; w = pitch (0.07)
    en: vec4<f32>,           // normale du disque ; w = activité réelle 0..1
};

@group(0) @binding(1) var<storage, read> galaxies: array<GalaxyInst>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) hit_local: vec3<f32>,   // point rayon∩plan disque, base galaxie, / rayon
    @location(1) params: vec4<f32>,     // x = forme, y = opacité, z = arms, w = wind
    @location(2) color: vec3<f32>,
    @location(3) extra: vec3<f32>,      // x = activité, y = pitch, z = _
};

const TAU: f32 = 6.28318530;

// modulo flottant TOUJOURS positif
fn pmod(x: f32, y: f32) -> f32 {
    let m = x % y;
    return select(m + y, m, m >= 0.0);
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let q = quad[vi];
    let gx = galaxies[ii];
    let center = gx.center_size.xyz;
    let radius = max(gx.center_size.w, 1.0);

    let rel = center - G.cam_pos.xyz;
    let dist = max(length(rel), 1.0);

    // rayon projeté (px) — major axis : un disque incliné garde R sur son
    // grand axe, le quad couvre donc toujours l'ellipse projetée
    let rpx = radius * G.proj_scale / dist;

    // crossfade honnête (uniforme sur le quad, calculé au vertex) :
    //  trop loin (< 8 px) → invisible (points-agrégats suffisants)
    //  26 → 256 px        → voile PLEIN
    //  256 → 640 px       → estompage : le nuage d'étoiles réelles prend
    //                       le relais. L'ancienne plage (150 → 300 px)
    //                       laissait un TROU visuel : le voile s'éteignait
    //                       avant que les agg-points résolvent la structure.
    var opacity = 1.0;
    if (rpx < 8.0) {
        opacity = 0.0;
    } else if (rpx < 26.0) {
        opacity = smoothstep(8.0, 26.0, rpx);
    } else if (rpx > 256.0) {
        // estompage vers un PLANCHER (0.35) — pas zéro : la lueur du disque
        // reste lisible en approche serrée pendant que les vraies étoiles
        // prennent le volume ; extinction complète seulement au niveau des
        // étoiles (> 2048 px) où le système stellaire couvre le champ.
        let f = smoothstep(256.0, 640.0, rpx);
        opacity = mix(1.0, 0.35, f);
        if (rpx > 2048.0) {
            opacity *= 1.0 - smoothstep(2048.0, 4096.0, rpx);
        }
    }

    // VUE GALAXIE ISOLÉE : les autres galaxies disparaissent entièrement
    // (l'utilisateur observe UNE communauté) ; le voile de la galaxie
    // visitée s'atténue — les étoiles surdimensionnées dominent.
    if (G.focus.w > 0.5) {
        // voile : sphère géométrique (l'impostor n'a pas de community_id)
        let dc = length(center - G.focus_geo.xyz);
        if (dc > G.focus_geo.w * 0.8) {
            opacity = 0.0;
        } else {
            opacity *= 0.5;
        }
    }

    // GARDE ARRIÈRE-CAMÉRA (audit P0) : la galaxie entièrement derrière la
    // caméra ne doit rien rasteriser — sans cette garde le quad traversait
    // l'écran (projection w<0 retournée).
    let cclip = G.view_proj * vec4<f32>(rel, 1.0);
    if (cclip.w <= 0.0) {
        var out_b: VOut;
        out_b.pos = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        out_b.hit_local = vec3<f32>(0.0);
        out_b.params = vec4<f32>(gx.color.w, 0.0, 3.0, gx.eu.w);
        out_b.color = vec3<f32>(0.0);
        out_b.extra = vec3<f32>(0.0);
        return out_b;
    }

    // base écran : right/up caméra depuis la matrice inverse vue-projection
    let inv = G.inv_view_proj;
    let right = normalize(vec3<f32>(inv[0].x, inv[1].x, inv[2].x));
    let up = normalize(vec3<f32>(inv[0].y, inv[1].y, inv[2].y));

    // taille du billboard EN WORLD : N px ↔ N·dist/proj_scale (conversion
    // dépendant de la PROFONDEUR — avant, la marge de 10 px était convertie
    // sans ×dist : sous-pixelaire de près, démesurée de loin).
    let size_world = dist * (rpx * 1.30 + 10.0) / max(G.proj_scale, 1e-4);

    // intersection rayon(caméra→corner) / plan du disque (normale en) —
    // TOUT en cam-relatif : la caméra est l'origine, `rel` = centre−cam.
    let corner_rel = rel + (right * q.x * 0.5 + up * q.y * 0.5) * size_world;
    let rd = normalize(corner_rel);
    let n = gx.en.xyz;
    let denom = dot(n, rd);
    // vue par la tranche : la ligne reste lisible mais ne claque pas
    opacity *= clamp(abs(denom) * 6.0, 0.30, 1.0);
    // plan quasi parallèle au rayon (vue par la tranche exacte) : la
    // contribution est nulle de toute façon (disque = ligne) — fallback
    // qui pousse le point d'impact hors du disque → fragment ignoré
    let dm = select(1e-4, denom, abs(denom) >= 1e-4);
    let t = dot(n, rel) / dm;
    let hit = rd * max(t, 0.0);

    // base galaxie : local = (dot u, dot n, dot v) — y = hauteur disque
    let d = hit - rel;
    let hit_local = vec3<f32>(
        dot(d, gx.eu.xyz) / radius,
        dot(d, gx.en.xyz) / radius,
        dot(d, gx.ev.xyz) / radius,
    );

    var out: VOut;
    // CONVENTION CORRIGÉE (audit P0) : G.view_proj est SANS TRANSLATION —
    // toute la scène rend du cam-relatif. Avant, le quad construit autour
    // du centre ABSOLU (1e5–1e6) était passé tel quel : l'impostor était
    // projeté à la direction |centre| vue depuis l'ORIGINE DU MONDE, pas
    // depuis la caméra → voiles DÉCALÉS dès que la caméra bougeait
    // (la plainte « halos non alignés avec leurs galaxies »).
    out.pos = G.view_proj * vec4<f32>(corner_rel, 1.0);
    out.hit_local = hit_local;
    out.params = vec4<f32>(gx.color.w, opacity, 3.0, gx.eu.w);
    out.color = gx.color.rgb;
    out.extra = vec3<f32>(gx.en.w, gx.ev.w, 0.0);
    return out;
}

// ---------------------------------------------------------------------------
// densités par type — équation de bras IDENTIQUE au layout :
//   theta_amas = arm·(TAU/arms) − 2.6·ln(r/0.07)
// ---------------------------------------------------------------------------

fn guh13(p: vec3<f32>) -> f32 {
    return fract(sin(dot(p, vec3<f32>(12.9898, 78.233, 37.719))) * 43758.5453);
}
fn gtnoise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(guh13(i), guh13(i + vec3<f32>(1.0, 0.0, 0.0)), u.x),
        mix(guh13(i + vec3<f32>(0.0, 1.0, 0.0)), guh13(i + vec3<f32>(1.0, 1.0, 0.0)), u.x),
        u.y);
}
fn gtfbm(p: vec3<f32>) -> f32 {
    return gtnoise(p) * 0.66 + gtnoise(p * 2.7) * 0.34;
}

// densité du bras le plus proche au rayon r (unités 0..1)
fn arm_density(theta: f32, r: f32, arms: f32, wind: f32, pitch: f32) -> f32 {
    if (r < 0.045) { return 0.0; }  // cœur vide : le bulbe règne
    let spacing = TAU / arms;
    // PHASE ALIGNÉE sur le layout Rust (universe/src/lib.rs) :
    // wind_layout = 2.6·max(0, ln(r/(0.07·R))) — le .max(0.0) empêche les
    // bras de « reboucler » dans les 7 % internes du disque ; le shader
    // l'omettait → déphasage des bras au niveau du bulbe (audit P0).
    let theta_arm = -wind * max(log(max(r, 1e-4) / pitch), 0.0);
    let d = abs(pmod(theta - theta_arm, spacing) - spacing * 0.5);
    // largeur angulaire ≈ bruit d'angle réel des amas du layout (±0.4 rad)
    let w_ang = 0.46;
    return exp(-(d / w_ang) * (d / w_ang));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let p = in.hit_local;             // x,z = plan disque ; y = hauteur
    let r = length(p.xz);
    let shape = in.params.x;
    let act = in.extra.x;
    let wind = in.params.w;

    if (r > 1.6) { return vec4<f32>(vec3<f32>(0.0), 0.0); }

    // profil radial commun : cœur dense, diffusion vers le bord
    let radial = exp(-r * 1.9) * (1.0 - smoothstep(0.72, 1.05, r));

    // bulbe commun — les projets les plus populaires vivent au cœur
    var d = exp(-r * r / 0.0125) * 1.6;

    if (shape < 0.5) {
        // SPIRALE : bras log, poussière intrébra, moucheté
        let theta = atan2(p.z, p.x);
        let a = arm_density(theta, r, 3.0, wind, 0.07);
        let dust = 0.55 + 0.45 * gtnoise(vec3<f32>(p.xz * 5.0, 3.0));
        d += a * radial * (0.55 + 0.9 * dust) * 1.3;
    } else if (shape < 1.5) {
        // ELLIPTIQUE : profil doux moucheté, pas de bras
        let prof = pow(max(1.0 - r, 0.0), 1.8);
        d += prof * (0.65 + 0.35 * gtfbm(vec3<f32>(p.xz * 4.0, 9.0))) * 0.9;
    } else if (shape < 2.5) {
        // IRRÉGULIÈRE : patches fbm asymétriques
        let f = gtfbm(vec3<f32>(p.xz * 3.2, 17.0));
        d += smoothstep(0.52, 0.78, f) * exp(-r * 2.3) * 1.15;
    } else if (shape < 3.5) {
        // NUAGE : flocon très diffus
        let f = gtfbm(vec3<f32>(p.xz * 2.3, 23.0));
        d += smoothstep(0.35, 0.75, f) * exp(-r * 2.6) * 0.7;
    } else {
        // ANNEAU : tore à 0.55 R + petit noyau
        let ring = exp(-((r - 0.55) * (r - 0.55)) / 0.010);
        d += ring * 1.4 + exp(-r * r / 0.004) * 0.7;
    }

    // épaisseur réelle du disque : mince au bord, bulbe épais au cœur
    let bulge_h = 0.055 + 0.16 * exp(-r * r * 6.0);
    d *= exp(-p.y * p.y / (bulge_h * bulge_h));

    if (d <= 0.0) { return vec4<f32>(vec3<f32>(0.0), 0.0); }

    // voile DIM : les vraies étoiles restent le spectacle ; teinte = langage
    // dominant réel de la communauté ; cœur blanc chaud
    let core = exp(-r * r / 0.02);
    let col = mix(in.color, vec3<f32>(1.0, 0.94, 0.82), core * 0.55);
    let lum = 0.055 + 0.075 * act + 0.035 * core;

    return vec4<f32>(col * d * lum * in.params.y, 0.0);
}
