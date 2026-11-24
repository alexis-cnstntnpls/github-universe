// GitHub Universe — systèmes planétaires autour d'une étoile sélectionnée.
// Chaque planète matérialise une RELATION RÉELLE du repository (liens de la
// base). Les orbites sont animées sur GPU ; chaque planète TOURNE sur elle-même
// (axe et vitesse seedés par l'id du repo) ce qui fait lire la sphère, et porte
// une texture procédurale distincte : tellurique érodée / géante gazeuse à
// bandes / monde de glace à calottes, teintés par le langage réel du repo.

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

/// Uniform du système : étoile hôte + base caméra (repère monde) pour les
/// normales du billboard sphérique.
struct Sys {
    center: vec4<f32>,  // xyz = position cam-relative de l'étoile, w = rayon étoile
    right: vec4<f32>,   // base caméra (repère monde)
    up: vec4<f32>,
    fwd: vec4<f32>,
    params: vec4<f32>,  // x = fondu d'apparition, y = nb planètes, z/w inutilisés
};

@group(1) @binding(0) var<uniform> SYS: Sys;

struct PlanetInst {
    u: vec4<f32>,    // xyz = base u du plan orbital, w = rayon orbital
    v: vec4<f32>,    // xyz = base v du plan orbital, w = phase initiale
    misc: vec4<f32>, // x = vitesse orbitale, y = rayon planète, z = seed, w = couleur RGBA8
};

@group(1) @binding(1) var<storage, read> planets: array<PlanetInst>;

// COMMON_HASH

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) billy: vec2<f32>, // coordonnée disque billboard [-1..1]
    @location(1) nrm: vec3<f32>,   // normale sphérique en repère MONDE
    @location(2) color: vec3<f32>,
    @location(3) ppos: vec3<f32>,  // position cam-relative (pour L/V/H)
    @location(4) pmisc: vec4<f32>, // x = seed, y = size_px, z = fade, w = spin
    @location(5) axis: vec3<f32>,  // axe de rotation propre (repère monde)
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
    // normale sphérique du billboard → repère monde via la base caméra
    let z = sqrt(max(0.0, 1.0 - dot(c, c)));
    let n = c.x * SYS.right.xyz + c.y * SYS.up.xyz + z * SYS.fwd.xyz;
    // axe de rotation propre : dans le plan orbital du repo lié, seedé
    let axis = normalize(cross(p.u.xyz, p.v.xyz) + planet_axis(p.misc.z) * 0.35);
    // GARDE : derrière la caméra → hors écran (sinon voile plein écran)
    if (clip.w <= 0.05 || clip.z / clip.w < 0.0 || clip.z / clip.w > 1.0) {
        var out: VOut;
        out.clip = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        out.billy = c;
        out.nrm = n;
        out.color = vec3<f32>(0.0);
        out.ppos = pos;
        out.pmisc = vec4<f32>(0.0);
        out.axis = axis;
        return out;
    }
    let w = clip.w;
    // taille écran de la planète ; bornée pour éviter les monstres
    let size_px = clamp(p.misc.y * G.proj_scale / w, 1.3, G.resolution.y * 1.4) * 2.0;
    let ndc = c * (size_px / G.resolution) * 2.0 * w;

    var out: VOut;
    out.clip = vec4<f32>(clip.xy + ndc, clip.zw);
    out.billy = c;
    out.nrm = n;
    out.color = gu_unpack_rgba(bitcast<u32>(p.misc.w)).rgb;
    out.ppos = pos;
    out.pmisc = vec4<f32>(p.misc.z, size_px, SYS.params.x, 0.16 + 0.14 * fract(p.misc.z * 0.53));
    out.axis = axis;
    return out;
}

// ——— textures procédurales par planète (seed = id du repo lié) ———

/// classe : 0 = tellurique, 1 = géante gazeuse, 2 = glace.
fn planet_class(seed: f32) -> u32 {
    return u32(fract(seed * 0.1031) * 3.0) % 3u;
}

/// Rotation propre : Rodrigues autour de l'axe, angle = spin × temps.
fn spin(n: vec3<f32>, axis: vec3<f32>, a: f32) -> vec3<f32> {
    let s = sin(a);
    let c = cos(a);
    return n * c + cross(axis, n) * s + axis * dot(axis, n) * (1.0 - c);
}

