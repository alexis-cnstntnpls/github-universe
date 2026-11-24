// GitHub Universe — connexions entre repositories (tuiles profondes) :
// liste de lignes additives très ténues, fondu avec la distance.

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

struct TileU {
    anchor: vec4<f32>,
    params: vec4<f32>,
};

// sommet de ligne : xyz = pos relative ancre, w = poids
@group(0) @binding(0) var<uniform> G: Globals;
@group(1) @binding(0) var<uniform> T: TileU;
@group(1) @binding(1) var<storage, read> verts: array<vec4<f32>>;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) w: f32,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let v = verts[vi];
    let world = T.anchor.xyz + v.xyz;
    var out: VOut;
    out.clip = G.view_proj * vec4<f32>(world, 1.0);
    out.w = v.w;
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    // bleu-violet très pâle, atténué
    let a = 0.10 * clamp(in.w, 0.0, 1.0);
    return vec4<f32>(vec3<f32>(0.45, 0.55, 0.95) * a, 1.0);
}
