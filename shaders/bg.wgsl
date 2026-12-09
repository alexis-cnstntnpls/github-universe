// GitHub Universe — fond spatial + trou noir relativiste + météores.
// Trou noir :
//   - Ombre de capture (b < 2.598 Rs) + écriture du depth buffer (occulte
//     réellement les étoiles/galaxies situées derrière le trou noir).
//   - Lentille gravitationnelle lisse du fond céleste.
//   - Anneau photonique Doppler relativiste.
//   - Disque d'accrétion volumétrique képlérien + arcs supérieurs/inférieurs
//     lentillés (lumière de la face cachée courbée au-dessus et en-dessous).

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
    focus: vec4<f32>,
    focus_geo: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    _pad3_0: f32,
    _pad3_1: f32,
    _pad3_2: f32,
    view_scale: f32, // log10 échelle de vue (dernier champ : taille struct = 288)
};

@group(0) @binding(0) var<uniform> G: Globals;

// COMMON_HASH

fn bg_stars(dir: vec3<f32>, scale: f32, population: f32, size_px: f32, tw_amt: f32, dim: f32) -> vec3<f32> {
    let p = dir * scale;
    let cell = floor(p);
    var col = vec3<f32>(0.0);
    let h2 = gu_hash33(cell);
    if (h2.x < population) {
        let center = normalize(cell + 0.5 + (h2.yzx - 0.5) * 0.52);
        // For subpixel stellar angles the chord length is equivalent to the
        // angle, without the expensive and poorly conditioned acos near 1.
        let d = length(dir - center);
        let cell_ang = 1.0 / scale;
        let sz = min(size_px / max(G.proj_scale, 1.0), cell_ang * 0.34);
        // Noyau dur subpixel + couronne minuscule : les étoiles restent
        // ponctuelles après l'upscale de qualité, sans devenir des taches.
        let core = 1.0 - smoothstep(sz * 0.56, sz * 0.90, d);
        let corona = exp(-(d * d) / max(sz * sz * 0.30, 1e-10)) * 0.10;
        let m = core + corona;
        if (m > 0.0) {
            let twk = (1.0 - tw_amt * 0.35) + tw_amt * 0.35 * sin(G.time * (0.6 + 2.4 * h2.y) + h2.z * 44.0);
            var tint = vec3<f32>(0.96, 0.97, 1.0);
            if (h2.y < 0.24) { tint = vec3<f32>(0.72, 0.84, 1.0); }
            else if (h2.y > 0.82) { tint = vec3<f32>(1.0, 0.86, 0.68); }
            col = tint * m * twk * dim * (0.52 + 0.68 * h2.z);
        }
    }
    return col;
}

struct Meteor {
    base: vec4<f32>,
    head: vec4<f32>,
    tail: vec4<f32>,
};

@group(0) @binding(1) var<storage, read> meteors: array<Meteor>;

struct CelestialOut {
    additive: vec3<f32>,
    surface: vec3<f32>,
    alpha: f32,
};

