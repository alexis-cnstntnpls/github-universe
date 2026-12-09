// GitHub Universe — systèmes planétaires autour d'une étoile sélectionnée.
// Chaque planète matérialise une RELATION RÉELLE du repository (liens de la
// base). Les orbites sont animées sur GPU ; chaque planète TOURNE sur elle-même.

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
    view_scale: f32,
};

@group(0) @binding(0) var<uniform> G: Globals;

/// Uniform du système : étoile hôte + base caméra (repère monde).
struct Sys {
    center: vec4<f32>,  // xyz = position cam-relative de l'étoile, w = rayon étoile
    right: vec4<f32>,   // base caméra en repère monde (right = quat*X)
    up: vec4<f32>,      // up = quat*Y
    fwd: vec4<f32>,     // fwd = quat*(-Z) (regard vers la scène)
    params: vec4<f32>,  // x = fondu, y = nb relations, z = activité, w = pulsation
    host: vec4<f32>,    // rgb = couleur de langage du repo, w = seed stable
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
    @location(0) billy: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) ppos: vec3<f32>,
    @location(3) pmisc: vec4<f32>, // x = seed, y = fade, z = spin, w = rayon monde
    @location(4) axis: vec3<f32>,
};

struct FragOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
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
    // L'étoile hôte est une instance locale dédiée. Elle reste au centre du
    // système même si l'étoile de la carte galactique continue son orbite.
    if (ii == 0u) {
        let pos = SYS.center.xyz;
        let clip = G.view_proj * vec4<f32>(pos, 1.0);
        let size_px = clamp(
            SYS.center.w * G.star_scale * G.proj_scale / max(clip.w, 0.05) * 0.72,
            4.0,
            min(G.resolution.y * 0.10, 36.0),
        );
        let ndc = c * (size_px / G.resolution) * 2.0 * clip.w;
        var host: VOut;
        host.clip = vec4<f32>(clip.xy + ndc, clip.zw);
        host.billy = c;
        host.color = SYS.host.rgb;
        host.ppos = pos;
        host.pmisc = vec4<f32>(-1.0, SYS.params.x, SYS.host.w, SYS.center.w);
        host.axis = vec3<f32>(0.0, 1.0, 0.0);
        if (clip.w <= 0.05) {
            host.clip = vec4<f32>(4.0e9, 4.0e9, 0.5, 1.0);
        }
        return host;
    }

    let p = planets[ii - 1u];

    let ang = p.v.w + p.misc.x * G.time;
    let off = (p.u.xyz * cos(ang) + p.v.xyz * sin(ang)) * p.u.w;
    let pos = SYS.center.xyz + off;

    let clip = G.view_proj * vec4<f32>(pos, 1.0);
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

    let size_px = clamp(p.misc.y * G.proj_scale / clip.w, 1.5, G.resolution.y * 1.4);
    let ndc = c * (size_px / G.resolution) * 2.0 * clip.w;
    let axis = normalize(cross(p.u.xyz, p.v.xyz) + planet_axis(p.misc.z) * 0.35);

    var out: VOut;
    out.clip = vec4<f32>(clip.xy + ndc, clip.zw);
    out.billy = c;
    out.color = gu_unpack_rgba(bitcast<u32>(p.misc.w)).rgb;
    out.ppos = pos;
    out.pmisc = vec4<f32>(p.misc.z, SYS.params.x, 0.16 + 0.14 * fract(p.misc.z * 0.53), p.misc.y);
    out.axis = axis;
    return out;
}

/// classe : 0 = tellurique, 1 = géante gazeuse, 2 = glace.
fn planet_class(seed: f32) -> u32 {
    return u32(fract(seed * 0.1031) * 3.0) % 3u;
}

fn spin_vector(n: vec3<f32>, axis: vec3<f32>, a: f32) -> vec3<f32> {
    let s = sin(a);
    let c = cos(a);
    return n * c + cross(axis, n) * s + axis * dot(axis, n) * (1.0 - c);
}

