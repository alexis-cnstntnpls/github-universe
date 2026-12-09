# Backend sur Oracle Cloud (Always Free)

Architecture de production :

```
navigateur ──► https://alexis-cnstntnpls.github.io/github-universe/   (GitHub Pages : front + WASM)
          └──► https://API_DOMAIN/api/*                                (VM Oracle : Caddy → API → PostgreSQL)
                                                                        + gu-ingest sync (toutes les heures)
```

## 1. Créer la VM (console Oracle)

- Compute → Instances → Create : image **Ubuntu 24.04**, shape **VM.Standard.A1.Flex**
  (Ampere ARM, 2 OCPU / 12 Go suffisent — Always Free jusqu'à 4 / 24).
  Évite VM.Standard.E2.1.Micro (1 Go de RAM : la compilation Rust échouerait).
- Ajoute ta clé SSH publique (`~/.ssh/id_rsa.pub`).
- Réseau : dans la *Security List* du subnet, ajoute des règles d'entrée TCP **80** et **443**
  depuis `0.0.0.0/0` (22 est déjà ouvert).

## 2. Préparer la VM

```bash
ssh ubuntu@IP
# pare-feu Ubuntu d'Oracle : ouvrir 80/443
sudo iptables -I INPUT 6 -p tcp -m multiport --dports 80,443 -j ACCEPT
sudo netfilter-persistent save
# Docker
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker ubuntu && exit   # se reconnecter ensuite
```

## 3. DNS

Chez ton registrar, enregistrement **A** : `api` → `IP` (donne `api.constantinopoulos.fr`).
Sans domaine : utilise `IP-avec-tirets.sslip.io` comme `API_DOMAIN` (gratuit, HTTPS OK).

## 4. Lancer le backend

```bash
git clone https://github.com/alexis-cnstntnpls/github-universe.git
cd github-universe/deploy/oracle
cp env.example .env && chmod 600 .env && nano .env   # mot de passe, domaine, token
docker compose up -d --build        # ~10 min la première fois (compilation)
docker compose logs -f sync         # suivi de la synchronisation
curl https://API_DOMAIN/api/meta    # vérification
```

## 5. Copier la base existante (depuis le PC de dev)

Évite de tout ré-ingérer (≈ 30 jours d'historique) :

```bash
deploy/oracle/push-db.sh ubuntu@IP
```

## 6. Brancher le front GitHub Pages

Sur GitHub : Settings → Pages → Source : **GitHub Actions**, puis
Settings → Secrets and variables → Actions → **Variables** : `API_BASE = https://API_DOMAIN`.
Chaque push sur `main` reconstruit et publie le site.

## Exploitation

- Mise à jour du code : `git pull && docker compose up -d --build`.
- Sauvegarde : `docker compose exec db pg_dump -U gu -Fc github_universe > backup.dump`.
- La base n'est jamais exposée : seul Caddy (80/443) est ouvert.
- Oracle peut récupérer une VM gratuite jugée inactive ; passer le compte en
  *Pay As You Go* (toujours gratuit dans les limites Always Free) l'évite.
