import type { GalaxyDetail, GalaxyInfo, GlobalStats, LangInfo, RepoDetail, SearchHit, SnapPoint, UniverseMeta } from './types';
import { apiUrl } from './config';

// Petit client REST vers le backend Rust (axum). En l'absence de backend
// (démo moteur autonome), les appels échouent silencieusement et l'UI
// affiche des valeurs indisponibles plutôt que des données inventées.

async function get<T>(url: string): Promise<T | null> {
  try {
    const r = await fetch(apiUrl(url), { headers: { Accept: 'application/json' } });
    if (!r.ok) return null;
    return (await r.json()) as T;
  } catch {
    return null;
  }
}

export const api = {
  meta: () => get<UniverseMeta>('/api/meta'),
  stats: () => get<GlobalStats>('/api/stats'),
  galaxies: () => get<GalaxyInfo[]>('/api/galaxies'),
  galaxy: (id: number) => get<GalaxyDetail>(`/api/galaxy/${id}`),
  languages: () => get<LangInfo[]>('/api/languages'),
  search: (q: string) => get<{ hits: SearchHit[] }>(`/api/search?q=${encodeURIComponent(q)}&limit=12`),
  repo: (id: string | number) => get<RepoDetail>(`/api/repo/${id}?live=true`),
  repoHistory: (id: string | number) => get<SnapPoint[]>(`/api/repo/${id}/history`),
  fetchRepo: (name: string) =>
    get<{ hit: SearchHit | null }>(`/api/fetch?repo=${encodeURIComponent(name)}`),
};
