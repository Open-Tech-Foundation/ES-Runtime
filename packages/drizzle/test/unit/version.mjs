import { copy, makeTempDir, mkdir, readDir, remove, write } from "runtime:fs";
import { exit } from "runtime:process";
import { npmVersion } from "drizzle-orm/version";
import { ok, report, throws } from "../assert.mjs";

ok(npmVersion.startsWith("0.45."), "tested against the Drizzle the peer range names");

// The adapter beside a stand-in for Drizzle 1.0, whose modules export nothing:
// the guard has to speak before a missing export does.
const root = await makeTempDir({ dir: new URL("../", import.meta.url) });
try {
  const dist = new URL("../../dist/", import.meta.url).pathname.replace(/\/$/, "");
  const clone = async (from, to) => {
    await mkdir(to, { recursive: true });
    for (const entry of await readDir(from)) {
      if (entry.isDir) await clone(`${from}/${entry.name}`, `${to}/${entry.name}`);
      else if (entry.name.endsWith(".js"))
        await copy(`${from}/${entry.name}`, `${to}/${entry.name}`);
    }
  };
  await clone(dist, `${root}/dist`);
  const stub = `${root}/node_modules/drizzle-orm`;
  await mkdir(stub, { recursive: true });
  const exports = { "./version": "./version.js", ".": "./empty.js", "./*": "./empty.js" };
  await write(
    `${stub}/package.json`,
    JSON.stringify({ name: "drizzle-orm", type: "module", exports }),
  );
  await write(`${stub}/version.js`, 'export const npmVersion = "1.0.0-rc.6";');
  await write(`${stub}/empty.js`, "export {};");
  for (const path of ["postgres", "sqlite"]) {
    await throws(
      () => import(`file://${root}/dist/v0/${path}/index.js`),
      /v0 works with drizzle-orm 0\.45, and 1\.0\.0-rc\.6 is installed/,
      `v0/${path} refuses Drizzle 1.0 by name`,
    );
  }
} finally {
  await remove(root, { recursive: true });
}
exit(report("version"));
