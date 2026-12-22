// Local Docker + cgroup v2 only. No production URL, credentials or customer data.
// TEST_IMAGE=miropencart:proof20 TEST_SUBNET=192.0.2.128/28 node scripts/bench-db-memory.mjs 100 6 768
// Arguments: SQLx statement capacity per connection, HTTP pool size, database MiB.
// PLAYWRIGHT_CORE may point to a local playwright-core package.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createRequire } from "node:module";
import { createServer, connect } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";

const { chromium } = createRequire(import.meta.url)(
  process.env.PLAYWRIGHT_CORE || "playwright-core",
);
const name = "miro-db-bench-" + randomBytes(5).toString("hex");
const db = name + "-db",
  smtp = name + "-mail",
  app = name + "-app";
const password = () => randomBytes(24).toString("base64url");
function docker(args, input) {
  return execFileSync("docker", args, {
    input,
    encoding: "utf8",
    stdio: ["pipe", "pipe", "pipe"],
  }).trim();
}
function sql(query) {
  return docker(
    [
      "exec",
      "-i",
      db,
      "psql",
      "-XqAt",
      "-v",
      "ON_ERROR_STOP=1",
      "-U",
      "postgres",
      "-d",
      "market",
    ],
    query,
  );
}
async function waitFor(fn) {
  for (let i = 0; i < 80; i++) {
    try {
      if (await fn()) return;
    } catch {}
    await sleep(500);
  }
  throw Error("Fixture readiness timeout");
}
const listener = createServer();
await new Promise((resolve) => listener.listen(0, "127.0.0.1", resolve));
const port = listener.address().port;
await new Promise((resolve) => listener.close(resolve));
const site = "http://localhost:" + port;
let browser;
const cap = Number(process.argv[2]),
  pool = Number(process.argv[3]);
assert([4, 6, 8].includes(pool));
const limit = Number(process.argv[4] || 768);
assert([512, 768].includes(limit));
assert(/^192\.0\.2\.\d+\/28$/.test(process.env.TEST_SUBNET));
assert(/^[a-zA-Z0-9][a-zA-Z0-9._:/@-]+$/.test(process.env.TEST_IMAGE || ""));

