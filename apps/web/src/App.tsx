import { useCallback, useEffect, useRef, useState } from 'react';
import { gu } from './gu';
import { api } from './api';
import type { GalaxyInfo, GlobalStats, GpuInfo, LabelHit, NavEntry, PickHit, Stats, UniverseMeta } from './types';
import Home from './ui/Home';
import Hud from './ui/Hud';
import RepoPanel from './ui/RepoPanel';
import GalaxyPanel from './ui/GalaxyPanel';
import Labels from './ui/Labels';
import { apiUrl } from './config';

type Phase = 'checking' | 'no-webgpu' | 'home' | 'explore';

export default function App() {
  const [phase, setPhase] = useState<Phase>('checking');
  const [gpuInfo, setGpuInfo] = useState<GpuInfo | null>(null);
  const [loadMsg, setLoadMsg] = useState('Initialisation du moteur Rust/WebGPU…');
  const [stats, setStats] = useState<GlobalStats | null>(null);
  const [meta, setMeta] = useState<UniverseMeta | null>(null);
  const [galaxyCatalog, setGalaxyCatalog] = useState<GalaxyInfo[]>([]);
  const [engineStats, setEngineStats] = useState<Stats | null>(null);
  const [labels, setLabels] = useState<LabelHit[]>([]);
  const [picked, setPicked] = useState<PickHit | null>(null);
  const [hover, setHover] = useState<{ hit: PickHit | null; x: number; y: number }>({ hit: null, x: 0, y: 0 });
  const [selectedRepo, setSelectedRepo] = useState<string | number | null>(null);
  const [selectedGalaxy, setSelectedGalaxy] = useState<number | null>(null);
  // Historique de navigation : pile des destinations visitées (la dernière =
  // courante). Le bouton « ‹ » du fil d'Ariane rejoue la précédente.
  const [navHistory, setNavHistory] = useState<NavEntry[]>([{ kind: 'universe', label: 'Univers' }]);
  const replayingRef = useRef(false);
  const pushNav = useCallback((e: NavEntry) => {
    if (replayingRef.current) return;
    setNavHistory((h) => [...h.slice(-49), e]);
  }, []);
  const replayNav = useCallback((e: NavEntry) => {
    replayingRef.current = true;
    try {
      if (e.kind === 'universe') {
        gu.returnToUniverse();
        setSelectedGalaxy(null);
        setSelectedRepo(null);
      } else if (e.kind === 'galaxy' && e.id != null) {
        gu.flyToGalaxyById(Number(e.id));
        setSelectedRepo(null);
        setSelectedGalaxy(Number(e.id));
      } else if (e.kind === 'repo' && e.id != null) {
        void gu.navigateRepo(e.id);
      }
    } finally {
      setTimeout(() => { replayingRef.current = false; }, 300);
    }
  }, []);
  const goBack = useCallback(() => {
    setNavHistory((h) => {
      if (h.length < 2) return h;
      const prev = h[h.length - 2];
      replayNav(prev);
      return h.slice(0, -1);
    });
  }, [replayNav]);
  // Chaque navigation vers un repository (peu importe le chemin : clic 3D,
  // label, palette, projet similaire, planète) est enregistrée UNE fois ici.
  useEffect(() => {
    return gu.onRepoNavigation((id) => {
      pushNav({ kind: 'repo', id, label: `repo #${String(id)}` });
      void api.repo(id).then((d) => {
        if (d) setNavHistory((h) => h.map((e) => (e.kind === 'repo' && String(e.id) === String(id) ? { ...e, label: d.name } : e)));
      });
    });
  }, [pushNav]);
  const [error, setError] = useState<string | null>(null);
  const [deviceLost, setDeviceLost] = useState<string | null>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const dragRef = useRef<{ x: number; y: number; button: number; moved: boolean } | null>(null);
  /** id de communauté → nom lisible de la galaxie (fil d'Ariane / labels). */
  const galaxyNamesRef = useRef<Map<number, string>>(new Map());

  // ---- rendu synthétique : capture E2E ou démo interactive locale ----
  useEffect(() => {
    const shot = location.search.includes('shot=1');
    const demo = location.search.includes('demo=1');
    if (!shot && !demo) return;
    let labelSyncTimer: number | undefined;
    void (async () => {
      try {
        // La démo utilise le vrai canvas React afin de bénéficier des mêmes
        // contrôles souris/clavier et du même ResizeObserver que l'application.
        if (demo) {
          setPhase('explore');
          await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        }
        const mod = await gu.init();
        (window as any).guCallbacks = {
          onRegionRequest: () => {},
          onStats: (s: Stats) => setEngineStats(s),
          onPick: (h: PickHit | null) => setPicked(h),
          onLabels: (l: LabelHit[]) => setLabels(l),
          onError: (m: string) => setError(m),
          onDeviceLost: (m: string) => setDeviceLost(m),
          onReady: (info: { device: string }) => setGpuInfo({ supported: true, device: info.device }),
        };
        const app = await mod.UniverseApp.createApp(
          'scene',
          JSON.stringify(demo ? { bloom: true, quality: 1, auto_quality: false } : { bloom: true }),
        );
        gu.app = app;
        // 6k étoiles suffisent à présenter les douze galaxies sans saturer
        // les amas à 1080p ni masquer le trou noir sous des milliers de sprites.
        app.loadSynthetic(demo ? 6000 : 30000, 7n);
        if (demo) {
          setMeta(app.meta?.() ?? null);
          setGalaxyCatalog((app.galaxies?.() as GalaxyInfo[] | undefined) ?? []);
        }
        app.start();
        // Le callback WASM peut arriver avant le montage de l'overlay React.
        // Le snapshot pull est peu fréquent et garantit que les douze titres
        // restent présents même après resize/recréation du canvas.
        if (demo) {
          const syncLabels = () => {
            const current = app.labels?.() as LabelHit[] | undefined;
            if (Array.isArray(current)) setLabels(current);
          };
          syncLabels();
          labelSyncTimer = window.setInterval(syncLabels, 250);
        }
        document.title = demo ? 'GitHub Universe · Démo' : 'SHOT READY';
        if (demo) {
          window.setTimeout(() => {
            const perf = app.stats?.();
            if (perf?.fps) document.title = `GitHub Universe · ${Math.round(perf.fps)} FPS`;
            void fetch('/__autotest', {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify({
                demoPerf: perf,
                labelCount: (app.labels?.() as LabelHit[] | undefined)?.length ?? 0,
                gpuErrors: app.takeGpuErrors?.() ?? [],
              }),
            }).catch(() => {});
          }, 5000);
        }
      } catch (e) {
        setError(String(e));
        document.title = `${demo ? 'DEMO' : 'SHOT'} ERROR ${e}`;
      }
    })();
    return () => {
      if (labelSyncTimer != null) window.clearInterval(labelSyncTimer);
    };
  }, []);

  useEffect(() => {
    if (!location.search.includes('autotest=1')) return;
    void (async () => {
      const log = (m: string) => {
        document.title = `AUTOTEST ${m}`;
        void fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ step: m }) }).catch(() => {});
      };
      try {
        log('init');
        const mod = await gu.init();
        const canvas = document.getElementById('scene') as HTMLCanvasElement;
        canvas.width = 640;
        canvas.height = 360;
        (window as any).guCallbacks = {
          onRegionRequest: () => {},
          onStats: () => {},
          onPick: () => {},
          onLabels: () => {},
          onError: (m: string) => console.error('engine error', m),
          onDeviceLost: (m: string) => console.error('device lost', m),
          onReady: () => {},
        };
        const app = await mod.UniverseApp.createApp('scene', JSON.stringify({ width: 640, height: 360, bloom: true, debug_offscreen: true }));
        gu.app = app;
        log('synthetic');
        app.loadSynthetic(30000, 7n);
        let last: Stats | null = null;
        for (let i = 0; i < 150; i++) {
          // petite trajectoire de caméra pour exercise le streaming/LOD
          if (i === 30) app.flyToPos(0, 0, 0, 50000);
          if (i === 90) app.setMode('free');
          if (i === 100) app.setKey('KeyW', true);
          last = app.frameManual(1 / 60);
        }
        app.setKey('KeyW', false);
        const stats = app.stats();
        log('readback');
        // bisect: clear uni puis readback
        app.debugClear(0.5, 0.2, 0.8, 1.0);
        const pxClear: Uint8Array | undefined = await app.readPixelsAsync();
        let clearStats: unknown = null;
        if (pxClear) {
          let s0 = 0;
          for (let i = 0; i < pxClear.length; i += 4) s0 += pxClear[i] + pxClear[i + 1] + pxClear[i + 2];
          clearStats = { mean: s0 / (pxClear.length / 4) / 3, first: [pxClear[0], pxClear[1], pxClear[2], pxClear[3]] };
        }
        app.frameManual(1 / 60);
        const px: Uint8Array | undefined = await app.readPixelsAsync();
        // bisect stage 1 : fond seul vers la cible
        app.setDebugStage(1);
        app.frameManual(1 / 60);
        const pxBg: Uint8Array | undefined = await app.readPixelsAsync();
        let bgStats: unknown = null;
        if (pxBg) {
          let l2 = 0, s2 = 0;
          for (let i = 0; i < pxBg.length; i += 4) { const l = pxBg[i] + pxBg[i + 1] + pxBg[i + 2]; if (l > 24) l2++; s2 += l; }
          bgStats = { luminous_ratio: l2 / (pxBg.length / 4), mean: s2 / (pxBg.length / 4) / 3 };
        }
        // stages fins : 4=bg seul, 5=+stars, 6=+aggs, 8=+links, 12=+halos (masque)
        const stageRes: Record<string, unknown> = {};
        for (const st of [4, 9, 8]) {
          app.setDebugStage(st);
          app.frameManual(1 / 60);
          const pxS: Uint8Array | undefined = await app.readPixelsAsync();
          if (pxS) { let l=0,sm=0; for (let i=0;i<pxS.length;i+=4){const v=pxS[i]+pxS[i+1]+pxS[i+2]; if(v>24)l++; sm+=v;} stageRes['stage'+st]={luminous_ratio:+(l/(pxS.length/4)).toFixed(4), mean:+(sm/(pxS.length/4)/3).toFixed(2)}; }
        }
        // stage 2 : scène complète sans bloom
        app.setDebugStage(2);
        app.frameManual(1 / 60);
        const pxS2: Uint8Array | undefined = await app.readPixelsAsync();
        let s2Stats: unknown = null;
        if (pxS2) { let l=0,sm=0; for (let i=0;i<pxS2.length;i+=4){const v=pxS2[i]+pxS2[i+1]+pxS2[i+2]; if(v>24)l++; sm+=v;} s2Stats={luminous_ratio:l/(pxS2.length/4), mean:sm/(pxS2.length/4)/3}; }
        // stage 3 : clear scene rouge -> composite
        app.setDebugStage(3);
        app.frameManual(1 / 60);
        const pxS3: Uint8Array | undefined = await app.readPixelsAsync();
        let s3Stats: unknown = null;
        if (pxS3) { let l=0,sm=0; for (let i=0;i<pxS3.length;i+=4){const v=pxS3[i]+pxS3[i+1]+pxS3[i+2]; if(v>24)l++; sm+=v;} s3Stats={luminous_ratio:l/(pxS3.length/4), mean:sm/(pxS3.length/4)/3, first:[pxS3[0],pxS3[1],pxS3[2]]}; }
        app.setDebugStage(0);
        let pixels: unknown = null;
        if (px) {
          const w = 640, h = 360;
          let luminous = 0, sum = 0, max = 0;
          for (let i = 0; i < px.length; i += 4) {
            const l = px[i] + px[i + 1] + px[i + 2];
            if (l > 24) luminous++;
            sum += l;
            if (l > max) max = l;
          }
          pixels = { total: w * h, luminous, luminous_ratio: luminous / (w * h), mean_luma: sum / (w * h) / 3, max_luma: max / 3, width: w, height: h };
        }
        const r = await fetch('/__autotest', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ stats, lastFrame: last, pixels, clearStats, bgStats, s2Stats, s3Stats, stageRes, deviceLost: app.isDeviceLost(), gpuErrors: app.takeGpuErrors() }),
        });
        log(r.ok ? 'DONE' : 'POST-FAILED');
        document.title = r.ok ? 'AUTOTEST DONE' : 'AUTOTEST POST-FAILED';
      } catch (e) {
        document.title = `AUTOTEST ERROR ${String(e)}`;
        console.error(e);
        try {
          await fetch('/__autotest', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ error: String(e) }),
          });
        } catch {}
      }
    })();
  }, []);

  // ---- mode E2E données réelles : stream des régions depuis /api ----
  useEffect(() => {
    if (!location.search.includes('e2e=real')) return;
    void (async () => {
      const log = (m: string) => {
        document.title = `E2E ${m}`;
        void fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ step: m }) }).catch(() => {});
      };
      try {
        log('init');
        const mod = await gu.init();
        const canvas = document.getElementById('scene') as HTMLCanvasElement;
        canvas.width = 640;
        canvas.height = 360;
        let regionRequests = 0;
        let regionsIngested = 0;
        let regionBytes = 0;
        const inflight = new Set<string>();
        (window as any).guCallbacks = {
          onRegionRequest: (depth: number, code: number | string) => {
            const key = `${depth}:${code.toString()}`;
            if (inflight.has(key)) return;
            inflight.add(key);
            regionRequests++;
            void fetch(apiUrl(`/api/region?depth=${depth}&code=${encodeURIComponent(code.toString())}`))
              .then(async (r) => {
                if (r.ok) {
                  const buf = await r.arrayBuffer();
                  if (buf.byteLength > 64) {
                    app.ingestRegion(new Uint8Array(buf));
                    regionsIngested++;
                    regionBytes += buf.byteLength;
                    return;
                  }
                  // 204 : région vide côté serveur — pas un échec
                  app.onRegionResult(depth, code, false, true);
                } else if (r.status === 404) {
                  // région inexistante : état terminal, ne plus jamais la demander
                  app.onRegionResult(depth, code, false, true);
                } else {
                  // 5xx / rate limit : retry avec backoff côté moteur
                  app.onRegionResult(depth, code, false, false);
                }
              })
              .catch(() => {
                // réseau tombé : retry avec backoff
                if (app) app.onRegionResult(depth, code, false, false);
              })
              .finally(() => inflight.delete(key));
          },
          onStats: () => {},
          onPick: () => {},
          onLabels: () => {},
          onError: (m: string) => console.error('engine error', m),
          onDeviceLost: (m: string) => console.error('device lost', m),
          onReady: () => {},
        };
        const app = await mod.UniverseApp.createApp('scene', JSON.stringify({ width: 640, height: 360, bloom: true, debug_offscreen: true }));
        gu.app = app;
        log('meta');
        const [metaR, galR] = await Promise.all([fetch(apiUrl('/api/meta')), fetch(apiUrl('/api/galaxies'))]);
        const meta = await metaR.json();
        const galaxies = await galR.json();
        app.ingestMeta(JSON.stringify({ meta, galaxies }));
        log('frames');
        // trajectoire : on plonge vers la première galaxie pour forcer le streaming de tuiles profondes
        const g0 = galaxies[0];
        let last: Stats | null = null;
        for (let i = 0; i < 60; i++) {
          if (i === 10 && g0) app.flyToPos(g0.centroid[0], g0.centroid[1], g0.centroid[2], g0.radius * 0.6);
          if (i === 40) app.setMode('free');
          last = app.frameManual(1 / 60);
          if (i % 10 === 9) await new Promise((r) => setTimeout(r, 120)); // laisse les fetchs de tuiles aboutir
        }
        for (let i = 0; i < 60; i++) {
          last = app.frameManual(1 / 60);
          if (i % 10 === 9) await new Promise((r) => setTimeout(r, 120));
        }
        await new Promise((r) => setTimeout(r, 500));
        for (let i = 0; i < 30; i++) last = app.frameManual(1 / 60);
        const stats = app.stats();
        log('readback');
        app.setDebugStage(0);
        app.frameManual(1 / 60);
        const px: Uint8Array | undefined = await app.readPixelsAsync();
        let pixels: unknown = null;
        if (px) {
          const w = 640, h = 360;
          let luminous = 0, sum = 0, max = 0;
          for (let i = 0; i < px.length; i += 4) {
            const l = px[i] + px[i + 1] + px[i + 2];
            if (l > 24) luminous++;
            sum += l;
            if (l > max) max = l;
          }
          pixels = { total: w * h, luminous, luminous_ratio: luminous / (w * h), mean_luma: sum / (w * h) / 3, max_luma: max / 3 };
        }
        const r = await fetch('/__autotest', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            stats,
            lastFrame: last,
            pixels,
            meta: { total_repos: meta.total_repos, total_stars: meta.total_stars, total_galaxies: meta.total_galaxies, source: meta.source },
            galaxyTarget: g0 ? { label: g0.label, count: g0.count } : null,
            regionRequests,
            regionsIngested,
            regionBytes,
            labels: app.labels(),
            deviceLost: app.isDeviceLost(),
            gpuErrors: app.takeGpuErrors(),
          }),
        });
        log(r.ok ? 'DONE' : 'POST-FAILED');
        document.title = r.ok ? 'E2E DONE' : 'E2E POST-FAILED';
      } catch (e) {
        document.title = `E2E ERROR ${String(e)}`;
        console.error(e);
        try {
          await fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ error: String(e) }) });
        } catch {}
      }
    })();
  }, []);

  // ---- mode E2E diagnostic stages : isole fond / bloom / scène ----
  useEffect(() => {
    if (!location.search.includes('e2e=diag')) return;
    void (async () => {
      const post = (o: unknown) =>
        fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) }).catch(() => {});
      try {
        const mod = await gu.init();
        const canvas = document.getElementById('scene') as HTMLCanvasElement;
        const W = 1280, H = 720;
        canvas.width = W; canvas.height = H;
        canvas.style.width = `${W}px`; canvas.style.height = `${H}px`;
        const inflight = new Set<string>();
        let app: any;
        (window as any).guCallbacks = {
          onRegionRequest: (depth: number, code: number | string) => {
            const key = `${depth}:${code.toString()}`;
            if (inflight.has(key)) return;
            inflight.add(key);
            void fetch(apiUrl(`/api/region?depth=${depth}&code=${encodeURIComponent(code.toString())}`))
              .then(async (r) => { if (r.ok) { const buf = await r.arrayBuffer(); if (buf.byteLength > 64 && app) app.ingestRegion(new Uint8Array(buf)); } })
              .catch(() => {})
              .finally(() => inflight.delete(key));
          },
          onStats: () => {}, onPick: () => {}, onLabels: () => {},
          onError: (m: string) => console.error('engine error', m),
          onDeviceLost: (m: string) => console.error('device lost', m),
          onReady: () => {},
        };
        app = await mod.UniverseApp.createApp('scene', JSON.stringify({ width: W, height: H, bloom: !location.search.includes('nobloom=1'), debug_offscreen: true }));
        gu.app = app;
        const [metaR, galR] = await Promise.all([fetch(apiUrl('/api/meta')), fetch(apiUrl('/api/galaxies'))]);
        const meta = await metaR.json();
        const galaxies = await galR.json();
        app.ingestMeta(JSON.stringify({ meta, galaxies }));
        const snap = async (name: string) => {
          app.frameManual(1 / 60);
          await new Promise((r) => setTimeout(r, 80));
          const px: Uint8Array | undefined = await app.readPixelsAsync();
          if (!px) return;
          const c = document.createElement('canvas');
          c.width = W; c.height = H;
          const ctx = c.getContext('2d')!;
          const img = ctx.createImageData(W, H);
          for (let i = 0, j = 0; i < px.length; i += 4, j += 4) {
            img.data[j] = px[i + 2]; img.data[j + 1] = px[i + 1]; img.data[j + 2] = px[i]; img.data[j + 3] = 255;
          }
          ctx.putImageData(img, 0, 0);
          await post({ shot: name, png: c.toDataURL('image/png').split(',')[1], stats: app.stats() });
        };
        // laisse les tuiles loaded + caméra stable (vue atlas initiale)
        for (let i = 0; i < 90; i++) {
          app.frameManual(1 / 60);
          if (i % 20 === 19) await new Promise((r) => setTimeout(r, 120));
        }
        await snap('d1-full');
        app.setDebugStage(1); // fond seul, direct vers la cible
        await snap('d2-bg-only');
        app.setDebugStage(2); // scène composite SANS bloom
        await snap('d3-no-bloom');
        app.setDebugStage(0); // retour pipeline complet
        await snap('d4-full-again');
        app.setDebugStage(9); // blit de la SCÈNE BRUTE (avant composite) — univers visible ?
        await snap('d5-raw-scene');
        // isolation des passes : quel stage dessine le disque gris au centre ?
        for (const st of [5, 6, 7, 10, 11, 12]) {
          app.setDebugStage(st);
          await snap(`d-stage-${st}`);
        }
        app.setDebugStage(0);
        await post({ step: 'diag-done' });
        (document as any).title = 'DIAG OK';
      } catch (e) {
        (document as any).title = `DIAG ERROR ${String(e)}`;
        await post({ error: String(e) });
      }
    })();
  }, []);

  // ---- mode E2E screenshots : dump PNG du readback GPU à plusieurs distances ----
  useEffect(() => {
    if (!location.search.includes('e2e=shots')) return;
    void (async () => {
      const post = (o: unknown) =>
        fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) }).catch(() => {});
      try {
        const mod = await gu.init();
        const canvas = document.getElementById('scene') as HTMLCanvasElement;
        const W = 1280, H = 720;
        canvas.width = W;
        canvas.height = H;
        // create() dimensionne le moteur sur la bbox CSS du canvas
        canvas.style.width = `${W}px`;
        canvas.style.height = `${H}px`;
        const inflight = new Set<string>();
        let app: any;
        (window as any).guCallbacks = {
          onRegionRequest: (depth: number, code: number | string) => {
            const key = `${depth}:${code.toString()}`;
            if (inflight.has(key)) return;
            inflight.add(key);
            void fetch(apiUrl(`/api/region?depth=${depth}&code=${encodeURIComponent(code.toString())}`))
              .then(async (r) => {
                if (r.ok) {
                  const buf = await r.arrayBuffer();
                  if (buf.byteLength > 64) {
                    if (app) app.ingestRegion(new Uint8Array(buf));
                    return;
                  }
                  if (app) app.onRegionResult(depth, code, false, true);
                } else if (app) {
                  // 404 = vide confirmé (terminal) ; autre statut = retry backoff
                  const empty = r.status === 404 || r.status === 204;
                  app.onRegionResult(depth, code, false, empty);
                }
              })
              .catch(() => {
                if (app) app.onRegionResult(depth, code, false, false);
              })
              .finally(() => inflight.delete(key));
          },
          onStats: () => {}, onPick: () => {}, onLabels: () => {},
          onError: (m: string) => console.error('engine error', m),
          onDeviceLost: (m: string) => console.error('device lost', m),
          onReady: () => {},
        };
        app = await mod.UniverseApp.createApp('scene', JSON.stringify({ width: W, height: H, bloom: !location.search.includes('nobloom=1'), debug_offscreen: true }));
        gu.app = app;
        const [metaR, galR] = await Promise.all([fetch(apiUrl('/api/meta')), fetch(apiUrl('/api/galaxies'))]);
        const meta = await metaR.json();
        const galaxies = await galR.json();
        app.ingestMeta(JSON.stringify({ meta, galaxies }));

        const snap = async (name: string, keepStage = false) => {
          if (!keepStage) app.setDebugStage(0);
          app.frameManual(1 / 60);
          await new Promise((r) => setTimeout(r, 60));
          const px: Uint8Array | undefined = await app.readPixelsAsync();
          if (!px) return;
          // BGRA -> RGBA -> PNG via canvas 2D
          const c = document.createElement('canvas');
          c.width = W; c.height = H;
          const ctx = c.getContext('2d')!;
          const img = ctx.createImageData(W, H);
          for (let i = 0, j = 0; i < px.length; i += 4, j += 4) {
            img.data[j] = px[i + 2]; img.data[j + 1] = px[i + 1]; img.data[j + 2] = px[i]; img.data[j + 3] = 255;
          }
          ctx.putImageData(img, 0, 0);
          ctx.putImageData(img, 0, 0);
          const dataUrl: string = c.toDataURL('image/png');
          await post({ shot: name, png: dataUrl.split(',')[1], stats: app.stats(), labels: app.labels().slice(0, 20) });
        };
        const runFrames = async (n: number) => {
          for (let i = 0; i < n; i++) {
            app.frameManual(1 / 60);
            if (i % 12 === 11) await new Promise((r) => setTimeout(r, 150));
          }
          await new Promise((r) => setTimeout(r, 400));
          for (let i = 0; i < 20; i++) app.frameManual(1 / 60);
        };
        // Attend que le voyage en cours soit réellement terminé (stats.traveling)
        // avant de capturer : sinon le shot montre la caméra en plein vol.
        const waitTravel = async (max = 1200) => {
          let done = false;
          for (let i = 0; i < max && !done; i++) {
            app.frameManual(1 / 60);
            if (i % 10 === 9) {
              await new Promise((r) => setTimeout(r, 120));
              done = !app.stats().traveling;
            }
          }
          await runFrames(30);
        };

        // 0. INSTRUMENTATION MOUVEMENT (motion=1) : le vsync plafonne le
        //    FPS mesuré sur caméra statique — les creux n'apparaissent qu'en
        //    mouvement pendant le streaming de tuiles. Rotation continue 4 s,
        //    relevé min/médiane par frame réelle.
        if (location.search.includes('motion=1')) {
          const fps: number[] = [];
          const t0 = performance.now();
          const rr0 = canvas.getBoundingClientRect();
          let cx0 = rr0.left + rr0.width / 2;
          const cy0 = rr0.top + rr0.height / 2;
          canvas.dispatchEvent(new MouseEvent('mousedown', { clientX: cx0, clientY: cy0, button: 0, bubbles: true }));
          while (performance.now() - t0 < 4000) {
            cx0 += 3.2;
            canvas.dispatchEvent(new MouseEvent('mousemove', { clientX: cx0, clientY: cy0, bubbles: true }));
            await new Promise((r) => requestAnimationFrame(r));
            const st = gu.stats();
            if (st?.fps) fps.push(st.fps);
          }
          canvas.dispatchEvent(new MouseEvent('mouseup', { clientX: cx0, clientY: cy0, button: 0, bubbles: true }));
          fps.sort((a, b) => a - b);
          await post({
            step: 'motion',
            min: fps[0] ?? -1,
            med: fps[Math.floor(fps.length / 2)] ?? -1,
            samples: fps.length,
          });
        }

        const fast = location.search.includes('fast=1');
        // 1. vue atlas initiale (ce que voit l'utilisateur au chargement)
        await runFrames(60);
        await snap('01-atlas-initial');
        if (!fast) {
        app.setDebugStage(1); // stage 1 = fond (bg) seul
        await snap('dbg-01-bg', true);
        app.setDebugStage(5);
        await snap('dbg-01-stars', true);
        app.setDebugStage(6);
        await snap('dbg-01-agg', true);
        app.setDebugStage(12);
        await snap('dbg-01-halo', true);
        app.setDebugStage(0);
        }
        // 2. zoom sur la galaxie la plus peuplée
        const g0 = [...galaxies].sort((a: any, b: any) => b.count - a.count)[0];
        app.flyToPos(g0.centroid[0], g0.centroid[1], g0.centroid[2], g0.radius * 0.8);
        await waitTravel();
        await snap('02-galaxy');
        if (!fast) {
        app.flyToPos(g0.centroid[0], g0.centroid[1], g0.centroid[2], g0.radius * 0.15);
        await waitTravel();
        await snap('03-cluster');
        app.flyToPos(g0.centroid[0], g0.centroid[1], g0.centroid[2], 15000);
        await waitTravel();
        await snap('04-stars');
        app.setDebugStage(3);
        await snap('dbg-04-bg', true);
        app.setDebugStage(0);
        }
        // 5. très proche d'une étoile connue (react)
        const sr = await fetch(apiUrl('/api/search?q=react&limit=1')).then((r) => r.json());
        const hit = sr.hits?.[0];
        if (hit && !fast) {
          app.flyToPos(hit.pos[0], hit.pos[1], hit.pos[2], 4000);
          await waitTravel();
          await snap('05-react-close');
          // 6. SYSTÈME PLANÉTAIRE RÉEL : le clic sur l'étoile (même flux que
          //    le onPick réel : flyToRepo) sélectionne l'étoile, les
          //    relations réelles deviennent des planètes, et le cadrage
          //    s'ajuste automatiquement aux dimensions du système
          //    (l'audit dénonçait la distance fixe « trop zoomée »).
          app.flyToRepo(BigInt(hit.id));
          await waitTravel(1800);
          await snap('06-planets');
          // 7. une seconde plus tard : les orbites sont animées (les planètes bougent)
          await runFrames(60);
          await snap('07-planets-later');
        }
        // 8. VUE GALAXIE ISOLÉE (clic utilisateur sur une galaxie) :
        //    Le reste de l'univers disparaît, les étoiles de la galaxie
        //    sont agrandies/mises en surbrillance et TOUS leurs noms
        //    s'affichent.
        //    La cible est la galaxie la plus peuplée (g0, ≠ g1 du système
        //    précédent) : la désélection du système hors focus est validée.
        app.flyToGalaxy(g0.id, g0.centroid[0], g0.centroid[1], g0.centroid[2], g0.radius);
        await waitTravel(1800);
        await snap('08-galaxy-isolated');
        if (!fast) {
        app.flyToPos(0, 0, 0, 1.6e6);
        await waitTravel(1800);
        await snap('09-back-to-universe');
        }
        // 8bis. TROU NOIR DÉDIÉ (bh=1) : deux échelles pour itérer le visuel
        //       (mid : disque entier ; close : ombre + anneau photonique).
        if (location.search.includes('bh=1')) {
          app.flyToPos(0, 0, 0, 1.1e6);
          await waitTravel();
          await runFrames(40);
          await snap('10-bh-mid');
          app.flyToPos(0, 0, 0, 6.2e5);
          await waitTravel();
          await runFrames(40);
          await snap('11-bh-close');
          app.flyToPos(0, 0, 0, 1.35e6);
          await waitTravel();
        }
        await post({ step: 'shots-done' });
        document.title = 'SHOTS DONE';
      } catch (e) {
        document.title = `SHOTS ERROR ${String(e)}`;
        await post({ error: String(e) });
      }
    })();
  }, []);

  // ---- vérification WebGPU au démarrage ----
  useEffect(() => {
    if (location.search.includes('autotest=1') || location.search.includes('e2e=real') || location.search.includes('e2e=shots') || location.search.includes('e2e=diag') || location.search.includes('shot=1') || location.search.includes('demo=1')) return;
    void (async () => {
      try {
        const info = await gu.checkWebGPU();
        if (info && info.supported) {
          setGpuInfo(info as GpuInfo);
          setPhase('home');
          void api.stats().then(setStats);
          void api.meta().then(setMeta);
        } else {
          setGpuInfo({ supported: false });
          setPhase('no-webgpu');
        }
      } catch (e) {
        setGpuInfo({ supported: false });
        setPhase('no-webgpu');
      }
    })();
  }, []);

  // ---- entrée dans l'exploration ----
  const enter = useCallback(async () => {
    setPhase('explore');
    setLoadMsg('Démarrage du moteur…');
    try {
      const canvas = canvasRef.current!;
      const auto = location.search.includes('autoenter=1');
      await gu.createApp('scene', { bloom: true, auto_quality: true, ...(auto ? { debug_offscreen: true } : {}) });
      gu.onStats(setEngineStats);
      gu.onLabels(setLabels);
      gu.onRepoNavigation((id) => { setSelectedGalaxy(null); setSelectedRepo(id); });
      gu.onPick((h) => {
        setPicked(h);
        // Rust already applies the typed selection; never treat a galaxy ID as a repo ID.
        if (h?.kind === 1) {
          setSelectedRepo(null);
          setSelectedGalaxy(Number(h.id));
        } else if (h) {
          setSelectedGalaxy(null);
          setSelectedRepo(h.id);
        } else {
          setSelectedRepo(null);
          setSelectedGalaxy(null);
        }
      });
      gu.onError((m) => setError(m));
      gu.onDeviceLost((m) => setDeviceLost(m));
      setLoadMsg('Chargement de l’univers…');
      // Métadonnées + galaxies réelles : pack {meta, galaxies} pour le moteur.
      const [m, g] = await Promise.all([api.meta(), api.galaxies()]);
      setGalaxyCatalog(g ?? []);
      if (!m) {
        // Jamais d'univers vide silencieux : sans API il n'y a aucune donnée fiable.
        setError("API de données injoignable (/api/meta). Vérifie que gu-api-server tourne, puis recharge la page.");
        return;
      }
      setMeta(m);
      gu.ingestMetaSafe({ meta: m, galaxies: g ?? [] });
      galaxyNamesRef.current = new Map((g ?? []).map((x: any) => [Number(x.id), String(x.label)]));
      gu.start();
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // ---- fraîcheur : la base est synchronisée en continu (gu-ingest sync) ;
  // l'indicateur suit sans recharger la scène (positions inchangées).
  useEffect(() => {
    if (phase !== 'explore' || location.search.includes('demo=1') || location.search.includes('shot=1')) return;
    const timer = window.setInterval(() => {
      void api.meta().then((m) => { if (m) setMeta(m); });
    }, 5 * 60 * 1000);
    return () => window.clearInterval(timer);
  }, [phase]);

  // ---- autoenter (E2E UI complète : home -> explore -> RAF -> données réelles) ----
  useEffect(() => {
    if (phase === 'home' && location.search.includes('autoenter=1')) void enter();
  }, [phase, enter]);

  useEffect(() => {
    if (phase !== 'explore' || !location.search.includes('autoenter=1')) return;
    const t = setTimeout(async () => {
      try {
        // ---- SUITE D'INTERACTIONS RÉELLES (audit : de vrais événements
        // utilisateur à travers l'application React — pas des appels wasm) ----
        const interact: Record<string, unknown> = {};
        const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
        if (location.search.includes('interact=1')) {
          const canvas = document.getElementById('scene') as HTMLCanvasElement;
          const rect = () => canvas.getBoundingClientRect();

          // 1. VITESSE CLAVIER RÉELLE : bascule le mode via le HUD (bouton
          //    Réel de l'UI — en état atlas le bouton affiche « Atlas »),
          //    maintien KeyW = accélération, relâche = décélère,
          //    BLUR (alt-tab simulé) = TOUT relâché (régression P0 du return
          //    prématuré : le listener blur est désormais enregistré).
          const modeBtn = [...document.querySelectorAll('button')].find(
            (b) => /atlas/i.test(b.textContent ?? ''),
          );
          modeBtn?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
          await sleep(500);
          window.dispatchEvent(new KeyboardEvent('keydown', { code: 'KeyW', bubbles: true }));
          await sleep(1200); // l'accélération progressive monte
          interact.freeSpeedDuringKeyW = gu.stats()?.camera.speed ?? -1;
          window.dispatchEvent(new KeyboardEvent('keyup', { code: 'KeyW', bubbles: true }));
          window.dispatchEvent(new Event('blur')); // alt-tab : tout relâcher
          await sleep(700);
          const spDuring = (interact.freeSpeedDuringKeyW as number) ?? 0;
          const spAfterBlur = gu.stats()?.camera.speed ?? -1;
          interact.speedAfterBlur = spAfterBlur;
          // le vol libre a une décélération progressive (amortissement) :
          // « relâché par blur » = la vitesse s'est effondrée franchement
          // (< 20 % de la vitesse sous touche) et continue de décroître.
          interact.blurRelease = spAfterBlur < 0.2 * spDuring;
          (modeBtn as HTMLElement | undefined)?.dispatchEvent(new MouseEvent('click', { bubbles: true })); // retour atlas
          await sleep(500);

          // 2. CLIC GALAXIE RÉEL aux coordonnées écran de son label : la
          //    totalité du chemin React (pick → navigation typée) est prise
          //    — le focus DOIT être le community_id EXACT de la galaxie.
          const labs = gu.labels();
          const gLabel = labs.find((l: any) => l.kind === 1) as any;
          if (gLabel) {
            const r = rect();
            const kx = r.width / canvas.width;
            const ky = r.height / canvas.height;
            const gx = r.left + gLabel.x * kx;
            const gy = r.top + gLabel.y * ky;
            canvas.dispatchEvent(new MouseEvent('mousedown', { clientX: gx, clientY: gy, button: 0, bubbles: true }));
            await sleep(120);
            canvas.dispatchEvent(new MouseEvent('mouseup', { clientX: gx, clientY: gy, button: 0, bubbles: true }));
            await sleep(900); // départ du vol
            const nav = gu.navigation();
            interact.galaxyClick = {
              clickedLabelId: Number(gLabel.id),
              navFocusId: nav?.focus_id ?? 0,
              navSelKind: nav?.sel_kind ?? -1,
              travelingMidFlight: nav?.traveling ?? false,
              isolationByIdExact: nav?.focus_id === Number(gLabel.id),
            };
            // 3. ÉCHAP RÉEL en plein vol : la fiche galaxie est OUVERTE par
            //    le clic → la 1re pression ferme la fiche, la 2e ANNULE le
            //    voyage (arrêt sur place) ; l'isolement reste (on observe
            //    toujours la galaxie).
            window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Escape', bubbles: true }));
            await sleep(120);
            window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Escape', bubbles: true }));
            await sleep(150);
            const navAfterEsc = gu.navigation();
            interact.escapeCancel = {
              travelingAfterEsc: navAfterEsc?.traveling ?? true,
              focusPreserved: navAfterEsc?.focus_id === Number(gLabel.id),
            };
            // 4. RETOUR VUE GLOBALE (vol hors sphère) : focus nettoyé.
            gu.flyToPos(0, 0, 0, 1.6e6);
            await sleep(1200);
            interact.focusClearedAfterUniverse = (gu.navigation()?.focus_id ?? null) === null;
          }

          // 4bis. RÈGLE PRODUIT : en vue GLOBALE, cliquer une ÉTOILE de repo
          //       ouvre SA GALAXIE (pas le repo) — le SURVOL au même endroit
          //       reste le repo.
          //       Pas de label fiable à cette échelle (seuil sprite 7px) :
          //       balayage hover réel (le picking a un rayon de 16px, lui),
          //       clic canvas réel, vérification EXACTE par l'API
          //       (community du repo == focus_id de la navigation).
          for (let t = 0; t < 20 && gu.navigation()?.traveling; t++) await sleep(500);
          let star: { x: number; y: number; id: number; name: string } | null = null;
          for (let gx = 0.06; gx <= 0.96 && !star; gx += 0.075) {
            for (let gy = 0.09; gy <= 0.93 && !star; gy += 0.075) {
              const ex = Math.round(gx * canvas.width);
              const ey = Math.round(gy * canvas.height);
              const hv = gu.hover(ex, ey) as any;
              if (hv && hv.kind === 0 && hv.id != null) {
                star = { x: ex, y: ey, id: Number(hv.id), name: String(hv.name ?? '') };
              }
            }
          }
          if (star) {
            const hov = gu.hover(star.x, star.y) as any;
            interact.repoHoverKept = {
              kind: hov?.kind ?? -1,
              stillRepo: hov?.kind === 0 && Number(hov?.id) === star.id,
              name: hov?.name ?? '',
            };
            const rr2 = rect();
            const sx2 = rr2.left + star.x * (rr2.width / canvas.width);
            const sy2 = rr2.top + star.y * (rr2.height / canvas.height);
            canvas.dispatchEvent(new MouseEvent('mousedown', { clientX: sx2, clientY: sy2, button: 0, bubbles: true }));
            await sleep(120);
            canvas.dispatchEvent(new MouseEvent('mouseup', { clientX: sx2, clientY: sy2, button: 0, bubbles: true }));
            await sleep(900);
            const navR = gu.navigation();
            const detail = await fetch(apiUrl(`/api/repo/${star.id}`))
              .then((r) => r.json())
              .catch(() => null);
            const expected = detail?.community != null ? Number(detail.community) : null;
            interact.repoStarClickOpensGalaxy = {
              hoverRepoId: star.id,
              hoverRepoName: star.name,
              expectedCommunity: expected,
              focusId: navR?.focus_id ?? null,
              selKind: navR?.sel_kind ?? -1,
              pass:
                navR?.sel_kind === 1 &&
                navR?.focus_id != null &&
                (expected == null || expected === navR.focus_id),
            };
            // la fiche GALAXIE est ouverte — pas la fiche repo
            interact.repoStarClickPanels = {
              galaxyOpen: !!document.querySelector('.panel.repo-panel'),
              repoOpen: !!document.querySelector('.panel.repo'),
            };
            gu.flyToPos(0, 0, 0, 1.6e6); // nettoyage : retour vue globale
            await sleep(1200);
          } else {
            interact.repoStarClickOpensGalaxy = { pass: false, reason: 'aucune étoile au balayage' };
          }

          // 5. RESIZE RÉEL via ResizeObserver (retour P0 : l'observer est
          //    désormais enregistré — le return prématuré l'empêchait)
          const before = { w: canvas.width, h: canvas.height };
          canvas.style.width = '800px';
          await sleep(500); // l'observateur recadre le moteur
          interact.resizeObserver = {
            before,
            after: { w: canvas.width, h: canvas.height },
            reacted: canvas.width !== before.w,
          };
          canvas.style.width = '';
          await sleep(400);

          // 6. NOUVELLE UI : topbar premium, Ctrl+K focus la palette,
          //    clic sur un label 3D = navigation réelle.
          interact.uiTopbar = {
            hasTopbar: !!document.querySelector('.topbar'),
            hasBreadcrumb: !!document.querySelector('.breadcrumb'),
            hasSearch: !!document.querySelector('.searchwrap input'),
            actions: [...document.querySelectorAll('.topbar-actions .chip')].map((b) => (b.textContent ?? '').trim().slice(0, 14)),
          };
          window.dispatchEvent(new KeyboardEvent('keydown', { code: 'KeyK', key: 'k', ctrlKey: true, bubbles: true }));
          await sleep(300);
          interact.ctrlKFocus = document.activeElement === document.querySelector('.searchwrap input');
          // cherche un label de REPOSITORY (pas galaxie), avec retry : les
          // labels de repos streamés apparaissent après le retour à l'univers
          let labelBtn: HTMLElement | null = null;
          for (let attempt = 0; attempt < 14 && !labelBtn; attempt++) {
            labelBtn = ([...document.querySelectorAll('.labels .label.clickable')].find(
              (el) => !el.classList.contains('galaxy-label'),
            ) ?? null) as HTMLElement | null;
            if (!labelBtn) await sleep(600);
          }
          labelBtn ??= document.querySelector('.labels .label.clickable') as HTMLElement | null;
          if (labelBtn) {
            const kind = labelBtn.classList.contains('galaxy-label') ? 1 : 0;
            labelBtn.click();
            await sleep(1600); // voyage + ouverture de la fiche
            const navL = gu.navigation();
            interact.labelClick = {
              kind,
              selKind: navL?.sel_kind ?? -1,
              focusId: navL?.focus_id ?? null,
              // RÈGLE PRODUIT : un label de REPO en vue globale ouvre SA
              // GALAXIE (sel_kind 1 + focus) — la fiche repo reste accessible
              // via la recherche (chemins explicites).
              repoLabelOpenedGalaxy:
                (kind === 0 && navL?.sel_kind === 1 && navL?.focus_id != null) || kind === 1,
              galaxyPanelShown: !!document.querySelector('.panel.repo-panel'),
            };
          }

          // 8. PALETTE Ctrl+K → taper → clic résultat → fiche repo → onglets
          const input = document.querySelector('.searchwrap input') as HTMLInputElement | null;
          if (input) {
            const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')!.set!;
            input.focus();
            setter.call(input, 'react');
            input.dispatchEvent(new Event('input', { bubbles: true }));
            await sleep(1200); // debounce + requête API
            const hit = document.querySelector('.palette .hit') as HTMLElement | null;
            interact.paletteHit = hit ? (hit.querySelector('.hit-name')?.textContent ?? '').trim() : null;
            if (hit) {
              hit.click(); // navigateRepo réel via l'UI
              await sleep(6000); // voyage + fiche
              const tabs = [...document.querySelectorAll('.tabs .tab')].map((b) => (b.textContent ?? '').trim());
              interact.repoTabs = { present: tabs.length > 0, tabs, panelOpen: !!document.querySelector('.panel.repo') };
              if (tabs.length) {
                const actTab = [...document.querySelectorAll('.tabs .tab')].find((b) => /Activité/.test(b.textContent ?? '')) as HTMLElement | undefined;
                actTab?.click();
                await sleep(600);
                interact.activityTab = {
                  sparkline: !!document.querySelector('.spark'),
                  histIndisponible: (document.querySelector('.repo-body')?.textContent ?? '').includes('Historique indisponible'),
                  hasGrowth: (document.querySelector('.repo-body')?.textContent ?? '').includes('Croissance nette'),
                };
                const relTab = [...document.querySelectorAll('.tabs .tab')].find((b) => /Relations/.test(b.textContent ?? '')) as HTMLElement | undefined;
                relTab?.click();
                await sleep(400);
                interact.relationsTab = { items: document.querySelectorAll('.similar-item').length };
              }
            }
          }

          // 9. BOUTON « ‹ » RETOUR (historique de navigation) : présent, actif,
          //    et au clic on revient à la destination précédente.
          const backBtn = document.querySelector('.breadcrumb .crumb.back') as HTMLButtonElement | null;
          interact.backBtn = {
            present: !!backBtn,
            disabled: backBtn?.disabled ?? null,
            title: backBtn?.title ?? null,
          };
          if (backBtn && !backBtn.disabled) {
            const before = gu.navigation();
            backBtn.click();
            await sleep(1500);
            const after = gu.navigation();
            interact.backClick = {
              changed: (before?.sel_kind ?? -9) !== (after?.sel_kind ?? -8) || String(before?.focus_id) !== String(after?.focus_id) || String(before?.sel_id) !== String(after?.sel_id),
              after: { selKind: after?.sel_kind ?? -1, selId: String(after?.sel_id ?? ''), focusId: after?.focus_id ?? null },
            };
          }
        }

        await new Promise((r) => setTimeout(r, 6000)); // laisse la RAF tourner + streamer
        const stats = gu.stats();
        gu.app?.setDebugStage?.(0);
        const px: Uint8Array | undefined = await gu.app?.readPixelsAsync?.();
        let pixels: unknown = null;
        if (px) {
          const c = document.getElementById('scene') as HTMLCanvasElement;
          const w = c.width, h = c.height;
          let luminous = 0, sum = 0, max = 0;
          for (let i = 0; i < px.length; i += 4) {
            const l = px[i] + px[i + 1] + px[i + 2];
            if (l > 24) luminous++;
            sum += l;
            if (l > max) max = l;
          }
          pixels = { total: w * h, luminous, luminous_ratio: luminous / (w * h), mean_luma: sum / (w * h) / 3, max_luma: max / 3, w, h };
        }
        const r = await fetch('/__autotest', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            uiE2E: true, stats, pixels,
            interact: Object.keys(interact).length ? interact : undefined,
            labels: gu.labels().slice(0, 10),
            labelCount: gu.labels().length,
            meta: gu.meta(),
            deviceLost: gu.isDeviceLost(),
            gpuErrors: gu.app?.takeGpuErrors?.() ?? [],
          }),
        });
        document.title = r.ok ? 'UIE2E DONE' : 'UIE2E POST-FAILED';
      } catch (e) {
        document.title = `UIE2E ERROR ${String(e)}`;
        try { await fetch('/__autotest', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ error: String(e) }) }); } catch {}
      }
    }, 1200);
    return () => clearTimeout(t);
  }, [phase]);

  // ÉCHAP — navigation centralisée : ferme le panneau ouvert, sinon annule
  // IMMÉDIATEMENT le voyage en cours (arrêt sur place, aucun mouvement
  // résiduel). Effet dédié : dépend des sélections pour ne pas fermer un
  // état périmé.
  useEffect(() => {
    if (phase !== 'explore') return;
    const onEscape = (e: KeyboardEvent) => {
      if (e.code !== 'Escape' || e.type !== 'keydown' || e.repeat) return;
      const tag = (e.target as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') {
        (e.target as HTMLElement).blur();
        return;
      }
      if (selectedGalaxy !== null) {
        setSelectedGalaxy(null); // fermeture de la fiche galaxie (l'isolement reste : on observe toujours la galaxie)
      } else if (selectedRepo !== null) {
        setSelectedRepo(null);
        gu.select(null);
      } else {
        gu.cancelTravel();
      }
    };
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [phase, selectedGalaxy, selectedRepo]);

  // ---- événements canvas ----
  useEffect(() => {
    if (phase !== 'explore') return;
    const canvas = canvasRef.current!;
    const dpr = () => canvas.width / canvas.getBoundingClientRect().width;

    const onDown = (e: MouseEvent) => {
      dragRef.current = { x: e.clientX, y: e.clientY, button: e.button, moved: false };
    };
    const onMove = (e: MouseEvent) => {
      const d = dragRef.current;
      if (d) {
        const dx = e.clientX - d.x;
        const dy = e.clientY - d.y;
        if (Math.abs(dx) + Math.abs(dy) > 3) d.moved = true;
        if (d.moved) {
          if (d.button === 2 || d.button === 1) gu.panDelta(dx, dy);
          else gu.lookDelta(dx, dy);
        }
        d.x = e.clientX;
        d.y = e.clientY;
      } else {
        // hover : bulle de nom + curseur main (comme la référence)
        const now = performance.now();
        if (now - (onMove as any)._lastHover < 50) return;
        (onMove as any)._lastHover = now;
        const r = canvas.getBoundingClientRect();
        const dpr = canvas.width / r.width;
        const hit = gu.hover((e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr);
        canvas.style.cursor = hit ? 'pointer' : 'default';
        setHover({ hit: hit ?? null, x: e.clientX - r.left, y: e.clientY - r.top });
      }
    };
    const onUp = (e: MouseEvent) => {
      const d = dragRef.current;
      dragRef.current = null;
      if (d && !d.moved && d.button === 0) {
        const r = canvas.getBoundingClientRect();
        const x = (e.clientX - r.left) * dpr();
        const y = (e.clientY - r.top) * dpr();
        const hit = gu.pick(x, y);
        if (hit && (hit as PickHit).kind === 1) {
          // GALAXIE (type distinct) : vol cinématique + VUE ISOLÉE ouverte
          // PAR IDENTITÉ DE COMMUNAUTÉ (l'id de galaxie n'atteint jamais
          // le chemin repository) + fiche galaxie. Fini le chaînage
          // automatique vers le projet phare : l'utilisateur décide.
          const g = hit as PickHit;
          gu.flyToGalaxy(Number(g.id), g.pos[0], g.pos[1], g.pos[2], g.radius);
          setSelectedRepo(null);
          setSelectedGalaxy(Number(g.id));
          pushNav({ kind: 'galaxy', id: Number(g.id), label: g.name || `Galaxie #${g.id}` });
        } else if (hit) {
          // ÉTOILE ou PLANÈTE (kinds 0 et 2) : les deux ciblent un repo —
          // une planète voyage vers l'étoile canonique du repo lié.
          void gu.navigateRepo(hit.id);
        } else {
          setSelectedRepo(null);
          gu.select(null);
        }
      }
    };
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      gu.wheel(e.deltaY);
    };
    const onCtx = (e: MouseEvent) => e.preventDefault();

    // touches actives : blur / onglet masqué / pointercancel doivent TOUT
    // relâcher (sinon la caméra continue d'accélérer après un alt-tab en
    // vol libre parce que le keyup n'arrivera jamais)
    const pressed = new Set<string>();
    const releaseAllKeys = () => {
      for (const c of pressed) gu.setKey(c, false);
      pressed.clear();
    };
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') return; // saisie recherche/réglages
      if (e.type === 'keydown') pressed.add(e.code);
      else pressed.delete(e.code);
      gu.setKey(e.code, e.type === 'keydown');
      // PAS d'interception globale de Tab : la navigation clavier de
      // l'interface (focus boutons/panneaux) reste accessible.
      // (Échap : géré par l'effet dédié ci-dessous)
    };
    const onBlur = () => releaseAllKeys();
    const onVis = () => {
      if (document.visibilityState === 'visible') {
        // reprise d'onglet : neutralise les mesures de qualité (frames
        // aberrantes absorbées par la pause) puis recrée la boucle RAF.
        gu.onVisibilityResume();
        gu.start();
      } else {
        // Un onglet masqué ne doit conserver AUCUNE boucle WebGPU : plusieurs
        // démos ouvertes se partageaient le GPU et divisaient les FPS.
        gu.stop();
        releaseAllKeys();
      }
    };
    const onCancel = () => {
      // interaction annulée (touch/pen/interruption système) : pas de drag
      // fantôme qui continuerait la rotation au prochain mousemove
      dragRef.current = null;
      releaseAllKeys();
    };

    canvas.addEventListener('mousedown', onDown);
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    canvas.addEventListener('wheel', onWheel, { passive: false });
    canvas.addEventListener('contextmenu', onCtx);
    canvas.addEventListener('pointercancel', onCancel);
    window.addEventListener('keydown', onKey);
    window.addEventListener('keyup', onKey);
    window.addEventListener('blur', onBlur);
    document.addEventListener('visibilitychange', onVis);
    if (document.visibilityState !== 'visible') gu.stop();
    (onMove as any)._lastHover = 0;
    const ro = new ResizeObserver(() => {
      const r = canvas.getBoundingClientRect();
      const d = Math.min(2, window.devicePixelRatio || 1);
      const w = Math.max(1, Math.round(r.width * d));
      const h = Math.max(1, Math.round(r.height * d));
      if (canvas.width !== w || canvas.height !== h) {
        canvas.width = w;
        canvas.height = h;
        gu.resize(w, h);
      }
    });
    ro.observe(canvas);
    return () => {
      canvas.removeEventListener('mousedown', onDown);
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
      canvas.removeEventListener('wheel', onWheel);
      canvas.removeEventListener('contextmenu', onCtx);
      canvas.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('keyup', onKey);
      window.removeEventListener('blur', onBlur);
      document.removeEventListener('visibilitychange', onVis);
      releaseAllKeys();
      ro.disconnect();
    };
  }, [phase]);

  if (location.search.includes('autotest=1') || location.search.includes('e2e=real') || location.search.includes('e2e=shots') || location.search.includes('e2e=diag')) {
    return <canvas id="scene" width={640} height={360} style={{ position: 'fixed', left: 0, top: 0, width: 640, height: 360 }} />;
  }
  if (location.search.includes('shot=1')) {
    return <canvas id="scene" style={{ position: 'fixed', inset: 0, width: '100vw', height: '100vh' }} />;
  }

  if (phase === 'checking') {
    return <Home gpuInfo={null} loading={true} loadMsg={loadMsg} stats={null} onEnter={() => {}} />;
  }
  if (phase === 'no-webgpu') {
    return (
      <div className="home">
        <div className="home-card">
          <h1 className="logo">GitHub&nbsp;Universe</h1>
          <p className="warn">
            WebGPU n'est pas disponible dans ce navigateur.
            <br />
            GitHub Universe requiert un navigateur récent avec WebGPU actif (Chrome/Edge 113+, Firefox 141+,
            Safari 26+).
          </p>
          {gpuInfo && !gpuInfo.supported && <p className="dim">navigator.gpu est absent ou a refusé l'adaptateur.</p>}
        </div>
      </div>
    );
  }
  if (phase === 'home') {
    return <Home gpuInfo={gpuInfo} loading={false} loadMsg={loadMsg} stats={stats} meta={meta} onEnter={enter} />;
  }

  return (
    <div className="explore">
      <canvas id="scene" ref={canvasRef} />
      <Labels
        labels={labels}
        galaxyFocus={engineStats?.focus_id != null}
        onLabelClick={(l) => {
          if (l.kind === 1) {
            gu.flyToGalaxyById(Number(l.id));
            setSelectedRepo(null);
            setSelectedGalaxy(Number(l.id));
            pushNav({ kind: 'galaxy', id: Number(l.id), label: l.name });
          } else if (engineStats?.focus_id != null) {
            void gu.navigateRepo(l.id);
          }
        }}
      />
      <Hud
        stats={engineStats}
        meta={meta}
        deviceLost={deviceLost}
        error={error}
        selectedGalaxyId={selectedGalaxy}
        repoName={picked && picked.kind !== 1 ? picked.name : null}
        onCloseRepo={() => {
          setSelectedRepo(null);
          gu.select(null);
        }}
        onGalaxyPick={(id) => {
          setSelectedRepo(null);
          setSelectedGalaxy(id);
        }}
        onHome={() => {
          gu.returnToUniverse();
          setSelectedGalaxy(null);
          setSelectedRepo(null);
          pushNav({ kind: 'universe', label: 'Univers' });
        }}
        navHistory={navHistory}
        onBack={goBack}
      />
      {hover.hit && (
        <div
          className={hover.hit.kind === 1 ? 'hover-tip galaxy-tip' : 'hover-tip'}
          style={{ left: hover.x + 14, top: hover.y + 10 }}
        >
          {hover.hit.name || `repository #${String(hover.hit.id)}`}
          {hover.hit.kind === 1 && <span className="tip-sub"> · cliquer pour voyager</span>}
        </div>
      )}
      {selectedGalaxy !== null && (
        <GalaxyPanel
          galaxyId={selectedGalaxy}
          fallback={galaxyCatalog.find((g) => Number(g.id) === selectedGalaxy)}
          onOpenRepo={(id) => {
            void gu.navigateRepo(id);
          }}
          onClose={() => setSelectedGalaxy(null)}
        />
      )}
      {selectedRepo !== null && <RepoPanel repoId={selectedRepo} onClose={() => { setSelectedRepo(null); gu.select(null); }} />}
    </div>
  );
}
