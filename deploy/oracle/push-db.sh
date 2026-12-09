#!/usr/bin/env bash
# Copie la base locale vers la VM (écrase la base distante).
# Usage : deploy/oracle/push-db.sh ubuntu@IP [chemin-repo-sur-la-vm]
set -euo pipefail
target="${1:?usage: push-db.sh user@host [remote_dir]}"
remote_dir="${2:-github-universe}"
dump="$(mktemp --suffix=.dump)"
trap 'rm -f "$dump"' EXIT

echo "→ export local (format compressé)…"
# pg_dump du conteneur local (même version majeure que la VM : postgres:16).
# Un pg_dump hôte plus récent produit un format illisible par pg_restore 16.
docker exec "${LOCAL_PG_CONTAINER:-gu-pg}" pg_dump -U gu -d github_universe \
  --format=custom --compress=9 --no-owner --no-privileges > "$dump"
ls -lh "$dump"

echo "→ envoi vers $target…"
scp -q "$dump" "$target:/tmp/github_universe.dump"

echo "→ restauration distante…"
ssh "$target" "set -e; cd '$remote_dir/deploy/oracle'; \
  docker compose stop api sync; \
  docker compose exec -T db pg_restore -U gu -d github_universe --clean --if-exists --no-owner --exit-on-error < /tmp/github_universe.dump; \
  rm -f /tmp/github_universe.dump; docker compose up -d api sync"
echo "✓ base distante à jour"
