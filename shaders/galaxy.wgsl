// GitHub Universe — disques galactiques 3D instanciés.
// Le voile, les repositories, les liens et les agrégats utilisent tous la
// même base et la même rotation : aucune couche 2D collée à la caméra.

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
    @location(5) disk_uv: vec2<f32>,   // coordonnées du vrai disque 3D
    @location(6) style: vec4<f32>,     // x = 0 brume / 1 particule, yzw = seed/énergie
};

const TAU: f32 = 6.28318530;
const GALAXY_PARTICLES: u32 = 256u;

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
    let primitive = vi / 6u;
    let q = quad[vi % 6u];
    let gx = galaxies[ii];
    let center = gx.center_size.xyz;
    let focused = G.focus.w > 0.5 && u32(G.focus.w) == u32(gx.gmeta.x);
    let radius = max(gx.center_size.w, 1.0) * select(1.38, 1.0, focused);

    let rel = center - G.cam_pos.xyz;
    let dist = max(length(rel), 1.0);
    let rpx = radius * G.proj_scale / dist;
    let spin_dir_v = select(-1.0, 1.0, (ii & 1u) == 0u);
    let spin_speed_v = 0.035 + 0.030 * fract(f32(ii) * 0.381966);
    let rotation = G.time * spin_speed_v * spin_dir_v;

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
            opacity = 0.70 * (1.0 - smoothstep(1050.0, 2100.0, rpx));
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
        out_b.disk_uv = vec2<f32>(0.0);
        out_b.style = vec4<f32>(0.0);
        return out_b;
    }

    // Couche stellaire volumétrique : 256 particules analytiques par galaxie,
    // toutes rendues dans le même draw call. Elles occupent les vrais bras,
    // possèdent une faible épaisseur normale et tournent avec les repos.
    if (primitive > 0u) {
        let pi = primitive - 1u;
        let h = gu_hash33(vec3<f32>(f32(pi) + 0.37, f32(ii) * 7.13 + 1.7, 4.91));
        let h2 = gu_hash33(vec3<f32>(f32(pi) * 3.17 + 8.2, f32(ii) + 11.9, 2.31));
        let arms = max(gx.gmeta.y, 2.0);
        let spacing = TAU / arms;
        var rr = pow(h.x, 0.70) * 0.95;
        var theta = TAU * h.y;
        let shape = gx.color.w;
        if (shape < 0.5) {
            // 64 % bras, 20 % bulbe, 16 % disque diffus : une population
            // naturelle plutôt qu'une ligne de points trop parfaite.
            if (h2.x < 0.64) {
                let arm = floor(h.y * arms);
                theta = -gx.eu.w * max(log(max(rr, 0.025) / max(gx.ev.w, 0.02)), 0.0)
                      + arm * spacing + (h.z - 0.5) * (0.32 + 0.15 * rr);
            } else if (h2.x < 0.84) {
                rr = pow(h.x, 1.85) * 0.34;
                theta = TAU * h.y;
            }
        } else if (shape < 1.5) {
            rr = pow(h.x, 0.82) * 0.86;
        } else if (shape > 3.5) {
            rr = 0.50 + (h.x - 0.5) * 0.18;
        }
        theta += rotation;
        let flatten = select(1.0, 0.68, shape >= 0.5 && shape < 1.5);
        let local = gx.eu.xyz * (cos(theta) * rr * radius)
                  + gx.ev.xyz * (sin(theta) * rr * radius * flatten)
                  + gx.en.xyz * ((h2.z - 0.5) * radius * (0.045 + 0.075 * (1.0 - rr)));
        let particle_rel = center + local - G.cam_pos.xyz;
        let pclip = G.view_proj * vec4<f32>(particle_rel, 1.0);
        let particle_vis = select(smoothstep(5.0, 24.0, rpx), 1.0, focused);
        let px = (0.28 + 0.52 * pow(1.0 - rr, 1.55) + 0.24 * h2.y)
               * select(1.0, 1.12, focused);
        let size_world = px * max(pclip.w, 1.0) / max(G.proj_scale, 1.0);
        let corner = particle_rel + (G.cam_right.xyz * q.x + G.cam_up.xyz * q.y) * size_world;
        var out_p: VOut;
        out_p.pos = G.view_proj * vec4<f32>(corner, 1.0);
        out_p.ray_pos = particle_rel;
        out_p.rel_center = rel;
        out_p.params = vec4<f32>(shape, particle_vis, arms, gx.eu.w);
        let stellar = mix(gx.color.rgb, vec3<f32>(1.0, 0.91, 0.76), 0.12 + 0.38 * h2.y);
        out_p.color = stellar;
        out_p.extra = vec4<f32>(gx.en.w, gx.ev.w, radius, f32(ii));
        out_p.disk_uv = q;
        let particle_energy = (0.15 + 0.30 * h2.y + 0.10 * (1.0 - rr))
                            * select(1.0, 1.85, focused);
        out_p.style = vec4<f32>(1.0, h.z, particle_energy, rr);
        if (pclip.w <= 0.01 || particle_vis <= 0.002) {
            out_p.pos = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        }
        return out_p;
    }

    // Toujours dans le plan réel de la galaxie, y compris dans l'Univers.
    // La perspective donne enfin une vraie inclinaison et la surface projetée
    // est bien plus petite qu'un billboard : plus net ET moins de fill-rate.
    let plane_size = radius * 1.22;
    let corner_rel = rel + (gx.eu.xyz * q.x + gx.ev.xyz * q.y) * plane_size;

    var out: VOut;
    out.pos = G.view_proj * vec4<f32>(corner_rel, 1.0);
    out.ray_pos = corner_rel;
    out.rel_center = rel;
    out.params = vec4<f32>(gx.color.w, opacity, gx.gmeta.y, gx.eu.w);
    out.color = gx.color.rgb;
    out.extra = vec4<f32>(gx.en.w, gx.ev.w, radius, f32(ii));
    out.disk_uv = q * (plane_size / radius);
    out.style = vec4<f32>(0.0);
    return out;
}

