# Déploiement

## Local (développement)

```bash
# 1. PostgreSQL
docker run -d --name gu-pg -e POSTGRES_PASSWORD=gu-universe -e POSTGRES_USER=gu \
  -e POSTGRES_DB=github_universe -p 5432:5432 postgres:16

# 2. Ingestion (données réelles)
#    NB : les migrations SQL du dossier migrations/ sont AUTO-APPLIQUÉES
#    au démarrage de gu-ingest et gu-api-server (idempotent) — pas de pas
#    manuel supplémentaire après un git pull.
export DATABASE_URL=postgres://gu:gu-universe@127.0.0.1:5432/github_universe
export GITHUB_TOKEN=ghp_...   # optionnel mais recommandé (rate limits)
cargo run --release -p gu-github-ingest --bin gu-ingest -- gharchive --from $(date -d '2 days ago' +%F) --to $(date +%F)
# enrichissement DIVERSIFIÉ (strates de popularité + langages + activité
# récente), budget borné et reprenable :
cargo run --release -p gu-github-ingest --bin gu-ingest -- enrich --target 2000 --max-search 40 --readme 120
cargo run --release -p gu-github-ingest --bin gu-ingest -- layout

# 3. Build wasm + frontend
wasm-pack build crates/wasm-app --target web --out-dir ../../apps/web/public/pkg --release
cd apps/web && npm ci && npm run build && cd ../..

# 4. Serveur (API + statiques)
GU_STATIC_DIR=$PWD/apps/web/dist cargo run --release -p gu-api --bin gu-api-server
# http://127.0.0.1:8080
```

## Données vivantes (synchronisation continue)

`gu-ingest sync` exécute un cycle idempotent : heures GH Archive manquantes sur
une fenêtre glissante → scores 24 h / 7 j / 30 j → enrichissement REST borné →
layout **uniquement** si de nouveaux repos doivent apparaître. `--every 3600`
le fait tourner en démon ; un cycle en échec (réseau, quota) n'arrête pas la boucle.

```bash
mkdir -p ~/.config/github-universe && cp deploy/env.example ~/.config/github-universe/env
chmod 600 ~/.config/github-universe/env   # puis renseigner GITHUB_TOKEN
cargo build --release -p gu-api -p gu-github-ingest
cp deploy/systemd/*.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now gu-api gu-sync
journalctl --user -u gu-sync -f      # suivi
```

Fraîcheur réelle : GH Archive publie chaque heure avec ~1 h de délai ; la fiche
d'un repo ouvert est rafraîchie en direct via l'API REST (cache 15 min, quota
respecté : quand il est épuisé, le dernier snapshot est servi marqué « non frais »).

## Production

- Un seul binaire `gu-api-server` sert l'API et le frontend buildé (SPA).
- Variables d'environnement : `DATABASE_URL`, `GITHUB_TOKEN` (ingestion + rafraîchissement live des fiches),
  `GU_STATIC_DIR` (défaut `apps/web/dist`), `GU_ADDR` (défaut `127.0.0.1:8080`).
- PostgreSQL 16+ avec extension `pg_trgm` (créée par la migration 001).
- HTTPS via reverse proxy (Caddy/nginx) ; WebGPU requiert un **contexte sécurisé**
  (HTTPS ou localhost).
- Coûts d'hébergement modestes : 1 VPS + 1 PostgreSQL managé suffisent pour démarrer
  (l'ingestion est incrémentale et rate-limitée).

## Sans backend (démo moteur)

Le frontend fonctionne aussi sans API (les appels échouent silencieusement et l'UI
affiche « indisponible ») ; le mode `?autotest=1` charge un univers **synthétique**
(30 000 étoiles, clairement identifié `synthetic: true`) pour tester le moteur seul.
