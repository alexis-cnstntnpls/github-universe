// GitHub Universe — systèmes planétaires autour d'une étoile sélectionnée.
// Chaque planète matérialise une RELATION RÉELLE du repository (liens de la
// base). Les orbites sont animées sur GPU ; chaque planète TOURNE sur elle-même.
//
// ARCHITECTURE DES NORMALES (leçon d'un bug réel) :
//   La normale sphérique NE PEUT PAS être interpolée depuis les sommets du
//   billboard : les coins ont dot(c,c)=2, donc z=sqrt(max(0,1-2))=0 — au
//   mieux des normales de bord, au pire des artefacts triangulaires (chaque
//   triangle interpole différemment). On interpole UNIQUEMENT `billy` (une
//   coordonnée affine [-1..1]²), et la normale est RECONSTRUITE PAR FRAGMENT :
//   z = sqrt(max(0, 1 - dot(bl,bl))). L'éclairage est stable et lisse.
//
// SÉPARATION des rôles :
//   - n          : normale GÉOMÉTRIQUE (éclairage, terminateur, spéculaire)
//   - sample_n   : point de surface TOURNÉ (échantillonnage de texture)
// La rotation de la surface défile la texture SOUS le terminateur ; elle ne
// fait PAS tourner le terminateur lui-même.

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
};

@group(0) @binding(0) var<uniform> G: Globals;

/// Uniform du système : étoile hôte + base caméra (repère monde).
struct Sys {
    center: vec4<f32>,  // xyz = position cam-relative de l'étoile, w = rayon étoile
    right: vec4<f32>,   // base caméra en repère monde (right = quat*X)
    up: vec4<f32>,      // up = quat*Y
    fwd: vec4<f32>,     // fwd = quat*(-Z) (regard)
    params: vec4<f32>,  // x = fondu d'apparition, y = nb planètes, z/w inutilisés
};

@group(1) @binding(0) var<uniform> SYS: Sys;

struct PlanetInst {
    u: vec4<f32>,    // xyz = base u du plan orbital, w = rayon orbital (monde)
    v: vec4<f32>,    // xyz = base v du plan orbital, w = phase initiale
    misc: vec4<f32>, // x = vitesse orbitale, y = rayon planète (monde), z = seed, w = couleur RGBA8
};

@group(1) @binding(1) var<storage, read> planets: array<PlanetInst>;

// COMMON_HASH

struct VOut {
    @builtin(position) clip: vec4<f32>,
    // SEUL `billy` est interpolé (affine) : la normale est reconstruite par
    // fragment — interpolation de normales = artefacts triangulaires.
    @location(0) billy: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) ppos: vec3<f32>, // position cam-relative (pour L, V, H)
    @location(3) pmisc: vec4<f32>, // x = seed, y = fade, z = spin, w = inutilisé
    @location(4) axis: vec3<f32>, // axe de rotation propre (repère monde)
};

fn planet_axis(seed: f32) -> vec3<f32> {
    return normalize(vec3<f32>(
        fract(seed * 0.2571) * 2.0 - 1.0,
        0.35 + fract(seed * 0.9121) * 0.65,
        fract(seed * 0.6637) * 2.0 - 1.0,
    ) + vec3<f32>(0.05));
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    let p = planets[ii];

    // orbite animée (GPU) : position cam-relative
    let ang = p.v.w + p.misc.x * G.time;
    let off = (p.u.xyz * cos(ang) + p.v.xyz * sin(ang)) * p.u.w;
    let pos = SYS.center.xyz + off;

    let clip = G.view_proj * vec4<f32>(pos, 1.0);

    // GARDE : derrière la caméra → hors écran (un billboard géant derrière
    // la caméra peindrait un voile sur toute la vue).
    let z = clip.z / clip.w;
    if (clip.w <= 0.05 || z < 0.0 || z > 1.0) {
        var out: VOut;
        out.clip = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        out.billy = c;
        out.color = vec3<f32>(0.0);
        out.ppos = pos;
        out.pmisc = vec4<f32>(0.0);
        out.axis = vec3<f32>(0.0, 1.0, 0.0);
        return out;
    }
    // rayon apparent du disque (px) : cohérent avec le picking CPU
    // (même formule : rayon_monde × proj_scale / w), borné pour éviter les
    // monstres mais SOUS le cap du texte
    let size_px = clamp(p.misc.y * G.proj_scale / clip.w, 1.25, G.resolution.y * 1.4);
    let ndc = c * (size_px / G.resolution) * 2.0 * clip.w;

    // axe de rotation propre : lié au plan orbital du repo lié, seedé
    let axis = normalize(cross(p.u.xyz, p.v.xyz) + planet_axis(p.misc.z) * 0.35);

    var out: VOut;
    out.clip = vec4<f32>(clip.xy + ndc, clip.zw);
    out.billy = c;
    out.color = gu_unpack_rgba(bitcast<u32>(p.misc.w)).rgb;
    out.ppos = pos;
    // w = rayon monde : sert au fragment (renflement de surface pour
    // l'occlusion derrière le cœur stellaire)
    out.pmisc = vec4<f32>(p.misc.z, SYS.params.x, 0.16 + 0.14 * fract(p.misc.z * 0.53), p.misc.y);
    out.axis = axis;
    return out;
}

