//! # gu-data-model
//!
//! Types de données partagés entre le backend (Axum/PostgreSQL), le pipeline
//! d'ingestion et le moteur wasm (client). Inclut le format binaire versionné
//! des tuiles de région streamées vers le moteur graphique.
//!
//! Aucune statistique n'est inventée ici : tous les champs sont des données
//! GitHub réelles ou des dérivés documentés (voir `docs/data-format.md`).

use serde::{Deserialize, Serialize};

/// Identifiant numérique stable GitHub d'un repository.
pub type RepoId = u64;

/// Identifiant de communauté (galaxie).
pub type CommunityId = u32;
/// Identifiant d'amas stellaire.
pub type ClusterId = u32;

// ---------------------------------------------------------------------------
// Couleurs de langages (valeurs hex officielles GitHub Linguist — données
// factuelles, pas du code copié).
// ---------------------------------------------------------------------------

/// Couleur RGB associée à un langage principal de repository.
/// id numérique stable d'un langage (hash FNV-1a du nom en minuscules, 1..100000).
pub fn language_id(language: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in language.to_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    (h % 100_000 + 1) as u16
}

pub fn language_color(language: &str) -> [u8; 3] {
    let hex: u32 = match language {
        "Rust" => 0xdea584,
        "JavaScript" => 0xf1e05a,
        "TypeScript" => 0x3178c6,
        "Python" => 0x3572A5,
        "Go" => 0x00ADD8,
        "C" => 0x555555,
        "C++" => 0xf34b7d,
        "C#" => 0x178600,
        "Java" => 0xb07219,
        "Ruby" => 0x701516,
        "PHP" => 0x4F5D95,
        "Swift" => 0xF05138,
        "Kotlin" => 0xA97BFF,
        "Scala" => 0xc22d40,
        "Haskell" => 0x5e5086,
        "Lua" => 0x000080,
        "Dart" => 0x00B4AB,
        "Elixir" => 0x6e4a7e,
        "Erlang" => 0xB83998,
        "Clojure" => 0xdb5855,
        "Shell" => 0x89e051,
        "HTML" => 0xe34c26,
        "CSS" => 0x563d7c,
        "Vue" => 0x41b883,
        "Jupyter Notebook" => 0xDA5B0B,
        "R" => 0x198CE7,
        "Julia" => 0xa270ba,
        "Perl" => 0x0298c3,
        "Objective-C" => 0x438eff,
        "Objective-C++" => 0x6866fb,
        "Assembly" => 0x6E4C13,
        "Dockerfile" => 0x384d54,
        "Makefile" => 0x427819,
        "Zig" => 0xec915c,
        "Nim" => 0xffc200,
        "OCaml" => 0x3be133,
        "GDScript" => 0x355570,
        "Solidity" => 0xAA6746,
        "PowerShell" => 0x012456,
        "Groovy" => 0x4298b8,
        "MATLAB" => 0xe16737,
        "Fortran" => 0x4d41b1,
        "CUDA" => 0x3A4E3A,
        "TeX" => 0x3D6117,
        "Vim Script" => 0x199f4b,
        "Emacs Lisp" => 0xc065db,
        "WebAssembly" => 0x04133b,
        "GLSL" | "HLSL" | "WGSL" => 0x5b9bd5,
        "SQL" | "PLpgSQL" => 0xe38c00,
        "Astro" => 0xff5a03,
        "Svelte" => 0xff3e00,
        _ => 0x8a8f98, // gris neutre pour langages inconnus
    };
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

// ---------------------------------------------------------------------------
// Propriétés visuelles d'une étoile (dérivées de données réelles)
// ---------------------------------------------------------------------------

/// Drapeaux d'événements cosmiques (données réelles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarFlags(pub u8);

impl StarFlags {
    pub const NONE: StarFlags = StarFlags(0);
    /// Croissance exceptionnelle récente des stars (événement Watch massif).
    pub const SUPERNOVA: StarFlags = StarFlags(1 << 0);
    /// Événement récent notable (release, fork viral) — comète.
    pub const COMET: StarFlags = StarFlags(1 << 1);
    /// Forte activité récente (pushes) — pulsation.
    pub const PULSING: StarFlags = StarFlags(1 << 2);
    /// Halo d'importance (top popularité) — rendu halo lumineux.
    pub const HALO: StarFlags = StarFlags(1 << 3);
    /// Projet de référence (forké massivement / cité comme dépendance).
    pub const HUB: StarFlags = StarFlags(1 << 4);

    pub fn has(self, f: StarFlags) -> bool {
        self.0 & f.0 != 0
    }
    pub fn contains(self, other: StarFlags) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn bits(self) -> u8 {
        self.0
    }
    pub fn from_bits(b: u8) -> Self {
        StarFlags(b)
    }
}

/// Propriétés visuelles d'une étoile, toutes dérivées de métriques réelles :
/// - `size` : échelle logarithmique de la popularité historique (stars).
/// - `color` : couleur du langage principal.
/// - `intensity` : luminosité = croissance récente des stars (log).
/// - `pulse` : phase de pulsation liée à l'activité récente (pushes/24h).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VisualProps {
    pub size: f32,
    pub color: [u8; 4],
    pub intensity: f32,
    pub pulse: f32,
    pub flags: StarFlags,
}

