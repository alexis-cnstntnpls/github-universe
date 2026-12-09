//! # gu-renderer
//!
//! Pipelines wgpu et passes de rendu du moteur GitHub Universe :
//! - fond spatial procédural (champ d'étoiles 3 couches + nébuleuses) ;
//! - étoiles instanciées (billboards HDR additifs, pics de diffraction,
//!   scintillement, supernova, comètes) et halos ;
//! - agrégats LOD (sprites de nœuds lointains) ;
//! - liens relationnels ;
//! - post-traitement : bloom (bright pass + chaîne de flous) + composition
//!   (ACES, gamma, vignettage, dithering).
//!
//! Tous les shaders sont des WGSL originaux écrits pour ce projet
//! (`shaders/*.wgsl`), embarqués à la compilation.

pub mod shaders;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;
use wgpu::*;

pub const MAX_TILE_SLOTS: usize = 768;
pub const TILE_UNIFORM_ALIGN: u64 = 256; // alignement des offsets dynamiques
pub const SCENE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
// Deux niveaux suffisent pour les halos stellaires. Quatre niveaux ajoutaient
// huit passes plein écran et divisaient les FPS sur les GPU intégrés.
pub const BLOOM_LEVELS: u32 = 2;
/// Huit météores, deux comètes lointaines et six corps orbitaux.
pub const MAX_METEORS: usize = 16;

/// Un météore pour le fond : trajectoire = arc de grand cercle tête → queue.
/// base.xyz = direction du pivot, base.w = période ; head.xyz = dir de la tête,
/// head.w = luminosité ; tail.xyz = dir de la queue, tail.w = largeur angulaire.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct MeteorGpu {
    pub base: [f32; 4],
    pub head: [f32; 4],
    pub tail: [f32; 4],
}
const _: () = assert!(std::mem::size_of::<MeteorGpu>() == 48);

/// Planètes max par système (le seuil du wow, pas un budget GPU).
pub const MAX_PLANETS: usize = 16;

/// Slot de tuile réservé au système planétaire (anneaux d'orbites).
pub const SYSTEM_SLOT: usize = MAX_TILE_SLOTS - 1;

/// Une planète : orbite animée sur GPU (zéro coût CPU par frame).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct PlanetInstGpu {
    pub u: [f32; 4],    // xyz = base u du plan orbital, w = rayon orbital
    pub v: [f32; 4],    // xyz = base v du plan orbital, w = phase initiale
    pub misc: [f32; 4], // x = vitesse, y = rayon monde, z = seed, w = couleur RGBA8
}
const _: () = assert!(std::mem::size_of::<PlanetInstGpu>() == 48);

/// Uniform du système planétaire (étoile hôte + base caméra).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct SysUniform {
    pub center: [f32; 4], // xyz cam-relative, w = rayon monde de l'étoile
    pub right: [f32; 4],
    pub up: [f32; 4],
    pub fwd: [f32; 4],
    pub params: [f32; 4], // x = fondu, y = nb relations, z = activité, w = pulsation
    pub host: [f32; 4],   // rgb = langage du repo, w = seed stable dérivée de son id
}
const _: () = assert!(std::mem::size_of::<SysUniform>() == 96);

// ---------------------------------------------------------------------------
// Uniforms / instances côté GPU
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GlobalsUniform {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub time: f32,
    pub dt: f32,
    pub exposure: f32,
    pub proj_scale: f32,
    pub cam_pos: [f32; 4],
    pub resolution: [f32; 2],
    pub star_scale: f32,
    pub density: f32,
    pub flags: u32,
    pub bloom_strength: f32,
    pub quality: f32,
    pub filter_count: u32,  // nombre de langages filtrés (0 = tous)
    pub min_stars_log: f32, // seuil de popularité (log10(stars+1)*100)
    pub _pad2: [f32; 3],    // aligne le struct sur 208 o (align 16 côté WGSL)
    // Vue galaxie isolée : xyz = centre monde de la galaxie visitée, w =
    // IDENTIFIANT DE COMMUNAUTÉ (0 = mode inactif). Le filtrage des étoiles
    // est par IDENTITÉ EXACTE (community du repo), pas par sphère.
    pub focus: [f32; 4],
    // Sphère géométrique de la galaxie isolée : xyz = centre, w = rayon.
    // Utilisée par les couches DÉCORATIVES (agrégats, liens, voile, trou
    // noir) qui ne portent pas d'identité de communauté.
    pub focus_geo: [f32; 4],
    /// Base caméra en repère monde (orthonormale) pour billboards & galaxies.
    pub cam_right: [f32; 4],
    pub cam_up: [f32; 4],
    pub _pad3: [f32; 3],
    /// log10 de l'échelle de vue courante (distance caméra-cible en atlas,
    /// |cam_pos| en vol libre) — sert à fade les effets « grande échelle »
    /// (météores) quand on explore à l'échelle amas/système.
    /// DERNIER champ : en WGSL un vec3 aurait align 16 ; 3 f32 gardent la
    /// taille du struct à 288 (multiple de 16) et view_scale à l'offset 284.
    pub view_scale: f32,
}
const _: () = assert!(std::mem::size_of::<GlobalsUniform>() == 288);

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct TileUniform {
    pub anchor: [f32; 4], // xyz = ancre relative caméra, w = demi-taille nœud
    pub params: [f32; 4], // x = facteur LOD, y = inutilisé (mode via entry point)
    pub _pad: [f32; 8],
}

/// Instance étoile côté GPU (32 octets, correspond au format wire privé de l'id).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct StarInstGpu {
    pub pos_size: [f32; 4],
    pub color: u32,
    pub pulse: f32,
    pub intensity: f32,
    pub flags: u32,
    pub lang: u32,
    pub stars_log: u32,
    pub community: u32, // identité de galaxie réelle du repo — filtrage exact
    pub _pad: u32,
}

// Le stride WGSL d'un storage array<StarInst> est 48 : assert compile-time.
const _: () = assert!(std::mem::size_of::<StarInstGpu>() == 48);
const _: () = assert!(std::mem::size_of::<AggInstGpu>() == 48);

