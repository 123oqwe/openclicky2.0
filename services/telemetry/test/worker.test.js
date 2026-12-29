import assert from "node:assert/strict";
import test from "node:test";

import { classify, handle, parseReport } from "../src/index.js";

// Enough of the D1 API for the statements the worker sends.
class FakeDb {
  constructor() {
    this.rows = [];
    this.nextId = 1;
  }
  prepare(sql) {
    const db = this;
    const statement = {
      args: [],
      bind(...args) {
        statement.args = args;
        return statement;
      },
      async run() {
        if (!sql.includes("INSERT INTO downloads")) throw new Error(`unexpected write: ${sql}`);
        const [
          ts,
          app,
          version,
          os,
          asset,
          arch,
          hostname,
          username,
          ip,
          country,
          city,
          asn,
          org,
          kind,
          reasons,
        ] = statement.args;
        db.rows.push({
          id: db.nextId++,
          ts,
          app,
          version,
          os,
          asset,
          arch,
          hostname,
          username,
          ip,
          country,
          city,
          asn,
          org,
          kind,
          reasons,
        });
        return { success: true };
      },
      async first() {
        const rows = db.rows;
        const app = sql.includes("WHERE app = ?1") || sql.includes("app = ?1") ? statement.args[0] : null;
        const scoped = app ? rows.filter((r) => r.app === app) : rows;
        if (sql.includes("COUNT(*) AS downloads")) return { downloads: scoped.length };
        if (sql.includes("SUM(CASE")) {
          const [day, week, month] = app ? statement.args.slice(1) : statement.args;
          const count = (cutoff) => scoped.filter((r) => r.ts >= cutoff).length;
          return { day: count(day), week: count(week), month: count(month) };
        }
        throw new Error(`unexpected first(): ${sql}`);
      },
      async all() {
        const rows = db.rows;
        if (sql.includes("ORDER BY id DESC")) {
          return { results: [...rows].sort((a, b) => b.id - a.id).slice(0, statement.args[0]) };
        }
        const app = statement.args[0] && typeof statement.args[0] === "string" ? statement.args[0] : null;
        const scoped = app ? rows.filter((r) => r.app === app) : rows;
        const key = sql.includes("GROUP BY version") ? "version" : "os";
        const counts = new Map();
        for (const row of scoped) counts.set(row[key], (counts.get(row[key]) || 0) + 1);
        const direction = key === "version" ? -1 : 1;
        const results = [...counts.entries()]
          .map(([value, downloads]) => ({ [key]: value, downloads }))
          .sort(
            (a, b) =>
              b.downloads - a.downloads || direction * String(a[key]).localeCompare(String(b[key])),
          );
        return { results };
      },
    };
    return statement;
  }
}

const NOW = 1_800_000_000_000;
const TOKEN = "test-token";

function fakeEnv() {
  return { DB: new FakeDb(), STATS_TOKEN: TOKEN };
}

function reportRequest(body, headers = {}) {
  return new Request("https://example.test/report", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "cf-connecting-ip": "203.0.113.9",
      ...headers,
    },
    body: JSON.stringify(body),
  });
}

const GOOD = {
  app: "openclicky",
  version: "2.2.0",
  os: "macos",
  asset: "openclicky-macos",
  arch: "aarch64",
  hostname: "MacBook-Pro",
  username: "guanjie",
};

test("parseReport accepts a full install report and rejects unknown fields", () => {
  const ok = parseReport(GOOD);
  assert.equal(ok.ok, true);
  assert.equal(ok.report.hostname, "MacBook-Pro");

  const extra = parseReport({ ...GOOD, email: "x@y.z" });
  assert.equal(extra.ok, false);
  assert.match(extra.error, /unknown field: email/);
});

test("parseReport rejects bad version, os, app and oversized host text", () => {
  const cases = [
    [{ ...GOOD, version: "2.2" }, /version/],
    [{ ...GOOD, os: "beos" }, /os must be/],
    [{ ...GOOD, app: "something" }, /app must be/],
    [{ ...GOOD, hostname: "a b; rm -rf /" }, /hostname/],
  ];
  for (const [body, pattern] of cases) {
    const parsed = parseReport(body);
    assert.equal(parsed.ok, false);
    assert.match(parsed.error, pattern);
  }
});

test("POST /report stores the row with IP, geo, host and user", async () => {
  const env = fakeEnv();
  const request = reportRequest(GOOD);
  // A mock request object: Cloudflare's `request.cf` is not on standard Request.
  Object.defineProperty(request, "cf", {
    value: { country: "US", city: "San Jose", asn: 7922, asOrganization: "Comcast Cable" },
  });
  const response = await handle(request, env, NOW);
  assert.equal(response.status, 204);
  assert.deepEqual(env.DB.rows[0], {
    id: 1,
    ts: NOW,
    app: "openclicky",
    version: "2.2.0",
    os: "macos",
    asset: "openclicky-macos",
    arch: "aarch64",
    hostname: "MacBook-Pro",
    username: "guanjie",
    ip: "203.0.113.9",
    country: "US",
    city: "San Jose",
    asn: 7922,
    org: "Comcast Cable",
    kind: "human",
    reasons: "hostname: MacBook-Pro",
  });
});

