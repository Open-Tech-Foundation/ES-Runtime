---
name: es-runtime
description: Build, run, test and deploy server programs with ES-Runtime (the esrun and esdev binaries). Use when a project uses esrun or esdev, imports runtime:* modules, or the user asks to start a server project on ES-Runtime.
---

# ES-Runtime

ES-Runtime runs JavaScript ES modules on the server, on V8, with web-standard
APIs (WinterTC) and capability-based security. It has two binaries:

- **`esdev`**, for development: TypeScript, JSX, bundling, watch, tests and a
  debugger. It grants every permission by default.
- **`esrun`**, for production: runs plain JavaScript ES modules and grants
  **nothing** unless a flag allows it.

The full API reference is at <https://esrun.opentechf.org/llms-full.txt>. Read it
for any signature, option or error; this file only lists the rules that are
easy to get wrong.

## Rules

1. **Develop with `esdev`, deploy with `esrun`.** Never deploy `esdev`; it carries
   a debugger port and a file watcher. Ship the output of `esdev build`.
2. **`esrun` runs JavaScript ES modules only.** No TypeScript, JSX or CommonJS
   (`require`, `module.exports`). `esdev build` turns source into one ES module.
   A CommonJS-only package is refused with an error.
3. **No `node:` built-ins and no Node globals** (no `process` global, no
   `Buffer`). Use web standards (`fetch`, `Request`, `Response`, streams,
   `crypto.subtle`) and the `runtime:*` modules, for example `runtime:http`,
   `runtime:fs`, `runtime:process`, `runtime:db`. Porting guide:
   <https://esrun.opentechf.org/docs/migration/node>.
4. **Permissions are explicit flags,** such as `--allow-listen=0.0.0.0:8080`,
   `--allow-net=api.example.com`, `--allow-read=./data`, `--allow-env=PORT`.
   Grant the narrowest scope that works. There is no environment variable or
   config file that grants permissions.
5. **Get the production command from a real run:**
   `esdev --trace-permissions server.ts` prints the `esrun` line that grants
   exactly what the run used. Review it before using it.
6. **Imports:** bare specifiers resolve from `node_modules` (ES module packages,
   honouring `exports`). Remote `https://` imports are never allowed.
7. **The deployment environment** comes from `environment()` in
   `runtime:process` (`RUNTIME_ENV`, else `NODE_ENV`, else `"production"`). It
   needs `--allow-env=RUNTIME_ENV,NODE_ENV` under `esrun`.

## Workflow

```sh
esdev create my-app        # a project that already runs
cd my-app
esdev start                # build, run, rebuild and reload on change
esdev test                 # run the test files
esdev --trace-permissions server.ts   # the esrun line to deploy with
esdev build server.ts      # one deployable ES module: dist/server.js
esrun --allow-listen=0.0.0.0:8080 dist/server.js   # production
```

## Installing

The installer is at <https://esrun.opentechf.org/docs/install>. It places both
binaries; `esdev upgrade` updates them later. **Show the user the install
command and let them run it.** Don't run it on their behalf without asking.

## When something fails

- A permission error names the capability and the flag that grants it. Add the
  narrowest flag; don't switch to `--allow-all`.
- Error codes and fixes: <https://esrun.opentechf.org/docs/errors>.
- `esdev` problems: <https://esrun.opentechf.org/esdev/troubleshooting>.