/// Instance d'impostor de galaxie (vue lointaine) — statique, uploadée une
/// fois au chargement du méta. La base réelle du disque ([eu, ev, en] du
/// layout) garantit l'alignement sur les vraies étoiles. 96 octets.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GalaxyInstGpu {
    pub center_size: [f32; 4], // xyz centre monde, w rayon
    pub color_shape: [f32; 4], // rgb 0..1, w = id de forme (0..4)
    pub eu_wind: [f32; 4],     // axe θ=0 du disque ; w = constante de wind (2.6)
    pub ev_pitch: [f32; 4],    // second axe du plan ; w = pitch (0.07)
    pub en_act: [f32; 4],      // NORMALE du disque ; w = activité réelle 0..1
    pub meta: [f32; 4],        // x = community_id + 1, y = arms, z/w = réservé
}

/// Nombre maximal de galaxies pouvant être rendues comme impostors.
pub const MAX_GALAXIES: usize = 4096;
/// Un disque de brume + 256 billboards stellaires, toujours en un seul draw.
const GALAXY_VERTICES_PER_INSTANCE: u32 = 6 * (1 + 256);

/// Le stride WGSL du storage array<GalaxyInst> est 96 : assert compile-time.
const _: () = assert!(std::mem::size_of::<GalaxyInstGpu>() == 96);

/// Sommet de lien / anneau orbital côté GPU (32 octets).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct LinkVertGpu {
    pub pos_w: [f32; 4], // xyz = pos relative ancre, w = poids / alpha
    pub meta: [u32; 4],  // x = community_id + 1 (0 = système/univers), y/z/w = réservé
}
const _: () = assert!(std::mem::size_of::<LinkVertGpu>() == 32);

/// Instance agrégat côté GPU (48 octets).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct AggInstGpu {
    pub centroid_size: [f32; 4],
    pub color: u32,
    pub activity: f32,
    pub count_log: f32,
    pub flags: u32,
    pub community: u32, // 0 = mixte, sinon community_id + 1
    pub _pad: [u32; 3],
}

// ---------------------------------------------------------------------------
// Listes de draw produites par le moteur (traversée LOD)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct StarDraw {
    pub slot: u32,
    pub first_instance: u32,
    pub instance_count: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LinkDraw {
    pub slot: u32,
    pub first_vertex: u32,
    pub vertex_count: u32,
}

#[derive(Debug, Clone, Default)]
pub struct DrawList {
    pub star_draws: Vec<StarDraw>,
    pub halo_draws: Vec<StarDraw>,
    pub agg_draws: Vec<StarDraw>,
    pub link_draws: Vec<LinkDraw>,
    /// fondu LOD par slot : (slot, facteur enfants résolus 0..1)
    pub slot_fades: Vec<(u32, f32)>,
}

impl DrawList {
    pub fn stats(&self) -> DrawStats {
        DrawStats {
            star_draws: self.star_draws.len(),
            halo_draws: self.halo_draws.len(),
            agg_draws: self.agg_draws.len(),
            link_draws: self.link_draws.len(),
            star_instances: self.star_draws.iter().map(|d| d.instance_count).sum(),
            agg_instances: self.agg_draws.iter().map(|d| d.instance_count).sum(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub star_draws: usize,
    pub halo_draws: usize,
    pub agg_draws: usize,
    pub link_draws: usize,
    pub star_instances: u32,
    pub agg_instances: u32,
}

// ---------------------------------------------------------------------------
// Ressources GPU d'une tuile
// ---------------------------------------------------------------------------

pub struct TileGpu {
    pub star_buf: Option<Buffer>,
    pub star_count: u32,
    pub agg_buf: Option<Buffer>,
    pub agg_count: u32,
    pub link_buf: Option<Buffer>,
    pub link_count: u32,
    pub star_bg: Option<BindGroup>,
    pub agg_bg: Option<BindGroup>,
    pub link_bg: Option<BindGroup>,
}

impl TileGpu {
    pub fn empty() -> Self {
        Self {
            star_buf: None,
            star_count: 0,
            agg_buf: None,
            agg_count: 0,
            link_buf: None,
            link_count: 0,
            star_bg: None,
            agg_bg: None,
            link_bg: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Config de rendu
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderConfig {
    pub width: u32,
    pub height: u32,
    pub render_scale: f32, // 1.0 = natif
    pub bloom: bool,
    pub bloom_strength: f32,
    pub exposure: f32,
    pub star_scale: f32,
    pub density: f32,
    pub surface_format: TextureFormat,
    /// 0 = normal ; 1 = fond seul rendu directement vers la cible (debug E2E).
    pub debug_stage: u8,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            render_scale: 1.0,
            bloom: true,
            bloom_strength: 0.85,
            exposure: 1.0,
            star_scale: 1.0,
            density: 1.0,
            surface_format: TextureFormat::Bgra8Unorm,
            debug_stage: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

pub struct Renderer {
    pub config: RenderConfig,
    // pipelines
    bg_pipeline: RenderPipeline,
    star_pipeline: RenderPipeline,
    halo_pipeline: RenderPipeline,
    agg_pipeline: RenderPipeline,
    link_pipeline: RenderPipeline,
    bright_pipeline: RenderPipeline,
    blur_pipeline: RenderPipeline,
    upsample_pipeline: RenderPipeline,
    blur_ldr_pipeline: RenderPipeline,
    composite_pipeline: RenderPipeline,
    // layouts
    tile_bgl: BindGroupLayout,
    post_bgl: BindGroupLayout,
    bloom_bgl: BindGroupLayout,
    // buffers uniformes
    pub globals_buf: Buffer,
    pub globals_bg: BindGroup,
    pub bg_bg: BindGroup,
    pub filter_buf: Buffer,
    pub meteor_buf: Buffer,
    pub tile_buf: Buffer,
    // tuiles GPU
    pub tiles: Vec<TileGpu>,
    // cibles
    scene_tex: Texture,
    scene_view: TextureView,
    depth_tex: Texture,
    depth_view: TextureView,
    bloom_tex: Vec<Texture>,
    bloom_view: Vec<TextureView>,
    bloom_ping: Vec<Texture>,
    bloom_ping_view: Vec<TextureView>,
    // post
    sampler: Sampler,
    post_uniform_buf: Buffer,
    post_bg_scene: BindGroup, // sampler + scene + uniform (bright/blur)
    composite_bg: BindGroup,  // groupe 1 : texture bloom pour composite
    bloom_source_bgs: Vec<BindGroup>,
    bloom_ping_bgs: Vec<BindGroup>,
    pub submitted_draw_calls: usize,
    pub draw_stats: DrawStats,
    // système planétaire (sélection)
    planet_pipeline: RenderPipeline,
    pub sys_buf: Buffer,
    pub planets_buf: Buffer,
    pub sys_bg: BindGroup,
    system_count: u32,
    // anneaux d'orbites (pass links, slot SYSTEM_SLOT)
    pub sys_link_buf: Buffer,
    pub sys_link_bg: BindGroup,
    sys_rings_count: u32,
    // impostors de galaxies (vue lointaine)
    galaxy_pipeline: RenderPipeline,
    pub galaxy_buf: Buffer,
    pub galaxy_bg: BindGroup,
    galaxy_count: u32,
}

/// Enregistre un pass de post-traitement avec son propre slot d'uniform (offset dynamique).
/// Tous les write_buffer sont faits avant le submit : chaque pass lit SON slot, pas de course.
#[allow(clippy::too_many_arguments)]
fn record_post_pass(
    queue: &Queue,
    encoder: &mut CommandEncoder,
    post_uniform_buf: &Buffer,
    bg: &BindGroup,
    dst_view: &TextureView,
    pipeline: &RenderPipeline,
    slot: u32,
    texel: [f32; 2],
    params: [f32; 2],
    resolution: [f32; 2],
    label: &str,
    load_existing: bool,
) {
    #[repr(C)]
    #[derive(Clone, Copy, Pod, Zeroable)]
    struct PostU {
        texel: [f32; 2],
        params: [f32; 2],
        strength: f32,
        exposure: f32,
        resolution: [f32; 2],
        time: f32,
        _pad: [f32; 3],
    }
    let u = PostU {
        texel,
        params,
        strength: 0.0,
        exposure: 1.0,
        resolution,
        time: 0.0,
        _pad: [0.0; 3],
    };
    queue.write_buffer(
        post_uniform_buf,
        (slot as u64) * 256,
        bytemuck::bytes_of(&u),
    );
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: dst_view,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: if load_existing {
                    LoadOp::Load
                } else {
                    LoadOp::Clear(Color::BLACK)
                },
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bg, &[slot * 256]);
    pass.draw(0..3, 0..1);
}

fn post_source_bg(
    device: &Device,
    layout: &BindGroupLayout,
    sampler: &Sampler,
    uniform: &Buffer,
    view: &TextureView,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("cached_post_source"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Sampler(sampler),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(256),
                }),
            },
        ],
    })
}

impl Renderer {
    /// Upload les instances d'impostors de galaxies (statiques :
    /// rechargées uniquement quand le méta change).
    pub fn write_galaxies(&mut self, queue: &Queue, data: &[GalaxyInstGpu]) {
        let n = data.len().min(MAX_GALAXIES);
        if n > 0 {
            queue.write_buffer(&self.galaxy_buf, 0, bytemuck::cast_slice(&data[..n]));
        }
        self.galaxy_count = n as u32;
    }