/// Étoile = repository GitHub. Position absolue en f64 (grande échelle).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Star {
    pub id: RepoId,
    pub name: String, // "owner/repo"
    pub pos: [f64; 3],
    pub visual: VisualProps,
    pub stars: u64,
    pub forks: u32,
    pub open_issues: u32,
    pub activity: f32, // score d'activité récente normalisé 0..1
    pub growth: f32,   // croissance récente des stars (log)
    pub language: Option<String>,
    pub community: CommunityId,
    pub cluster: ClusterId,
}

/// Galaxie = écosystème technologique (communauté détectée automatiquement).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GalaxyInfo {
    pub id: CommunityId,
    pub label: String,
    pub keywords: Vec<String>,
    pub color: [u8; 3],
    pub centroid: [f64; 3],
    pub radius: f64,
    pub count: u64,
    pub shape: GalaxyShape,
    pub activity: f32,
    /// Base orthonormée du disque : [eu, ev, en] — en = normale. L'impostor
    /// de vue lointaine reconstruit le disque dans CETTE base pour rester
    /// aligné sur les positions réelles des repos (bras du layout).
    #[serde(default = "default_galaxy_basis")]
    pub basis: [[f64; 3]; 3],
}

/// Base par défaut (axe X plan, axe Z plan, normale Y) pour les galaxies
/// d'un ancien snapshot sans base persistée.
pub fn default_galaxy_basis() -> [[f64; 3]; 3] {
    [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GalaxyShape {
    Spiral,
    Elliptical,
    Irregular,
    Cloud,
    Ring,
}

/// Amas stellaire au sein d'une galaxie.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterInfo {
    pub id: ClusterId,
    pub galaxy: CommunityId,
    pub label: String,
    pub centroid: [f64; 3],
    pub radius: f64,
    pub count: u64,
}

// ---------------------------------------------------------------------------
// Tuile de région — format binaire streamé vers le moteur (versionné)
// ---------------------------------------------------------------------------

pub mod wire {
    //! Format binaire compact "GUR1" (little-endian) d'une tuile de région.
    //!
    //! Layout :
    //! ```text
    //!  0  : magic "GUR1" (4o)
    //!  4  : version u32 = 1
    //!  8  : depth u8, node_code u64 (Morton), anchor 3xf64
    //!  48 : n_stars u32, n_aggs u32, n_links u32, n_names u32
    //!  64 : stars[n_stars]      (48 o chacun, voir WIRE_STAR_SIZE)
    //!      aggs[n_aggs]        (40 o)
    //!      links[n_links]      (24 o)
    //!      names : n_names x (u16 len + utf8) — aligné sur stars quand présent
    //! ```
    use super::*;
    use thiserror::Error;

    pub const MAGIC: &[u8; 4] = b"GUR1";
    pub const VERSION: u32 = 2; // v2 : WireStar.community (u16) occupe le padding
    pub const WIRE_STAR_SIZE: usize = 48;
    pub const WIRE_AGG_SIZE: usize = 40;
    pub const WIRE_LINK_SIZE: usize = 24;
    pub const HEADER_SIZE: usize = 64;

    #[derive(Debug, Error)]
    pub enum WireError {
        #[error("magic invalide")]
        BadMagic,
        #[error("version non supportée: {0}")]
        BadVersion(u32),
        #[error("buffer tronqué ({needed} octets requis, {have} fournis)")]
        Truncated { needed: usize, have: usize },
        #[error("données invalides: {0}")]
        Invalid(String),
    }

    /// Étoile sérialisée (48 octets).
    #[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, PartialEq)]
    #[repr(C)]
    pub struct WireStar {
        pub id: u64,
        pub pos: [f32; 3], // relatif à l'ancre de la tuile
        pub size: f32,
        pub color: u32, // RGBA8
        pub pulse: f32,
        pub intensity: f32,
        pub lang: u16,      // id de langage (0 = inconnu) — filtres
        pub stars_log: u16, // log10(stars+1) * 100 — filtres popularité
        /// identifiant de communauté (galaxie) RÉEL du repo — la vue isolée
        /// filtre par IDENTITÉ exacte, pas par sphère géométrique (audit P0)
        pub community: u16,
        pub flags: u8,
        pub _pad: [u8; 5],
    }

    impl WireStar {
        pub fn from_star(s: &Star, anchor: [f64; 3]) -> Self {
            let c = s.visual.color;
            Self {
                id: s.id,
                pos: [
                    (s.pos[0] - anchor[0]) as f32,
                    (s.pos[1] - anchor[1]) as f32,
                    (s.pos[2] - anchor[2]) as f32,
                ],
                size: s.visual.size,
                color: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                pulse: s.visual.pulse,
                intensity: s.visual.intensity,
                lang: 0,
                stars_log: ((s.stars as f64 + 1.0).log10() * 100.0) as u16,
                community: 0,
                flags: s.visual.flags.bits(),
                _pad: [0; 5],
            }
        }
    }

    /// Agrégat d'un nœud enfant (pour le LOD lointain).
    #[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, PartialEq)]
    #[repr(C)]
    pub struct WireAgg {
        pub code: u64,
        pub count: u32,
        pub centroid: [f32; 3], // relatif à l'ancre
        pub size: f32,          // taille monde du nœud
        pub color: u32,         // couleur moyenne RGBA8
        pub activity: f32,      // activité agrégée 0..1
        pub flags: u8,
        pub _pad: [u8; 3],
    }

    /// Lien relationnel (tuiles profondes uniquement).
    #[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, PartialEq)]
    #[repr(C)]
    pub struct WireLink {
        pub a: u64,
        pub b: u64,
        pub weight: f32,
        pub _pad: [u8; 4],
    }

    /// Tuile complète.
    #[derive(Debug, Clone, Default)]
    pub struct RegionTile {
        pub depth: u8,
        pub node_code: u64,
        pub anchor: [f64; 3],
        pub stars: Vec<WireStar>,
        pub aggs: Vec<WireAgg>,
        pub links: Vec<WireLink>,
        /// Noms des étoiles, parallèles à `stars` (présent seulement en tuile profonde).
        pub names: Vec<String>,
    }

    impl RegionTile {
        pub fn encode(&self) -> Vec<u8> {
            let n_names = self.names.len();
            let mut cap = HEADER_SIZE
                + self.stars.len() * WIRE_STAR_SIZE
                + self.aggs.len() * WIRE_AGG_SIZE
                + self.links.len() * WIRE_LINK_SIZE;
            for n in &self.names {
                cap += 2 + n.len();
            }
            let mut out = Vec::with_capacity(cap);
            out.extend_from_slice(MAGIC);
            out.extend_from_slice(&VERSION.to_le_bytes());
            out.push(self.depth);
            out.extend_from_slice(&[0u8; 7]); // alignement
            out.extend_from_slice(&self.node_code.to_le_bytes());
            for a in &self.anchor {
                out.extend_from_slice(&a.to_le_bytes());
            }
            out.extend_from_slice(&(self.stars.len() as u32).to_le_bytes());
            out.extend_from_slice(&(self.aggs.len() as u32).to_le_bytes());
            out.extend_from_slice(&(self.links.len() as u32).to_le_bytes());
            out.extend_from_slice(&(n_names as u32).to_le_bytes());
            debug_assert_eq!(out.len(), HEADER_SIZE);
            out.extend_from_slice(bytemuck::cast_slice(&self.stars));
            out.extend_from_slice(bytemuck::cast_slice(&self.aggs));
            out.extend_from_slice(bytemuck::cast_slice(&self.links));
            for n in &self.names {
                let len = n.len().min(u16::MAX as usize) as u16;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&n.as_bytes()[..len as usize]);
            }
            out
        }

        pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
            if buf.len() < HEADER_SIZE {
                return Err(WireError::Truncated {
                    needed: HEADER_SIZE,
                    have: buf.len(),
                });
            }
            if &buf[0..4] != MAGIC {
                return Err(WireError::BadMagic);
            }
            let version = u32::from_le_bytes(buf[4..8].try_into().unwrap());
            if version != VERSION {
                return Err(WireError::BadVersion(version));
            }
            let depth = buf[8];
            let node_code = u64::from_le_bytes(buf[16..24].try_into().unwrap());
            let anchor = [
                f64::from_le_bytes(buf[24..32].try_into().unwrap()),
                f64::from_le_bytes(buf[32..40].try_into().unwrap()),
                f64::from_le_bytes(buf[40..48].try_into().unwrap()),
            ];
            let n_stars = u32::from_le_bytes(buf[48..52].try_into().unwrap()) as usize;
            let n_aggs = u32::from_le_bytes(buf[52..56].try_into().unwrap()) as usize;
            let n_links = u32::from_le_bytes(buf[56..60].try_into().unwrap()) as usize;
            let n_names = u32::from_le_bytes(buf[60..64].try_into().unwrap()) as usize;

            let mut need = HEADER_SIZE
                + n_stars * WIRE_STAR_SIZE
                + n_aggs * WIRE_AGG_SIZE
                + n_links * WIRE_LINK_SIZE;
            if buf.len() < need {
                return Err(WireError::Truncated {
                    needed: need,
                    have: buf.len(),
                });
            }
            let mut stars = Vec::with_capacity(n_stars);
            for i in 0..n_stars {
                let off = HEADER_SIZE + i * WIRE_STAR_SIZE;
                stars.push(bytemuck::pod_read_unaligned(
                    &buf[off..off + WIRE_STAR_SIZE],
                ));
            }
            let mut off = HEADER_SIZE + n_stars * WIRE_STAR_SIZE;
            let mut aggs = Vec::with_capacity(n_aggs);
            for _ in 0..n_aggs {
                aggs.push(bytemuck::pod_read_unaligned(&buf[off..off + WIRE_AGG_SIZE]));
                off += WIRE_AGG_SIZE;
            }
            let mut links = Vec::with_capacity(n_links);
            for _ in 0..n_links {
                links.push(bytemuck::pod_read_unaligned(
                    &buf[off..off + WIRE_LINK_SIZE],
                ));
                off += WIRE_LINK_SIZE;
            }
            let mut names = Vec::with_capacity(n_names);
            for _ in 0..n_names {
                if off + 2 > buf.len() {
                    return Err(WireError::Truncated {
                        needed: off + 2,
                        have: buf.len(),
                    });
                }
                let len = u16::from_le_bytes(buf[off..off + 2].try_into().unwrap()) as usize;
                off += 2;
                need = off + len;
                if buf.len() < need {
                    return Err(WireError::Truncated {
                        needed: need,
                        have: buf.len(),
                    });
                }
                names.push(String::from_utf8_lossy(&buf[off..off + len]).into_owned());
                off += len;
            }
            if n_names > 0 && n_names != n_stars {
                return Err(WireError::Invalid(format!(
                    "n_names={n_names} != n_stars={n_stars}"
                )));
            }
            Ok(RegionTile {
                depth,
                node_code,
                anchor,
                stars,
                aggs,
                links,
                names,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Réponses API (JSON)
// ---------------------------------------------------------------------------

/// Fiche détaillée d'un repository (données réelles uniquement ; champs
/// `Option` = non disponible, jamais de valeur fictive).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDetail {
    pub id: RepoId,
    pub name: String,
    pub description: Option<String>,
    pub owner: String,
    pub owner_avatar: Option<String>,
    pub language: Option<String>,
    pub stars: u64,
    pub forks: u32,
    pub open_issues: u32,
    pub watchers: u32,
    pub created_at: Option<String>,
    pub last_push_at: Option<String>,
    pub updated_at: Option<String>,
    /// Instant où les compteurs ont été observés directement via GitHub REST.
    pub observed_at: String,
    /// Vrai si l'observation REST a moins de 15 minutes.
    pub is_fresh: bool,
    /// Provenance explicite de la fiche (jamais déduite du rendu).
    pub source: String,
    pub topics: Vec<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Nouvelles stars OBSERVÉES via GH Archive sur la fenêtre (>= 0,
    /// jamais négatif : un unwatch ne produit pas d'événement).
    /// None = fenêtre NON couverte par la collecte (ne pas afficher 0 !).
    pub growth_24h: Option<i64>,
    pub growth_7d: Option<i64>,
    pub growth_30d: Option<i64>,
    /// Croissance NETTE des stars entre deux snapshots de compteurs GitHub
    /// SIGNÉE : peut être négative. None = pas assez de snapshots.
    pub net_growth_7d: Option<i64>,
    /// Intervalle RÉEL couvert par les deux snapshots utilisés (heures) —
    /// jamais 7 jours de label si les observations couvrent moins (audit :
    /// « ne pas présenter deux snapshots quelconques comme une croissance
    /// nette sur 7 jours »).
    pub net_growth_window_h: Option<i64>,
    /// Couverture réelle de la collecte (heures ingérées, fenêtres valables)
    pub data_coverage: DataCoverage,
    pub activity_score: Option<f32>,
    pub pos: [f64; 3],
    pub community: Option<CommunityId>,
    pub cluster: Option<ClusterId>,
    pub similar: Vec<SimilarRepo>,
    pub relations: Vec<RepoRelation>,
    pub readme_excerpt: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimilarRepo {
    pub id: RepoId,
    pub name: String,
    pub stars: u64,
    pub language: Option<String>,
    pub score: f32,
    pub pos: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoRelation {
    pub id: RepoId,
    pub name: String,
    pub kind: RelationKind,
    pub weight: f32,
    pub pos: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Similar,
    ForkOf,
    Dependency,
    SameOwner,
    ContributorOverlap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: RepoId,
    pub name: String,
    pub description: Option<String>,
    pub stars: u64,
    pub language: Option<String>,
    pub pos: [f64; 3],
    pub score: f32,
}

/// Métadonnées globales de l'univers (chiffres réels issus de la base).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniverseMeta {
    pub format_version: u32,
    pub generated_at: String,
    pub data_freshness: String, // dernière heure GH Archive ingérée
    pub total_repos: u64,
    pub total_stars: u64,
    pub total_galaxies: u32,
    pub total_clusters: u32,
    pub events_window: String, // ex. "2026-11-21T00 .. 2026-11-23T21"
    pub source: String,        // "GH Archive + GitHub REST API"
    pub universe_half_extent: f64,
    pub octree_max_depth: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalStats {
    pub repos_indexed: u64,
    pub events_processed: u64,
    pub stars_total: u64,
    pub top_languages: Vec<LangCount>,
    pub fastest_growing_7d: Vec<SearchHit>,
    pub most_active_24h: Vec<SearchHit>,
    pub newest_galaxies: Vec<GalaxyInfo>,
    /// Couverture réelle de la collecte GH Archive : indique quelles fenêtres
    /// (24 h / 7 j / 30 j) sont réellement calculables.
    pub data_coverage: DataCoverage,
    /// Périmètres de population DIFFÉRENCIÉS : un repo observé dans GH
    /// Archive n'est ni enrichi, ni classifié, ni positionné. Ne jamais
    /// présenter les observés comme « indexés ».
    pub population: Population,
}

/// Périmètres réels de la population — chaque étage du pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Population {
    /// repos OBSERVÉS : vus dans les événements GH Archive (nom connu,
    /// stars souvent inconnues — métadonnées minimales).
    pub observed: u64,
    /// repos ENRICHIS : métadonnées réelles récupérées via l'API GitHub
    /// (description, topics, langage, stars…).
    pub enriched: u64,
    /// repos CLASSIFIÉS : rattachés à une communauté (galaxie).
    pub classified: u64,
    /// repos POSITIONNÉS : coordonnées spatiales calculées → présents
    /// dans l'univers rendu.
    pub positioned: u64,
}

/// Couverture RÉELLE de la collecte d'événements — jamais de chiffre
/// présenté comme une fenêtre complète si seules quelques heures sont
/// ingérées.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataCoverage {
    /// heures GH Archive distinctes réellement ingérées
    pub hours_ingested: i64,
    /// première / dernière heure ingérée (RFC3339)
    pub first_hour: Option<String>,
    pub last_hour: Option<String>,
    /// fenêtres couvertes : toutes les heures attendues y sont présentes
    pub covered_24h: bool,
    pub covered_7d: bool,
    pub covered_30d: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LangCount {
    pub language: String,
    pub count: u64,
    pub stars: u64,
}

#[cfg(test)]
mod tests {
    use super::wire::*;
    use super::*;

    fn sample_tile() -> RegionTile {
        
        RegionTile {
            depth: 7,
            node_code: 0xABCDEF,
            anchor: [1.0e6, -2.0e6, 3.5e5],
            stars: vec![
                WireStar {
                    id: 12345,
                    pos: [1.0, 2.0, 3.0],
                    size: 4.5,
                    color: 0xFF00FF00,
                    pulse: 0.25,
                    intensity: 0.9,
                    lang: 7,
                    stars_log: 512,
                    community: 3,
                    flags: StarFlags::SUPERNOVA.bits() | StarFlags::HALO.bits(),
                    _pad: [0; 5],
                },
                WireStar {
                    id: 999_999_999,
                    pos: [-10.5, 0.0, 7.25],
                    size: 1.0,
                    color: 0x123456FF,
                    pulse: 3.0,
                    intensity: 0.1,
                    lang: 0,
                    stars_log: 0,
                    community: 3,
                    flags: 0,
                    _pad: [0; 5],
                },
            ],
            aggs: vec![WireAgg {
                code: 42,
                count: 1000,
                centroid: [5.0, 6.0, 7.0],
                size: 500.0,
                color: 0xFFFFFFFF,
                activity: 0.5,
                flags: 0,
                _pad: [0; 3],
            }],
            links: vec![WireLink {
                a: 1,
                b: 2,
                weight: 0.75,
                _pad: [0; 4],
            }],
            names: vec!["torvalds/linux".into(), "octocat/hello".into()],
        }
    }

    #[test]
    fn wire_roundtrip() {
        let t = sample_tile();
        let bytes = t.encode();
        assert_eq!(&bytes[0..4], MAGIC);
        let t2 = RegionTile::decode(&bytes).expect("decode");
        assert_eq!(t2.depth, t.depth);
        assert_eq!(t2.node_code, t.node_code);
        assert_eq!(t2.anchor, t.anchor);
        assert_eq!(t2.stars, t.stars);
        assert_eq!(t2.aggs, t.aggs);
        assert_eq!(t2.links, t.links);
        assert_eq!(t2.names, t.names);
    }

    #[test]
    fn wire_rejects_bad_magic() {
        let mut bytes = sample_tile().encode();
        bytes[0] = b'X';
        assert!(matches!(
            RegionTile::decode(&bytes),
            Err(WireError::BadMagic)
        ));
    }

    #[test]
    fn wire_rejects_truncated() {
        let bytes = sample_tile().encode();
        assert!(matches!(
            RegionTile::decode(&bytes[..HEADER_SIZE + 10]),
            Err(WireError::Truncated { .. })
        ));
    }

    #[test]
    fn language_colors_stable() {
        assert_eq!(language_color("Rust"), [0xde, 0xa5, 0x84]);
        assert_eq!(language_color("InconnuXYZ"), [0x8a, 0x8f, 0x98]);
    }
}
