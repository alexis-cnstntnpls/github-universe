// GitHub Universe — impostors de galaxies (vue lointaine).
// Intersection rayon/plan calculée PAR PIXEL dans le fragment shader sur un
// billboard surdimensionné aligné sur la vraie base caméra (cam_right / cam_up)
// : zéro clipping rectangulaire, zéro distorsion de perspective, zéro décalage.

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
    _pad2_0: f32,
    _pad2_1: f32,
    _pad2_2: f32,
    focus: vec4<f32>,      // xyz centre, w = COMMUNITY_ID + 1 (0 = off)
    focus_geo: vec4<f32>,  // sphère géométrique
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    _pad3_0: f32,
    _pad3_1: f32,
    _pad3_2: f32,
    view_scale: f32,
};

@group(0) @binding(0) var<uniform> G: Globals;

struct GalaxyInst {
    center_size: vec4<f32>,  // xyz centre monde, w rayon
    color: vec4<f32>,        // rgb teinte (langage dominant réel), w = id de forme
    eu: vec4<f32>,           // axe du plan disque (θ=0) ; w = constante de wind (2.6)
    ev: vec4<f32>,           // second axe du plan ; w = pitch (0.07)
    en: vec4<f32>,           // normale du disque ; w = activité réelle 0..1
    gmeta: vec4<f32>,        // x = community_id + 1, y = arms, z/w = réservé
};

@group(0) @binding(1) var<storage, read> galaxies: array<GalaxyInst>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ray_pos: vec3<f32>,   // rayon cam-relatif vers le fragment
    @location(1) rel_center: vec3<f32>, // centre galaxie cam-relatif
    @location(2) params: vec4<f32>,    // x = forme, y = opacité, z = arms, w = wind
    @location(3) color: vec3<f32>,
    @location(4) extra: vec4<f32>,     // x = activité, y = pitch, z = radius, w = instance_idx
};

const TAU: f32 = 6.28318530;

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
    let rpx = radius * G.proj_scale / dist;

    var opacity = 1.0;
    if (rpx < 8.0) {
        opacity = 0.0;
    } else if (rpx < 28.0) {
        opacity = smoothstep(8.0, 28.0, rpx);
    } else if (rpx > 240.0) {
        // l'impostor s'atténue avec la taille écran : les galaxies de taille
        // moyenne ne doivent pas voiler le fond (somme de 20 disques diffus)
        let f = smoothstep(120.0, 520.0, rpx);
        opacity = mix(1.0, 0.10, f);
        if (rpx > 900.0) {
            opacity *= 1.0 - smoothstep(900.0, 2200.0, rpx);
        }
    }

    // Isolation par IDENTITÉ EXACTE de communauté. En vue isolée, l'impostor
    // de la galaxie ciblée est coupé : seules ses vraies étoiles (et les
    // agrégats fins) doivent rester — pas de voile de disque vu de l'intérieur.
    if (G.focus.w > 0.5) {
        if (u32(G.focus.w) != u32(gx.gmeta.x)) {
            opacity = 0.0;
        } else {
            // A subtle resolved galaxy backdrop, fading before we enter its disk.
            // The real repository stars remain the primary visual layer.
            opacity = 0.42 * (1.0 - smoothstep(450.0, 1100.0, rpx));
        }
    }

    let cclip = G.view_proj * vec4<f32>(rel, 1.0);
    if (cclip.w <= 0.0 || opacity <= 0.002) {
        var out_b: VOut;
        out_b.pos = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        out_b.ray_pos = vec3<f32>(0.0, 0.0, 1.0);
        out_b.rel_center = rel;
        out_b.params = vec4<f32>(gx.color.w, 0.0, gx.gmeta.y, gx.eu.w);
        out_b.color = vec3<f32>(0.0);
        out_b.extra = vec4<f32>(0.0);
        return out_b;
    }

    // Vraie base caméra orthonormale (world-space)
    let right = G.cam_right.xyz;
    let up = G.cam_up.xyz;

    // Quad généreux (2.6 × rayon) : le disque s'estompe bien avant le bord
    let size_world = radius * 2.6 + dist * 16.0 / max(G.proj_scale, 1e-4);
    let corner_rel = rel + (right * q.x + up * q.y) * size_world;

    var out: VOut;
    out.pos = G.view_proj * vec4<f32>(corner_rel, 1.0);
    out.ray_pos = corner_rel;
    out.rel_center = rel;
    out.params = vec4<f32>(gx.color.w, opacity, gx.gmeta.y, gx.eu.w);
    out.color = gx.color.rgb;
    out.extra = vec4<f32>(gx.en.w, gx.ev.w, radius, f32(ii));
    return out;
}

