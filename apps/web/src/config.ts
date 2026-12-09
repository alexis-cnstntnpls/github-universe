// Origine de l'API de données. Vide = même origine (dev / serveur unique) ;
// en production GitHub Pages, VITE_API_BASE pointe vers l'API sur Oracle
// (ex. https://api.constantinopoulos.fr).
export const API_BASE: string = (import.meta.env.VITE_API_BASE ?? '').replace(/\/+$/, '');

export const apiUrl = (path: string): string => `${API_BASE}${path}`;

// Préfixe des fichiers statiques : '/' en local, '/<repo>/' sur GitHub Pages.
export const assetUrl = (path: string): string => `${import.meta.env.BASE_URL}${path.replace(/^\/+/, '')}`;
