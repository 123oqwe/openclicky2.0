// OpenClicky download counter: one row per install reported by scripts/install.sh
// and scripts/install.ps1. The row carries the IP and the host as seen at install
// time so the owner can answer "who downloaded it and from which machine".
//
// POST /report    installer ping (body: app, version, os, asset?, hostname?, username?)
// GET  /downloads owner-only list, needs `Authorization: Bearer <STATS_TOKEN>`
// GET  /stats     public aggregate counts, no IP and no hostname
// GET  /health    -> "ok"

const MAX_BODY_BYTES = 2048;
const VERSION = /^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+){0,2}$/;
const ALLOWED_OS = new Set(["macos", "linux", "windows"]);
const ALLOWED_APP = new Set(["openclicky", "openagent"]);
const ALLOWED_FIELDS = new Set([
  "app",
  "version",
  "os",
  "asset",
  "arch",
  "hostname",
  "username",
]);
const SHORT_TEXT = /^[0-9A-Za-z._ -]{0,64}$/;

const DATACENTER = /amazon|aws|google|microsoft|azure|cloudflare|digitalocean|hetzner|ovh|oracle|akamai|linode|vultr|scaleway|alibaba|tencent|huawei|fly\.io|railway|render|fastly|github|gitlab|datacenter|hosting|server/i;
const BOT_HOST =
  /(^|[^a-z])(runner|build|buildkite|jenkins|ci|github|gitlab|actions|docker|container|kube|pod|sandbox|agent|bot|eval|llm|vps|cloud|server|host)([^a-z]|$)|^ip-\d|^\d{1,3}(-\d{1,3}){3}|^ec2-|^compute-|^localhost$/i;
const BOT_USER =
  /^(root|runner|ubuntu|debian|admin|administrator|ci|jenkins|buildkite|github|circleci|actions|sandbox|agent|bot|docker|ec2-user|azureuser|opc|vagrant|user)$/i;
const HUMAN_HOST = /macbook|imac|mac-?mini|mac-?studio|mac-?pro|laptop-|desktop-|thinkpad|surface|iphone|ipad/i;

/**
 * Best-effort "bot, human or unknown" verdict from what the edge and the installer
 * know. A bot signal wins; otherwise a positive personal-machine signal is needed
 * for "human"; with nothing to go on it says "unknown". `reasons` names the signals.
 */
export function classify({ hostname = "", username = "", org = "", botScore } = {}) {
  const botReasons = [];
  const humanReasons = [];
  if (typeof botScore === "number" && botScore < 30) botReasons.push(`bot score ${botScore}`);
  if (org && DATACENTER.test(org)) botReasons.push(`datacenter asn: ${org}`);
  if (hostname && BOT_HOST.test(hostname)) botReasons.push(`hostname: ${hostname}`);
  if (username && BOT_USER.test(username)) botReasons.push(`username: ${username}`);
  if (botReasons.length) return { kind: "bot", reasons: botReasons };
  if (typeof botScore === "number" && botScore >= 30) humanReasons.push(`bot score ${botScore}`);
  if (hostname && HUMAN_HOST.test(hostname)) humanReasons.push(`hostname: ${hostname}`);
  if (humanReasons.length) return { kind: "human", reasons: humanReasons };
  return { kind: "unknown", reasons: ["no bot or personal-machine signal"] };
}

/**
 * Validate a parsed report body. Returns {ok:true, report} or {ok:false, error}.
 */
export function parseReport(raw) {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return { ok: false, error: "body must be a JSON object" };
  }
  for (const key of Object.keys(raw)) {
    if (!ALLOWED_FIELDS.has(key)) {
      return { ok: false, error: `unknown field: ${key}` };
    }
  }
  const { app = "openclicky", version, os, asset, arch, hostname, username } = raw;
  if (typeof app !== "string" || !ALLOWED_APP.has(app)) {
    return { ok: false, error: "app must be openclicky or openagent" };
  }
  if (typeof version !== "string" || version.length > 32 || !VERSION.test(version)) {
    return { ok: false, error: "version must be x.y.z" };
  }
  if (typeof os !== "string" || !ALLOWED_OS.has(os)) {
    return { ok: false, error: "os must be macos, linux or windows" };
  }
  const optional = { asset, arch, hostname, username };
  for (const [key, value] of Object.entries(optional)) {
    if (value !== undefined && (typeof value !== "string" || !SHORT_TEXT.test(value))) {
      return { ok: false, error: `${key} must be short plain text` };
    }
  }
  return {
    ok: true,
    report: {
      app,
      version,
      os,
      asset: asset || "",
      arch: arch || "",
      hostname: hostname || "",
      username: username || "",
    },
  };
}

