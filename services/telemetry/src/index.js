// OpenClicky install counter: anonymous, opt-in, no IPs and no user ids.
//
// POST /ping   {install_id, version, os, event?}  -> 204
// GET  /stats  aggregate counts                    -> 200 JSON
// GET  /health -> 200 "ok"

const MAX_BODY_BYTES = 1024;
const UUID_V4 =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const VERSION = /^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+){0,2}$/;
const ALLOWED_OS = new Set(["macos", "linux", "windows"]);
const ALLOWED_EVENT = new Set(["install", "heartbeat"]);
const ALLOWED_FIELDS = new Set(["install_id", "version", "os", "event"]);

/**
 * Validate a parsed ping body. Returns {ok:true, ping} or {ok:false, error}.
 */
export function parsePing(raw) {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return { ok: false, error: "body must be a JSON object" };
  }
  for (const key of Object.keys(raw)) {
    if (!ALLOWED_FIELDS.has(key)) {
      return { ok: false, error: `unknown field: ${key}` };
    }
  }
  const { install_id, version, os, event } = raw;
  if (typeof install_id !== "string" || !UUID_V4.test(install_id)) {
    return { ok: false, error: "install_id must be a uuid v4" };
  }
  if (typeof version !== "string" || version.length > 32 || !VERSION.test(version)) {
    return { ok: false, error: "version must be x.y.z" };
  }
  if (typeof os !== "string" || !ALLOWED_OS.has(os)) {
    return { ok: false, error: "os must be macos, linux or windows" };
  }
  if (event !== undefined && (typeof event !== "string" || !ALLOWED_EVENT.has(event))) {
    return { ok: false, error: "event must be install or heartbeat" };
  }
  return {
    ok: true,
    ping: { install_id: install_id.toLowerCase(), version, os },
  };
}

function json(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

async function readBody(request) {
  const declared = Number(request.headers.get("content-length") || "0");
  if (declared > MAX_BODY_BYTES) return { ok: false, status: 413 };
  const text = await request.text();
  if (text.length > MAX_BODY_BYTES) return { ok: false, status: 413 };
  try {
    return { ok: true, value: JSON.parse(text) };
  } catch {
    return { ok: false, status: 400 };
  }
}

async function recordPing(db, ping, now) {
  await db
    .prepare(
      `INSERT INTO installs (install_id, first_seen, last_seen, version, os, pings)
       VALUES (?1, ?2, ?2, ?3, ?4, 1)
       ON CONFLICT(install_id) DO UPDATE SET
         last_seen = excluded.last_seen,
         version = excluded.version,
         os = excluded.os,
         pings = installs.pings + 1`,
    )
    .bind(ping.install_id, now, ping.version, ping.os)
    .run();
}

async function readStats(db, now) {
  const day = 24 * 60 * 60 * 1000;
  const total = await db
    .prepare(
      `SELECT COUNT(*) AS installs, COALESCE(SUM(pings), 0) AS pings FROM installs`,
    )
    .first();
  const active = await db
    .prepare(
      `SELECT
         COALESCE(SUM(CASE WHEN last_seen >= ?1 THEN 1 ELSE 0 END), 0) AS day,
         COALESCE(SUM(CASE WHEN last_seen >= ?2 THEN 1 ELSE 0 END), 0) AS week,
         COALESCE(SUM(CASE WHEN last_seen >= ?3 THEN 1 ELSE 0 END), 0) AS month
       FROM installs`,
    )
    .bind(now - day, now - 7 * day, now - 30 * day)
    .first();
  const versions = await db
    .prepare(
      `SELECT version, COUNT(*) AS installs FROM installs
       GROUP BY version ORDER BY installs DESC, version DESC LIMIT 20`,
    )
    .all();
  const systems = await db
    .prepare(
      `SELECT os, COUNT(*) AS installs FROM installs
       GROUP BY os ORDER BY installs DESC, os ASC`,
    )
    .all();
  return {
    total_installs: total.installs,
    total_pings: total.pings,
    active_1d: active.day,
    active_7d: active.week,
    active_30d: active.month,
    by_version: versions.results,
    by_os: systems.results,
  };
}

export async function handle(request, env, now = Date.now()) {
  const url = new URL(request.url);
  if (request.method === "GET" && url.pathname === "/health") {
    return new Response("ok", { status: 200 });
  }
  if (request.method === "POST" && url.pathname === "/ping") {
    const body = await readBody(request);
    if (!body.ok) return json({ error: "bad body" }, body.status);
    const parsed = parsePing(body.value);
    if (!parsed.ok) return json({ error: parsed.error }, 400);
    await recordPing(env.DB, parsed.ping, now);
    return new Response(null, { status: 204 });
  }
  if (request.method === "GET" && url.pathname === "/stats") {
    return json(await readStats(env.DB, now));
  }
  return json({ error: "not found" }, 404);
}

export default {
  fetch: (request, env) => handle(request, env),
};