test("POST /report refuses bad JSON, oversize bodies and unknown fields", async () => {
  const env = fakeEnv();
  const badJson = await handle(
    new Request("https://example.test/report", { method: "POST", body: "{" }),
    env,
    NOW,
  );
  assert.equal(badJson.status, 400);

  const big = reportRequest({ ...GOOD, asset: "x".repeat(3000) });
  assert.equal((await handle(big, env, NOW)).status, 413);

  const unknown = reportRequest({ ...GOOD, hostname: 1 });
  assert.equal((await handle(unknown, env, NOW)).status, 400);
  assert.equal(env.DB.rows.length, 0);
});

test("classify is three-state: bot on signals, human on a personal machine, else unknown", () => {
  assert.deepEqual(classify({ hostname: "MacBook-Pro", username: "guanjie", org: "Comcast Cable" }), {
    kind: "human",
    reasons: ["hostname: MacBook-Pro"],
  });
  assert.equal(classify({ hostname: "workstation", username: "alice", org: "Some ISP" }).kind, "unknown");
  const runner = classify({ hostname: "gh-runner-01", username: "runner", org: "GitHub Actions" });
  assert.equal(runner.kind, "bot");
  assert.equal(runner.reasons.length, 3);
  const dc = classify({ org: "Hetzner Online GmbH" });
  assert.equal(dc.kind, "bot");
  assert.match(dc.reasons[0], /datacenter/);
  const low = classify({ botScore: 5 });
  assert.equal(low.kind, "bot");
  assert.match(low.reasons[0], /bot score/);
});

test("GET /downloads needs the bearer token and lists newest first", async () => {
  const env = fakeEnv();
  await handle(reportRequest({ ...GOOD, hostname: "one" }), env, NOW - 1000);
  await handle(reportRequest({ ...GOOD, hostname: "two", os: "linux" }), env, NOW);

  const denied = await handle(
    new Request("https://example.test/downloads", { method: "GET" }),
    env,
    NOW,
  );
  assert.equal(denied.status, 401);

  const wrong = await handle(
    new Request("https://example.test/downloads", {
      method: "GET",
      headers: { authorization: "Bearer wrong" },
    }),
    env,
    NOW,
  );
  assert.equal(wrong.status, 401);

  const ok = await handle(
    new Request("https://example.test/downloads", {
      method: "GET",
      headers: { authorization: `Bearer ${TOKEN}` },
    }),
    env,
    NOW,
  );
  assert.equal(ok.status, 200);
  const body = await ok.json();
  assert.equal(body.rows.length, 2);
  assert.equal(body.rows[0].hostname, "two");
  assert.equal(body.rows[0].ip, "203.0.113.9");
});

test("GET /stats sums downloads without exposing IP or hostname", async () => {
  const env = fakeEnv();
  const day = 24 * 60 * 60 * 1000;
  await handle(reportRequest({ ...GOOD, hostname: "a" }), env, NOW - 2 * day);
  await handle(reportRequest({ ...GOOD, hostname: "b", version: "2.1.1", os: "linux" }), env, NOW);
  await handle(reportRequest({ ...GOOD, hostname: "c" }), env, NOW - 20 * day);

  const response = await handle(
    new Request("https://example.test/stats", { method: "GET" }),
    env,
    NOW,
  );
  assert.equal(response.status, 200);
  const stats = await response.json();
  assert.equal(stats.total_downloads, 3);
  assert.equal(stats.last_1d, 1);
  assert.equal(stats.last_7d, 2);
  assert.equal(stats.last_30d, 3);
  assert.deepEqual(
    stats.by_version.map((r) => [r.version, r.downloads]),
    [["2.2.0", 2], ["2.1.1", 1]],
  );
  assert.deepEqual(stats.by_os, [
    { os: "macos", downloads: 2 },
    { os: "linux", downloads: 1 },
  ]);
  const text = JSON.stringify(stats);
  assert.equal(text.includes("203.0.113.9"), false);
  assert.equal(text.includes("hostname"), false);
});

test("GET /health answers ok and unknown routes are 404", async () => {
  const env = fakeEnv();
  const health = await handle(
    new Request("https://example.test/health", { method: "GET" }),
    env,
    NOW,
  );
  assert.equal(health.status, 200);
  assert.equal(await health.text(), "ok");

  const missing = await handle(
    new Request("https://example.test/nope", { method: "GET" }),
    env,
    NOW,
  );
  assert.equal(missing.status, 404);
});
