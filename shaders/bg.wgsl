// GitHub Universe — fond spatial, écrit spécifiquement pour ce projet.
// Principes (d'après l'étude de l'esthétique visée, sans réutiliser son code) :
//  1. NOIR ABSOLU : pas de teinte, pas de grain. Le seul dither est SPATIAL
//     et fixe (anti-banding), jamais temporel.
//  2. Étoiles de fond = DISQUES PLEINS nets, sub-pixel-stables pendant la
//     rotation (LOD par dérivée d'écran comme un fwidth).
//  3. Météores : couloirs célestes indépendants, cycles courts (~4-7 s),
//     traits ultra-fins avec compensation d'énergie sous-pixel.
//  4. Trou noir : OMBRE de capture (aucune lumière n'en sort), le FOND est
//     LENTILLÉ (les rayons sont déviés autour du centre avant d'échantillonner
//     la bande et les étoiles), anneau photonique fin, et un PLASMA
//     d'accrétion volumétrique en rotation différentielle (pas un disque plat).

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

@group(0) @binding(0) var<uniform> G: Globals;

// COMMON_HASH

// ---------------------------------------------------------------------------
// Étoiles de fond : disques ple nets garni d'une grille sur la direction.
// La taille est divisée par la dérivée écran (LOD) pour rester stable lors des
// rotations (aucune déformation des points).
// ---------------------------------------------------------------------------
fn bg_stars(dir: vec3<f32>, scale: f32, population: f32, size_px: f32, tw: f32, dim: f32) -> vec3<f32> {
    let p = dir * scale;
    let cell = floor(p);
    var col = vec3<f32>(0.0);
    // pas de boucle 3x3 : une étoile reste dans SA cellule (taille vs grille
    // choisies pour ça), d'où un coût minuscule et zéro re-déformation.
    let h2 = gu_hash33(cell);
    if (h2.x < population) {
        let center = normalize(cell + 0.5 + (h2.yzx - 0.5) * 0.55);
        let d = acos(clamp(dot(dir, center), -1.0, 1.0));
        // taille angulaire ~ (size_px px) mais bornée par la cellule
        // (une étoile ne déborde JAMAIS chez sa voisine → pas de clignotement
        // de popping quando la caméra tourne : la cellule est fixe dans le ciel)
        let cell_ang = 1.0 / scale;
        let sz = min(size_px / G.proj_scale, cell_ang * 0.35);
        // disque PLEIN, bord net à ~1 px
        // disque plein à bord net ; bornes croissantes obligatoires
        let m = 1.0 - smoothstep(sz * 0.35, sz, d);
        if (m > 0.0) {
            let twk = 0.66 + 0.34 * sin(G.time * (0.7 + 2.6 * h2.y) + h2.z * 44.0);
            var tint = vec3<f32>(1.0);
            if (h2.y < 0.22) { tint = vec3<f32>(0.80, 0.87, 1.0); }
            else if (h2.y > 0.85) { tint = vec3<f32>(1.0, 0.90, 0.76); }
            col = tint * m * twk * dim * (0.45 + 0.55 * h2.z);
        }
    }
    return col;
}

// ---------------------------------------------------------------------------
// Météores : un tableau de couloirs célestes ; chaque couloire tire un météore
// par cycle court (4-7 s), trajectoire en arc sur la sphère, traînée fine.
// ---------------------------------------------------------------------------
struct Meteor {
    base: vec4<f32>,   // xyz = centre du couloir, w = période
    head: vec4<f32>,   // xyz = dir tête,  w = luminosité
    tail: vec4<f32>,   // xyz = dir queue, w = largeur angulaire
};

@group(0) @binding(1) var<storage, read> meteors: array<Meteor>;

fn meteors_pass(ray: vec3<f32>) -> vec3<f32> {
    var col = vec3<f32>(0.0);
    // largeur angulaire d'un pixel (compensation d'énergie sous-pixel : une
    // traînée plus fine qu'un pixel garde la même énergie, pas la même taille)
    let pixel = 1.0 / G.proj_scale;
    for (var i = 0u; i < 16u; i++) {
        let m = meteors[i];
        if (m.head.w <= 0.001) { continue; }
        let span = m.tail.xyz - m.head.xyz;
        let t = clamp(dot(ray - m.head.xyz, span) / max(dot(span, span), 1e-7), 0.0, 1.0);
        let near = normalize(mix(m.head.xyz, m.tail.xyz, t));
        let d = length(ray - near);
        let w = max(m.tail.w, 0.8 * pixel);
        //.queue plus douce : la traînée s'étire clairement derrière la tête
        let profile = exp(-d * d / (w * w)) * pow(1.0 - t, 1.12);
        let intensity = m.head.w * clamp(w / pixel, 0.22, 1.0);
        col += vec3<f32>(0.88, 0.94, 1.0) * profile * intensity;
    }
    return col;
}

// ---------------------------------------------------------------------------
// Trou noir : ombre + lentille + anneau photonique + plasma d'accrétion.
// ---------------------------------------------------------------------------
const BH_RS: f32 = 55000.0;