fn celestial_pass(ray: vec3<f32>) -> CelestialOut {
    var out: CelestialOut;
    out.additive = vec3<f32>(0.0);
    out.surface = vec3<f32>(0.0);
    out.alpha = 0.0;
    let pixel = 1.0 / max(G.proj_scale, 1.0);
    for (var i = 0u; i < 16u; i++) {
        let m = meteors[i];
        let kind = m.base.w;
        if (kind > 0.0) {
            if (m.head.w <= 0.001) { continue; }
            let span = m.tail.xyz - m.head.xyz;
            let span_len = length(span);
            let comet = (i % 2u) == 0u;
            let t_cap = min(select(0.55, 0.86, comet), select(0.06, 0.095, comet) / max(span_len, 1e-6));
            let t = clamp(dot(ray - m.head.xyz, span) / max(dot(span, span), 1e-7), 0.0, t_cap);
            let near = normalize(mix(m.head.xyz, m.tail.xyz, t));
            let d = length(ray - near);
            let w = clamp(m.tail.w, 0.55 * pixel, 1.5 * pixel);
            let head_delta = ray - m.head.xyz;
            let head_d2 = dot(head_delta, head_delta);
            let w2 = w * w;
            if (d * d > 16.0 * w2 && head_d2 > 72.0 * w2) { continue; }
            let profile = exp(-d * d / w2) * pow(1.0 - t, 2.6);
            let head_glow = exp(-head_d2 / (w2 * select(4.5, 9.0, comet))) * select(0.32, 0.55, comet);
            let intensity = m.head.w * 0.34 * clamp(w / pixel, 0.30, 1.0);
            var hot = vec3<f32>(1.0, 0.72, 0.34);
            if ((i % 4u) == 1u) { hot = vec3<f32>(0.36, 0.82, 1.0); }
            else if ((i % 4u) == 2u) { hot = vec3<f32>(0.82, 0.46, 1.0); }
            else if ((i % 4u) == 3u) { hot = vec3<f32>(0.42, 1.0, 0.72); }
            hot = mix(vec3<f32>(1.0, 0.92, 0.76), hot, select(0.58, 0.90, comet));
            // Tête blanche, queue franchement colorée.
            let trail_color = mix(hot, vec3<f32>(1.0, 0.98, 0.92), exp(-t * 18.0));
            out.additive += trail_color * (profile + head_glow) * intensity;
            continue;
        }

        let center_dir = m.head.xyz;
        let angular = max(m.head.w, 0.00015);
        let delta = ray - center_dir;
        let d = length(delta);
        let star = kind < -4.5;
        let comet = !star && kind < -1.5 && (kind > -2.5 || kind < -3.5);
        if (star && d < angular * 5.0) {
            let rr = d / angular;
            let core = 1.0 - smoothstep(0.28, 0.92, rr);
            let corona = exp(-rr * rr * 0.72) * 0.22;
            let ref_axis = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(center_dir.y) > 0.85);
            let right = normalize(cross(ref_axis, center_dir));
            let up = normalize(cross(center_dir, right));
            let q = vec2<f32>(dot(delta, right), dot(delta, up)) / angular;
            let spikes = exp(-abs(q.x) * 14.0) * exp(-abs(q.y) * 1.7)
                         + exp(-abs(q.y) * 14.0) * exp(-abs(q.x) * 1.7);
            let tint = mix(m.base.rgb, vec3<f32>(1.0, 0.97, 0.90), core * 0.72);
            out.additive += tint * (core * 1.55 + corona + spikes * 0.10);
            continue;
        }
        if (comet) {
            let span = m.tail.xyz - center_dir;
            let along = clamp(dot(delta, span) / max(dot(span, span), 1e-7), 0.0, 1.0);
            let near = normalize(mix(center_dir, m.tail.xyz, along));
            let tail_w = angular * mix(0.38, 1.15, along);
            let td = length(ray - near);
            if (td < tail_w * 3.0 || d < angular * 4.0) {
                let plume = exp(-td * td / max(tail_w * tail_w, 1e-9)) * pow(1.0 - along, 0.7);
                let coma = exp(-d * d / max(angular * angular * 4.5, 1e-9));
                out.additive += mix(m.base.rgb * 0.78, vec3<f32>(0.98), 1.0 - along)
                              * (plume * 0.24 + coma * 0.76);
            }
        }

        if (d < angular * 1.25) {
            let ref_axis = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(center_dir.y) > 0.85);
            let right = normalize(cross(ref_axis, center_dir));
            let up = normalize(cross(center_dir, right));
            let q = vec2<f32>(dot(delta, right), dot(delta, up)) / angular;
            let angle = atan2(q.y, q.x);
            let irregular = select(1.0 + 0.10 * sin(angle * 5.0 + m.tail.w), 1.0, comet);
            let rr = length(q) / irregular;
            if (rr < 1.0) {
                let z = sqrt(max(1.0 - rr * rr, 0.0));
                let normal = normalize(right * q.x + up * q.y - center_dir * z);
                let light_dir = normalize(right * 0.62 + up * 0.24 - center_dir * 0.75);
                let lit = max(dot(normal, light_dir), 0.0);
                let crater = 0.84 + 0.16 * sin(q.x * 17.0 + m.tail.w) * sin(q.y * 13.0 - m.tail.w);
                let body = select(m.base.rgb * (0.12 + 0.82 * lit) * crater + vec3<f32>(0.15, 0.10, 0.06) * (1.0 - z),
                                  mix(m.base.rgb, vec3<f32>(1.0), 0.68) * (0.70 + 0.38 * z), comet);
                let body_alpha = 1.0 - smoothstep(0.90, 1.0, rr);
                out.surface = mix(out.surface, body, body_alpha);
                out.alpha = max(out.alpha, body_alpha * select(0.82, 1.0, kind > -2.5));
            }
        }
    }
    return out;
}

