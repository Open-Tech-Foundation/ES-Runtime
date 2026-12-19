// Snapshot used to attribute work to PostgreSQL around a measured driver run.
//
// SQL side: pg_stat_database counters for the working database plus connection
// and server settings. Process side: user+system CPU ticks of the postmaster
// and every process in its tree (/proc is visible on the host even when
// Postgres runs in rootless Podman). The URL's database is always the working
// database (esrun_test_appbench), whose postmaster is the same cluster.
import { readFileSync, readdirSync } from "node:fs";
import postgres from "postgres";

const url = process.argv[2] || process.env.APP_PG_URL;
if (!url) throw new Error("db-stats needs a Postgres URL");
const dbName = decodeURIComponent(new URL(url).pathname.replace(/^\//, ""));

const sql = postgres(url, {
  max: 1,
  idle_timeout: 5,
  connect_timeout: 10,
  ssl: false,
  fetch_types: false,
  prepare: false,
  onnotice: () => {},
});

function readOrNull(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return null;
  }
}

function statFields(pid) {
  const raw = readOrNull(`/proc/${pid}/stat`);
  if (!raw) return null;
  const at = raw.lastIndexOf(")");
  if (at < 0) return null;
  const rest = raw.slice(at + 2).trim().split(/\s+/);
  // state ppid ... utime(14) stime(15)
  const ppid = Number(rest[1]);
  const utime = Number(rest[11]);
  const stime = Number(rest[12]);
  if (!Number.isFinite(ppid) || !Number.isFinite(utime) || !Number.isFinite(stime)) return null;
  return { ppid, ticks: utime + stime };
}

function parentOf(pid) {
  const status = readOrNull(`/proc/${pid}/status`);
  const m = status?.match(/^PPid:\s+(\d+)/m);
  if (!m) return null;
  const ppid = Number(m[1]);
  return ppid > 0 ? ppid : null;
}

function commOf(pid) {
  return (readOrNull(`/proc/${pid}/comm`) ?? "").trim();
}

// `pg_backend_pid()` is a PID inside the database's PID namespace. Map it to
// the host PID by matching the last field of NSpid across /proc, so a local
// Postgres in rootless Podman is attributed the same as a host service.
function hostPidForNamespacePid(namespacePid) {
  let names;
  try {
    names = readdirSync("/proc");
  } catch {
    return null;
  }
  for (const name of names) {
    if (!/^\d+$/.test(name)) continue;
    const status = readOrNull(`/proc/${name}/status`);
    if (!status) continue;
    const nsLine = status.match(/^NSpid:\s+(.+)$/m);
    if (!nsLine) continue;
    const chain = nsLine[1].trim().split(/\s+/);
    if (Number(chain[chain.length - 1]) !== namespacePid) continue;
    const comm = (status.match(/^Name:\s+(.+)$/m)?.[1] ?? "").trim();
    if (!/postgres/i.test(comm)) continue;
    return Number(name);
  }
  return null;
}

function processTreeTicks(rootPid) {
  const table = new Map();
  let names;
  try {
    names = readdirSync("/proc");
  } catch {
    return { ticks: null, processes: 0, postmaster: null };
  }
  for (const name of names) {
    if (!/^\d+$/.test(name)) continue;
    const pid = Number(name);
    const stat = statFields(pid);
    if (!stat) continue;
    table.set(pid, stat);
  }
  const children = new Map();
  for (const [pid, stat] of table) {
    if (!children.has(stat.ppid)) children.set(stat.ppid, []);
    children.get(stat.ppid).push(pid);
  }
  const seen = new Set([rootPid]);
  const queue = [rootPid];
  let ticks = 0;
  let processes = 0;
  while (queue.length > 0) {
    const pid = queue.pop();
    const stat = table.get(pid);
    if (stat) {
      ticks += stat.ticks;
      processes += 1;
    }
    for (const child of children.get(pid) ?? []) {
      if (seen.has(child)) continue;
      seen.add(child);
      queue.push(child);
    }
  }
  return { ticks, processes, postmaster: rootPid };
}

let result;
try {
  const [me] = await sql.unsafe("SELECT pg_backend_pid()::int AS pid");
  const backendHostPid = hostPidForNamespacePid(me.pid) ?? me.pid;
  // The client backend's parent is the postmaster; walk up if a wrapper sits in between.
  let pm = parentOf(backendHostPid);
  for (let i = 0; i < 8 && pm && !/postgres/i.test(commOf(pm)); i++) {
    pm = parentOf(pm);
  }
  const cpu = pm ? processTreeTicks(pm) : { ticks: null, processes: 0, postmaster: null };

  const [stats] = await sql.unsafe(
    `SELECT xact_commit::bigint AS xact_commit,
            xact_rollback::bigint AS xact_rollback,
            blks_read::bigint AS blks_read,
            blks_hit::bigint AS blks_hit,
            tup_returned::bigint AS tup_returned,
            tup_fetched::bigint AS tup_fetched,
            tup_inserted::bigint AS tup_inserted,
            tup_updated::bigint AS tup_updated,
            tup_deleted::bigint AS tup_deleted,
            deadlocks::bigint AS deadlocks,
            temp_files::bigint AS temp_files,
            temp_bytes::bigint AS temp_bytes,
            sessions::bigint AS sessions,
            numbackends::int AS numbackends
       FROM pg_stat_database WHERE datname = $1`,
    [dbName],
  );
  const [activity] = await sql.unsafe(
    `SELECT COUNT(*)::int AS db_connections FROM pg_stat_activity WHERE datname = $1`,
    [dbName],
  );
  const [info] = await sql.unsafe(
    `SELECT current_setting('server_version') AS server_version,
            current_setting('max_connections')::int AS max_connections,
            current_setting('shared_buffers') AS shared_buffers,
            current_setting('work_mem') AS work_mem`,
  );

  const numeric = {};
  for (const [key, value] of Object.entries(stats)) numeric[key] = Number(value);
  result = {
    db: dbName,
    cpu_ticks: cpu.ticks,
    cpu_processes: cpu.processes,
    postmaster_pid: cpu.postmaster,
    clock_ticks_per_sec: 100,
    ...numeric,
    connections: activity.db_connections,
    max_connections: info.max_connections,
    server_version: info.server_version,
    shared_buffers: info.shared_buffers,
    work_mem: info.work_mem,
  };
} finally {
  await sql.end({ timeout: 5 });
}

console.log(JSON.stringify(result));
