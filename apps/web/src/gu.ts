// Pont entre le moteur Rust/wasm (gu-wasm-app) et l'UI React.
// React ne gère que l'interface : tout le rendu 3D et les calculs spatiaux
// vivent dans le wasm.

import type { GalaxyInfo, LabelHit, NavState, PickHit, Stats } from './types';
import { api } from './api';
import { apiUrl, assetUrl } from './config';

// Le module wasm-pack (target web) est servi statiquement depuis /pkg.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type GuModule = any;

interface GuCallbacks {
  onRegionRequest: (depth: number, code: number | string) => void;
  onStats: (s: Stats) => void;
  onPick: (h: PickHit | null) => void;
  onLabels: (l: LabelHit[]) => void;
  onError: (msg: string) => void;
  onDeviceLost: (msg: string) => void;
  onReady: (info: { device: string; width: number; height: number }) => void;
}

type Unsub = () => void;

export class GuBridge {
  mod: GuModule | null = null;
  app: any = null;
  ready = false;
  deviceInfo = '';
  private inflight = new Set<string>();
  private navigationEpoch = 0;
  private repoNavigationListeners = new Set<(id: string | number) => void>();

  onRepoNavigation(fn: (id: string | number) => void): Unsub {
    this.repoNavigationListeners.add(fn);
    return () => this.repoNavigationListeners.delete(fn);
  }
  private statsListeners = new Set<(s: Stats) => void>();
  private labelsListeners = new Set<(l: LabelHit[]) => void>();
  private pickListeners = new Set<(h: PickHit | null) => void>();
  private errorListeners = new Set<(m: string) => void>();
  private deviceLostListeners = new Set<(m: string) => void>();

  onStats(fn: (s: Stats) => void): Unsub {
    this.statsListeners.add(fn);
    return () => this.statsListeners.delete(fn);
  }
  onLabels(fn: (l: LabelHit[]) => void): Unsub {
    this.labelsListeners.add(fn);
    return () => this.labelsListeners.delete(fn);
  }
  onPick(fn: (h: PickHit | null) => void): Unsub {
    this.pickListeners.add(fn);
    return () => this.pickListeners.delete(fn);
  }
  onError(fn: (m: string) => void): Unsub {
    this.errorListeners.add(fn);
    return () => this.errorListeners.delete(fn);
  }
  onDeviceLost(fn: (m: string) => void): Unsub {
    this.deviceLostListeners.add(fn);
    return () => this.deviceLostListeners.delete(fn);
  }

  async init(): Promise<GuModule> {
    if (this.mod) return this.mod;
    const url = assetUrl('pkg/gu_wasm_app.js');
    const mod: GuModule = await import(/* @vite-ignore */ url);
    await mod.default();
    this.mod = mod;
    return mod;
  }

  async checkWebGPU(): Promise<any> {
    const mod = await this.init();
    // checkWebGPU est une méthode statique de la classe UniverseApp (wasm-bindgen).
    return mod.UniverseApp.checkWebGPU();
  }

  /** Crée le moteur sur le canvas et branche les callbacks globaux. */
  async createApp(canvasId: string, config: Record<string, unknown>): Promise<void> {
    const mod = await this.init();
    const cb: GuCallbacks = {
      onRegionRequest: (depth, code) => void this.fetchRegion(depth, code),
      onStats: (s) => this.statsListeners.forEach((f) => f(s)),
      onPick: (h) => this.pickListeners.forEach((f) => f(h)),
      onLabels: (l) => this.labelsListeners.forEach((f) => f(l)),
      onError: (m) => this.errorListeners.forEach((f) => f(m)),
      onDeviceLost: (m) => this.deviceLostListeners.forEach((f) => f(m)),
      onReady: (info) => {
        this.ready = true;
        this.deviceInfo = info.device;
      },
    };
    (window as any).guCallbacks = cb;
    this.app = await mod.UniverseApp.createApp(canvasId, JSON.stringify(config));
  }

