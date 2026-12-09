// GitHub Universe — agrégats LOD : mini-nébuleuses lumineuses et structurées
// pour les nœuds lointains de l'octree.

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
    focus_geo: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    _pad3_0: f32,
    _pad3_1: f32,
    _pad3_2: f32,
    view_scale: f32,
};

struct TileU {
    anchor: vec4<f32>,
    params: vec4<f32>, // x = lod blend (0 = nœud agrégé, 1 = enfants résolus)
};

struct AggInst {
    centroid_size: vec4<f32>, // xyz = centroïde relatif ancre, w = rayon monde
    color: u32,
    activity: f32,
    count_log: f32,
    flags: u32,
    community: u32, // 0 = mixte, sinon community_id + 1
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

struct GalaxyInst {
    center_size: vec4<f32>, color: vec4<f32>, eu: vec4<f32>, ev: vec4<f32>, en: vec4<f32>, gmeta: vec4<f32>,
};

@group(0) @binding(0) var<uniform> G: Globals;
@group(1) @binding(0) var<uniform> T: TileU;
@group(1) @binding(1) var<storage, read> inst: array<AggInst>;
@group(2) @binding(1) var<storage, read> galaxies: array<GalaxyInst>;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) misc: vec4<f32>, // x = activity, y = count_log, z = lod blend, w = focus_fade
    @location(3) seed: f32,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    let a = inst[ii];
    var world = T.anchor.xyz + a.centroid_size.xyz;
    if (a.community > 0u && a.community <= 4096u) {
        let community = a.community - 1u;
        let gx = galaxies[community];
        if (u32(gx.gmeta.x) == a.community && gx.center_size.w > 0.0) {
            let local = world + G.cam_pos.xyz - gx.center_size.xyz;
            let x = dot(local, gx.eu.xyz);
            let y = dot(local, gx.ev.xyz);
            let z = dot(local, gx.en.xyz);
            let spin_dir = select(-1.0, 1.0, (community & 1u) == 0u);
            let angle = G.time * (0.035 + 0.030 * fract(f32(community) * 0.381966)) * spin_dir;
            let cs = cos(angle);
            let sn = sin(angle);
            world = gx.center_size.xyz
                + gx.eu.xyz * (x * cs - y * sn)
                + gx.ev.xyz * (x * sn + y * cs)
                + gx.en.xyz * z - G.cam_pos.xyz;
        }
    }
    let clip = G.view_proj * vec4<f32>(world, 1.0);
    let size_world = a.centroid_size.w * (0.36 + (1.0 - T.params.x) * 0.12);
    var out: VOut;
    if (clip.w <= 0.01 || (a.flags & 128u) != 0u) {
        out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out.uv = c;
        out.color = vec4<f32>(0.0);
        out.misc = vec4<f32>(0.0);
        out.seed = 0.0;
        return out;
    }
    let w = clip.w;
    var focus_fade = 1.0;
    if (G.focus.w > 0.5) {
        if (a.community > 0u) {
            if (u32(G.focus.w) != a.community) {
                focus_fade = 0.0;
            }
        } else {
            let world_abs = G.cam_pos.xyz + world;
            let fr = G.focus_geo.w;
            focus_fade = 1.0 - smoothstep(fr, fr * 1.08, length(world_abs - G.focus_geo.xyz));
        }
        if (focus_fade <= 0.02) {
            out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
            out.uv = c;
            out.color = vec4<f32>(0.0);
            out.misc = vec4<f32>(0.0);
            out.seed = 0.0;
            return out;
        }
    }
    // Les nœuds LOD doivent lire comme des amas lointains, jamais comme des
    // plaques blanches. Le plafond remonte seulement dans les vues proches.
    let atlas_cap = mix(520.0, 92.0, smoothstep(5.25, 5.90, G.view_scale));
    let size_px = clamp(size_world * G.proj_scale / w, 1.0, atlas_cap);
    // En vue isolée, les gros nœuds agrégés s'estompent : les vraies étoiles
    // remplacent le halo diffus (évite le « voile gris » derrière la galaxie).
    if (G.focus.w > 0.5 && size_px > 140.0) {
        focus_fade *= 1.0 - smoothstep(140.0, 420.0, size_px);
    }
    let ndc_off = c * (size_px / G.resolution) * 2.0;
    out.clip = vec4<f32>(clip.xy + ndc_off * w, clip.zw);
    out.uv = c;
    out.color = gu_unpack_rgba(a.color);
    out.misc = vec4<f32>(a.activity, a.count_log, T.params.x, focus_fade);
    out.seed = fract(sin(dot(a.centroid_size.xyz, vec3<f32>(12.9898, 78.233, 37.719))) * 43758.5453);
    return out;
}

// COMMON_HASH

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.uv, in.uv);
    if (r2 > 1.0) { discard; }
    let r = sqrt(r2);
    let edge = 1.0 - smoothstep(0.75, 0.98, r);
    // Texture nébuleuse légère pour casser l'aspect « tache uniforme »
    let wisp = 0.65 + 0.45 * gu_fbm(vec3<f32>(in.uv * 2.8, in.seed * 10.0), 2u);
    let profile = (exp(-r2 * 18.0) * 0.56 + exp(-r2 * 3.8) * 0.11 * wisp) * edge;
    let breathe = 1.0 + 0.05 * sin(G.time * 0.8 + in.misc.x * 12.0 + in.seed * 6.28);
    let lum = (0.018 + in.misc.y * 0.016) * (0.50 + 0.48 * in.misc.x) * breathe;
    let fade = mix(1.0, 0.0, smoothstep(0.30, 0.95, in.misc.z));
    let a = profile * lum * fade * in.misc.w * in.color.a;
    // Noyau plus chaud, jupe colorée par le langage
    let col = mix(in.color.rgb, vec3<f32>(1.0, 0.96, 0.90), exp(-r2 * 14.0) * 0.35);
    return vec4<f32>(min(col * a, vec3<f32>(8.0)), 1.0);
}
