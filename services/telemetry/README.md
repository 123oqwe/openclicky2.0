# OpenClicky telemetry (Cloudflare Worker + D1)

Anonymous, **opt-in** install counter. It answers two questions and nothing else:

- how many installations opted in (`total_installs`)
- how many were seen in the last 1 / 7 / 30 days, and their version and OS split

It stores `install_id` (a random UUID v4 generated on the client), `first_seen`,
`last_seen`, `version`, `os` and a ping count. It does not read or store the IP
address, user agent, hostname, email or any screen / microphone content. There is no
identifier shared with any other service.

The client only sends when the user turns it on; without the opt-in the app never
calls this worker (see `PRIVACY.md` in the repository root).

## Endpoints

| Method | Path | Body / result |
|---|---|---|
| `POST` | `/ping` | `{"install_id":"<uuid v4>","version":"2.2.0","os":"macos","event":"install"\|"heartbeat"}` → `204`; `400` on bad input, `413` over 1 KB |
| `GET` | `/stats` | aggregate JSON (counts only, no install ids) |
| `GET` | `/health` | `ok` |

## Deploy (one time, ~2 minutes, $0)

Needs a Cloudflare account and `wrangler` (`npm i -g wrangler`).

```bash
cd services/telemetry
wrangler login
wrangler d1 create openclicky-telemetry        # prints database_id
# put that id into wrangler.toml → [[d1_databases]] database_id
wrangler d1 execute openclicky-telemetry --remote --file schema.sql
wrangler deploy
```

`wrangler deploy` prints the public URL, e.g.
`https://openclicky-telemetry.<your-subdomain>.workers.dev`.

Check it:

```bash
curl -s https://openclicky-telemetry.<your-subdomain>.workers.dev/health
curl -s -X POST https://openclicky-telemetry.<your-subdomain>.workers.dev/ping \
  -H 'content-type: application/json' \
  -d '{"install_id":"3f0c2a9e-6b6f-4e2f-9a1e-1b2c3d4e5f60","version":"2.2.0","os":"macos","event":"install"}'
curl -s https://openclicky-telemetry.<your-subdomain>.workers.dev/stats
```

To remove the data: `wrangler d1 execute openclicky-telemetry --remote --command "DELETE FROM installs"`.

## Tests

```bash
cd services/telemetry
node --test
```

The tests use a small in-memory stand-in for D1; no network and no Cloudflare
credentials are needed.

## Cost

Workers free plan: 100,000 requests per day. D1 free plan: 5 GB storage and plenty of
daily rows for a desktop app that pings once on first run and at most once a week.
Expect $0 per month for tens of thousands of installations; beyond that, Workers Paid
is $5 per month.

## Rate limiting

The worker accepts a UUID per body; there is no per-IP rule because it does not read
IPs. Cloudflare's built-in DDoS protection is the only limit; a flood could add rows
with random UUIDs, but `/stats` only reports counts and nothing else is exposed.
