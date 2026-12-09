#!/bin/bash
# Builds the PortWatch server from scratch, or brings an existing one in line with this folder.
# Made for Ubuntu 26.04 on a Hetzner Cloud CPX02 (1 vCPU, 1 GB RAM, 20 GB disk). Run as root from a clone:
#
#   git clone https://github.com/4lwayz/portwatch-vi.git /root/portwatch-vi
#   bash /root/portwatch-vi/server/vps/setup.sh
#
# Safe to run again. It stops and says so where it needs you (HTTPS certificate, Lab secrets, Lab data):
# README.md in this folder has those steps.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
DOMAIN=portwatch-vi.xyz
export DEBIAN_FRONTEND=noninteractive
step() { echo; echo "== $*"; }

step "Packages"
apt-get update -q
apt-get -yq -o Dpkg::Options::=--force-confold upgrade
apt-get install -yq nginx certbot python3-certbot-nginx git ufw nodejs rsync unattended-upgrades vnstat \
  libnginx-mod-http-brotli-filter libnginx-mod-http-brotli-static brotli webp libavif-bin
node -e 'require("node:sqlite")' 2>/dev/null \
  || { echo "Node $(node --version) has no node:sqlite. The Lab needs Node 22.13 or later."; exit 1; }
echo "node $(node --version), nginx $(nginx -v 2>&1 | cut -d/ -f2)"

step "Swap, SSH, firewall, network limits, traffic counter"
if [ ! -f /swapfile ]; then   # 1 GB, so a build never runs the 1 GB server out of memory
  fallocate -l 1G /swapfile && chmod 600 /swapfile && mkswap -q /swapfile && swapon /swapfile
  echo '/swapfile none swap sw 0 0' >> /etc/fstab
fi
install -m 644 "$HERE/system/sshd-10-portwatch.conf" /etc/ssh/sshd_config.d/10-portwatch.conf   # key-only SSH
systemctl reload ssh 2>/dev/null || systemctl reload sshd
ufw allow OpenSSH >/dev/null
ufw allow 'Nginx Full' >/dev/null
ufw --force enable >/dev/null
install -m 644 "$HERE/system/sysctl-90-portwatch.conf" /etc/sysctl.d/90-portwatch.conf
install -m 644 "$HERE/system/modprobe-nf_conntrack.conf" /etc/modprobe.d/nf_conntrack.conf
modprobe nf_conntrack
echo 32768 > /sys/module/nf_conntrack/parameters/hashsize
sysctl -q -p /etc/sysctl.d/90-portwatch.conf
systemctl enable --now vnstat >/dev/null

step "Users and folders"
# deploy builds the site into /srv/portwatch; lab runs the Lab API and owns its database in /srv/lab.
id deploy >/dev/null 2>&1 || useradd --system --create-home --home-dir /srv/portwatch --shell /usr/sbin/nologin deploy
id lab >/dev/null 2>&1 || useradd --system --create-home --home-dir /srv/lab --shell /usr/sbin/nologin lab
mkdir -p /srv/portwatch/releases /srv/portwatch/cache
chown -R deploy:deploy /srv/portwatch
chmod 755 /srv/portwatch                      # nginx reads the builds
install -d -o lab -g lab -m 750 /srv/lab /srv/lab/data /srv/lab/backups /srv/lab/import

step "Scripts and services"
install -m 755 "$HERE/bin/portwatch-update" /usr/local/bin/portwatch-update
install -m 755 "$HERE/bin/portwatch-lab-backup" /usr/local/bin/portwatch-lab-backup
install -m 700 "$HERE/bin/portwatch-lab-secret" /usr/local/sbin/portwatch-lab-secret
install -m 644 "$HERE"/systemd/* /etc/systemd/system/
if [ ! -f /etc/portwatch-lab.env ]; then
  # Settings without secrets, plus a new session secret. The Fluxer secrets come from set-lab-secrets.ps1.
  ( umask 077
    sed "s/^LAB_SESSION_SECRET=.*/LAB_SESSION_SECRET=$(openssl rand -hex 32)/" "$HERE/portwatch-lab.env.example" \
      | grep -vE '^(FLUXER_CLIENT_SECRET|FLUXER_BOT_TOKEN|LAB_ADMIN_TOKEN|LAB_WEBHOOK_[A-Z]+)=' > /etc/portwatch-lab.env )
  echo "wrote /etc/portwatch-lab.env (no Fluxer secrets or admin token yet)"
fi
systemctl daemon-reload

step "nginx"
sed -i -E 's/worker_connections [0-9]+;/worker_connections 16384;/' /etc/nginx/nginx.conf
grep -q '^worker_rlimit_nofile' /etc/nginx/nginx.conf \
  || sed -i 's/^worker_processes auto;/worker_processes auto;\nworker_rlimit_nofile 65535;/' /etc/nginx/nginx.conf
mkdir -p /var/cache/nginx && chown www-data: /var/cache/nginx
rm -f /etc/nginx/sites-enabled/default
CERT=/etc/letsencrypt/live/$DOMAIN/fullchain.pem
if [ -f "$CERT" ] && [ -f /etc/letsencrypt/options-ssl-nginx.conf ]; then
  install -m 644 "$HERE/nginx/portwatch.conf" /etc/nginx/sites-available/portwatch
else
  # No certificate yet: plain HTTP, just enough for certbot to prove the domain points here.
  cat > /etc/nginx/sites-available/portwatch <<EOF
server {
    listen 80 default_server;
    listen [::]:80 default_server;
    server_name $DOMAIN;
    root /srv/portwatch/current;
}
EOF
fi
ln -sfn /etc/nginx/sites-available/portwatch /etc/nginx/sites-enabled/portwatch

step "First build (takes a minute or two the first time: images are converted)"
sudo -u deploy /usr/local/bin/portwatch-update --force
nginx -t
systemctl reload nginx
systemctl enable --now portwatch-update.timer portwatch-lab-restart.path portwatch-lab-backup.timer >/dev/null

if [ ! -f "$CERT" ]; then
  echo
  echo "NEXT: point $DOMAIN's A/AAAA records at this server, then get the certificate and run this again:"
  echo "  certbot certonly --nginx -d $DOMAIN --deploy-hook 'systemctl reload nginx'"
  echo "  bash $HERE/setup.sh"
  exit 0
fi

step "Lab API"
missing=$(for k in FLUXER_CLIENT_SECRET FLUXER_BOT_TOKEN LAB_ADMIN_TOKEN; do grep -q "^$k=" /etc/portwatch-lab.env || echo -n "$k "; done)
if [ ! -s /srv/lab/data/lab.db ]; then
  echo "No Lab database at /srv/lab/data/lab.db yet (README: Lab data). The Lab stays off until there is one."
elif [ -n "$missing" ]; then
  echo "Missing in /etc/portwatch-lab.env: $missing(README: Lab secrets). The Lab stays off until they're set."
else
  systemctl enable portwatch-lab >/dev/null
  systemctl restart portwatch-lab
  sleep 2
  curl -s -o /dev/null -w "Lab API: %{http_code}\n" http://127.0.0.1:8787/api/lab/builds
fi
systemctl list-timers 'portwatch-*' --no-pager | head -4
echo "Done."