    /// Met à jour les couloirs de météores visibles dans le fond.
    /// `data` est tronqué à [`MAX_METEORS`].
    pub fn write_meteors(&self, queue: &Queue, data: &[MeteorGpu]) {
        let n = data.len().min(MAX_METEORS);
        queue.write_buffer(&self.meteor_buf, 0, bytemuck::cast_slice(&data[..n]));
    }

    /// Anneaux d'orbites du système : segments locaux à l'étoile (le shader
    /// links ajoute l'ancre uniforme).
    pub fn write_system_rings(&mut self, queue: &Queue, verts: &[LinkVertGpu]) {
        let max = (MAX_PLANETS * 96 * 2) as u64;
        let n = verts.len().min(max as usize);
        if n > 0 {
            queue.write_buffer(&self.sys_link_buf, 0, bytemuck::cast_slice(&verts[..n]));
        }
        self.sys_rings_count = n as u32;
    }

    /// Met à jour le système planétaire (uniform hôte + instances).
    /// L'instance 0 est toujours l'étoile hôte ; les planètes commencent à 1.
    pub fn write_system(&mut self, queue: &Queue, sys: &SysUniform, planets: &[PlanetInstGpu]) {
        let n = planets.len().min(MAX_PLANETS);
        queue.write_buffer(&self.sys_buf, 0, bytemuck::bytes_of(sys));
        if n > 0 {
            queue.write_buffer(&self.planets_buf, 0, bytemuck::cast_slice(&planets[..n]));
        }
        self.system_count = if sys.center[3] > 0.0 { n as u32 + 1 } else { 0 };
    }

    pub fn new(device: &Device, config: RenderConfig) -> Self {
        let globals_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("globals_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let tile_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("tile_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let post_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("post_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
            ],
        });
        let bloom_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bloom_bgl"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });

