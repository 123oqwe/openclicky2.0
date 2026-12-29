import assert from "node:assert/strict";
import test from "node:test";

import { handle, parsePing } from "../src/index.js";

// Just enough of the D1 API for the two statements the worker sends.
class FakeStatement {
  constructor(db, sql) {
    this.db = db;
    this.sql = sql;
    this.args = [];
  }
  bind(...args) {
    this.args = args;
    return this;
  }
  async run() {
    if (!this.sql.includes("INSERT INTO installs")) {
      throw new Error(`unexpected write: ${this.sql}`);
    }
    const [id, now, version, os] = this.args;
    const row = this.db.rows.get(id);
    if (row) {
      row.last_seen = now;
      row.version = version;
      row.os = os;
      row.pings += 1;
    } else {
      this.db.rows.set(id, {
        install_id: id,
        first_seen: now,
        last_seen: now,
        version,
        os,
        pings: 1,
      });
    }
    return { success: true };
  }
  async first() {
    const rows = [...this.db.rows.values()];
    if (this.sql.includes("SUM(pings)")) {
      return {
        installs: rows.length,
        pings: rows.reduce((n, r) => n + r.pings, 0),
      };
    }
    const [day, week, month] = this.args;
    const count = (cutoff) => rows.filter((r) => r.last_seen >= cutoff).length;
    return { day: count(day), week: count(week), month: count(month) };
  }
  async all() {
    const rows = [...this.db.rows.values()];
    if (this.sql.includes("GROUP BY version")) {
      return { results: groupBy(rows, "version", true) };
    }
    return { results: groupBy(rows, "os", false) };
  }
}

function groupBy(rows, key, descending) {
  const counts = new Map();
  for (const row of rows) {
    counts.set(row[key], (counts.get(row[key]) || 0) + 1);
  }
  const direction = descending ? -1 : 1;
  return [...counts.entries()]
    .map(([value, installs]) => ({ [key]: value, installs }))
    .sort(
      (a, b) =>
        b.installs - a.installs || direction * String(a[key]).localeCompare(String(b[key])),
    );
}

function fakeEnv() {
  const db = {
    rows: new Map(),
    prepare(sql) {
      return new FakeStatement(db, sql);
    },
  };
  return { DB: db };
}

const NOW = 1_800_000_000_000;
const ID_A = "3f0c2a9e-6b6f-4e2f-9a1e-1b2c3d4e5f60";
const ID_B = "8b6f0e1c-1f2a-4c3d-8e4f-5a6b7c8d9e0f";

function ping(body) {
  return new Request("https://example.test/ping", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
}

test("parsePing accepts a minimal ping and rejects unknown fields", () => {
  const ok = parsePing({ install_id: ID_A, version: "2.2.0", os: "macos" });
  assert.equal(ok.ok, true);
  assert.equal(ok.ping.install_id, ID_A);

  const extra = parsePing({
    install_id: ID_A,
    version: "2.2.0",
    os: "macos",
    email: "x@y.z",
  });
  assert.equal(extra.ok, false);
  assert.match(extra.error, /unknown field: email/);
});

test("parsePing rejects a non v4 uuid, bad version and unknown os", () => {
  const cases = [
    [{ install_id: "not-a-uuid", version: "2.2.0", os: "macos" }, /uuid v4/],
    [{ install_id: ID_A, version: "2.2", os: "macos" }, /version/],
    [{ install_id: ID_A, version: "2.2.0", os: "beos" }, /os must be/],
    [{ install_id: ID_A, version: "2.2.0", os: "macos", event: "boot" }, /event/],
  ];
  for (const [body, pattern] of cases) {
    const parsed = parsePing(body);
    assert.equal(parsed.ok, false);
    assert.match(parsed.error, pattern);
  }
});

test("POST /ping records a first install and counts repeat pings", async () => {
  const env = fakeEnv();
  const first = await handle(
    ping({ install_id: ID_A, version: "2.2.0", os: "macos", event: "install" }),
    env,
    NOW,
  );
  assert.equal(first.status, 204);
  const again = await handle(
    ping({ install_id: ID_A, version: "2.2.0", os: "macos", event: "heartbeat" }),
    env,
    NOW + 1000,
  );
  assert.equal(again.status, 204);
  const row = env.DB.rows.get(ID_A);
  assert.equal(row.pings, 2);
  assert.equal(row.first_seen, NOW);
  assert.equal(row.last_seen, NOW + 1000);
});

test("POST /ping refuses bad JSON, oversize bodies and unknown fields", async () => {
  const env = fakeEnv();
  const badJson = await handle(
    new Request("https://example.test/ping", { method: "POST", body: "{" }),
    env,
    NOW,
  );
  assert.equal(badJson.status, 400);

  const big = await handle(
    new Request("https://example.test/ping", {
      method: "POST",
      body: JSON.stringify({
        install_id: ID_A,
        version: "2.2.0",
        os: "macos",
        pad: "x".repeat(2000),
      }),
    }),
    env,
    NOW,
  );
  assert.equal(big.status, 413);

  const unknown = await handle(
    ping({ install_id: ID_A, version: "2.2.0", os: "macos", hostname: "me" }),
    env,
    NOW,
  );
  assert.equal(unknown.status, 400);
  assert.equal(env.DB.rows.size, 0);
});

test("GET /stats sums installs, activity windows and breakdowns", async () => {
  const env = fakeEnv();
  const day = 24 * 60 * 60 * 1000;
  await handle(ping({ install_id: ID_A, version: "2.2.0", os: "macos" }), env, NOW - 2 * day);
  await handle(ping({ install_id: ID_A, version: "2.2.0", os: "macos" }), env, NOW);
  await handle(ping({ install_id: ID_B, version: "2.1.1", os: "linux" }), env, NOW - 20 * day);

  const response = await handle(
    new Request("https://example.test/stats", { method: "GET" }),
    env,
    NOW,
  );
  assert.equal(response.status, 200);
  const stats = await response.json();
  assert.equal(stats.total_installs, 2);
  assert.equal(stats.total_pings, 3);
  assert.equal(stats.active_1d, 1);
  assert.equal(stats.active_7d, 1);
  assert.equal(stats.active_30d, 2);
  assert.deepEqual(
    stats.by_version.map((r) => [r.version, r.installs]),
    [["2.2.0", 1], ["2.1.1", 1]],
  );
  assert.deepEqual(stats.by_os, [
    { os: "linux", installs: 1 },
    { os: "macos", installs: 1 },
  ]);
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