assert([0, 16, 32, 64, 100].includes(cap));
console.log(name, cap, pool);
try {
  docker([
    "network",
    "create",
    "--internal",
    "--subnet",
    process.env.TEST_SUBNET || "192.0.2.128/28",
    name,
  ]);
  docker([
    "run",
    "-d",
    "--network",
    name,
    "--network-alias",
    "db",
    "--name",
    db,
    "--memory=" + limit + "m",
    "--memory-swap=" + limit + "m",
    "--cpus=2",
    "-e",
    "POSTGRES_DB=market",
    "-e",
    "POSTGRES_PASSWORD=fixture",
    "pgvector/pgvector:0.8.7-pg19-bookworm",
    "-c",
    "shared_buffers=128MB",
    "-c",
    "max_connections=24",
    "-c",
    "work_mem=2MB",
    "-c",
    "maintenance_work_mem=32MB",
    "-c",
    "io_method=worker",
    "-c",
    "io_min_workers=1",
    "-c",
    "io_max_workers=2",
  ]);
  docker([
    "run",
    "-d",
    "--network",
    name,
    "--network-alias",
    "mailpit",
    "--name",
    smtp,
    "axllent/mailpit:latest",
  ]);
  await waitFor(() => sql("select 1") === "1");
  docker([
    "run",
    "-d",
    "--network",
    name,
    "--name",
    app,
    "--memory=384m",
    "--memory-swap=384m",
    "--cpus=2",
    "-e",
    "DB_POOL_SIZE=" + pool,
    "-e",
    "PRIMARY_ORIGIN=" + site,
    "-e",
    "DOCS_ORIGIN=http://docs.localhost:" + port,
    "-e",
    "DATABASE_URL=postgres://postgres:fixture@db/market?statement-cache-capacity=" +
      cap,
    "-e",
    "RELEASE_DIR=/app/releases",
    "-e",
    "MONITOR_DIR=/app/monitor",
    "-e",
    "SMTP_HOST=mailpit",
    "-e",
    "SMTP_PORT=1025",
    "-e",
    "SMTP_TLS=local",
    "-e",
    "AUTH_SETTINGS_KEY=" + randomBytes(32).toString("base64url"),
    process.env.TEST_IMAGE,
  ]);
  const addr = docker([
    "inspect",
    "-f",
    "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
    app,
  ]);
  assert(addr.startsWith("192.0.2."));
  listener.on("connection", (client) => {
    const dest = connect(8080, addr);
    dest.on("error", () => client.destroy());
    client.on("error", () => dest.destroy());
    client.pipe(dest).pipe(client);
  });
  await new Promise((resolve) => listener.listen(port, "127.0.0.1", resolve));
  await waitFor(async () => (await fetch(site + "/readyz")).ok);
  const ownerPass = password();
  docker(
    [
      "exec",
      "-i",
      app,
      "/app/miropencart-app",
      "set-admin-password",
      "alfa_it",
    ],
    ownerPass,
  );
  browser = await chromium.launch({
    executablePath: process.env.CHROMIUM || "/usr/bin/chromium-browser",
    args: ["--no-sandbox"],
  });
  const owner = await browser.newPage();
  await owner.goto(site + "/admin/login");
  await owner.locator("#login").fill("alfa_it");
  await owner.locator("#password").fill(ownerPass);
  await owner
    .locator('form[action="/admin/login"] button:not([type=button])')
    .click();
  await owner.waitForURL(site + "/admin");
  const headers = {
    cookie: (await owner.context().cookies())
      .map((c) => c.name + "=" + c.value)
      .join(";"),
  };
  const paths = [
    "/admin",
    "/admin/blog",
    "/admin/blog/desk",
    "/admin/autopublish",
    "/admin/health",
    "/admin/blog/plan",
    "/admin/news",
    "/admin/modules",
    "/admin/security/administrators",
    "/admin/auth",
    "/admin/treasury",
    "/",
    "/catalog",
    "/cart",
    "/blog",
    "/forum",
    "/authors",
    "/news",
    "/readyz",
  ];
  async function hit(path) {
    let r = await fetch(site + path, {
      headers: path.startsWith("/admin") ? headers : {},
      redirect: "manual",
      signal: AbortSignal.timeout(8000),
    });
    const body = await r.text();
    if (r.status !== 200) return r.status;
    if (
      (path === "/admin" && !body.includes("/admin/")) ||
      (path === "/cart" && !body.includes("data-cart-page"))
    )
      return "missing-marker";
    return r.status;
  }
  let valid = [];
  for (const path of paths) {
    let status = await hit(path);
    if (status === 200) valid.push(path);
    else console.log("skip", path, status);
  }
  console.log("valid", valid.length);
  assert.equal(valid.length, paths.length);
  // Synthetic CPU-bound queue on this disposable DB only. Never invoke a provider.
  const mixed = process.env.MIXED === "1";
  if (mixed) {
    valid = ["/", "/catalog", "/cart", "/blog", "/forum", "/authors", "/news"];
    sql(`
      CREATE FUNCTION bench_work() RETURNS trigger LANGUAGE plpgsql AS $$
      BEGIN
        PERFORM sum(sqrt(i)) FROM generate_series(1, 60000) AS i;
        RETURN NEW;
      END $$;
      CREATE TRIGGER bench_cost BEFORE UPDATE ON background_jobs
      FOR EACH ROW WHEN (NEW.job_type='bench_cpu' AND NEW.status='done')
      EXECUTE FUNCTION bench_work();
      INSERT INTO background_jobs(job_type,payload)
        SELECT 'bench_cpu',jsonb_build_object('n',i) FROM generate_series(1,5000) AS i;
      NOTIFY miropencart_background_jobs;
    `);
  }
  const start = performance.now();
  function sample(label) {
    const read = (n) =>
      docker([
        "exec",
        n,
        "sh",
        "-c",
        `cd /sys/fs/cgroup; cat memory.current memory.peak memory.swap.current;awk '$1=="anon"||$1=="shmem"||$1=="kernel"||$1=="oom_kill"{print $2}' memory.stat memory.events`,
      ])
        .split(/\s+/)
        .map(Number);
    let [mem, peak, swap, anon, kernel, shared, oom] = read(db),
      ap = read(app);
    console.log(
      JSON.stringify({
        label,
        sec: Math.round((performance.now() - start) / 1000),
        mem,
        peak,
        swap,
        anon,
        kernel,
        shared,
        oom,
        app: ap[0],
        appPeak: ap[1],
        appOOM: ap.at(-1),
        ...(mixed && { completed: Number(sql(
          "SELECT count(*) FROM background_jobs WHERE job_type='bench_cpu' AND status='done'"
        )) }),
      }),
    );
    assert(
      [mem, peak, swap, anon, kernel, shared, oom, ...ap].every(
        Number.isFinite,
      ) && ap.length === 7,
    );
    assert(!oom && !ap.at(-1) && !swap && !ap[2], "OOM or swap usage");
  }
  sample("start");
  const contention = mixed && process.env.CONTENTION === "1";
  if (contention) {
    // Bounded contention on disposable login records only. Use separate
    // sessions to observe the work queue while the HTTP pool is occupied.
    docker(["exec", "-d", db, "psql", "-U", "postgres", "-d", "market", "-c",
      "BEGIN; SET LOCAL lock_timeout='2s'; LOCK TABLE admin_sessions IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(3); ROLLBACK"]);
    const locks = " FROM pg_locks WHERE relation='admin_sessions'::regclass";
    await waitFor(() => sql("SELECT count(*)" + locks + " AND granted AND mode='AccessExclusiveLock'") === "1");
    const pending = Promise.all(Array.from({ length: 20 }, () => hit("/admin")));
    await sleep(350);
    const blocked = () => Number(sql("SELECT count(*)" + locks + " AND NOT granted"));
    const before = blocked();
    sample("blocked");
    await sleep(1500);
    sample("still-blocked");
    const after = blocked();
    assert.ok((await pending).every(code => code === 200));
    assert.ok(before >= pool - 1 && after >= pool - 1, [before, after].join(","));
    await sleep(1500);
    sample("released");
  }
  for (const [clients, count] of contention ? [] : [
    [1, 210],
    [8, 1050],
    [24, 2100],
    [48, 3150],
    [8, 1050],
    [24, 4200],
    [48, 6300],
    [8, 2100],
    ...(process.env.STRESS === "1"
      ? [[96, 11400], [192, 11400], [48, 11400], [8, 3800]]
      : []),
  ]) {
    const byPath = new Map(valid.map(path => [path, []]));
    let times = [],
      codes = {},
      index = 0,
      begin = performance.now();
    await Promise.all(
      Array.from({ length: clients }, async () => {
        while (index < count) {
          const path = valid[index++ % valid.length],
            t = performance.now();
          const code = await hit(path).catch(() => "transport");
          const elapsed = performance.now() - t;
          byPath.get(path).push(elapsed);
          times.push(elapsed);
          codes[code] = (codes[code] || 0) + 1;
        }
      }),
    );
    times.sort((a, b) => a - b);
    console.log(
      JSON.stringify({
        clients,
        count,
        codes,
        routes: Object.fromEntries([...byPath].map(([path, values]) => {
          values.sort((a, b) => a - b);
          return [path, { p95: values[Math.ceil(values.length * 0.95) - 1] }];
        })),
        rps: Math.round((count * 1000) / (performance.now() - begin)),
        p50: times[Math.floor(count * 0.5)],
        p95: times[Math.floor(count * 0.95)],
        p99: times[Math.floor(count * 0.99)],
      }),
    );
    sample("load");
    assert.equal(codes[200], count);
    await sleep(1000);
  }
  let n = 0,
    errors = 0;
  const duration = Number(process.env.SOAK_SECONDS ?? 120);
  assert(Number.isInteger(duration) && duration >= 0 && duration <= 3600);
  const until = performance.now() + duration * 1000;
  while (performance.now() < until) {
    const t = performance.now(),
      lat = [];
    let i = 0;
    await Promise.all(
      Array.from({ length: 24 }, async () => {
        while (i < 240) {
          let path = valid[i++ % valid.length],
            before = performance.now();
          let status = await hit(path).catch(() => "transport");
          if (status !== 200) errors++;
          lat.push(performance.now() - before);
        }
      }),
    );
    lat.sort((a, b) => a - b);
    console.log(
      JSON.stringify({
        burst: ++n,
        count: i,
        errors,
        p95: lat[227],
        p99: lat[237],
      }),
    );
    if (n % 5 === 0) sample("sustain");
    await sleep(Math.max(0, 1000 - (performance.now() - t)));
  }
  sample("end");
  assert.equal(errors, 0);
  for (let i = 0; i < 3; i++) {
    await sleep(10000);
    sample("idle");
  }
  if (mixed) {
    assert.equal(sql("SELECT count(*) FROM background_jobs WHERE job_type='bench_cpu' AND (attempts>1 OR status='failed')"), "0");
    assert.ok(Number(sql("SELECT count(*) FROM background_jobs WHERE job_type='bench_cpu' AND status='done'")) > 0);
  }
} finally {
  listener.close();
  if (browser) await browser.close().catch(() => {});
  for (const n of [app, smtp, db]) {
    try {
      docker(["rm", "-fv", n]);
    } catch {}
  }
  try {
    docker(["network", "rm", name]);
  } catch {}
}
