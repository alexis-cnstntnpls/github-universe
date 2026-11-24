// GitHub Universe — étoiles instanciées (billboards) + halos.
// Rendu additif HDR avec cœur stellaire net, couronne colorée, pics de
// diffraction sur les astres résolus et événements GitHub réels (SUPERNOVA,
// COMET, PULSING).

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

struct TileU {
    anchor: vec4<f32>,
    params: vec4<f32>,
};

struct StarInst {
    pos_size: vec4<f32>,
    color: u32,
    pulse: f32,
    intensity: f32,
    flags: u32,
    lang: u32,
    stars_log: u32,
    community: u32,
};

@group(0) @binding(0) var<uniform> G: Globals;
@group(0) @binding(1) var<storage, read> filter_langs: array<u32>;
@group(1) @binding(0) var<uniform> T: TileU;
@group(1) @binding(1) var<storage, read> inst: array<StarInst>;

const FLAG_SUPERNOVA = 1u;
const FLAG_COMET = 2u;
const FLAG_PULSING = 4u;
const FLAG_HALO = 8u;
const FLAG_HUB = 16u;
const FLAG_SAMPLED = 64u;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) misc: vec4<f32>,  // x = intensity, y = pulse, z = flags, w = mode
    @location(3) extra: vec4<f32>, // x = base_px, y = sprite_px, z = focus_fade, w = _
};

fn vertex_common(vi: u32, ii: u32, mode: f32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    let s = inst[ii];

    let world = T.anchor.xyz + s.pos_size.xyz;
    let clip = G.view_proj * vec4<f32>(world, 1.0);

    var out0: VOut;
    if (clip.w <= 0.01) {
        out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out0.uv = c;
        out0.color = vec4<f32>(0.0);
        out0.misc = vec4<f32>(0.0);
        out0.extra = vec4<f32>(0.0);
        return out0;
    }

    let focus_on = G.focus.w > 0.5;
    if (focus_on && u32(G.focus.w) - 1u != s.community) {
        out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out0.uv = c;
        out0.color = vec4<f32>(0.0);
        out0.misc = vec4<f32>(0.0);
        out0.extra = vec4<f32>(0.0);
        return out0;
    }

    var filtered = false;
    if (G.filter_count > 0u) {
        var ok = false;
        for (var i = 0u; i < G.filter_count && i < 64u; i++) {
            if (filter_langs[i] == s.lang) { ok = true; break; }
        }
        filtered = !ok;
    }
    if (s.stars_log < u32(G.min_stars_log)) { filtered = true; }
    if (filtered) {
        out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out0.uv = c;
        out0.color = vec4<f32>(0.0);
        out0.misc = vec4<f32>(0.0);
        out0.extra = vec4<f32>(0.0);
        return out0;
    }

    var size_world = s.pos_size.w * G.star_scale;
    if ((s.flags & FLAG_PULSING) != 0u) {
        size_world *= 1.0 + 0.18 * sin(G.time * 2.2 + s.pulse * 6.2831);
    }

    let w = clip.w;
    var base_px = clamp(size_world * G.proj_scale / w, 1.1, 46.0);
    if (focus_on) {
        base_px = clamp(base_px * 2.5, 1.2, 64.0);
    }

    if ((s.flags & FLAG_SAMPLED) != 0u) {
        let lod_out = 1.0 - smoothstep(0.30, 0.95, T.params.x);
        if (lod_out <= 0.02 || mode > 0.5) {
            out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
            out0.uv = c;
            out0.color = vec4<f32>(0.0);
            out0.misc = vec4<f32>(0.0);
            out0.extra = vec4<f32>(0.0);
            return out0;
        }
        var out_s: VOut;
        let sp = max(base_px * 1.55 * lod_out, 1.1);
        let ndc_s = c * (sp / G.resolution) * 2.0;
        out_s.clip = vec4<f32>(clip.xy + ndc_s * w, clip.zw);
        out_s.uv = c;
        out_s.color = gu_unpack_rgba(s.color);
        out_s.misc = vec4<f32>(s.intensity * (0.55 * lod_out + 0.45) * select(1.0, 1.3, focus_on), s.pulse, bitcast<f32>(s.flags), mode);
        out_s.extra = vec4<f32>(base_px, sp, 1.0, 0.0);
        return out_s;
    }

    var sprite_px = max(base_px * 1.55, 2.0);
    if (mode > 0.5) {
        sprite_px = mix(base_px * 1.8, base_px * 2.9, smoothstep(1.5, 6.0, base_px));
        if ((s.flags & FLAG_HALO) == 0u && base_px < 2.0) {
            sprite_px = 0.0;
        }
    }
    var out: VOut;
    if (sprite_px <= 0.0) {
        out.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
    } else {
        let ndc_off = c * (sprite_px / G.resolution) * 2.0;
        out.clip = vec4<f32>(clip.xy + ndc_off * w, clip.zw);
    }
    out.uv = c;
    out.color = gu_unpack_rgba(s.color);
    out.misc = vec4<f32>(s.intensity * select(1.0, 1.32, focus_on), s.pulse, bitcast<f32>(s.flags), mode);
    out.extra = vec4<f32>(base_px, sprite_px, 1.0, 0.0);
    return out;
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    return vertex_common(vi, ii, 0.0);
}