function json(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

async function readJson(request) {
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

function clientIp(request) {
  return request.headers.get("cf-connecting-ip") || "";
}

function geo(request) {
  const cf = request.cf || {};
  return { country: cf.country || "", city: cf.city || "" };
}

async function recordDownload(db, report, request, now) {
  const ip = clientIp(request);
  const { country, city } = geo(request);
  const cf = request.cf || {};
  const asn = Number(cf.asn) || 0;
  const org = cf.asOrganization || "";
  const botScore = cf.botManagement && Number(cf.botManagement.score);
  const { kind, reasons } = classify({
    hostname: report.hostname,
    username: report.username,
    org,
    botScore: Number.isFinite(botScore) ? botScore : undefined,
  });
  await db
    .prepare(
      `INSERT INTO downloads
         (ts, app, version, os, asset, arch, hostname, username, ip, country, city, asn, org, kind, reasons)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)`,
    )
    .bind(
      now,
      report.app,
      report.version,
      report.os,
      report.asset,
      report.arch,
      report.hostname,
      report.username,
      ip,
      country,
      city,
      asn,
      org,
      kind,
      reasons.join("; "),
    )
    .run();
}

function authorized(request, env) {
  const token = env.STATS_TOKEN;
  if (!token) return false;
  const header = request.headers.get("authorization") || "";
  return header === `Bearer ${token}`;
}

async function readStats(db, now, app) {
  const day = 24 * 60 * 60 * 1000;
  const where = app ? "WHERE app = ?1" : "";
  const scope = app ? [app] : [];
  const total = await db
    .prepare(`SELECT COUNT(*) AS downloads FROM downloads ${where}`)
    .bind(...scope)
    .first();
  const windowConds = app
    ? "app = ?1 AND ts >="
    : "ts >=";
  const active = await db
    .prepare(
      `SELECT
         COALESCE(SUM(CASE WHEN ${windowConds} ${app ? "?2" : "?1"} THEN 1 ELSE 0 END), 0) AS day,
         COALESCE(SUM(CASE WHEN ${windowConds} ${app ? "?3" : "?2"} THEN 1 ELSE 0 END), 0) AS week,
         COALESCE(SUM(CASE WHEN ${windowConds} ${app ? "?4" : "?3"} THEN 1 ELSE 0 END), 0) AS month
       FROM downloads`,
    )
    .bind(...(app ? [app, now - day, now - 7 * day, now - 30 * day] : [now - day, now - 7 * day, now - 30 * day]))
    .first();
  const versions = await db
    .prepare(
      `SELECT version, COUNT(*) AS downloads FROM downloads ${where}
       GROUP BY version ORDER BY downloads DESC, version DESC LIMIT 20`,
    )
    .bind(...scope)
    .all();
  const systems = await db
    .prepare(
      `SELECT os, COUNT(*) AS downloads FROM downloads ${where}
       GROUP BY os ORDER BY downloads DESC, os ASC`,
    )
    .bind(...scope)
    .all();
  return {
    total_downloads: total.downloads,
    last_1d: active.day,
    last_7d: active.week,
    last_30d: active.month,
    by_version: versions.results,
    by_os: systems.results,
  };
}

async function readDownloads(db, limit) {
  const rows = await db
    .prepare(
      `SELECT id, ts, app, version, os, asset, arch, hostname, username, ip, country, city,
              asn, org, kind, reasons
       FROM downloads ORDER BY id DESC LIMIT ?1`,
    )
    .bind(limit)
    .all();
  return rows.results;
}

export async function handle(request, env, now = Date.now()) {
  const url = new URL(request.url);
  if (request.method === "GET" && url.pathname === "/health") {
    return new Response("ok", { status: 200 });
  }
  if (request.method === "POST" && url.pathname === "/report") {
    const body = await readJson(request);
    if (!body.ok) return json({ error: "bad body" }, body.status);
    const parsed = parseReport(body.value);
    if (!parsed.ok) return json({ error: parsed.error }, 400);
    await recordDownload(env.DB, parsed.report, request, now);
    return new Response(null, { status: 204 });
  }
  if (request.method === "GET" && url.pathname === "/downloads") {
    if (!authorized(request, env)) return json({ error: "unauthorized" }, 401);
    const limit = Math.min(Number(url.searchParams.get("limit") || "100"), 500);
    return json({ rows: await readDownloads(env.DB, limit) });
  }
  if (request.method === "GET" && url.pathname === "/stats") {
    return json(await readStats(env.DB, now, url.searchParams.get("app")));
  }
  return json({ error: "not found" }, 404);
}

export default {
  fetch: (request, env) => handle(request, env),
};
