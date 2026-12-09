// Types échangés avec le moteur wasm et l'API REST.
// Correspondent exactement à la sérialisation serde de gu-data-model
// (vérifiés contre le backend réel).

export interface GpuInfo {
  supported: boolean;
  vendor?: string;
  architecture?: string;
  device?: string;
  description?: string;
}

export interface CameraInfoJson {
  mode: 'atlas' | 'free';
  pos: [number, number, number];
  target: [number, number, number];
  distance: number;
  speed: number;
  transitioning: boolean;
}

/** Stats du moteur (wasm) — propriétés réelles mesurées frame par frame. */
export interface Stats {
  fps: number;
  frame_ms: number;
  draw_calls: number;
  star_instances: number;
  agg_instances: number;
  tiles_loaded: number;
  tiles_requested: number;
  quality: number;
  render_scale: number;
  mode: string;
  camera: CameraInfoJson;
  synthetic: boolean;
  device: string;
  frame_index: number;
  // état de navigation CENTRALISÉ (source de vérité = moteur)
  sel_kind: number; // 0 Universe, 1 Galaxy, 2 Cluster, 3 Repository, 4 Planet, 5 BlackHole
  sel_id: number;
  focus_id: number | null; // community_id de la vue isolée (null = vue globale ; 0 = python, id VALIDE)
  traveling: boolean;
  view_scale: number;
}

export interface NavState {
  sel_kind: number;
  sel_id: number;
  focus_id: number | null;
  traveling: boolean;
  view_scale: number;
}

export interface PickHit {
  id: number | string; // u64 -> BigInt côté JS
  name: string;
  pos: [number, number, number];
  screen: [number, number];
  /** 0 = étoile (repo), 1 = galaxie (communauté) */
  kind: number;
  /** rayon monde utile pour les galaxies, 0 sinon */
  radius: number;
}

export interface LabelHit {
  id: number | string;
  name: string;
  x: number;
  y: number;
  /** 0 = étoile (repo), 1 = galaxie (communauté) */
  kind: number;
  /** Identité de communauté (galaxie propriétaire du repo, ou la galaxie
   *  elle-même). Les repos ne deviennent interactifs qu'en vue galaxie. */
  community: number;
}

// ---- API REST (gu-data-model) ----

export interface UniverseMeta {
  format_version: number;
  generated_at: string;
  data_freshness: string;
  total_repos: number;
  total_stars: number;
  total_galaxies: number;
  total_clusters: number;
  events_window: string;
  source: string;
  universe_half_extent: number;
  octree_max_depth: number;
}

export interface LangCount {
  language: string;
  count: number;
  stars: number;
}

/** /api/languages — id = language_id() (FNV-1a) utilisé par le filtre moteur. */
export interface LangInfo {
  id: number;
  name: string;
  color: [number, number, number];
  count: number;
  stars: number;
}

export interface GalaxyLang {
  language: string;
  count: number;
  stars: number;
}
export interface GalaxyRepo {
  id: number;
  name: string;
  description: string | null;
  stars: number;
  language: string | null;
  pos: number[] | null;
  gained_24h: number | null;
}
export interface GalaxyNeighbor {
  id: number;
  name: string;
  distance: number;
}
export interface GalaxyDetail {
  id: number;
  name: string;
  color: string;
  center: number[];
  radius: number;
  shape: string;
  repo_count: number;
  indexed_count: number;
  languages: GalaxyLang[];
  top_repos: GalaxyRepo[];
  growing: GalaxyRepo[];
  coverage_hours: number;
  covered_24h?: boolean; // la fenêtre 24 h est réellement couverte par l'archive
  neighbors: GalaxyNeighbor[];
}

export interface GalaxyInfo {
  id: number;
  label: string;
  keywords: string[];
  color: [number, number, number];
  centroid: [number, number, number];
  radius: number;
  count: number;
  shape: 'spiral' | 'elliptical' | 'irregular' | 'ring' | 'cloud' | string;
  activity: number;
}

export interface SearchHit {
  id: number | string;
  name: string; // owner/repo
  description: string | null;
  stars: number;
  language: string | null;
  pos: [number, number, number];
  score: number;
}

export interface DataCoverage {
  hours_ingested: number;
  first_hour: string | null;
  last_hour: string | null;
  covered_24h: boolean;
  covered_7d: boolean;
  covered_30d: boolean;
}

export interface Population {
  observed: number;
  enriched: number;
  classified: number;
  positioned: number;
}

export interface GlobalStats {
  repos_indexed: number;
  events_processed: number;
  stars_total: number;
  top_languages: LangCount[];
  fastest_growing_7d: SearchHit[];
  most_active_24h: SearchHit[];
  newest_galaxies: GalaxyInfo[];
  data_coverage: DataCoverage;
  population?: Population;
}

export interface SimilarRepo {
  id: number | string;
  name: string;
  stars: number;
  language: string | null;
  score: number;
  pos: [number, number, number];
}

/** Entrée de l'historique de navigation (pile des destinations visitées). */
export interface NavEntry {
  kind: 'universe' | 'galaxy' | 'repo';
  id?: number | string;
  label: string;
}

export interface RepoRelation {
  id: number | string;
  name: string;
  kind: string;
  weight: number;
  pos: [number, number, number];
}

/** Point d'historique RÉEL d'un compteur GitHub (snapshot observé, jamais interpolé). */
export interface SnapPoint {
  at: string;
  stars: number;
  forks: number;
}

export interface RepoDetail {
  id: number | string;
  name: string;
  description: string | null;
  owner: string;
  owner_avatar: string | null;
  language: string | null;
  stars: number;
  forks: number;
  open_issues: number;
  watchers: number;
  created_at: string | null;
  last_push_at: string | null;
  updated_at: string | null;
  observed_at: string;
  is_fresh: boolean;
  source: string;
  topics: string[];
  homepage: string | null;
  license: string | null;
  /// Nouvelles stars OBSERVÉES via GH Archive (>= 0). null = fenêtre non couverte.
  growth_24h: number | null;
  growth_7d: number | null;
  growth_30d: number | null;
  /// Croissance NETTE des stars depuis les snapshots GitHub — SIGNÉE (peut être négative).
  net_growth_7d: number | null;
  /** intervalle RÉEL entre les deux snapshots (heures) — jamais un faux « 7 j » */
  net_growth_window_h: number | null;
  /// Couverture réelle de la collecte (heures GH Archive ingérées, fenêtres valables)
  data_coverage: DataCoverage;
  activity_score: number | null;
  pos: [number, number, number];
  community: number | null;
  cluster: number | null;
  similar: SimilarRepo[];
  relations: RepoRelation[];
  readme_excerpt: string | null;
  html_url: string;
}
