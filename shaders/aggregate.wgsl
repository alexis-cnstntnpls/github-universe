// GitHub Universe — agrégats LOD : un sprite par nœud lointain de l'octree
// (ou par galaxie entière). La taille croît avec log(nombre de repos), la
// luminosité avec l'activité agrégée. Rendu additif doux.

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

struct TileU {
    anchor: vec4<f32>,
    params: vec4<f32>, // x = lod blend (0 = nœud agrégé, 1 = enfants résolus)
};

struct AggInst {
    centroid_size: vec4<f32>, // xyz = centroïde relatif ancre, w = rayon monde
    color: u32,
    activity: f32,
    count_log: f32, // log10(count+1)
    flags: u32,
};

@group(0) @binding(0) var<uniform> G: Globals;
@group(1) @binding(0) var<uniform> T: TileU;
@group(1) @binding(1) var<storage, read> inst: array<AggInst>;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) misc: vec4<f32>, // x = activity, y = count_log, z = lod blend
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    let a = inst[ii];
    let world = T.anchor.xyz + a.centroid_size.xyz;
    var clip = G.view_proj * vec4<f32>(world, 1.0);
    // taille du sprite : fraction compacte du rayon du nœud — un agrégat lointain
    // doit se lire comme une petite nébuleuse ponctuelle, pas comme un disque géant
    let size_world = a.centroid_size.w * (0.34 + (1.0 - T.params.x) * 0.12);
    var out: VOut;
    if (clip.w <= 0.01) {
        // nœud derrière la caméra : hors écran (évite les quads dégénérés)
        out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out.uv = c;
        out.color = vec4<f32>(0.0);
        out.misc = vec4<f32>(0.0);
        return out;
    }
    let w = clip.w;
    var focus_fade = 1.0;
    if (G.focus.w > 0.5) {
        // vue galaxie isolée : les agrégats du reste de l'univers disparaissent
        // (agrégats = couches décoratives sans identité : sphère géométrique)
        let world_abs = G.cam_pos.xyz + world;
        let fr = G.focus_geo.w;
        focus_fade = 1.0 - smoothstep(fr, fr * 1.08, length(world_abs - G.focus_geo.xyz));
        if (focus_fade <= 0.02) {
            out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
            out.uv = c;
            out.color = vec4<f32>(0.0);
            out.misc = vec4<f32>(0.0);
            return out;
        }
    }
    let size_px = clamp(size_world * G.proj_scale / w, 1.0, 2048.0);
    let ndc_off = c * (size_px / G.resolution) * 2.0;
    out.clip = vec4<f32>(clip.xy + ndc_off * w, clip.zw);
    out.uv = c;
    out.color = gu_unpack_rgba(a.color);
    out.misc = vec4<f32>(a.activity, a.count_log, T.params.x, focus_fade);
    return out;
}

// COMMON_HASH

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.uv, in.uv);
    if (r2 > 1.0) { discard; }
    let r = sqrt(r2);
    // fondu strict à 0 avant le bord du quad (sinon le gamma révèle le carré)
    let edge = 1.0 - smoothstep(0.80, 0.98, r);
    // profil radial : noyau dense (lisible) + jupe nébuleuse discrète
    let profile = (exp(-r2 * 26.0) * 1.0 + exp(-r2 * 3.2) * 0.10) * edge;
    // légère respiration selon l'activité
    let breathe = 1.0 + 0.06 * sin(G.time * 0.8 + in.misc.x * 12.0);
    // luminosité : log du nombre de repos + activité — volontairement feutrée
    let lum = (0.055 + in.misc.y * 0.045) * (0.5 + 0.6 * in.misc.x) * breathe;
    // fondu LOD : quand les enfants apparaissent, l'agrégat s'estompe
    let fade = mix(1.0, 0.0, smoothstep(0.35, 0.95, in.misc.z));
    let a = profile * lum * fade * in.misc.w * in.color.a;
        return vec4<f32>(min(in.color.rgb * a, vec3<f32>(32.0)), 1.0); // clamp anti-overflow f16
}