/// Retourne (albedo_tex, spec_gain, is_ice).
fn planet_texture(p: vec3<f32>, seed: f32, cls: u32) -> vec3<f32> {
    if (cls == 1u) {
        // GÉANTE GAZEUSE : bandes de latitude animées + tourbillon ovale
        let axis = planet_axis(seed);
        let lat = dot(p, axis);
        let lon = atan2(dot(p, cross(axis, vec3<f32>(0.3, 1.0, 0.1))), dot(p, cross(axis, vec3<f32>(1.0, 0.0, 0.2))));
        let band_wave = 3.0 + fract(seed * 0.37) * 4.0;
        let flow = gu_fbm(vec3<f32>(lon * 0.8, lat * 3.4, seed), 3u);
        let bands = 0.5 + 0.5 * sin(lat * (6.0 + band_wave) + flow * 2.6);
        // grande tache ovale (comme Jupiter), position seedée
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
    // TELLURIQUE : continents érodés (fbm ridged 2 échelles), océans sombres
    let q = p * (2.6 + 1.8 * fract(seed * 0.29)) + vec3<f32>(seed * 0.17, seed, seed * 0.05);
    let cont = gu_fbm(q, 4u);
    let ridge = 1.0 - abs(gu_fbm(q * 2.7 + vec3<f32>(seed * 0.03), 3u) * 2.0 - 1.0);
    let detail = gu_fbm(q * 8.0 + vec3<f32>(seed), 2u) * 0.22;
    let land = smoothstep(0.42, 0.52, cont);
    let tex = mix(0.18, 0.55 + ridge * 0.45, land) + detail * 0.3;
    return vec3<f32>(tex, smoothstep(0.40, 0.46, 1.0 - cont) * 0.85, 0.0);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let b = in.billy;
    let r2 = dot(b, b);
    if (r2 >= 1.0) { discard; }
    let n0 = normalize(in.nrm);

    // éclairage : l'étoile hôte est la seule source de lumière (univers noir)
    let L = normalize(SYS.center.xyz - in.ppos);
    let V = normalize(-in.ppos);
    let H = normalize(L + V);

    // rotation propre : la surface DÉFILE sous la lumière → on lit la sphère
    var n = spin(n0, in.axis, G.time * in.pmisc.w);

    let cls = planet_class(in.pmisc.x);
    let tex = planet_texture(n, in.pmisc.x, cls);

    // teinte : langue réelle du repo lié, dérivée par planète (hue/bright
    // jitter) pour que deux planètes ne se ressemblent jamais
    var albedo = in.color;
    if (cls == 2u) {
        albedo = mix(in.color, vec3<f32>(0.80, 0.86, 0.95), 0.40);
    } else if (cls == 1u) {
        albedo = mix(albedo, vec3<f32>(0.95, 0.72, 0.38), 0.22);
    }
    let sep = fract(in.pmisc.x * 0.2193);
    albedo *= 0.72 + 0.45 * sep; // variation déterministe par repo

    let base = albedo * tex.x;

    // diffuse + assombrissement du centre au bord (limb darkening solaire)
    let diff = clamp(dot(n, L), 0.0, 1.0);
    let zc = sqrt(max(0.0, 1.0 - r2));
    let limb = 0.35 + 0.65 * zc;
    let day = pow(diff, 0.9) * limb;
    // la face nuit reste REPÉRABLE (sinon des planètes entières disparaissent
    // selon la phase) mais toujours très sombre : l'espace est noir
    let ambient = 0.10;
    // spéculaire : l'eau/glace brille, le rocheux non
    let spec = pow(clamp(dot(n, H), 0.0, 1.0), 42.0) * tex.y * limb;

    // limbe atmosphérique : lueur fine ; un reliquat existe aussi côté nuit
    // pour que chaque planète reste localisable dans l'obscurité
    let rim_k = pow(1.0 - zc, 3.5);
    let rim = rim_k * (0.22 + 0.78 * diff) * 0.38;
    let atmo = mix(vec3<f32>(0.55, 0.75, 0.92), vec3<f32>(0.8, 0.72, 0.55), sep * 0.5);

    let edge = smoothstep(1.0, 0.985, sqrt(r2));
    var emit = base * (ambient + day * 1.45);
    emit += vec3<f32>(spec) * (0.4 + 0.6 * day) * (1.0 + tex.y * 0.8);
    emit += atmo * rim;
    emit *= edge * in.pmisc.z;

    return vec4<f32>(emit, 1.0);
}
