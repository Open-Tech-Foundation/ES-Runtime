// Type definitions for ES Runtime (esrun) — the `runtime:` standard modules.
// Ambient `declare module` blocks: include this package and editors resolve
// `import … from "runtime:fs"` (and process/path) with full completion + types,
// plus the few globals whose shape here differs from the standard libs.
//
// Setup (tsconfig.json):
//   { "compilerOptions": { "types": ["@opentf/esrun-types"] } }
// or a triple-slash reference in one file:
//   /// <reference types="@opentf/esrun-types" />

/// <reference path="./globals.d.ts" />
/// <reference path="./runtime-context.d.ts" />
/// <reference path="./runtime-diagnostics.d.ts" />
/// <reference path="./runtime-process.d.ts" />
/// <reference path="./runtime-path.d.ts" />
/// <reference path="./runtime-fs.d.ts" />
/// <reference path="./runtime-db.d.ts" />
/// <reference path="./runtime-net.d.ts" />
/// <reference path="./runtime-http.d.ts" />
/// <reference path="./runtime-websocket.d.ts" />
/// <reference path="./runtime-serialization.d.ts" />
/// <reference path="./runtime-hashing.d.ts" />
/// <reference path="./runtime-images.d.ts" />
/// <reference path="./runtime-pdf.d.ts" />
/// <reference path="./runtime-archive.d.ts" />
/// <reference path="./runtime-wasi.d.ts" />
/// <reference path="./runtime-system.d.ts" />
/// <reference path="./runtime-workers.d.ts" />
/// <reference path="./runtime-queue.d.ts" />
/// <reference path="./runtime-build.d.ts" />
/// <reference path="./runtime-test.d.ts" />
/// <reference path="./runtime-watch.d.ts" />
/// <reference path="./esdev-hot.d.ts" />
/// <reference path="./import-meta-env.d.ts" />
