// GitHub Universe — connexions entre repositories (tuiles profondes) et
// anneaux orbitaux du système planétaire sélectionné.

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
    params: vec4<f32>,
};

struct LinkVert {
    pos_w: vec4<f32>, // xyz = pos relative ancre, w = poids / alpha
    lmeta: vec4<u32>, // x = community_id + 1 (0 = mixte), y = 1 si anneau orbital
};

@group(0) @binding(0) var<uniform> G: Globals;
@group(1) @binding(0) var<uniform> T: TileU;
@group(1) @binding(1) var<storage, read> verts: array<LinkVert>;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) w: f32,
    @location(1) focus_fade: f32,
    @location(2) is_ring: f32,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let v = verts[vi];
    let world = T.anchor.xyz + v.pos_w.xyz;
    var out: VOut;
    out.clip = G.view_proj * vec4<f32>(world, 1.0);
    out.w = v.pos_w.w;
    out.is_ring = f32(v.lmeta.y);
    out.focus_fade = 1.0;

    if (G.focus.w > 0.5 && v.lmeta.y == 0u) {
        if (v.lmeta.x > 0u) {
            if (u32(G.focus.w) != v.lmeta.x) {
                out.focus_fade = 0.0;
            }
        } else {
            let world_abs = G.cam_pos.xyz + world;
            let fr = G.focus_geo.w;
            out.focus_fade = 1.0 - smoothstep(fr, fr * 1.08, length(world_abs - G.focus_geo.xyz));
        }
        if (out.focus_fade <= 0.02) {
            out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        }
    }
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    if (in.is_ring > 0.5) {
        let a = clamp(in.w, 0.0, 1.0) * 0.28;
        return vec4<f32>(vec3<f32>(0.55, 0.72, 1.0) * a, 1.0);
    }
    let a = 0.055 * clamp(in.w, 0.0, 1.0) * in.focus_fade;
    return vec4<f32>(vec3<f32>(0.42, 0.58, 0.96) * a, 1.0);
}
