// GitHub Universe — fonctions de hash/bruit WGSL originales (inutilisables seules,
// incluses textuellement dans chaque shader via concaténation côté Rust).

fn gu_hash13(p: vec3<f32>) -> f32 {
    var p3 = fract(p * 0.1031);
    p3 += dot(p3, p3.zyx + 31.32);
    return fract((p3.x + p3.y) * p3.z);
}

fn gu_hash33(p: vec3<f32>) -> vec3<f32> {
    var p3 = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, p3.yxz + 33.33);
    return fract((p3.xxy + p3.yxx) * p3.zyx);
}

fn gu_vnoise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = gu_hash13(i);
    let n100 = gu_hash13(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = gu_hash13(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = gu_hash13(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = gu_hash13(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = gu_hash13(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = gu_hash13(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = gu_hash13(i + vec3<f32>(1.0, 1.0, 1.0));
    return mix(mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y),
               mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y), u.z);
}

fn gu_fbm(p0: vec3<f32>, octaves: u32) -> f32 {
    var p = p0;
    var amp = 0.5;
    var sum = 0.0;
    var norm = 0.0;
    for (var i = 0u; i < octaves; i++) {
        sum += amp * gu_vnoise(p);
        norm += amp;
        p = p * 2.03 + vec3<f32>(11.7, 5.1, 8.3);
        amp *= 0.5;
    }
    return sum / norm;
}

// Domain warp fbm (pour nébuleuses)
fn gu_fbm_warp(p0: vec3<f32>, octaves: u32) -> vec2<f32> {
    let q = vec3<f32>(
        gu_fbm(p0, octaves),
        gu_fbm(p0 + vec3<f32>(5.2, 1.3, 2.8), octaves),
        gu_fbm(p0 + vec3<f32>(8.3, 2.8, 1.7), octaves),
    );
    let r = vec3<f32>(
        gu_fbm(p0 + 2.5 * q, octaves),
        gu_fbm(p0 + 2.5 * q + vec3<f32>(1.7, 9.2, 0.4), octaves),
        gu_fbm(p0 + 2.5 * q + vec3<f32>(8.1, 3.7, 4.9), octaves),
    );
    return vec2<f32>(gu_fbm(p0 + 3.0 * r, octaves), q.x);
}

fn gu_unpack_rgba(c: u32) -> vec4<f32> {
    return vec4<f32>(
        f32((c >> 0u) & 255u) / 255.0,
        f32((c >> 8u) & 255u) / 255.0,
        f32((c >> 16u) & 255u) / 255.0,
        f32((c >> 24u) & 255u) / 255.0,
    );
}

// Tonemap ACES (approximation de Narkowicz)
fn gu_aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + vec3<f32>(b))) / (x * (c * x + vec3<f32>(d)) + vec3<f32>(e)), vec3<f32>(0.0), vec3<f32>(1.0));
}