// COMMON_HASH

fn arm_density(theta: f32, r: f32, arms: f32, wind: f32, pitch: f32) -> f32 {
    if (r < 0.04) { return 0.0; }
    let spacing = TAU / arms;
    let theta_arm = -wind * max(log(max(r, 1e-4) / pitch), 0.0);
    let d = abs(pmod(theta - theta_arm, spacing) - spacing * 0.5);
    let w_ang = 0.30; // bras plus nets (moins diffus)
    return exp(-(d / w_ang) * (d / w_ang));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let ii = u32(in.extra.w);
    let gx = galaxies[ii];
    let radius = in.extra.z;
    let rd = normalize(in.ray_pos);
    let n = gx.en.xyz;
    let denom = dot(n, rd);
    let edge_fade = smoothstep(0.01, 0.14, abs(denom));
    if (edge_fade <= 0.001) { discard; }
    // Vue par la tranche : le disque devient une barre lumineuse — on
    // l'atténue fortement (l-edge-on discret, pas une traînée qui barre l'écran).
    let edge_soft = clamp(abs(denom) * 2.2, 0.05, 1.0);

    let t = dot(n, in.rel_center) / denom;
    if (t <= 0.0) { discard; }

    let hit = rd * t - in.rel_center;
    let p = vec3<f32>(
        dot(hit, gx.eu.xyz) / radius,
        dot(hit, gx.en.xyz) / radius,
        dot(hit, gx.ev.xyz) / radius,
    );

    let r = length(p.xz);
    // Extinction douce bien avant le bord du quad (rayon = 1.15 < 2.6)
    let r_cut = 1.0 - smoothstep(0.75, 1.15, r);
    if (r_cut <= 0.001) { discard; }

    let shape = in.params.x;
    let act = in.extra.x;
    let wind = in.params.w;
    let arms = max(in.params.z, 2.0);
    let pitch = max(in.extra.y, 0.02);

    let radial = exp(-r * 2.1) * r_cut;
    var d = exp(-r * r / 0.014) * 1.4;

    let neb_p = vec3<f32>(p.xz * 3.8, f32(ii) * 1.37);
    let fbm1 = gu_fbm(neb_p, 3u);
    let fbm2 = gu_fbm(neb_p * 2.3 + vec3<f32>(fbm1 * 1.4), 2u);

    if (shape < 0.5) {
        let theta = atan2(p.z, p.x);
        let a = arm_density(theta, r, arms, wind, pitch);
        let knots = pow(smoothstep(0.45, 0.85, fbm2), 1.6);
        let dust_lane = 0.65 + 0.35 * fbm1;
        d += a * radial * (0.45 + 0.85 * dust_lane + 0.7 * knots) * 2.1;
        d += radial * 0.06 * fbm1; // disque diffus
    } else if (shape < 1.5) {
        let prof = pow(max(1.0 - r, 0.0), 1.7) * r_cut;
        d += prof * (0.55 + 0.55 * fbm1) * 1.1;
    } else if (shape < 2.5) {
        d += smoothstep(0.32, 0.76, fbm1) * radial * 1.35;
        d += smoothstep(0.50, 0.85, fbm2) * radial * 0.8;
    } else if (shape < 3.5) {
        d += smoothstep(0.28, 0.74, fbm1) * radial * 1.05;
    } else {
        let ring = exp(-((r - 0.55) * (r - 0.55)) / 0.012) * r_cut;
        d += ring * (0.9 + 0.7 * fbm2) + exp(-r * r / 0.005) * 0.85;
    }

    if (d <= 0.001) { discard; }

    let core = exp(-r * r / 0.025);
    let outer_tint = mix(in.color, vec3<f32>(0.55, 0.75, 1.0), 0.20 * fbm2);
    let col = mix(outer_tint, vec3<f32>(1.0, 0.93, 0.80), core * 0.68);
    let lum = (0.15 + 0.18 * act + 0.10 * core) * edge_fade * edge_soft;

    return vec4<f32>(col * d * lum * in.params.y, 0.0);
}