/// Retourne (tex, spec_gain, clouds)
fn planet_texture(p: vec3<f32>, seed: f32, cls: u32) -> vec3<f32> {
    if (cls == 1u) {
        // GÉANTE GAZEUSE : bandes zonales turbulentes + vortex
        let axis = planet_axis(seed);
        let lat = dot(p, axis);
        let lon = atan2(dot(p, cross(axis, vec3<f32>(0.3, 1.0, 0.1))), dot(p, cross(axis, vec3<f32>(1.0, 0.0, 0.2))));
        let band_wave = 4.0 + fract(seed * 0.37) * 5.0;
        let flow = gu_fbm(vec3<f32>(lon * 0.9, lat * 4.2, seed), 3u);
        let bands = 0.5 + 0.5 * sin(lat * (7.0 + band_wave) + flow * 3.1);
        let spot_c = normalize(axis * 1.8 + vec3<f32>(fract(seed * 0.71) * 2.0 - 1.0, 0.0, fract(seed * 0.33) * 2.0 - 1.0));
        let spot = smoothstep(0.86, 0.97, dot(p, spot_c));
        let tex = mix(bands, flow, 0.34) * (1.0 - spot * 0.42) * 0.88 + 0.18;
        return vec3<f32>(tex, 0.08, 0.0);
    } else if (cls == 2u) {
        // MONDE DE GLACE : calottes + crevasses cryo-tectoniques
        let axis = planet_axis(seed);
        let lat = dot(p, axis);
        let cap = smoothstep(0.52, 0.86, abs(lat));
        let cracks = 1.0 - abs(gu_fbm(p * 6.0 + vec3<f32>(seed * 0.11), 4u) * 2.0 - 1.0);
        let marbling = gu_fbm(p * 2.4 + vec3<f32>(seed), 3u) * 0.35;
        let tex = 0.62 + 0.34 * cracks * cracks - marbling * 0.22 + cap * 0.36;
        return vec3<f32>(tex, 0.58, 0.0);
    }
    // TELLURIQUE : continents + océans spéculaires + couverture nuageuse
    let q = p * (2.6 + 1.8 * fract(seed * 0.29)) + vec3<f32>(seed * 0.17, seed, seed * 0.05);
    let cont = gu_fbm(q, 4u);
    let ridge = 1.0 - abs(gu_fbm(q * 2.7 + vec3<f32>(seed * 0.03), 3u) * 2.0 - 1.0);
    let detail = gu_fbm(q * 8.0 + vec3<f32>(seed), 2u) * 0.22;
    let land = smoothstep(0.43, 0.52, cont);
    let tex = mix(0.20, 0.56 + ridge * 0.48, land) + detail * 0.3;
    let clouds = smoothstep(0.52, 0.78, gu_fbm(p * 3.4 + vec3<f32>(G.time * 0.02, seed * 0.41, 0.0), 3u));
    return vec3<f32>(tex, (1.0 - land) * 0.85, clouds);
}