// ——— textures procédurales par planète (seed = id du repo lié) ———

/// classe : 0 = tellurique, 1 = géante gazeuse, 2 = glace.
fn planet_class(seed: f32) -> u32 {
    return u32(fract(seed * 0.1031) * 3.0) % 3u;
}

/// Rotation propre (Rodrigues) : appliquée aux SEULES coordonnées de texture.
fn spin_vector(n: vec3<f32>, axis: vec3<f32>, a: f32) -> vec3<f32> {
    let s = sin(a);
    let c = cos(a);
    return n * c + cross(axis, n) * s + axis * dot(axis, n) * (1.0 - c);
}

/// Retourne (tex, spec_gain, is_ice) — échantillonné sur le point de surface.
fn planet_texture(p: vec3<f32>, seed: f32, cls: u32) -> vec3<f32> {
    if (cls == 1u) {
        // GÉANTE GAZEUSE : bandes de latitude + tourbillon ovale
        let axis = planet_axis(seed);
        let lat = dot(p, axis);
        let lon = atan2(dot(p, cross(axis, vec3<f32>(0.3, 1.0, 0.1))), dot(p, cross(axis, vec3<f32>(1.0, 0.0, 0.2))));
        let band_wave = 3.0 + fract(seed * 0.37) * 4.0;
        let flow = gu_fbm(vec3<f32>(lon * 0.8, lat * 3.4, seed), 3u);
        let bands = 0.5 + 0.5 * sin(lat * (6.0 + band_wave) + flow * 2.6);
        let spot_c = normalize(axis * 2.0 + vec3<f32>(fract(seed * 0.71) * 2.0 - 1.0, 0.0, fract(seed * 0.33) * 2.0 - 1.0));
        let spot = smoothstep(0.86, 0.97, dot(p, spot_c));
        let tex = mix(bands, flow, 0.30) * (1.0 - spot * 0.45) * 0.85 + 0.18;
        return vec3<f32>(tex, 0.10, 0.0);
    } else if (cls == 2u) {
        // MONDE DE GLACE : calottes polaires + crevasses ridged
        let axis = planet_axis(seed);
        let lat = dot(p, axis);
        let cap = smoothstep(0.55, 0.88, abs(lat));
        let cracks = 1.0 - abs(gu_fbm(p * 5.5 + vec3<f32>(seed * 0.11), 4u) * 2.0 - 1.0);
        let marbling = gu_fbm(p * 2.2 + vec3<f32>(seed), 3u) * 0.4;
        let tex = 0.62 + 0.30 * cracks * cracks - marbling * 0.25 + cap * 0.35;
        return vec3<f32>(tex, 0.55, 1.0);
    }
    // TELLURIQUE : continents érodés (fbm ridged 2 échelles), océans spéculaires
    let q = p * (2.6 + 1.8 * fract(seed * 0.29)) + vec3<f32>(seed * 0.17, seed, seed * 0.05);
    let cont = gu_fbm(q, 4u);
    let ridge = 1.0 - abs(gu_fbm(q * 2.7 + vec3<f32>(seed * 0.03), 3u) * 2.0 - 1.0);
    let detail = gu_fbm(q * 8.0 + vec3<f32>(seed), 2u) * 0.22;
    let land = smoothstep(0.42, 0.52, cont);
    let tex = mix(0.18, 0.55 + ridge * 0.45, land) + detail * 0.3;
    return vec3<f32>(tex, (1.0 - land) * 0.8, 0.0);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    // — reconstruction de la normale SPHÉRIQUE par fragment —
    let bl = in.billy;
    let r2 = dot(bl, bl);
    if (r2 >= 1.0) { discard; } // masque disque
    let z = sqrt(max(0.0, 1.0 - r2)); // hiérarchie NaN/EPS : jamais négatif
    // normale locale → repère monde via la base caméra.
    // PREUVE DE CONVENTION (audit : « fwd pointe vers l'intérieur de la
    // scène » — oui, et c'est JUSTE) : view = look_at(0, fwd, Y) (RH,
    // caméra regarde -Z_vue) ⇒ l'axe +Z_vue correspond à -fwd monde.
    // L'hémisphère VISIBLE a z_vue NÉGATIF (devant le centre, vers
    // l'observateur) : n_monde = bl.x·right + bl.y·up + (−z)·(−fwd)
    //      = bl.x·right + bl.y·up + z·fwd  ← le « +fwd » est CORRECT
    // (double négation). Contre-exemple testable (test Rust miroir
    // `planet_normal_convention`) : caméra identité, fwd=(0,0,−1),
    // planète exactement devant l'étoile → centre du disque
    // n=(0,0,−1) vers la caméra et dot(n,L)=+1 (plein jour) ✓.
    let n = bl.x * SYS.right.xyz + bl.y * SYS.up.xyz + z * SYS.fwd.xyz;

    // OCCLUSION par le cœur stellaire (pas de depth buffer : ordre des
    // passes + ce masque) : une planète qui passe DERRIÈRE son étoile doit
    // être masquée dans le disque du cœur — elle réapparaît de l'autre côté.
    // La surface visible est devant le centre planétaire de z·rayon.
    let d_frag = max(length(in.ppos) - z * in.pmisc.w, 1e-3);
    let d_star = length(SYS.center.xyz);
    if (d_frag > d_star) {
        let sc = G.view_proj * vec4<f32>(SYS.center.xyz, 1.0);
        if (sc.w > 0.05) {
            // rayon apparent du cœur stellaire (même formule que stars.wgsl :
            // size·star_scale·proj_scale/w, clampé pareil)
            let base_px = clamp(SYS.center.w * G.star_scale * G.proj_scale / sc.w, 1.0, 44.0);
            // NDC étoile → pixels framebuffer (y inversé, cf. bg.wgsl)
            let nx = (sc.x / sc.w * 0.5 + 0.5) * G.resolution.x;
            let ny = (1.0 - (sc.y / sc.w * 0.5 + 0.5)) * G.resolution.y;
            // in.clip = position framebuffer du fragment
            let dd = length(in.clip.xy - vec2<f32>(nx, ny));
            if (dd < base_px * 1.25) { discard; } // masqué par le cœur
        }
    }

    // éclairage : l'étoile hôte est la seule source (univers noir)
    let L = normalize(SYS.center.xyz - in.ppos);
    let V = normalize(-in.ppos);
    let H = normalize(L + V);

    // échantillonnage : le point de surface TOURNÉ défile la texture ;
    // la normale d'éclairage (n) reste fixe → terminateur stable
    let sample_n = spin_vector(n, in.axis, G.time * in.pmisc.z);

    let cls = planet_class(in.pmisc.x);
    let tex = planet_texture(sample_n, in.pmisc.x, cls);

    var albedo = in.color;
    if (cls == 2u) {
        albedo = mix(in.color, vec3<f32>(0.80, 0.86, 0.95), 0.40);
    } else if (cls == 1u) {
        albedo = mix(albedo, vec3<f32>(0.95, 0.72, 0.38), 0.22);
    }
    let sep = fract(in.pmisc.x * 0.2193);
    albedo *= 0.72 + 0.45 * sep; // variation déterministe par repo

    let base = albedo * tex.x;

    // diffuse + assombrissement du centre au bord (limb darkening)
    let diff = clamp(dot(n, L), 0.0, 1.0);
    let limb = 0.35 + 0.65 * z;
    let day = pow(diff, 0.9) * limb;
    let ambient = 0.10; // face nuit repérable mais sombre
    let spec = pow(clamp(dot(n, H), 0.0, 1.0), 42.0) * tex.y * limb;

    // limbe atmosphérique : reliquat côté nuit pour localiser la planète
    let rim = pow(1.0 - z, 3.5) * (0.22 + 0.78 * diff) * 0.38;
    let atmo = mix(vec3<f32>(0.55, 0.75, 0.92), vec3<f32>(0.8, 0.72, 0.55), sep * 0.5);

    // bord net anti-aliasé (bornes CROISSANTES — smoothstep inversé = UB WebGPU)
    let edge = 1.0 - smoothstep(0.985, 1.0, sqrt(r2));
    var emit = base * (ambient + day * 1.45);
    emit += vec3<f32>(spec) * (0.4 + 0.6 * day) * (1.0 + tex.y * 0.8);
    emit += atmo * rim;
    emit *= edge * in.pmisc.y; // le fondu porte sur TOUS les canaux, avant blending

    return vec4<f32>(emit, 1.0);
}
