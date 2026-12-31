#!/usr/bin/env node
// Compares @opentf/esrun-smtp with nodemailer, and writes the table on
// website/app/docs/internals/smtp/page.mdx.
//
//   (cd bench && pnpm install) && tsr build && cargo build --release -p es-runtime-cli
//   node bench/smtp/run.mjs            print the results
//   node bench/smtp/run.mjs --write    and write them into the page
//
// Both clients meet the same servers (server.mjs) and do the same work
// (workload.mjs). Each measurement is a process of its own, the two clients in
// turn, and the median of RUNS is reported. Linux only: peak memory is VmHWM.
// ESRUN picks the esrun binary.
import { execFileSync, spawn } from "node:child_process";
import { randomFillSync } from "node:crypto";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const RUNS = 5;
const ATTACHMENT = 30_000_000;
const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const esrun = process.env.ESRUN ?? join(root, "target/release/esrun");
const page = join(root, "website/app/docs/internals/smtp/page.mdx");
const temporary = mkdtempSync(join(tmpdir(), "bench-smtp-"));
const attachment = join(temporary, "large.bin");
const children = new Set();

function start(command, args) {
  const child = spawn(command, args, { cwd: here, stdio: ["ignore", "pipe", "inherit"] });
  children.add(child);
  child.on("exit", () => children.delete(child));
  return child;
}

/** The first line a child prints, parsed; it is still running then. */
function firstLine(child, what) {
  return new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("exit", (code) => reject(new Error(`${what} exited with ${code}`)));
    createInterface({ input: child.stdout }).once("line", (line) => resolve(JSON.parse(line)));
  });
}

const clients = {
  ours: [
    esrun,
    "--allow-imports",
    "--allow-net=127.0.0.1",
    `--allow-read=${temporary}`,
    "esrun.mjs",
  ],
  nodemailer: [process.execPath, "node.mjs"],
};

async function measure(name, mode, ...args) {
  const servers = start(process.execPath, ["server.mjs"]);
  const ports = await firstLine(servers, "the server");
  const [command, ...rest] = clients[name];
  const child = start(command, [...rest, mode, JSON.stringify(ports), ...args]);
  const result = await firstLine(child, `${name} ${mode}`);
  const status = readFileSync(`/proc/${child.pid}/status`, "utf8");
  child.kill("SIGKILL");
  servers.kill("SIGKILL");
  return { result, peak: Number(/VmHWM:\s+(\d+)/.exec(status)[1]) / 1024 };
}

const median = (values) => values.toSorted((a, b) => a - b)[values.length >> 1];
const number = (value) => Math.round(value).toLocaleString("en-US");

try {
  cpSync(join(root, "packages/smtp/dist"), join(here, ".driver"), { recursive: true });
  writeFileSync(attachment, randomFillSync(Buffer.alloc(ATTACHMENT)));

  const got = {};
  for (const name of Object.keys(clients)) {
    got[name] = { rate: [], small: [], large: [], ...(await measure(name, "failures")).result };
  }
  for (let run = 0; run < RUNS; run++) {
    for (const name of Object.keys(clients)) {
      got[name].rate.push((await measure(name, "throughput")).result);
      got[name].small.push((await measure(name, "single")).peak);
      got[name].large.push((await measure(name, "single", attachment)).peak);
    }
  }
  console.log(JSON.stringify(got, null, 2));

  const ended = ({ sent, error, hung }) => (hung ? "waits forever" : sent ? "sent" : `\`${error}\``);
  const stops = ({ sent, error, hung }) =>
    hung ? "waits forever" : sent ? "sent" : `stops: \`${error}\``;
  const rows = [
    ["A login when the server offers no TLS, by default", (g) => (g.plaintext.passwordSent ? "password sent in plaintext" : "refused")],
    ["The connection is lost before the server confirms", (g) => ended(g.unconfirmed)],
    ["Copies the server then has", (g) => String(g.unconfirmed.received)],
    ["The server restarted between two messages", (g) => ended(g.restarts)],
    ["The server never answers the TLS handshake", (g) => stops(g.silent)],
    ["The server stops reading", (g) => stops(g.stalls)],
    ["A reply without end", (g) => stops(g.endless)],
    ["Two addresses in one string", (g) => (g.several.sent ? `sent to ${g.several.recipients.slice(-2).length}` : "refused")],
    ["A line break in the subject", (g) => (!g.lineBreak.sent ? "refused" : g.lineBreak.recipients.some((r) => r.includes("evil")) ? "adds a recipient" : "sent, adding no recipient")],
    ["Small messages, 50 at once over two sessions", (g) => `${number(median(g.rate))}/s`],
    ["Peak memory, one small message", (g) => `${number(median(g.small))} MiB`],
    [`Peak memory, one ${ATTACHMENT / 1e6} MB attachment`, (g) => `${number(median(g.large))} MiB`],
  ];
  const version = (path) => JSON.parse(readFileSync(join(root, path), "utf8")).version;
  const block = [
    "| | `esrun-smtp` | nodemailer |",
    "| --- | --- | --- |",
    ...rows.map(([what, cell]) => `| ${what} | ${cell(got.ours)} | ${cell(got.nodemailer)} |`),
    "",
    `<sub>\`bench/smtp/run.mjs\`, median of ${RUNS}, Linux ${process.arch}, ${new Date().toISOString().slice(0, 10)}: ` +
      `esrun-smtp at \`${execFileSync("git", ["rev-parse", "--short", "HEAD"], { cwd: root, encoding: "utf8" }).trim()}\` on ${execFileSync(esrun, ["--version"], { encoding: "utf8" }).trim()}, ` +
      `nodemailer ${version("bench/node_modules/nodemailer/package.json")} on Node.js ${process.versions.node}.</sub>`,
  ].join("\n");
  console.log(`\n${block}`);
  if (process.argv.includes("--write")) {
    const text = readFileSync(page, "utf8");
    const marked = /(\{\/\* BEGIN bench:smtp [^\n]*\n)[\s\S]*?(\{\/\* END bench:smtp \*\/\})/;
    if (!marked.test(text)) throw new Error(`no bench:smtp block in ${page}`);
    writeFileSync(page, text.replace(marked, (_, begin, end) => `${begin}\n${block}\n\n${end}`));
  }
} finally {
  for (const child of children) child.kill("SIGKILL");
  rmSync(temporary, { recursive: true, force: true });
}
