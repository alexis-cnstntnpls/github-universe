#!/usr/bin/env bash
# Copie la base locale vers la VM (écrase la base distante).
# Usage : deploy/oracle/push-db.sh ubuntu@IP [chemin-repo-sur-la-vm]
set -euo pipefail
target="${1:?usage: push-db.sh user@host [remote_dir]}"
remote_dir="${2:-github-universe}"
dump="$(mktemp --suffix=.dump)"
trap 'rm -f "$dump"' EXIT

echo "→ export local (format compressé)…"
PGPASSWORD="${LOCAL_PGPASSWORD:-gu-universe}" pg_dump -h 127.0.0.1 -U gu -d github_universe \
  --format=custom --compress=9 --no-owner --no-privileges -f "$dump"
ls -lh "$dump"

echo "→ envoi vers $target…"
scp -q "$dump" "$target:/tmp/github_universe.dump"

echo "→ restauration distante…"
ssh "$target" "cd '$remote_dir/deploy/oracle' && \
  docker compose stop api sync && \
  docker compose exec -T db pg_restore -U gu -d github_universe --clean --if-exists --no-owner < /tmp/github_universe.dump; \
  rm -f /tmp/github_universe.dump && docker compose start api sync"
echo "✓ base distante à jour"