// plasm d'accrétion : rotation différentielle (ω ~ r^-1.5), stries fbm
fn bh_plasma(p_world: vec3<f32>, cam: vec3<f32>, time: f32) -> vec4<f32> {
    let n = normalize(vec3<f32>(0.16, 0.86, -0.48));        // axe du disque
    let r = length(p_world);
    if (r < 2.6 * BH_RS || r > 5.6 * BH_RS) { return vec4<f32>(0.0); }
    // épaisseur du disque (vapeur)
    let h = dot(p_world, n);
    if (abs(h) > 0.32 * BH_RS) { return vec4<f32>(0.0); }
    // base orthonormale dans le plan
    let u = normalize(cross(n, vec3<f32>(0.2, 0.1, 0.97)));
    let v = cross(n, u);
    let x = dot(p_world, u);
    let y = dot(p_world, v);
    let ang = atan2(y, x);
    // rotation différentielle : interne rapide (visible même caméra fixe)
    let omega = 1.5 * pow(BH_RS / (r + 0.35 * BH_RS), 1.5);
    let phase = ang - time * omega;
    let q = vec3<f32>(cos(phase), sin(phase), r / BH_RS * 0.4);
    // évolution de la turbulence : advecte le champ avec le temps
    let drift = vec3<f32>(0.0, 0.0, time * 0.22);
    let flow = gu_fbm(q * vec3<f32>(3.5, 3.5, 1.8) + drift, 3u);
    let detail = gu_fbm(q * vec3<f32>(7.0, 7.0, 2.4) + flow * 1.6 - drift * 2.5, 2u);
    if (flow + detail * 0.4 < 0.62) { return vec4<f32>(0.0); }
    let lanes = pow(smoothstep(0.58, 0.94, flow), 2.2);
    let knots = pow(smoothstep(0.55, 0.95, detail), 2.0);
    let x01 = clamp((r - 2.6 * BH_RS) / (3.0 * BH_RS), 0.0, 1.0);
    // gradient thermique : extérieur ambre, intérieur blanc
    let heat = 1.0 - x01;
    let tint = mix(vec3<f32>(1.0, 0.45, 0.12), vec3<f32>(1.0, 0.86, 0.62), heat * heat);
    // scintillement d'émission : le plasma ondule à quelques Hz (subtil)
    let flicker = 0.92 + 0.08 * sin(time * 5.0 + r * 0.03 + ang * 4.0);
    let emit = (0.22 + lanes * 1.4 + knots * 1.1) * (0.30 + 1.05 * flow) * pow(1.0 - x01, 0.8) * flicker;
    // beaming Doppler radial
    let vel = normalize(cross(n, p_world + n * 1e-3));
    let to_cam = normalize(cam - p_world);
    let doppler = clamp(1.0 / (1.0 + dot(vel, to_cam) * 0.55), 0.70, 1.5);
    return vec4<f32>(tint * emit * doppler * doppler * 0.55, 1.0);
}

const BH_AXIS = vec3<f32>(0.16, 0.86, -0.48);