        let globals_buf = device.create_buffer(&BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<GlobalsUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let filter_buf = device.create_buffer(&BufferDescriptor {
            label: Some("filter_langs"),
            size: 64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("globals_bg"),
            layout: &globals_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: globals_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: filter_buf.as_entire_binding(),
                },
            ],
        });
        // Fond : globals + météores (storage read-only, fragment).
        let bg_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bg_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let meteor_buf = device.create_buffer(&BufferDescriptor {
            label: Some("meteors"),
            size: (MAX_METEORS as u64) * std::mem::size_of::<MeteorGpu>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("bg_bg"),
            layout: &bg_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: globals_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: meteor_buf.as_entire_binding(),
                },
            ],
        });

        // impostors de galaxies : globals + storage d'instances statiques
        let galaxy_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("galaxy_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let galaxy_buf = device.create_buffer(&BufferDescriptor {
            label: Some("galaxies"),
            size: (MAX_GALAXIES as u64) * std::mem::size_of::<GalaxyInstGpu>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let galaxy_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("galaxy_bg"),
            layout: &galaxy_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: globals_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: galaxy_buf.as_entire_binding(),
                },
            ],
        });

        // système planétaire : uniform sys + instances planètes (storage)
        let sys_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sys_bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let sys_buf = device.create_buffer(&BufferDescriptor {
            label: Some("sys_uniform"),
            size: std::mem::size_of::<SysUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let planets_buf = device.create_buffer(&BufferDescriptor {
            label: Some("planets"),
            size: (MAX_PLANETS as u64) * std::mem::size_of::<PlanetInstGpu>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sys_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sys_bg"),
            layout: &sys_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: sys_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: planets_buf.as_entire_binding(),
                },
            ],
        });

        let tile_buf = device.create_buffer(&BufferDescriptor {
            label: Some("tile_uniforms"),
            size: (MAX_TILE_SLOTS as u64) * TILE_UNIFORM_ALIGN,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // anneaux d'orbites : dessinés par le pipeline links sur le slot
        // réservé (LineList, 2 verts/segment, 16 planètes × 96 segments max)
        let sys_link_buf = device.create_buffer(&BufferDescriptor {
            label: Some("sys_rings"),
            size: (MAX_PLANETS as u64) * 96 * 2 * std::mem::size_of::<LinkVertGpu>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tile_res_sys = BindingResource::Buffer(BufferBinding {
            buffer: &tile_buf,
            offset: 0,
            size: std::num::NonZeroU64::new(TILE_UNIFORM_ALIGN),
        });
        let sys_link_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sys_link_bg"),
            layout: &tile_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tile_res_sys,
                },
                BindGroupEntry {
                    binding: 1,
                    resource: sys_link_buf.as_entire_binding(),
                },
            ],
        });
        let post_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("post_uniforms"),
            size: 32 * 256,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("post_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });

        // modules shader
        let mk_module = |name: &str| -> ShaderModule {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(name),
                source: ShaderSource::Wgsl(shaders::load(name).into()),
            })
        };
        let bg_mod = mk_module("bg");
        let planets_mod = mk_module("planets");
        let stars_mod = mk_module("stars");
        let agg_mod = mk_module("aggregate");
        let links_mod = mk_module("links");
        let post_mod = mk_module("post");
        let galaxy_mod = mk_module("galaxy");

        let scene_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("scene_pl"),
            bind_group_layouts: &[Some(&globals_bgl), Some(&tile_bgl), Some(&galaxy_bgl)],
            ..Default::default()
        });
        let post_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("post_pl"),
            bind_group_layouts: &[Some(&post_bgl), Some(&bloom_bgl)],
            ..Default::default()
        });
        let bg_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("bg_pl"),
            bind_group_layouts: &[Some(&bg_bgl)],
            ..Default::default()
        });
        let planet_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("planet_pl"),
            bind_group_layouts: &[Some(&globals_bgl), Some(&sys_bgl)],
            ..Default::default()
        });
        let post1_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("post1_pl"),
            bind_group_layouts: &[Some(&post_bgl)],
            ..Default::default()
        });

        let additive = Some(BlendState::ADDITIVE);
        let hdr_target = Some(ColorTargetState {
            format: SCENE_FORMAT,
            blend: additive,
            write_mask: ColorWrites::ALL,
        });
        let mk_pipe_depth = |label: &str,
                             layout: &PipelineLayout,
                             module: &ShaderModule,
                             vs: &str,
                             fs: Option<&str>,
                             topology: PrimitiveTopology,
                             target: &Option<ColorTargetState>,
                             depth_stencil: Option<DepthStencilState>| {
            let frag = fs.map(|f| FragmentState {
                module,
                entry_point: Some(f),
                compilation_options: Default::default(),
                targets: std::slice::from_ref(target),
            });
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: frag,
                primitive: PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let mk_pipe = |label: &str,
                       layout: &PipelineLayout,
                       module: &ShaderModule,
                       vs: &str,
                       fs: Option<&str>,
                       topology: PrimitiveTopology,
                       target: &Option<ColorTargetState>| {
            mk_pipe_depth(label, layout, module, vs, fs, topology, target, None)
        };

        let depth_write_always = Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        });
        let depth_read_only = Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        });
        let depth_opaque = Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Less),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        });

        let bg_target = Some(ColorTargetState {
            format: SCENE_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        });
        let bg_pipeline = mk_pipe_depth(
            "bg",
            &bg_pl,
            &bg_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &bg_target,
            depth_write_always,
        );
        let planet_target = Some(ColorTargetState {
            format: SCENE_FORMAT,
            blend: Some(BlendState::ALPHA_BLENDING),
            write_mask: ColorWrites::ALL,
        });
        let planet_pipeline = mk_pipe_depth(
            "planets",
            &planet_pl,
            &planets_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &planet_target,
            depth_opaque,
        );
        let star_pipeline = mk_pipe_depth(
            "stars",
            &scene_pl,
            &stars_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &hdr_target,
            depth_read_only.clone(),
        );
        let post_target_ldr = Some(ColorTargetState {
            format: TextureFormat::Bgra8Unorm,
            blend: None,
            write_mask: ColorWrites::ALL,
        });
        let blur_ldr_pipeline = mk_pipe(
            "blur_ldr",
            &post1_pl,
            &post_mod,
            "vs_quad",
            Some("fs_blur"),
            PrimitiveTopology::TriangleList,
            &post_target_ldr,
        );
        let halo_pipeline = mk_pipe_depth(
            "halo",
            &scene_pl,
            &stars_mod,
            "vs_halo",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &hdr_target,
            depth_read_only.clone(),
        );
        let agg_pipeline = mk_pipe_depth(
            "agg",
            &scene_pl,
            &agg_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &hdr_target,
            depth_read_only.clone(),
        );
        let link_pipeline = mk_pipe_depth(
            "links",
            &scene_pl,
            &links_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::LineList,
            &hdr_target,
            depth_read_only.clone(),
        );
        let galaxy_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("galaxy_pl"),
            bind_group_layouts: &[Some(&galaxy_bgl)],
            ..Default::default()
        });
        // voile ADDITIF : la galaxie lointaine est une brume ; les vraies
        // étoiles s'ajoutent par-dessus sans occlusion
        let galaxy_target = Some(ColorTargetState {
            format: SCENE_FORMAT,
            blend: Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            write_mask: ColorWrites::ALL,
        });
        let galaxy_pipeline = mk_pipe_depth(
            "galaxy",
            &galaxy_pl,
            &galaxy_mod,
            "vs",
            Some("fs"),
            PrimitiveTopology::TriangleList,
            &galaxy_target,
            depth_read_only,
        );

        let ldr_target = Some(ColorTargetState {
            format: config.surface_format,
            blend: None,
            write_mask: ColorWrites::ALL,
        });
        let bright_target = Some(ColorTargetState {
            format: SCENE_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        });
        let bright_pipeline = mk_pipe(
            "bright",
            &post1_pl,
            &post_mod,
            "vs_quad",
            Some("fs_bright"),
            PrimitiveTopology::TriangleList,
            &bright_target,
        );
        let blur_pipeline = mk_pipe(
            "blur",
            &post1_pl,
            &post_mod,
            "vs_quad",
            Some("fs_blur"),
            PrimitiveTopology::TriangleList,
            &bright_target,
        );
        let upsample_pipeline = mk_pipe(
            "upsample",
            &post1_pl,
            &post_mod,
            "vs_quad",
            Some("fs_upsample"),
            PrimitiveTopology::TriangleList,
            &hdr_target,
        );
        let composite_pipeline = mk_pipe(
            "composite",
            &post_pl,
            &post_mod,
            "vs_quad",
            Some("fs_composite"),
            PrimitiveTopology::TriangleList,
            &ldr_target,
        );

        let (
            scene_tex,
            scene_view,
            depth_tex,
            depth_view,
            bloom_tex,
            bloom_view,
            bloom_ping,
            bloom_ping_view,
        ) = Self::create_targets(device, config.width, config.height, config.render_scale);

        // bind groups post (scene comme source par défaut ; recréés au besoin)
        let post_bg_scene = device.create_bind_group(&BindGroupDescriptor {
            label: Some("post_bg_scene"),
            layout: &post_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&scene_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &post_uniform_buf,
                        offset: 0,
                        size: std::num::NonZeroU64::new(256),
                    }),
                },
            ],
        });
        let composite_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite_bg"),
            layout: &bloom_bgl,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&bloom_view[0]),
            }],
        });

        let bloom_source_bgs = bloom_view
            .iter()
            .map(|v| post_source_bg(device, &post_bgl, &sampler, &post_uniform_buf, v))
            .collect();
        let bloom_ping_bgs = bloom_ping_view
            .iter()
            .map(|v| post_source_bg(device, &post_bgl, &sampler, &post_uniform_buf, v))
            .collect();
        Self {
            config,
            bg_pipeline,
            star_pipeline,
            halo_pipeline,
            agg_pipeline,
            link_pipeline,
            bright_pipeline,
            blur_pipeline,
            upsample_pipeline,
            blur_ldr_pipeline,
            composite_pipeline,
            tile_bgl,
            post_bgl,
            bloom_bgl,
            globals_buf,
            globals_bg,
            bg_bg,
            filter_buf,
            meteor_buf,
            planet_pipeline,
            sys_buf,
            planets_buf,
            sys_bg,
            system_count: 0,
            sys_link_buf,
            sys_link_bg,
            sys_rings_count: 0,
            galaxy_pipeline,
            galaxy_buf,
            galaxy_bg,
            galaxy_count: 0,
            tile_buf,
            tiles: (0..MAX_TILE_SLOTS).map(|_| TileGpu::empty()).collect(),
            scene_tex,
            scene_view,
            depth_tex,
            depth_view,
            bloom_tex,
            bloom_view,
            bloom_ping,
            bloom_ping_view,
            sampler,
            post_uniform_buf,
            post_bg_scene,
            composite_bg,
            bloom_source_bgs,
            bloom_ping_bgs,
            submitted_draw_calls: 0,
            draw_stats: DrawStats::default(),
        }
    }

    fn create_targets(
        device: &Device,
        width: u32,
        height: u32,
        scale: f32,
    ) -> (
        Texture,
        TextureView,
        Texture,
        TextureView,
        Vec<Texture>,
        Vec<TextureView>,
        Vec<Texture>,
        Vec<TextureView>,
    ) {
        let w = ((width as f32) * scale).max(1.0) as u32;
        let h = ((height as f32) * scale).max(1.0) as u32;
        let mk = |w: u32, h: u32, label: &str| {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: SCENE_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            (tex, view)
        };
        // usage COPY_SRC ajouté pour le readback de tests/benchmarks
        let scene_tex = device.create_texture(&TextureDescriptor {
            label: Some("scene"),
            size: Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let scene_view = scene_tex.create_view(&Default::default());
        let depth_tex = device.create_texture(&TextureDescriptor {
            label: Some("scene_depth"),
            size: Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());
        let mut bloom_tex = Vec::new();
        let mut bloom_view = Vec::new();
        let mut bloom_ping = Vec::new();
        let mut bloom_ping_view = Vec::new();
        for i in 0..BLOOM_LEVELS {
            let div = 1u32 << (i + 1);
            let (t, v) = mk(w / div, h / div, &format!("bloom{}", i));
            let (t2, v2) = mk(w / div, h / div, &format!("bloom_ping{}", i));
            bloom_tex.push(t);
            bloom_view.push(v);
            bloom_ping.push(t2);
            bloom_ping_view.push(v2);
        }
        (
            scene_tex,
            scene_view,
            depth_tex,
            depth_view,
            bloom_tex,
            bloom_view,
            bloom_ping,
            bloom_ping_view,
        )
    }

    /// Recrée les cibles après redimensionnement / changement d'échelle.
    /// Clear à zéro de toutes les cibles HDR (scène + bloom) — les textures WebGPU
    /// ne sont pas garanties nulles à la création selon les implémentations.
    pub fn clear_targets(&self, device: &Device, queue: &Queue) {
        let mut enc = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("clear_targets"),
        });
        // La depth n'est attachée qu'à la cible pleine résolution (la scène) :
        // les cibles bloom sont de tailles réduites et WebGPU exige que toutes
        // les attachments d'une passe aient la même extent.
        let mut clear_with = |view: &TextureView, with_depth: bool| {
            let pass = enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("clear"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: if with_depth {
                    Some(RenderPassDepthStencilAttachment {
                        view: &self.depth_view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(1.0),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    })
                } else {
                    None
                },
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            drop(pass);
        };
        clear_with(&self.scene_view, true);
        for v in self.bloom_view.iter().chain(self.bloom_ping_view.iter()) {
            clear_with(v, false);
        }
        queue.submit([enc.finish()]);
    }

    /// Actual physical dimensions of the HDR attachment.
    pub fn scene_size(&self) -> (u32, u32) {
        (self.scene_tex.width(), self.scene_tex.height())
    }

    pub fn sync_config(&mut self, device: &Device, config: RenderConfig) {
        let desired = (
            (config.width as f32 * config.render_scale).max(1.0) as u32,
            (config.height as f32 * config.render_scale).max(1.0) as u32,
        );
        if desired != self.scene_size() {
            self.resize(device, config);
        } else {
            self.config = config;
        }
    }

    pub fn resize(&mut self, device: &Device, config: RenderConfig) {
        self.config = config;
        let (
            scene_tex,
            scene_view,
            depth_tex,
            depth_view,
            bloom_tex,
            bloom_view,
            bloom_ping,
            bloom_ping_view,
        ) = Self::create_targets(device, config.width, config.height, config.render_scale);
        self.scene_tex = scene_tex;
        self.scene_view = scene_view;
        self.depth_tex = depth_tex;
        self.depth_view = depth_view;
        self.bloom_tex = bloom_tex;
        self.bloom_view = bloom_view;
        self.bloom_ping = bloom_ping;
        self.bloom_ping_view = bloom_ping_view;
        self.bloom_source_bgs = self
            .bloom_view
            .iter()
            .map(|v| {
                post_source_bg(
                    device,
                    &self.post_bgl,
                    &self.sampler,
                    &self.post_uniform_buf,
                    v,
                )
            })
            .collect();
        self.bloom_ping_bgs = self
            .bloom_ping_view
            .iter()
            .map(|v| {
                post_source_bg(
                    device,
                    &self.post_bgl,
                    &self.sampler,
                    &self.post_uniform_buf,
                    v,
                )
            })
            .collect();
        // recrée les bind groups qui référencent les vues
        self.post_bg_scene = device.create_bind_group(&BindGroupDescriptor {
            label: Some("post_bg_scene"),
            layout: &self.post_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&self.scene_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.post_uniform_buf,
                        offset: 0,
                        size: std::num::NonZeroU64::new(256),
                    }),
                },
            ],
        });
        self.composite_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite_bg"),
            layout: &self.bloom_bgl,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&self.bloom_view[0]),
            }],
        });
    }

    /// Alloue un slot de tuile et upload les données.
    /// Renvoie le slot, ou None si plus de place (l'appelant doit libérer).
    pub fn upload_tile(
        &mut self,
        device: &Device,
        queue: &Queue,
        slot: usize,
        stars: &[StarInstGpu],
        aggs: &[AggInstGpu],
        links: &[LinkVertGpu],
    ) {
        let t = &mut self.tiles[slot];
        if !stars.is_empty() {
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stars"),
                contents: bytemuck::cast_slice(stars),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            });
            t.star_buf = Some(buf);
            t.star_count = stars.len() as u32;
        } else {
            t.star_buf = None;
            t.star_count = 0;
        }
        if !aggs.is_empty() {
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("aggs"),
                contents: bytemuck::cast_slice(aggs),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            });
            t.agg_buf = Some(buf);
            t.agg_count = aggs.len() as u32;
        } else {
            t.agg_buf = None;
            t.agg_count = 0;
        }
        if !links.is_empty() {
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("links"),
                contents: bytemuck::cast_slice(links),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            });
            t.link_buf = Some(buf);
            t.link_count = links.len() as u32;
        } else {
            t.link_buf = None;
            t.link_count = 0;
        }
        // bind groups par usage (le buffer de stockage diffère).
        // L'uniforme de tuile est bindé sur un seul slot de 256 o (offset dynamique
        // ajouté au set_bind_group) pour rester sous max_uniform_buffer_binding_size.
        let tile_res = BindingResource::Buffer(BufferBinding {
            buffer: &self.tile_buf,
            offset: 0,
            size: std::num::NonZeroU64::new(TILE_UNIFORM_ALIGN),
        });
        let mk_bg = |storage: &Buffer| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("tile_bg"),
                layout: &self.tile_bgl,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tile_res.clone(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: storage.as_entire_binding(),
                    },
                ],
            })
        };
        t.star_bg = t.star_buf.as_ref().map(mk_bg);
        t.agg_bg = t.agg_buf.as_ref().map(mk_bg);
        t.link_bg = t.link_buf.as_ref().map(mk_bg);
        let _ = queue;
    }

    /// Libère un slot (les buffers sont dropped → ressources libérées).
    pub fn free_tile(&mut self, slot: usize) {
        self.tiles[slot] = TileGpu::empty();
    }

    /// Écrit l'uniforme d'une tuile (ancre relative caméra + params LOD).
    pub fn write_tile_uniform(&self, queue: &Queue, slot: usize, tile: &TileUniform) {
        let offset = (slot as u64) * TILE_UNIFORM_ALIGN;
        queue.write_buffer(&self.tile_buf, offset, bytemuck::bytes_of(tile));
    }

    pub fn write_globals(&self, queue: &Queue, g: &GlobalsUniform) {
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(g));
    }

    /// Met à jour le buffer de langages filtrés (jusqu'à 64 ids).
    pub fn set_filter_langs(&self, queue: &Queue, langs: &[u32]) {
        let mut buf = [0u32; 64];
        let n = langs.len().min(64);
        buf[..n].copy_from_slice(&langs[..n]);
        queue.write_buffer(&self.filter_buf, 0, bytemuck::cast_slice(&buf));
    }

    /// Passe de rendu complète. `target` = vue de la cible finale (swapchain ou
    /// texture de test). `draws` = listes produites par la traversée LOD.
    pub fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        target: &TextureView,
        g: &GlobalsUniform,
        draws: &DrawList,
    ) {
        debug_assert_eq!(
            g.resolution,
            [
                self.scene_tex.width() as f32,
                self.scene_tex.height() as f32
            ]
        );
        self.write_globals(queue, g);
        self.draw_stats = draws.stats();
        self.submitted_draw_calls = 0;

        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("frame"),
        });
        let stage = self.config.debug_stage;

        // debug stage 1 : fond seul — désormais traité par le pipeline
        // NORMAL (scène sans univers + composite) : l'ancien blit direct
        // écrivait un pipeline rgba16float dans une cible LDR → echec de
        // validation silencieux, image périmée. \(voir les conditions de draw\)

        // ---- 1. scène HDR ----
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.scene_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(if stage == 3 {
                            Color {
                                r: 1.0,
                                g: 0.0,
                                b: 0.0,
                                a: 1.0,
                            }
                        } else {
                            Color {
                                r: 0.0,
                                g: 0.0,
                                b: 0.0,
                                a: 1.0,
                            }
                        }),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // fond
            if stage != 3 {
                pass.set_pipeline(&self.bg_pipeline);
                pass.set_bind_group(0, &self.bg_bg, &[]);
                self.submitted_draw_calls += 1;
                pass.draw(0..3, 0..1);
            }
            // impostors de galaxies (vue lointaine) — voile additif
            // aligné sur la base réelle du layout
            if stage != 1 && stage != 3 && self.galaxy_count > 0 {
                pass.set_pipeline(&self.galaxy_pipeline);
                pass.set_bind_group(0, &self.galaxy_bg, &[]);
                self.submitted_draw_calls += 1;
                pass.draw(0..GALAXY_VERTICES_PER_INSTANCE, 0..self.galaxy_count);
            }
            // agrégats (loin)
            let mask = if stage >= 4 { stage - 4 } else { 0xF };
            if stage != 1 && stage != 3 && !draws.agg_draws.is_empty() && (mask & 2) != 0 {
                pass.set_pipeline(&self.agg_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(2, &self.galaxy_bg, &[]);
                for d in &draws.agg_draws {
                    if let Some(bg) = &self.tiles[d.slot as usize].agg_bg {
                        pass.set_bind_group(1, bg, &[d.slot * TILE_UNIFORM_ALIGN as u32]);
                        self.submitted_draw_calls += 1;
                        pass.draw(0..6, d.first_instance..d.first_instance + d.instance_count);
                    }
                }
            }
            // liens
            if stage != 1 && stage != 3 && !draws.link_draws.is_empty() && (mask & 4) != 0 {
                pass.set_pipeline(&self.link_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(2, &self.galaxy_bg, &[]);
                for d in &draws.link_draws {
                    if let Some(bg) = &self.tiles[d.slot as usize].link_bg {
                        pass.set_bind_group(1, bg, &[d.slot * TILE_UNIFORM_ALIGN as u32]);
                        self.submitted_draw_calls += 1;
                        pass.draw(d.first_vertex..d.first_vertex + d.vertex_count, 0..1);
                    }
                }
            }
            // anneaux d'orbites du système (mêmes lignes que les liens)
            if stage != 1 && stage != 3 && self.sys_rings_count > 0 {
                pass.set_pipeline(&self.link_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(
                    1,
                    &self.sys_link_bg,
                    &[SYSTEM_SLOT as u32 * TILE_UNIFORM_ALIGN as u32],
                );
                pass.set_bind_group(2, &self.galaxy_bg, &[]);
                self.submitted_draw_calls += 1;
                pass.draw(0..self.sys_rings_count, 0..1);
            }
            // étoiles (additives) avant les planètes : une planète OPAQUE
            // devant une étoile doit la couvrir — l'ordre ancien (planètes
            // avant étoiles) laissait les sprites additives briller À
            // TRAVERS les planètes. Pas de depth buffer : painter's order.
            if stage != 1 && stage != 3 && !draws.star_draws.is_empty() && (mask & 1) != 0 {
                pass.set_pipeline(&self.star_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(2, &self.galaxy_bg, &[]);
                for d in &draws.star_draws {
                    if let Some(bg) = &self.tiles[d.slot as usize].star_bg {
                        pass.set_bind_group(1, bg, &[d.slot * TILE_UNIFORM_ALIGN as u32]);
                        self.submitted_draw_calls += 1;
                        pass.draw(0..6, d.first_instance..d.first_instance + d.instance_count);
                    }
                }
            }
            // halos (voiles discrets) avant les planètes : une planète
            // devant son étoile bloque aussi sa lueur
            if stage != 1 && stage != 3 && !draws.halo_draws.is_empty() && (mask & 8) != 0 {
                pass.set_pipeline(&self.halo_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(2, &self.galaxy_bg, &[]);
                for d in &draws.halo_draws {
                    if let Some(bg) = &self.tiles[d.slot as usize].star_bg {
                        pass.set_bind_group(1, bg, &[d.slot * TILE_UNIFORM_ALIGN as u32]);
                        self.submitted_draw_calls += 1;
                        pass.draw(0..6, d.first_instance..d.first_instance + d.instance_count);
                    }
                }
            }
            // planètes du système sélectionné — DERNIER painter opaque :
            // couvre les étoiles/halos situés derrière ; le masque
            // « derrière le cœur stellaire » (planets.wgsl) gère le passage
            // DERRIÈRE l'étoile hôte.
            if stage != 1 && stage != 3 && self.system_count > 0 {
                pass.set_pipeline(&self.planet_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, &self.sys_bg, &[]);
                self.submitted_draw_calls += 1;
                pass.draw(0..6, 0..self.system_count);
            }
        }

        // ---- 2. bloom ----
        if self.config.bloom && stage < 2 {
            self.bloom_passes(queue, &mut encoder);
            self.submitted_draw_calls +=
                1 + 2 * BLOOM_LEVELS as usize + 2 * (BLOOM_LEVELS as usize - 1);
        }

        // debug stage 8 : blit de bloom[0] ; stage 9 : blit de la scène (après bloom)
        if (stage == 8 || stage == 9) && self.config.bloom {
            let (w0, h0) = self.scene_size();
            #[repr(C)]
            #[derive(Clone, Copy, Pod, Zeroable)]
            struct PostU {
                texel: [f32; 2],
                params: [f32; 2],
                strength: f32,
                exposure: f32,
                resolution: [f32; 2],
                time: f32,
                _pad: [f32; 3],
            }
            let u = PostU {
                texel: [1.0 / w0 as f32, 1.0 / h0 as f32],
                params: [0.0; 2],
                strength: 0.0,
                exposure: 1.0,
                resolution: [w0 as f32, h0 as f32],
                time: g.time,
                _pad: [0.0; 3],
            };
            queue.write_buffer(&self.post_uniform_buf, 30 * 256, bytemuck::bytes_of(&u));
            let bg = device.create_bind_group(&BindGroupDescriptor {
                label: Some("blit_bloom"),
                layout: &self.post_bgl,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Sampler(&self.sampler),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(if stage == 8 {
                            &self.bloom_view[0]
                        } else {
                            &self.scene_view
                        }),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.post_uniform_buf,
                            offset: 0,
                            size: std::num::NonZeroU64::new(256),
                        }),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("blit_bloom"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.blur_ldr_pipeline);
            pass.set_bind_group(0, &bg, &[30 * 256]);
            self.submitted_draw_calls += 1;
            pass.draw(0..3, 0..1);
            drop(pass);
            queue.submit([encoder.finish()]);
            return;
        }

        // ---- 3. composition finale ----
        {
            #[repr(C)]
            #[derive(Clone, Copy, Pod, Zeroable)]
            struct PostU {
                texel: [f32; 2],
                params: [f32; 2],
                strength: f32,
                exposure: f32,
                resolution: [f32; 2],
                time: f32,
                _pad: [f32; 3],
            }
            let u = PostU {
                texel: [
                    1.0 / self.config.width as f32,
                    1.0 / self.config.height as f32,
                ],
                params: [0.0; 2],
                strength: if self.config.bloom && stage < 2 {
                    self.config.bloom_strength
                } else {
                    0.0
                },
                exposure: self.config.exposure,
                resolution: [self.config.width as f32, self.config.height as f32],
                time: g.time,
                _pad: [0.0; 3],
            };
            queue.write_buffer(&self.post_uniform_buf, 31 * 256, bytemuck::bytes_of(&u));
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &self.post_bg_scene, &[31 * 256]);
            pass.set_bind_group(1, &self.composite_bg, &[]);
            self.submitted_draw_calls += 1;
            pass.draw(0..3, 0..1);
        }

        queue.submit([encoder.finish()]);
    }

    fn bloom_passes(&mut self, queue: &Queue, encoder: &mut CommandEncoder) {
        let (w0, h0) = self.scene_size();
        let mut slot: u32 = 0;
        // bright : scène -> bloom[0]
        record_post_pass(
            queue,
            encoder,
            &self.post_uniform_buf,
            &self.post_bg_scene,
            &self.bloom_view[0],
            &self.bright_pipeline,
            slot,
            [1.0 / w0 as f32, 1.0 / h0 as f32],
            [0.75, 0.0],
            [w0 as f32, h0 as f32],
            "bright",
            false,
        );
        slot += 1;
        for i in 0..BLOOM_LEVELS as usize {
            let div = 1u32 << (i + 1);
            let w = (w0 / div).max(1);
            let h = (h0 / div).max(1);
            let texel = [1.0 / w as f32, 1.0 / h as f32];
            // flou H : bloom[i] -> ping[i]
            record_post_pass(
                queue,
                encoder,
                &self.post_uniform_buf,
                &self.bloom_source_bgs[i],
                &self.bloom_ping_view[i],
                &self.blur_pipeline,
                slot,
                texel,
                [0.0, 1.0],
                [w as f32, h as f32],
                "blurH",
                false,
            );
            slot += 1;
            // flou V : ping[i] -> bloom[i]
            record_post_pass(
                queue,
                encoder,
                &self.post_uniform_buf,
                &self.bloom_ping_bgs[i],
                &self.bloom_view[i],
                &self.blur_pipeline,
                slot,
                texel,
                [0.0, 0.0],
                [w as f32, h as f32],
                "blurV",
                false,
            );
            slot += 1;
            // downsample vers le niveau suivant
            if i + 1 < BLOOM_LEVELS as usize {
                record_post_pass(
                    queue,
                    encoder,
                    &self.post_uniform_buf,
                    &self.bloom_source_bgs[i],
                    &self.bloom_view[i + 1],
                    &self.bright_pipeline,
                    slot,
                    texel,
                    [0.0, 0.0],
                    [w as f32, h as f32],
                    "downsample",
                    false,
                );
                slot += 1;
            }
        }
        // upsample additif : bloom[3] -> bloom[2] -> bloom[1] -> bloom[0]
        for i in (1..BLOOM_LEVELS as usize).rev() {
            let src_div = 1u32 << (i + 1);
            let dst_div = 1u32 << i;
            let sw = (w0 / src_div).max(1);
            let sh = (h0 / src_div).max(1);
            let dw = (w0 / dst_div).max(1);
            let dh = (h0 / dst_div).max(1);
            record_post_pass(
                queue,
                encoder,
                &self.post_uniform_buf,
                &self.bloom_source_bgs[i],
                &self.bloom_view[i - 1],
                &self.upsample_pipeline,
                slot,
                [1.0 / sw as f32, 1.0 / sh as f32],
                [0.55, 0.0],
                [dw as f32, dh as f32],
                "upsample",
                true,
            );
            slot += 1;
        }
    }

    /// Copie la scène HDR dans un buffer lisible (tests/benchmarks natifs).
    pub fn readback_scene(
        &self,
        _device: &Device,
        _queue: &Queue,
        encoder: &mut CommandEncoder,
        buf: &Buffer,
        width: u32,
        height: u32,
    ) {
        let bytes_per_row = (width * 8).div_ceil(256) * 256; // rgba16float = 8 o/px, aligné 256
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &self.scene_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}
