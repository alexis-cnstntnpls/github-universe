// GitHub Universe — post-traitement : extraction des hautes lumières (bloom),
// flou gaussien séparable, puis composition finale avec tonemap ACES, gamma,
// vignettage et dithering.

struct PostU {
    texel: vec2<f32>,     // taille d'un texel de la source
    params: vec2<f32>,    // x = seuil bloom, y = direction x (0 = passe H, 1 = V) pour le flou
    strength: f32,
    exposure: f32,
    resolution: vec2<f32>,
    time: f32,
    _pad: vec3<f32>,
};

@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> P: PostU;

// COMMON_HASH

@vertex
fn vs_quad(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(pos[vi], 0.0, 1.0);
}

// Passe 1 : bright pass avec knee doux + downsample 2x (filtre boîte 2x2)
@fragment
fn fs_bright(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy * P.texel * 2.0; // la cible fait la moitié de la source
    // 4 échantillons (boîte 2x2)
    let e = P.texel;
    let c = textureSampleLevel(tex, samp, uv, 0.0).rgb
          + textureSampleLevel(tex, samp, uv + vec2<f32>(e.x, 0.0), 0.0).rgb
          + textureSampleLevel(tex, samp, uv + vec2<f32>(0.0, e.y), 0.0).rgb
          + textureSampleLevel(tex, samp, uv + vec2<f32>(e.x, e.y), 0.0).rgb;
    let rgb = c * 0.25;
    let lum = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let thresh = P.params.x;
    let knee = thresh * 0.5 + 1e-4;
    let soft = clamp(lum - thresh + knee, 0.0, 2.0 * knee);
    let w = max(soft * soft / (4.0 * knee), max(0.0, lum - thresh) / max(lum, 1e-4));
    return vec4<f32>(rgb * w, 1.0);
}

// Passe 2 : flou gaussien 9 taps séparable
@fragment
fn fs_blur(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy * P.texel;
    let dir = vec2<f32>(P.params.y, 1.0 - P.params.y) * P.texel * 1.5;
    var sum = textureSampleLevel(tex, samp, uv, 0.0).rgb * 0.227027;
    let w1 = 0.3162162; let w2 = 0.0702703;
    sum += textureSampleLevel(tex, samp, uv + dir * 1.3846154, 0.0).rgb * w1;
    sum += textureSampleLevel(tex, samp, uv - dir * 1.3846154, 0.0).rgb * w1;
    sum += textureSampleLevel(tex, samp, uv + dir * 3.2307692, 0.0).rgb * w2;
    sum += textureSampleLevel(tex, samp, uv - dir * 3.2307692, 0.0).rgb * w2;
    return vec4<f32>(sum, 1.0);
}

// Passe 2b : upsample tent-filter 9 taps (additif vers le niveau supérieur)
@fragment
fn fs_upsample(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy / P.resolution;
    let d = P.texel * 1.25;
    var s = textureSampleLevel(tex, samp, uv, 0.0).rgb * 4.0;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>(-d.x, 0.0), 0.0).rgb * 2.0;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>( d.x, 0.0), 0.0).rgb * 2.0;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>(0.0, -d.y), 0.0).rgb * 2.0;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>(0.0,  d.y), 0.0).rgb * 2.0;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>(-d.x, -d.y), 0.0).rgb;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>( d.x, -d.y), 0.0).rgb;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>(-d.x,  d.y), 0.0).rgb;
    s += textureSampleLevel(tex, samp, uv + vec2<f32>( d.x,  d.y), 0.0).rgb;
    return vec4<f32>((s / 16.0) * P.params.x, 1.0);
}

// Passe 3 : composition finale → swapchain (LDR)
@group(1) @binding(0) var bloom_tex: texture_2d<f32>;

@fragment
fn fs_composite(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy / P.resolution;
    let sc = textureSampleLevel(tex, samp, uv, 0.0);
    var hdr = sc.rgb;
    // masque d'ombre (canal alpha de la cible HDR, écrit par le fond) : le
    // bloom ne déborde pas dans l'ombre du trou noir
    let shadow_mask = clamp(sc.a, 0.0, 1.0);
    // sécurité : la cible HDR est en float16 (max ~65504) — l'additif intensif peut
    // produire inf/NaN ; on clampe et on assainit avant le tonemap
    hdr = clamp(hdr, vec3<f32>(0.0), vec3<f32>(60000.0));
    if (hdr.x != hdr.x || hdr.y != hdr.y || hdr.z != hdr.z) {
        hdr = vec3<f32>(0.0);
    }
    // le bloom n'est échantillonné que s'il est actif (évite de propager un NaN
    // d'une texture bloom non écrite quand strength == 0)
    if (P.strength > 0.0) {
        hdr += textureSampleLevel(bloom_tex, samp, uv, 0.0).rgb * P.strength * shadow_mask;
    }
    hdr *= P.exposure;
    // tonemap ACES + gamma
    var col = gu_aces(hdr);
    col = pow(col, vec3<f32>(1.0 / 2.2));
    // vignettage
    let vig = 1.0 - 0.22 * pow(length(uv - 0.5) * 1.5, 2.0);
    col *= vig;
    // dithering SPATIAL FIXE : la version temporelle (P.time) produisait un
    // grain qui scintillait à chaque frame — visible sur les aplats sombres.
    let dith = gu_hash13(vec3<f32>(frag.xy, 3.77)) - 0.5;
    col += vec3<f32>(dith) * (0.8 / 255.0);
    return vec4<f32>(col, 1.0);
}
