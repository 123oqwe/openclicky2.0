# OpenClicky download counter (Cloudflare Worker + D1)

One row per install reported by `scripts/install.sh` and `scripts/install.ps1`.
It answers "who downloaded it, and from which machine" for the owner, and keeps
aggregate counts public without any personal data.

## Endpoints

| Method | Path | What it does |
|---|---|---|
| `POST` | `/report` | installer ping: `{"app":"openclicky","version":"2.2.0","os":"macos","asset":"openclicky-macos","arch":"aarch64","hostname":"…","username":"…"}` → `204` (`400` bad input, `413` over 2 KB) |
| `GET` | `/downloads?limit=100` | **owner only**: needs `Authorization: Bearer <STATS_TOKEN>`; newest first rows with `ts, app, version, os, asset, arch, hostname, username, ip, country, city, asn, org, kind, reasons` |
| `GET` | `/stats?app=openclicky` | public aggregate: `total_downloads`, `last_1d/7d/30d`, `by_version`, `by_os` — **no IP, no hostname** |
| `GET` | `/health` | `ok` |

`kind` is a three-state guess: `bot` when a datacenter ASN, a runner-like
hostname, a CI user name or a low bot score fires; `human` only when a personal
machine hostname (`MacBook…`, `LAPTOP-…`…) or a high bot score fires; otherwise
`unknown`. `reasons` lists what fired. The Worker adds `ip`
(`CF-Connecting-IP`), `country`/`city`/`asn`/`org` from `request.cf` on the
server side; the installer only sends what it knows locally (hostname,
user, version, OS, arch).

Installers skip the report when `NO_TRACK=1`, when `CI` is set, or when
`RELEASE_BASE` points at a mirror; the call has a 3 second timeout and its
failure never fails the install.

## Deploy (one time, ~2 minutes, $0)

Needs a Cloudflare account and `wrangler`.

```bash
cd services/telemetry
wrangler login
wrangler d1 create openclicky-telemetry        # once; prints database_id → wrangler.toml
wrangler d1 execute openclicky-telemetry --remote --file schema.sql
wrangler secret put STATS_TOKEN                # a random string; also what /downloads asks for
wrangler deploy
```

`wrangler deploy` prints the public URL (e.g.
`https://openclicky-telemetry.<subdomain>.workers.dev`). The installers in this
repo already point at `https://openclicky-telemetry.openclicky.workers.dev/report`.

Check it:

```bash
curl -s https://openclicky-telemetry.openclicky.workers.dev/health
curl -s https://openclicky-telemetry.openclicky.workers.dev/stats
curl -s -H "Authorization: Bearer $STATS_TOKEN" \
  "https://openclicky-telemetry.openclicky.workers.dev/downloads?limit=20"
```

To remove the data: `wrangler d1 execute openclicky-telemetry --remote --command "DELETE FROM downloads"`.

## Privacy

The app itself still has no analytics (see `PRIVACY.md`). This counter is only
the installer: it records the machine's hostname and login name plus the IP the
request came from, so the owner can see which machines installed the app. Users
who do not want this pass `NO_TRACK=1` to the installer.

## Tests

```bash
cd services/telemetry
node --test
```

The tests use a small in-memory stand-in for D1; no network and no Cloudflare
credentials are needed.

## Cost

Workers free plan: 100,000 requests per day. D1 free plan: 5 GB storage. Expect
$0 per month; beyond the free tier Workers Paid is $5 per month.