  /** Récupère une tuile binaire auprès de l'API et l'injecte dans le moteur. */
  async fetchRegion(depth: number, code: number | string): Promise<void> {
    const key = `${depth}:${code.toString()}`;
    if (this.inflight.has(key) || !this.app) return;
    this.inflight.add(key);
    const app = this.app;
    const codeStr = String(code);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 3500);
    try {
      const r = await fetch(apiUrl(`/api/region?depth=${depth}&code=${encodeURIComponent(codeStr)}`), { signal: controller.signal });
      if (this.app !== app) return;
      if (r.ok && r.status === 200) {
        const buf = await r.arrayBuffer();
        if (buf.byteLength > 0) {
          if (this.app !== app) return;
          app.ingestRegion(new Uint8Array(buf));
          return; // succès : pending nettoyé par l'ingestion
        }
        // 200 vide : région sans données — terminal
        this.app.onRegionResult(depth, codeStr, false, true);
      } else if (r.status === 404 || r.status === 204) {
        // région inexistante : état terminal, plus jamais demandée
        this.app.onRegionResult(depth, codeStr, false, true);
      } else {
        // 5xx / rate limit : retry avec backoff côté moteur
        this.app.onRegionResult(depth, codeStr, false, false);
      }
    } catch {
      // réseau tombé : signale l'échec pour un retry avec backoff
      if (this.app === app) app.onRegionResult(depth, codeStr, false, false);
    } finally {
      clearTimeout(timer);
      this.inflight.delete(key);
    }
  }

  /** Signale le résultat d'une requête de région au moteur (échec → retry backoff, vide → terminal). */
  onRegionResult(depth: number, code: number | string, ok: boolean, empty: boolean): void {
    this.app?.onRegionResult(depth, code, ok, empty);
  }

  start(): void {
    this.app?.start();
  }
  stop(): void {
    this.app?.stop();
  }
  frameManual(dt: number): Stats | null {
    return this.app ? this.app.frameManual(dt) : null;
  }
  resize(w: number, h: number): void {
    this.app?.resize(w, h);
  }
  setMode(mode: 'atlas' | 'free'): void {
    this.app?.setMode(mode);
  }
  toggleMode(): void {
    this.app?.toggleMode();
  }
  setKey(code: string, down: boolean): void {
    this.app?.setKey(code, down);
  }
  lookDelta(dx: number, dy: number): void {
    this.app?.lookDelta(dx, dy);
  }
  panDelta(dx: number, dy: number): void {
    this.app?.panDelta(dx, dy);
  }
  wheel(dy: number): void {
    this.app?.wheel(dy);
  }
  pick(x: number, y: number): PickHit | null {
    this.navigationEpoch++;
    return this.app ? this.app.pick(x, y) : null;
  }
  hover(x: number, y: number): PickHit | null {
    return this.app ? this.app.hover(x, y) : null;
  }
  flyToRepo(id: bigint): boolean {
    return this.app ? this.app.flyToRepo(id) : false;
  }

  /** Resolve the canonical repository even when its spatial tile is not cached. */
  async navigateRepo(id: string | number, knownPos?: [number, number, number]): Promise<void> {
    const epoch = ++this.navigationEpoch;
    if (!this.app) return;
    const valid = (p: [number, number, number] | undefined): p is [number, number, number] =>
      !!p && p.every(Number.isFinite) && p.some(v => v !== 0);
    const notify = () => this.repoNavigationListeners.forEach(f => f(id));
    if (this.app.flyToRepo(BigInt(id))) { notify(); return; }
    let pos = knownPos;
    if (!valid(pos)) {
      const detail = await api.repo(id);
      if (epoch !== this.navigationEpoch) return;
      if (!detail) {
        this.errorListeners.forEach(f => f('Impossible de charger ce repository.'));
        return;
      }
      pos = detail.pos;
    }
    if (epoch !== this.navigationEpoch) return;
    if (valid(pos)) {
      this.app.flyToPos(pos[0], pos[1], pos[2], 800);
      this.app.select(BigInt(id));
    } else {
      // Observed but not positioned: open metadata, never fly to the black hole.
      this.app.select(null);
    }
    notify();
  }
  flyToPos(x: number, y: number, z: number, dist: number): void {
    this.navigationEpoch++;
    this.app?.flyToPos(x, y, z, dist);
  }
  /** Retour à la vue globale : clear l'isolation galaxie + désélection + vol vers le centre. */
  returnToUniverse(): void {
    this.navigationEpoch++;
    this.app?.returnToUniverse();
  }
  /** Vue galaxie isolée PAR IDENTITÉ (community_id stable), pas par sphère. */
  flyToGalaxy(community: number, x: number, y: number, z: number, radius: number): void {
    this.navigationEpoch++;
    this.app?.flyToGalaxy(community, x, y, z, radius);
  }
  /** Vol vers une galaxie depuis son id (label 3D / liste) via les métadonnées moteur. */
  flyToGalaxyById(id: number): void {
    const gs = (this.galaxies() as GalaxyInfo[] | null) ?? [];
    const g = gs.find((x) => Number(x.id) === id);
    if (g) this.flyToGalaxy(Number(g.id), g.centroid[0], g.centroid[1], g.centroid[2], g.radius);
  }
  /** Annulation immédiate du voyage cinématique (Échap). */
  cancelTravel(): void {
    this.navigationEpoch++;
    this.app?.cancelTravel();
  }
  /** État de navigation typé du moteur (source de vérité). */
  navigation(): NavState | null {
    return (this.app?.navigation() as NavState) ?? null;
  }
  visitGalaxyFlagship(x: number, y: number, z: number, radius: number): void {
    this.app?.visitGalaxyFlagship(x, y, z, radius);
  }
  select(id: bigint | null): void {
    this.app?.select(id ?? null);
  }
  ingestMeta(json: string): void {
    this.app?.ingestMeta(json);
  }
  ingestMetaSafe(m: unknown): void {
    try {
      this.app?.ingestMeta(JSON.stringify(m));
    } catch {}
  }
  loadSynthetic(n: number, seed: number): void {
    this.app?.loadSynthetic(n, seed);
  }
  setFilters(json: string): void {
    this.app?.setFilters(json);
  }
  setQuality(tier: number): void {
    this.app?.setQuality(tier);
  }
  setQualityAuto(on: boolean, cap: number): void {
    this.app?.setQualityAuto(on, cap);
  }
  onVisibilityResume(): void {
    this.app?.onVisibilityResume();
  }
  setBloom(on: boolean, strength: number): void {
    this.app?.setBloom(on, strength);
  }
  setExposure(e: number): void {
    this.app?.setExposure(e);
  }
  stats(): Stats | null {
    return this.app ? this.app.stats() : null;
  }
  cameraInfo(): any {
    return this.app ? this.app.cameraInfo() : null;
  }
  labels(): LabelHit[] {
    return this.app ? this.app.labels() : [];
  }
  galaxies(): any[] {
    return this.app ? this.app.galaxies() : [];
  }
  meta(): any {
    return this.app ? this.app.meta() : null;
  }
  isDeviceLost(): boolean {
    return this.app ? this.app.isDeviceLost() : false;
  }
}

export const gu = new GuBridge();