@fragment
fn fs(in: VOut) -> FragOut {
    let bl = in.billy;
    let r2 = dot(bl, bl);
    if (r2 >= 1.0) { discard; }
    let z = sqrt(max(0.0, 1.0 - r2));

    // Normale de l'hémisphère visible : SYS.fwd pointe vers l'intérieur de la
    // scène (-Z_vue), donc la face tournée vers l'observateur (+Z_vue) est -SYS.fwd.
    let n = normalize(bl.x * SYS.right.xyz + bl.y * SYS.up.xyz - z * SYS.fwd.xyz);

    if (in.pmisc.x < 0.0) {
        let seed = in.pmisc.z;
        let sample_p = n * 8.5 + vec3<f32>(G.time * 0.028, seed * 11.7 + 1.3, seed * 5.9 - 2.4);
        let granulation = gu_fbm(sample_p, 3u);
        let cells = smoothstep(0.38, 0.78, granulation);
        let limb = pow(z, 0.38);
        let repo_color = max(in.color, vec3<f32>(0.055));
        let hot = mix(repo_color * 0.48, mix(repo_color, vec3<f32>(1.0), 0.58), 0.28 + cells * 0.55);
        let activity = clamp(SYS.params.z, 0.0, 1.5);
        let pulse = 0.96 + 0.04 * sin(G.time * (0.45 + SYS.params.w * 0.3) + seed * 37.0);
        let surface = hot * (0.58 + 0.42 * limb) * (0.88 + activity * 0.18) * pulse
                    + repo_color * (1.0 - z) * 0.12;
        let edge = 1.0 - smoothstep(0.965, 1.0, sqrt(r2));
        let surf_pos = in.ppos + n * in.pmisc.w;
        let surf_clip = G.view_proj * vec4<f32>(surf_pos, 1.0);
        var host: FragOut;
        host.color = vec4<f32>(surface * in.pmisc.y, edge * in.pmisc.y);
        host.depth = clamp(surf_clip.z / max(surf_clip.w, 1e-4), 0.0, 0.999999);
        return host;
    }

    // Occlusion par le cœur stellaire hôte
    let d_frag = max(length(in.ppos) - z * in.pmisc.w, 1e-3);
    let d_star = length(SYS.center.xyz);
    if (d_frag > d_star) {
        let sc = G.view_proj * vec4<f32>(SYS.center.xyz, 1.0);
        if (sc.w > 0.05) {
            let base_px = clamp(SYS.center.w * G.star_scale * G.proj_scale / sc.w, 1.0, 44.0);
            let nx = (sc.x / sc.w * 0.5 + 0.5) * G.resolution.x;
            let ny = (1.0 - (sc.y / sc.w * 0.5 + 0.5)) * G.resolution.y;
            let dd = length(in.clip.xy - vec2<f32>(nx, ny));
            if (dd < base_px * 1.15) { discard; }
        }
    }

    // Profondeur réelle du fragment sur la sphère (pour l'occlusion inter-planètes)
    let surf_pos = in.ppos + n * in.pmisc.w;
    let surf_clip = G.view_proj * vec4<f32>(surf_pos, 1.0);
    let frag_depth = clamp(surf_clip.z / max(surf_clip.w, 1e-4), 0.0, 0.999999);

    let L = normalize(SYS.center.xyz - in.ppos);
    let V = normalize(-in.ppos);
    let H = normalize(L + V);

    let sample_n = spin_vector(n, in.axis, G.time * in.pmisc.z);
    let cls = planet_class(in.pmisc.x);
    let tex = planet_texture(sample_n, in.pmisc.x, cls);

    var albedo = in.color;
    if (cls == 2u) {
        albedo = mix(in.color, vec3<f32>(0.80, 0.88, 0.98), 0.44);
    } else if (cls == 1u) {
        albedo = mix(albedo, vec3<f32>(0.96, 0.74, 0.42), 0.24);
    }
    let sep = fract(in.pmisc.x * 0.2193);
    albedo *= 0.76 + 0.42 * sep;

    let base = mix(albedo * tex.x, vec3<f32>(0.95, 0.97, 1.0), tex.z * 0.55);

    let ndl = dot(n, L);
    let diff = smoothstep(-0.08, 0.95, ndl);
    let limb = 0.38 + 0.62 * z;
    let day = pow(diff, 0.9) * limb;
    let ambient = 0.08;
    let spec = pow(clamp(dot(n, H), 0.0, 1.0), 48.0) * tex.y * limb * smoothstep(0.0, 0.25, ndl);

    // Diffusion atmosphérique Rayleigh / Fresnel sur le limbe
    let rim = pow(1.0 - z, 3.2) * (0.20 + 0.80 * diff) * 0.55;
    let atmo = mix(vec3<f32>(0.48, 0.74, 1.0), vec3<f32>(0.92, 0.70, 0.48), sep * 0.45);

    let edge = 1.0 - smoothstep(0.97, 1.0, sqrt(r2));
    var emit = base * (ambient + day * 1.65);
    emit += vec3<f32>(spec) * (0.5 + 0.6 * day) * (1.0 + tex.y * 0.8);
    emit += atmo * rim;
    emit *= in.pmisc.y;

    var out: FragOut;
    out.color = vec4<f32>(emit, edge * in.pmisc.y);
    out.depth = frag_depth;
    return out;
}