fn black_hole(cam: vec3<f32>, out_ray: ptr<function, vec3<f32>>) -> vec4<f32> {
    let dir = *out_ray;
    let to_c = -cam;                              // caméra → centre
    let t_close = dot(to_c, dir);
    // CORRECTIF CRITIQUE : sans ce test, les rayons DERRIÈRE la caméra
    // (t_close < 0) projetaient p_close sur le rayon inverse — près du
    // centre → un FANTÔME d'ombre/anneau apparaissait à l'opposé du ciel
    // et « le trou noir se déplaçait ». Le trou noir n'affecte QUE les
    // rayons qui le regardent depuis la caméra.
    if (t_close <= 0.0) {
        return vec4<f32>(vec3<f32>(0.0), 1.0);   // aucun effet, aucune ombre
    }
    let p_close = cam + dir * t_close;             // point du rayon le plus proche
    let b = length(p_close);                       // paramètre d'impact
    let d = b / BH_RS;                             // en unités de Rs

    // OMBRE : b < 2.598·Rs (sphère de photons, Schwarzschild) → capturé.
    let b_sh = 2.598;
    let captured = d < b_sh * 0.985;
    // assombrissement du fond autour du trou (déflexion forte)
    let darken = smoothstep(2.45, 4.6, d);

    // LENTILLE : la lumière passe PRÈS du trou et poursuit sa route déviée
    // VERS le centre → pour l'observateur, le fond céleste parait POUSSÉ
    // HORS du centre. On échantillonne la bande/étoiles avec ce rayon dévié.
    // Déflexion faible : α = 2·Rs/b (remyarquée en unités locales).
    let dev = clamp(2.0 * BH_RS / max(b, 1.5 * BH_RS), 0.0, 1.9) * 0.62;
    if (b > 1.0 && d < 14.0) {
        let radial = normalize(p_close);
        *out_ray = normalize(dir - radial * dev);
    }

    // ANNEAU PHOTONIQUE : juste à l'extérieur du bord de l'ombre, fin et chaud.
    let rp = d - 2.66;
    // beaming Doppler : le matériau qui orbit côté caméra est plus brillant.
    let vel = normalize(cross(BH_AXIS, p_close) + vec3<f32>(1e-6));
    let to_cam = normalize(cam - p_close);
    let beaming = clamp(1.0 / (1.0 - 0.55 * dot(vel, to_cam)), 0.66, 1.55);
    var ring = exp(-rp * rp / 0.014) * beaming * 1.35;
    ring *= 0.86 + 0.14 * sin(G.time * 0.7 + d * 3.0);
    let ring_col = mix(vec3<f32>(1.0, 0.72, 0.36), vec3<f32>(0.97, 0.98, 1.0), clamp((beaming - 0.66) / 0.9, 0.0, 1.0) * 0.45);

    // PLASMA d'accrétion : disque volumétrique vu par intersection rayon/plan.
    var plasma = vec3<f32>(0.0);
    if (d < 9.0) {
        let denom = dot(dir, BH_AXIS);
        if (abs(denom) > 1e-4) {
            let t_hit = dot(-cam, BH_AXIS) / denom;
            if (t_hit > 0.0) {
                let hit_p = cam + dir * t_hit;
                // côté proche : visible devant l'ombre ; côté loin : l'ombre
                // l'absorbe SAUF la couronne qui lèche le bord (arcs "Interstellar")
                let near_side = t_hit <= t_close || d > b_sh * 1.28;
                if (near_side) {
                    let pl = bh_plasma(hit_p, cam, G.time);
                    plasma = pl.rgb;
                }
            }
        }
    }

    var outc = ring_col * ring * 0.9;
    outc += plasma;
    return vec4<f32>(outc, darken * select(1.0, 0.0, captured));
}

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(p[vi], 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy / G.resolution;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let a = G.inv_view_proj * vec4<f32>(ndc, 0.0, 1.0);
    let b = G.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    let dir0 = normalize((b.xyz / b.w) - (a.xyz / a.w));
    let cam = G.cam_pos.xyz;

    var ray = dir0;
    let bh = black_hole(cam, &ray);

    // NOIR ABSOLU — le ciel de bord en bord doit rester PROFONDÉMENT noir.
    // La bande galactique est TRÈS fine (±2σ ≈ 8°, l'ancienne largeur
    // σ²=0.040 couvrait ±40° du ciel = le voile gris uniforme dénoncé par
    // l'utilisateur) et ~40 % plus sombre : un soupçon de Voie lactée,
    // plus un tapis.
    let lat = dot(ray, normalize(vec3<f32>(0.35, 0.82, 0.45)));
    let band = exp(-lat * lat / 0.0075);
    let dust = gu_fbm(ray * 3.0, 3u);
    // PLANCHER DU CIEL : après ACES+gamma, 0.0009 linéaire ≈ 5.4/255 — un
    // GRIS VISIBLE, le « fond pas vraiment noir ». Un ciel noir exige un
    // plancher ~25× plus bas : 2.5e-5 → 0.9/255 post-tonemap (invisible),
    // le dither spatial fait le reste de l'anti-banding.
    var col = vec3<f32>(2.5e-5, 2.8e-5, 3.6e-5);
    col += vec3<f32>(0.016, 0.019, 0.030) * band * (0.25 + 0.75 * dust) * 0.12;

    // étoiles de fond : disques nets, deux échelles
    let q = G.density;
    col += bg_stars(ray, 52.0, 0.016 * q, 1.05, 0.0, 0.30);
    col += bg_stars(ray, 190.0, 0.020 * q, 1.40, 1.0, 0.45);

    // météores (couloirs CPU-updatés, visibles et fréquents)
    col += meteors_pass(dir0);

    // trou noir : masque (ombre) puis anneau + plasma par-dessus.
    // VUE GALAXIE ISOLÉE : le trou noir est le point d'intérêt de la vue
    // globale (centre de l'univers) — dans une galaxie isolée il disparaît,
    // sauf si la communauté visitée englobe justement le centre du monde.
    var bhe = bh;
    if (G.focus.w > 0.5 && length(G.focus_geo.xyz) > G.focus_geo.w * 0.9) {
        bhe = vec4<f32>(vec3<f32>(0.0), 1.0);
    }
    col *= bhe.w;
    col += bhe.rgb;

    // NB : PAS d'exposition ici — le composite de post.wgsl applique
    // l'exposition UNE SEULE FOIS sur toute la scène HDR (l'ancienne
    // double exposition éclairait le fond deux fois).
    // PAS de vignettage ici non plus : le composite en applique un seul.

    // dither SPATIAL fixe (anti-banding, ne bouge jamais)
    let dith = gu_hash13(vec3<f32>(frag.xy, 7.77)) - 0.5;
    col += vec3<f32>(dith) * (0.6 / 255.0);

    return vec4<f32>(col, 1.0);
}