// Presque vu par la tranche depuis la caméra d'accueil : la légère
// inclinaison garde une face supérieure lisible sans produire un anneau.
const BH_RS: f32 = 67000.0;
const BH_AXIS: vec3<f32> = vec3<f32>(0.101, 0.984, 0.147);
fn bh_omega(r_rs: f32) -> f32 {
    // ^1.5 sans pow : arithmétique pure (pas d'intrinsèque suspect)
    let a = r_rs + 0.32;
    return 1.7 / (a * sqrt(a));
}

/// Trois amas de plasma orbitaux — le pouls ANIMÉ du disque (aucun FBM,
/// coût négligeable, vitesses képlériennes différentes : jamais figé).
fn bh_hotspots(ang: f32, r_rs: f32, time: f32) -> f32 {
    // variables UNROLLED : un let par amas, aucune réassignation
    let r1 = 3.12 + 0.10 * sin(time * 0.05);
    let p1 = ang - (time * bh_omega(r1) * 0.85 + 0.7);
    let da1 = atan2(sin(p1), cos(p1));
    let dr1 = r_rs - r1;
    let g1 = exp(-(da1 * da1) * 2.381) * exp(-(dr1 * dr1) * 3.333);
    let r2 = 3.90 + 0.12 * sin(time * 0.037 + 2.1);
    let p2 = ang - (time * bh_omega(r2) * 0.85 + 2.4);
    let da2 = atan2(sin(p2), cos(p2));
    let dr2 = r_rs - r2;
    let g2 = exp(-(da2 * da2) * 1.111) * exp(-(dr2 * dr2) * 2.222);
    let r3 = 4.80 + 0.09 * sin(time * 0.026 + 4.4);
    let p3 = ang - (time * bh_omega(r3) * 0.85 + 4.6);
    let da3 = atan2(sin(p3), cos(p3));
    let dr3 = r_rs - r3;
    let g3 = exp(-(da3 * da3) * 0.714) * exp(-(dr3 * dr3) * 1.667);
    return 1.15 * g1 + 0.82 * g2 + 0.58 * g3;
}

