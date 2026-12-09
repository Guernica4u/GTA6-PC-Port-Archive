# The PortWatch server

Since 2026-12-09 the whole site is served by one Hetzner Cloud server. That covers the pages, the Lab API, the fps
estimator, mods, and the live counter. Cloudflare only answers DNS (the apex is "DNS only") and redirects `www`.

| | |
|---|---|
| Server | Hetzner Cloud CPX02, Helsinki, Ubuntu 26.04: 1 vCPU, 1 GB RAM, 20 GB disk, 20 TB traffic a month (€6.64/month) |
| Address | `portwatch-vi.xyz` → 5.222.105.69 / 2a01:4f9:c018:e9a0::1 |
| Log in | from the PC: `ssh -F "$env:USERPROFILE\.portwatch\vps\config" pw` (root, key only) |

## What runs on it

- **nginx** (`nginx/portwatch.conf`) serves the site from `/srv/portwatch/current` and proxies `/api/*` to the Lab
  on port 8787. It also applies the rate limits, picks the Brotli or gzip copy and the AVIF or WebP image for each
  browser, and closes connections from known bad bots.
- **portwatch-update.timer** runs `bin/portwatch-update` as user `deploy` every 2 minutes. When `main` has moved, it
  builds the site the same way `.github/workflows/pages.yml` does, then runs `server/finish-release.mjs`. That step
  keeps the dates of unchanged files, makes the compressed and AVIF/WebP copies, and slims tracker.json. Then the
  script switches `current` to the new build. It keeps the last 5 builds.
- **portwatch-lab.service** runs the Lab API (`server/lab-server.mjs`) as user `lab`, with its SQLite database in
  `/srv/lab/data/lab.db`. The update script copies new Lab code to `/srv/portwatch/lab-current`, and
  `portwatch-lab-restart.path` then restarts the service.
- **portwatch-lab-backup.timer** snapshots the Lab database to `/srv/lab/backups` at 03:30 and 15:30 UTC and keeps 14.
  The PC keeps its own copies: the Windows task **PortWatch Lab backups** runs `pull-lab-backups.ps1` daily at
  17:45 and at logon. It copies new backups to `%USERPROFILE%\.portwatch\lab-backups`, checks that each one
  unpacks, keeps 30 days, and logs to `pull.log` there.
- **Settings for the Lab** are in `/etc/portwatch-lab.env` (root only). `portwatch-lab.env.example` lists them.
  The secrets never go in the repo. You set them with `set-lab-secrets.ps1` from the PC.
- **System:** a 1 GB swap file, key-only SSH, and a ufw firewall that lets in only SSH, HTTP and HTTPS. There are
  also larger connection-tracking limits (`system/`); the defaults dropped packets under the site's load. `vnstat`
  counts the traffic.

## Changing the server

Edit the files in this folder and push to `main`. The server's copy of the repo (`/srv/portwatch/repo`) catches up
within 2 minutes. Then, on the server:

    bash /srv/portwatch/repo/server/vps/setup.sh

It's safe to run again. It reinstalls everything from this folder, rebuilds the site and restarts the Lab.

Everyday checks on the server:

    journalctl -u portwatch-update -n 20      # deploys ("live: <commit>")
    journalctl -u portwatch-lab -n 50         # Lab API errors
    vnstat -d                                 # traffic per day (the plan includes 20 TB a month)
    sudo -u deploy portwatch-update --force   # rebuild now

The access log is a 2% sample, plus every server error and every form post. Multiply its counts by 50.

## Rebuilding it from nothing

1. **Server.** In the Hetzner Cloud console, create an Ubuntu 26.04 server (CPX02 or bigger). Add the PC's key
   `%USERPROFILE%\.portwatch\vps\id_ed25519.pub`. Put the new address in `HostName` of
   `%USERPROFILE%\.portwatch\vps\config`.
2. **Install.** Log in, then run:

       git clone https://github.com/4lwayz/portwatch-vi.git /root/portwatch-vi
       bash /root/portwatch-vi/server/vps/setup.sh

3. **DNS.** In the Cloudflare zone, point the apex A and AAAA records at the new server, with the proxy off.
4. **HTTPS.** Run `certbot certonly --nginx -d portwatch-vi.xyz --deploy-hook 'systemctl reload nginx'`, then run
   `setup.sh` again.
5. **Lab data.** Copy the newest backup from `%USERPROFILE%\.portwatch\lab-backups` to the server, then:

       gunzip -c lab-<date>.db.gz > /srv/lab/data/lab.db && chown lab:lab /srv/lab/data/lab.db

   With no backup, start empty with the tables in `lab-schema.sql` (its first lines say how).
6. **Lab secrets.** On the PC, run `set-lab-secrets.ps1`. It copies the admin token from the PC and asks for the
   Fluxer client secret and bot token. Then run `setup.sh` once more, which starts the Lab.

**Fallback while the server is down:** GitHub Pages still has the site, with its custom domain set. Point the apex
at `4lwayz.github.io` as a CNAME (DNS only) to serve the pages from there. The Lab can't run there.
