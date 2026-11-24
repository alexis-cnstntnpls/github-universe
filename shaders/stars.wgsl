// GitHub Universe — étoiles instanciées (billboards) + halos.
// Chaque instance : position relative à l'ancre de tuile, taille monde,
// couleur RGBA8 (langage), phase de pulsation, intensité, drapeaux d'événements.
// Rendu additif sur cible HDR.
//
// Direction artistique : les étoiles doivent être des POINTS nets avec une
// teinte de langage saturée — pas des boules floues. Le halo est discret et ne
// s'affiche en grand que pour les étoiles effectivement résolues à l'écran.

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
    focus: vec4<f32>,    // xyz = centre de la galaxie isolée, w = COMMUNITY_ID (0 = off)
    focus_geo: vec4<f32>, // sphère de la vue isolée : xyz centre, w rayon (couches décoratives)
};

struct TileU {
    anchor: vec4<f32>,  // xyz = ancre relative caméra, w = demi-taille du nœud
    params: vec4<f32>,  // x = facteur LOD (0..1), y = mode (0 star, 1 halo)
};

struct StarInst {
    pos_size: vec4<f32>, // xyz = pos relative ancre, w = taille monde
    color: u32,          // RGBA8
    pulse: f32,
    intensity: f32,
    flags: u32,
    lang: u32,
    stars_log: u32,
    community: u32, // identité de galaxie RÉELLE du repo (vue isolée)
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
// point échantillon d'une tuile très peuplée : preview de forme de galaxie,
// s'estompe dès que les enfants du nœud sont résolus
const FLAG_SAMPLED = 64u;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) misc: vec4<f32>, // x = intensity, y = pulse, z = flags, w = mode
    @location(3) extra: vec4<f32>, // x = taille écran de base (px), y = taille du sprite (px)
};

