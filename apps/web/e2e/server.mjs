// Serveur E2E : sert apps/web/dist et collecte le résultat de l'autotest.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');
const OUT = process.env.E2E_OUT || '/tmp/gu-e2e-result.json';
const PORT = Number(process.env.PORT || 8901);

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.wasm': 'application/wasm', '.json': 'application/json', '.png': 'image/png', '.svg': 'image/svg+xml' };

// Proxy /api/* vers le backend Rust (gu-api-server sur 8080) pour les tests E2E en données réelles.
const API = process.env.API_ORIGIN || 'http://127.0.0.1:8080';

const server = http.createServer((req, res) => {
  if (req.method !== 'POST') console.log('[e2e] GET', req.url);
  if ((req.url || '').startsWith('/api/')) {
    const u = new URL(req.url, API);
    const preq = http.request(
      { hostname: u.hostname, port: u.port, path: u.pathname + u.search, method: req.method, headers: { ...req.headers, host: u.host } },
      (pres) => {
        res.writeHead(pres.statusCode, pres.headers);
        pres.pipe(res);
      },
    );
    preq.on('error', (e) => { res.writeHead(502); res.end(String(e)); });
    req.pipe(preq);
    return;
  }
  if (req.method === 'POST' && req.url === '/__autotest') {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      // journal NDJSON append : chaque post (stats/labels par étape) est
      // conservé — le fichier final ne garde que le post le plus riche.
      try {
        fs.appendFileSync(OUT + '.ndjson', body.replace(/\n/g, ' ') + '\n');
      } catch {}
      // garde le body le plus riche (le post final contient stats+pixels)
      try {
        const prev = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
        if (body.length >= prev.length) fs.writeFileSync(OUT, body);
      } catch { fs.writeFileSync(OUT, body); }
      console.log('[e2e] result written to', OUT, body.slice(0, 80));
      // les shots PNG sont sauvegardés individuellement dans /tmp/gu-shots/
      try {
        const o = JSON.parse(body);
        if (o.shot && o.png) {
          const dir = '/tmp/gu-shots';
          fs.mkdirSync(dir, { recursive: true });
          fs.writeFileSync(path.join(dir, o.shot + '.png'), Buffer.from(o.png, 'base64'));
          console.log('[e2e] shot saved:', o.shot + '.png');
        }
      } catch {}
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end('{"ok":true}');
      // exit UNIQUEMENT sur une étape finale explicite (pas sur un {error} :
      // une erreur rapportée tuait le serveur avant la fin du diagnostic)
      const o = (() => { try { return JSON.parse(body); } catch { return null; } })();
      if (o && (o.step === 'shots-done' || o.step === 'diag-done' || o.step === 'autotest-done')) {
        setTimeout(() => process.exit(0), 300);
      }
    });
    return;
  }
  let p = decodeURIComponent((req.url || '/').split('?')[0]);
  if (p === '/') p = '/index.html';
  const file = path.join(root, p);
  if (!file.startsWith(root) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
    res.writeHead(404); res.end('not found'); return;
  }
  res.writeHead(200, { 'Content-Type': MIME[path.extname(file)] || 'application/octet-stream', 'Cache-Control': 'no-store' });
  fs.createReadStream(file).pipe(res);
});
server.listen(PORT, '127.0.0.1', () => console.log(`[e2e] serving ${root} on http://127.0.0.1:${PORT}`));