/// Évalue le plasma du disque d'accrétion à un point `p_world` (sans seuil dur).
fn bh_plasma(p_world: vec3<f32>, cam: vec3<f32>, time: f32, boost: f32) -> vec3<f32> {
    let n = normalize(BH_AXIS);
    let r = length(p_world);
    let r_rs = r / BH_RS;
    if (r_rs < 2.55 || r_rs > 6.8) { return vec3<f32>(0.0); }

    let radial_env = smoothstep(2.55, 2.92, r_rs) * (1.0 - smoothstep(4.25, 6.8, r_rs));
    if (radial_env <= 0.001) { return vec3<f32>(0.0); }

    let u = normalize(cross(n, vec3<f32>(0.2, 0.1, 0.97)));
    let v = cross(n, u);
    let x = dot(p_world, u);
    let y = dot(p_world, v);
    let ang = atan2(y, x);

    // Rotation képlérienne différentielle + bras spiraux traînants
    let omega = bh_omega(r_rs);
    let phase = ang - time * omega;
    let q = vec3<f32>(cos(phase), sin(phase), r_rs * 0.48);
    let drift = vec3<f32>(0.0, 0.0, time * 0.18);

    let flow = gu_fbm(q * vec3<f32>(3.0, 3.0, 2.2) + drift, 2u);
    let spiral = 0.5 + 0.5 * cos(phase * 3.0 - r_rs * 5.4 + flow * 1.8);
    let rings = 0.78 + 0.22 * sin(r_rs * 12.0 - time * 0.72 + flow * 2.2);
    let density = (0.38 + 0.62 * smoothstep(0.40, 0.82, flow))
                * (0.72 + 0.28 * spiral) * rings;
    let x01 = clamp((r_rs - 2.6) / 4.8, 0.0, 1.0);
    let hotp = bh_hotspots(ang, r_rs, time); // ≠ `hot` (couleur blanc-chaud) — redéclaration interdite
    let heat = clamp(1.0 - x01 + 0.24 * hotp, 0.0, 1.20);

    // Gradient thermique réaliste : blanc-or interne → ambre → rouge profond
    let cool = vec3<f32>(0.78, 0.22, 0.05);
    let warm = vec3<f32>(1.0, 0.58, 0.18);
    let hot  = vec3<f32>(1.0, 0.94, 0.82);
    var tint = mix(cool, warm, smoothstep(0.0, 0.55, heat));
    tint = mix(tint, hot, smoothstep(0.55, 1.0, heat) * (0.5 + 0.5 * density));

    // Beaming Doppler discret : il anime l'énergie sans repeindre une moitié
    // du disque en bleu/blanc et l'autre en orange.
    let vel = normalize(cross(n, p_world + n * 1e-3));
    let to_cam = normalize(cam - p_world);
    let beta = dot(vel, to_cam) * 0.16;
    let doppler = clamp(1.0 / (1.0 - beta), 0.86, 1.16);

    let grav_shift = sqrt(max(1.0 - 1.5 / max(r_rs, 1.6), 0.1));
    let emit = (0.12 + 0.92 * (density + 0.12 * hotp * radial_env)) * radial_env * (0.48 + 0.72 * heat) * boost;
    return tint * emit * doppler * grav_shift * 0.30;
}

struct BHOut {
    rgb: vec3<f32>,
    bg_trans: f32,
    star_att: f32,
    captured: bool,
};