@vertex
fn vs_halo(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    return vertex_common(vi, ii, 1.0);
}

// COMMON_HASH

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.uv, in.uv);
    if (r2 > 1.0) { discard; }
    let r = sqrt(r2);
    let edge = 1.0 - smoothstep(0.80, 0.98, r);
    let flags = bitcast<u32>(in.misc.z);
    let mode = in.misc.w;
    let intensity = in.misc.x;
    let pulse = in.misc.y;
    let time = G.time;
    let base_px = in.extra.x;

    let rgb = clamp(in.color.rgb * 1.18 + vec3<f32>(0.02, 0.02, 0.05), vec3<f32>(0.0), vec3<f32>(1.0));

    if (mode < 0.5) {
        let crisp = 1.0 - smoothstep(0.72, 0.98, r);
        let limb = (1.0 - smoothstep(0.24, 0.98, r)) * 1.08;
        let core = mix(crisp, limb, smoothstep(2.6, 7.0, base_px));
        let glow = exp(-r2 * 9.0) * 0.10;

        // Étoile résolue à l'écran (base_px > ~7) : véritable surface stellaire
        // procédurale — granulation (cellules de convection), taches sombres,
        // limb darkening physique I ∝ z^0.55, rotation lente de la surface.
        // Évite la « grosse boule lumineuse floue » des halos artificiels.
        let surf_gate = smoothstep(6.0, 14.0, base_px);
        var core_surf = core;
        if (surf_gate > 0.001) {
            let z = sqrt(max(0.0, 1.0 - r2));
            var p3 = vec3<f32>(in.uv.x, in.uv.y, z);
            let ang = time * 0.06 + pulse * 6.2831;
            let ca = cos(ang);
            let sa = sin(ang);
            p3 = vec3<f32>(p3.x * ca - p3.z * sa, p3.y, p3.x * sa + p3.z * ca);
            let gran = gu_fbm(p3 * 7.0, 3u);
            let spots = gu_fbm(p3 * 2.2 + vec3<f32>(13.7), 2u);
            let spot_mask = smoothstep(0.60, 0.80, spots);
            let surf = (0.40 + 1.10 * gran) * (1.0 - 0.55 * spot_mask);
            let limb_phys = 0.32 + 0.68 * pow(z, 0.55);
            core_surf = mix(core, surf * limb_phys, surf_gate);
        }
        let glow_s = glow * mix(1.0, 0.35, surf_gate);

        let spike_gate = smoothstep(3.0, 7.5, base_px);
        let ax = abs(in.uv.x);
        let ay = abs(in.uv.y);
        let spike_v = pow(max(0.0, 1.0 - ay), 20.0) * exp(-ax * 8.0);
        let spike_h = pow(max(0.0, 1.0 - ax), 20.0) * exp(-ay * 8.0);

        let tw = 0.88 + 0.08 * sin(time * 3.1 + pulse * 21.0) + 0.04 * sin(time * 0.9 + pulse * 4.0);

        var ring = 0.0;
        var tint = rgb;
        if ((flags & FLAG_SUPERNOVA) != 0u) {
            let rr = fract(time * 0.22 + pulse);
            ring = exp(-abs(r - rr * 0.92) * 18.0) * (1.0 - rr) * 1.8;
            tint = mix(rgb, vec3<f32>(0.76, 0.88, 1.0), 0.55);
        }
        var tail = 0.0;
        if ((flags & FLAG_COMET) != 0u) {
            let fn_ = 0.72 + 0.28 * sin(time * 5.5 + pulse * 9.0);
            let wave = 1.0 + 0.45 * sin(in.uv.x * 8.0 - time * 4.5 + pulse * 3.0);
            tail = exp(-max(0.0, in.uv.x) * 3.4) * exp(-abs(in.uv.y * (1.0 + in.uv.x)) * 10.0)
                 * 1.2 * fn_ * mix(1.0, wave, max(0.0, in.uv.x));
        }

        let shape = core_surf * (1.12 + 0.22 * tw) + glow_s + (spike_v + spike_h) * 0.18 * spike_gate * tw + ring + tail;
        let hotspot = exp(-r2 * 5.8);
        let white = (0.22 * core_surf * tw + 0.34 * hotspot) * mix(1.0, 1.15, surf_gate);
        let lum = min(shape * intensity * edge * in.extra.z, 5.2);
        let col = mix(tint, vec3<f32>(1.0, 0.98, 0.95), white * 0.58);
        return vec4<f32>(col * lum, 1.0);
    } else {
        let halo_gate = smoothstep(2.0, 6.5, base_px);
        let corona = exp(-r2 * 4.2) * 0.045 * halo_gate;
        let inner = exp(-r2 * 20.0) * 0.07 * halo_gate;
        let lum = min((corona + inner) * intensity * edge * in.extra.z, 4.0);
        return vec4<f32>(rgb * lum, 1.0);
    }
}