fn vertex_common(vi: u32, ii: u32, mode: f32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    let s = inst[ii];

    let world = T.anchor.xyz + s.pos_size.xyz; // relatif caméra
    let clip = G.view_proj * vec4<f32>(world, 1.0);

    // étoile derrière la caméra : hors écran (évite les quads dégénérés)
    var out0: VOut;
    if (clip.w <= 0.01) {
        out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out0.uv = c;
        out0.color = vec4<f32>(0.0);
        out0.misc = vec4<f32>(0.0);
        out0.extra = vec4<f32>(0.0);
        return out0;
    }

    // VUE GALAXIE ISOLÉE — PAR IDENTITÉ EXACTE (audit P0 navigation) :
    // focus.w = COMMUNITY_ID + 1 (les ids commencent à 0 : python = 0 ;
    // w = 0 reste « inactif »). Une étoile est rendue si et seulement si son
    // community_id RÉEL correspond. Aucune sphère géométrique : les étoiles
    // périphériques de la même communauté restent visibles, celles d'une
    // galaxie voisine disparaissent même si leurs positions se croisent.
    var focus_fade = 1.0;
    let focus_on = G.focus.w > 0.5;
    if (focus_on && u32(G.focus.w) - 1u != s.community) {
        out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
        out0.uv = c;
        out0.color = vec4<f32>(0.0);
        out0.misc = vec4<f32>(0.0);
        out0.extra = vec4<f32>(0.0);
        return out0;
    }

    // filtres (langage / popularité) : sprite envoyé hors écran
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

    // taille monde → pixels (approximation perspective)
    var size_world = s.pos_size.w * G.star_scale;
    // pulsation : gonflement subtil pour les étoiles actives
    if ((s.flags & FLAG_PULSING) != 0u) {
        size_world *= 1.0 + 0.20 * sin(G.time * 2.1 + s.pulse * 6.2831);
    }

    let w = clip.w;
    // taille de base du cœur (px) — clamp min 1px pour garder des points visibles
    var base_px = clamp(size_world * G.proj_scale / w, 1.0, 44.0);
    if (focus_on) {
        // SURBRILLANCE vue isolée : les étoiles de la galaxie visitée sont
        // ×2.6 plus grandes — des points minuscules deviennent des astres
        // lisibles (le clamp monte à 64 px pour l'étoile phare).
        base_px = clamp(base_px * mix(1.0, 2.6, focus_fade), 1.0, 64.0);
    }
    // échantillon : fondu LOD (les tuiles enfants remplacent progressivement le nuage)
    if ((s.flags & FLAG_SAMPLED) != 0u) {
        let lod_out = 1.0 - smoothstep(0.35, 0.95, T.params.x);
        if (lod_out <= 0.02) {
            out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
            out0.uv = c;
            out0.color = vec4<f32>(0.0);
            out0.misc = vec4<f32>(0.0);
            out0.extra = vec4<f32>(0.0);
            return out0;
        }
        // en mode halo : pas de halo pour les échantillons
        if (mode > 0.5) {
            out0.clip = vec4<f32>(4.0e9, 4.0e9, 0.0, 1.0);
            out0.uv = c;
            out0.color = vec4<f32>(0.0);
            out0.misc = vec4<f32>(0.0);
            out0.extra = vec4<f32>(0.0);
            return out0;
        }
        var out_s: VOut;
        let sp = max(base_px * 1.6 * lod_out, 1.0);
        let ndc_s = c * (sp / G.resolution) * 2.0;
        out_s.clip = vec4<f32>(clip.xy + ndc_s * w, clip.zw);
        out_s.uv = c;
        out_s.color = gu_unpack_rgba(s.color);
        out_s.misc = vec4<f32>(s.intensity * (0.55 * lod_out + 0.45) * mix(1.0, 1.35, focus_fade), s.pulse, bitcast<f32>(s.flags), mode);
        out_s.extra = vec4<f32>(base_px, sp, focus_fade, 0.0);
        return out_s;
    }
    // taille du sprite : cœur serré ; halo = x2.2 une fois l'étoile résolue
    var sprite_px = max(base_px * 1.45, 1.8);
    if (mode > 0.5) {
        sprite_px = mix(base_px * 1.6, base_px * 2.5, smoothstep(1.5, 6.0, base_px));
        // pas de halo géant pour les objets sub-pixel
        if ((s.flags & FLAG_HALO) == 0u && base_px < 2.0) {
            sprite_px = 0.0; // halo désactivé : point net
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
    out.misc = vec4<f32>(s.intensity * mix(1.0, 1.35, focus_fade), s.pulse, bitcast<f32>(s.flags), mode);
    out.extra = vec4<f32>(base_px, sprite_px, focus_fade, 0.0);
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
    let edge = 1.0 - smoothstep(0.82, 0.98, r); // fondu strict au bord du billboard
    let flags = bitcast<u32>(in.misc.z);
    let mode = in.misc.w;
    let intensity = in.misc.x;
    let pulse = in.misc.y;
    let time = G.time;
    let base_px = in.extra.x;

    // couleur du langage, saturée : le cœur chaud tend vers le blanc,
    // le bord garde la teinte du langage (lisible sur le champ d'étoiles).
    let rgb = clamp(in.color.rgb * 1.15 + vec3<f32>(0.02, 0.02, 0.05), vec3<f32>(0.0), vec3<f32>(1.0));

    if (mode < 0.5) {
        // ---- étoile : DISQUE PLEIN net (les vraies étoiles ne sont pas
        // floues : le wow vient de la couleur, du scintillement et des
        // relations, pas du blur) ; membre solaire (limb darkening) résolu.
        // bornes croissantes (smoothstep inversé = comportement indéfini)
        let crisp = 1.0 - smoothstep(0.80, 1.0, r);
        let limb = (1.0 - smoothstep(0.30, 1.0, r)) * 1.04;
        let core = mix(crisp, limb, smoothstep(2.8, 7.0, base_px));
        // lueur immédiate très discrète (avant : gaussienne ×0.25 → trop flou)
        let glow = exp(-r2 * 12.0) * 0.06;
        // pics de diffraction uniquement pour les étoiles résolues
        let spike_gate = smoothstep(3.2, 7.0, base_px);
        let ax = abs(in.uv.x);
        let ay = abs(in.uv.y);
        let spike_v = pow(max(0.0, 1.0 - ay), 22.0) * exp(-ax * 7.0);
        let spike_h = pow(max(0.0, 1.0 - ax), 22.0) * exp(-ay * 7.0);
        // scintillement vivant mais discret
        let tw = 0.88 + 0.08 * sin(time * 3.3 + pulse * 21.0) + 0.05 * sin(time * 0.9 + pulse * 4.0);
        // supernova : anneaux d'expansion
        var ring = 0.0;
        var tint = rgb;
        if ((flags & FLAG_SUPERNOVA) != 0u) {
            let rr = fract(time * 0.20 + pulse);
            ring = exp(-abs(r - rr * 0.95) * 20.0) * (1.0 - rr) * 1.7;
            tint = mix(rgb, vec3<f32>(0.78, 0.87, 1.0), 0.5);
        }
        // comète : traînée de matière animée (flicker + ondulation)
        var tail = 0.0;
        if ((flags & FLAG_COMET) != 0u) {
            let fn_ = 0.7 + 0.3 * sin(time * 6.0 + pulse * 9.0);
            let wave = 1.0 + 0.5 * sin(in.uv.x * 9.0 - time * 5.0 + pulse * 3.0);
            tail = exp(-max(0.0, in.uv.x) * 3.6) * exp(-abs(in.uv.y * (1.0 + in.uv.x)) * 11.0)
                 * 1.15 * fn_ * mix(1.0, wave, max(0.0, in.uv.x));
        }
        let shape = core * (1.35 + 0.25 * tw) + glow + (spike_v + spike_h) * 0.12 * spike_gate * tw + ring + tail;
        // centre blanc chaud UNIQUEMENT sur le hotspot : le bord du disque
        // garde sa couleur de langage (avant : le disque entier blanchissait)
        let hotspot = exp(-r2 * 5.5);
        let white = 0.30 * core * tw + 0.50 * hotspot;
        let lum = min((shape) * intensity * edge * in.extra.z, 6.0);
        let col = mix(tint, vec3<f32>(1.0, 0.98, 0.94), white * 0.55);
        return vec4<f32>(col * lum, 1.0);
    } else {
        // ---- halo : voile discret autour des étoiles résolues ----
        let halo_gate = smoothstep(2.2, 7.0, base_px);
        let a = exp(-r2 * 5.0) * 0.030 * halo_gate;
        let core = exp(-r2 * 24.0) * 0.05 * halo_gate;
        let lum = min((a + core) * intensity * edge * in.extra.z, 4.0);
        return vec4<f32>(rgb * lum, 1.0);
    }
}