fn black_hole(cam: vec3<f32>, out_ray: ptr<function, vec3<f32>>) -> BHOut {
    var res: BHOut;
    res.rgb = vec3<f32>(0.0);
    res.bg_trans = 1.0;
    res.star_att = 1.0;
    res.captured = false;

    let dir = *out_ray;
    let to_c = -cam;
    let t_close = dot(to_c, dir);
    if (t_close <= 0.0) {
        return res;
    }

    // Atténuation en zoom : view_scale = log10(distance caméra-cible).
    // En vue atlas (~6.2) le trou noir garde toute sa splendeur ; dès qu'on
    // zoome (view_scale < ~5.5), son disque/lentille lointain ne doit plus
    // traverser l'écran (il passe à ~4% de luminosité, le bloom sature sinon).
    let bh_dim = 1.0 - smoothstep(5.75, 6.05, G.view_scale);
    let bh_keep = mix(1.0, 0.04, bh_dim);

    let p_close = cam + dir * t_close;
    let b = length(p_close);
    let d = b / BH_RS;
    // Outside the lens/disc support every contribution is negligible.
    // Most background pixels never need the expensive plasma/ring math.
    if (d >= 11.0) { return res; }
    let b_sh = 2.598;

    res.captured = d < b_sh * 0.99;
    let shadow_edge = smoothstep(b_sh * 0.96, b_sh * 1.05, d);
    res.bg_trans = shadow_edge;

    // Lentille gravitationnelle lisse (atténue les étoiles dans la zone de cisaillement
    // extrême pour éviter les artefacts de grille en pointillés)
    let dev = clamp(1.75 * BH_RS / max(b, 1.8 * BH_RS), 0.0, 1.65) * 0.42 * (1.0 - smoothstep(8.0, 11.0, d)) * (1.0 - 0.75 * bh_dim);
    if (b > 1.0 && d < 11.0) {
        let radial = normalize(p_close);
        *out_ray = normalize(dir - radial * dev);
    }
    // Dans la zone de lentille (d < 11), les étoiles de fond déviées forment
    // des caustiques en traînées lumineuses artificielles : on les atténue
    // fortement, sauf très près de l'ombre où l'anneau d'Einstein est joli.
    res.star_att = smoothstep(b_sh * 1.05, b_sh * 1.55, d) * (0.22 + 0.78 * smoothstep(5.5, 10.0, d));

    // Anneau photonique fin + halo gravitationnel
    let rp = d - 2.63;
    let axis = normalize(BH_AXIS);
    let vel = normalize(cross(axis, p_close) + vec3<f32>(1e-6));
    let to_cam = normalize(cam - p_close);
    let beaming = clamp(1.0 / (1.0 - 0.18 * dot(vel, to_cam)), 0.82, 1.22);
    let ring_core = exp(-rp * rp / 0.0028) * 0.76;
    let ring_halo = exp(-rp * rp / 0.020) * 0.065;
    let axis_screen_raw = axis - dir * dot(axis, dir);
    let axis_screen = normalize(axis_screen_raw + vec3<f32>(1e-6));
    let polar = abs(dot(normalize(p_close + vec3<f32>(1e-6)), axis_screen));
    let arc_bias = 0.52 + 0.72 * pow(polar, 1.7);
    let lens_arc = exp(-((d - 3.01) * (d - 3.01)) / 0.075) * pow(polar, 3.4) * 0.18;
    let ring = ((ring_core + ring_halo) * arc_bias + lens_arc) * beaming
             * smoothstep(b_sh * 0.92, b_sh * 0.99, d);
    // Le Doppler module la luminosité, pas la couleur : une palette chaude
    // continue supprime la coupure blanc/orange qui partageait l'anneau en deux.
    let ring_col = vec3<f32>(1.0, 0.66, 0.34);

    var plasma = vec3<f32>(0.0);

    // 1) Disque équatorial direct
    if (d < 10.0) {
        let denom = dot(dir, axis);
        if (abs(denom) > 1e-4) {
            let t_hit = dot(-cam, axis) / denom;
            if (t_hit > 0.0) {
                let hit_p = cam + dir * t_hit;
                let near_side = t_hit <= t_close || d > b_sh * 1.03;
                if (near_side) {
                    plasma += bh_plasma(hit_p, cam, G.time, 1.18);
                }
            }
        }
    }

    // 2) Arcs gravitationnels supérieurs & inférieurs (lumière de la face cachée
    //    courbée autour de l'ombre du trou noir — effet Gargantua)
    if (d > b_sh * 0.97 && d < 5.6 && b > 1.0) {
        let radial = normalize(p_close);
        let bend = clamp(3.1 * BH_RS / max(b, 2.3 * BH_RS), 0.0, 2.2);
        let bent_dir = normalize(dir - radial * bend);
        let denom_b = dot(bent_dir, axis);
        if (abs(denom_b) > 1e-4) {
            let t_bent = dot(-cam, axis) / denom_b;
            if (t_bent > t_close * 0.6) {
                let hit_b = cam + bent_dir * t_bent;
                let warp_env = smoothstep(b_sh * 0.98, b_sh * 1.06, d) * (1.0 - smoothstep(3.0, 4.55, d));
                plasma += bh_plasma(hit_b, cam, G.time, 0.36) * warp_env;
            }
        }
    }

    res.rgb = (ring_col * ring * 0.68 + plasma) * bh_keep;
    res.star_att = mix(res.star_att, 1.0, bh_dim);
    return res;
}

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(p[vi], 0.0, 1.0);
}