// COMMON_HASH

fn arm_density(theta: f32, r: f32, arms: f32, wind: f32, pitch: f32) -> f32 {
    if (r < 0.04) { return 0.0; }
    let spacing = TAU / arms;
    let theta_arm = -wind * max(log(max(r, 1e-4) / pitch), 0.0);
    let d = abs(pmod(theta - theta_arm, spacing) - spacing * 0.5);
    let w_ang = 0.17;
    return exp(-(d / w_ang) * (d / w_ang));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let ii = u32(in.extra.w);
    let gx = galaxies[ii];
    let spin_dir = select(-1.0, 1.0, (ii & 1u) == 0u);
    let spin_speed = 0.035 + 0.030 * fract(f32(ii) * 0.381966);
    let rotation = G.time * spin_speed * spin_dir;

    if (in.style.x > 0.5) {
        let r2p = dot(in.disk_uv, in.disk_uv);
        if (r2p > 1.0) { discard; }
        let rp = sqrt(r2p);
        let core_p = 1.0 - smoothstep(0.36, 0.88, rp);
        let airy = exp(-r2p * 4.8) * 0.13;
        let twinkle = 0.91 + 0.09 * sin(G.time * (0.7 + in.style.y * 1.6) + in.style.y * 31.0);
        let lum_p = (core_p * 1.25 + airy) * in.params.y * in.style.z * twinkle;
        return vec4<f32>(in.color * lum_p, 0.0);
    }
    let disk = in.disk_uv;
    // L'inverse de la rotation géométrique fait tourner le motif dans le
    // même sens que les repositories, dans les deux niveaux de vue.
    let spin = -rotation;
    let cs = cos(spin);
    let sn = sin(spin);
    let rotated = vec2<f32>(
        disk.x * cs - disk.y * sn,
        disk.x * sn + disk.y * cs,
    );
    let p = vec3<f32>(rotated.x, 0.0, rotated.y);
    let r = length(p.xz);
    // Extinction douce bien avant le bord du quad (rayon = 1.15 < 2.6)
    let r_cut = 1.0 - smoothstep(0.75, 1.15, r);
    if (r_cut <= 0.001) { discard; }

    let shape = in.params.x;
    let act = in.extra.x;
    let wind = in.params.w;
    let arms = max(in.params.z, 2.0);
    let pitch = max(in.extra.y, 0.02);

    let radial = exp(-r * 2.65) * r_cut;
    var d = exp(-r * r / 0.012) * 1.72;

    let neb_p = vec3<f32>(p.xz * 4.4, f32(ii) * 1.37);
    let fbm1 = gu_fbm(neb_p, 2u);
    let fbm2 = gu_fbm(neb_p * 2.7 + vec3<f32>(fbm1 * 1.1), 1u);

    if (shape < 0.5) {
        let theta = atan2(p.z, p.x);
        let a = arm_density(theta, r, arms, wind, pitch);
        // Bras secondaires plus diffus et légèrement déphasés : évite l'effet
        // logo/pinwheel tout en gardant une silhouette immédiatement lisible.
        let a_wisp = arm_density(theta + 0.095 + 0.035 * sin(r * 11.0 + f32(ii)), r, arms, wind * 0.91, pitch * 1.08);
        let dust = arm_density(theta - 0.075, r, arms, wind * 1.04, pitch * 0.95);
        let knots = pow(smoothstep(0.56, 0.86, fbm2), 2.0);
        let arm_texture = 0.62 + 0.42 * fbm1 + 0.92 * knots;
        d += a * radial * arm_texture * 1.28;
        d += a_wisp * radial * (0.26 + 0.30 * fbm2) * 0.24;
        d *= 1.0 - dust * radial * (0.20 + 0.14 * (1.0 - fbm1));
        d += radial * (0.012 + 0.018 * fbm1);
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

    let core = exp(-r * r / 0.028);
    let halo = exp(-r * r / 0.24) * r_cut;
    d += halo * (0.009 + 0.012 * act) * (0.80 + 0.20 * fbm1);
    let outer_tint = mix(in.color, vec3<f32>(0.50, 0.66, 0.92), 0.08 + 0.08 * fbm2);
    let pearl = vec3<f32>(1.0, 0.91, 0.76);
    // Bulbe central avec éclairage directionnel très léger : il lit comme
    // un volume, pas comme une simple tache posée sur le disque.
    let bulge_light = 0.82 + 0.18 * clamp(0.65 - p.x * 1.8 + p.z * 1.1, 0.0, 1.0);
    let col = mix(outer_tint, pearl * bulge_light, core * 0.78);
    let shimmer = 0.97 + 0.03 * sin(G.time * 0.45 + fbm2 * 8.0 + f32(ii));
    let view_cos = abs(dot(normalize(-in.rel_center), gx.en.xyz));
    let edge_energy = 0.82 + 0.26 * (1.0 - view_cos);
    let fog_weight = select(0.38, 0.60, G.focus.w > 0.5);
    let lum = (0.18 + 0.14 * act + 0.12 * core) * shimmer * edge_energy * fog_weight;

    return vec4<f32>(col * d * lum * in.params.y, 0.0);
}