struct FragOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs(@builtin(position) frag: vec4<f32>) -> FragOut {
    let uv = frag.xy / G.resolution;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let a = G.inv_view_proj * vec4<f32>(ndc, 0.0, 1.0);
    let b = G.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    let dir0 = normalize((b.xyz / b.w) - (a.xyz / a.w));
    let cam = G.cam_pos.xyz;

    var ray = dir0;
    let bh_hidden = G.focus.w > 0.5 && length(G.focus_geo.xyz) > G.focus_geo.w * 0.9;
    var bh = BHOut(vec3<f32>(0.0), 1.0, 1.0, false);
    if (!bh_hidden) { bh = black_hole(cam, &ray); }
    let sample_ray = select(ray, dir0, bh_hidden);

    // Voie lactée extrêmement discrète : le vide doit rester noir.
    let lat = dot(sample_ray, normalize(vec3<f32>(0.35, 0.82, 0.45)));
    let band = exp(-lat * lat / 0.012);
    // Un unique FBM remplace les deux champs plein écran : fond plus noir et
    // marge GPU récupérée pour les objets 3D.
    let neb_octaves = select(1u, 2u, G.quality >= 2.0);
    let w = gu_fbm(sample_ray * 3.2 + vec3<f32>(3.7, 1.2, 5.4), neb_octaves);
    let dust_lane = smoothstep(0.42, 0.76, w);
    let cloud = smoothstep(0.58, 0.84, w) * exp(-lat * lat / 0.055);

    // Isolation applies to data objects, not to the celestial sky.
    // Keep the decorative stars and reduce only the diffuse Milky Way.
    let focus_on = G.focus.w > 0.5;
    let focus_dim = select(1.0, 0.85, focus_on);
    let nebula_dim = select(1.0, 0.26, focus_on);

    var col = vec3<f32>(0.000008, 0.000010, 0.000018);
    let mw_tint = mix(vec3<f32>(0.004, 0.009, 0.020), vec3<f32>(0.016, 0.010, 0.020), w);
    col += mw_tint * band * dust_lane * 0.11 * nebula_dim;
    col += vec3<f32>(0.006, 0.010, 0.018) * cloud * 0.18 * nebula_dim;

    // Étoiles de fond : 3 échelles nettes
    let q = G.density;
    let star_att = select(bh.star_att, 1.0, bh_hidden);
    col += bg_stars(sample_ray, 46.0, 0.014 * q, 1.05, 0.15, 0.38) * star_att * focus_dim;
    col += bg_stars(sample_ray, 130.0, 0.018 * q, 1.18, 0.55, 0.46) * star_att * focus_dim;
    col += bg_stars(sample_ray, 260.0, 0.016 * q, 0.92, 0.70, 0.30) * star_att * focus_dim;

    // Météores : visibles en vue générale (view_scale = log10(distance) ≈ 6),
    // éteints dès qu'on zoome (distance < ~10^5) ou en vue isolée.
    let meteor_fade = smoothstep(4.6, 5.4, G.view_scale) * select(1.0, 0.0, focus_on);

    var out_depth = 1.0;
    if (!bh_hidden) {
        col *= bh.bg_trans;
        col += bh.rgb;
        if (bh.captured) {
            let bh_clip = G.view_proj * vec4<f32>(-cam, 1.0);
            if (bh_clip.w > 0.01) {
                out_depth = clamp(bh_clip.z / bh_clip.w, 0.0001, 1.0);
            }
        }
    }

    if (meteor_fade > 0.001) {
        let celestial = celestial_pass(dir0);
        col = mix(col, celestial.surface, celestial.alpha * meteor_fade)
            + celestial.additive * meteor_fade;
    }

    // Dither only in the final LDR composite. Linear HDR noise becomes
    // conspicuous grain when tone mapped and gamma encoded.

    var out: FragOut;
    // Canal alpha = MASQUE D'OMBRE du trou noir (0 au centre de l'ombre) :
    // le composite final n'y ajoute PAS le bloom, garantissant une ombre
    // réellement noire même avec un disque d'accrétion très lumineux autour.
    out.color = vec4<f32>(col, bh.bg_trans);
    out.depth = out_depth;
    return out;
}
