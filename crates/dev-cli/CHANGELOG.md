# Changelog for `esdev`

All notable changes to **`esdev`**, the ES-Runtime's local development binary,
are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

`esdev` is versioned **separately from `esrun`** and from the Rust crates: it is
a tool rather than a contract, and its command line moves at its own pace. The
runtime it runs your program on is `esrun`'s — same prelude, same snapshot, same
providers, same capability enforcement. So what changes here is everything
*around* a run, plus the development-only `runtime:` modules `esdev` adds on top
of the runtime's own; the standard library itself is `esrun`'s and changes in the
root [CHANGELOG.md](../../CHANGELOG.md).

Three things differ deliberately, and only these three. The **default grant**:
`esdev` starts from every capability and `esrun` from none (DECISIONS D65), so
that an inner loop needs no flags and a deployment states what it may reach. And
the **extra modules**: `runtime:build`, `runtime:test` and `runtime:watch` exist
only in this binary, so code that imports one does not run under `esrun` — which
is the point, since none of the three has any business in a deployment. And
the **proxy environment**: `esdev` reads `HTTP(S)_PROXY`/`NO_PROXY` like the
rest of a developer's tools, where `esrun` takes only `--proxy` (D205).

`esdev` is **not a deployment target**: ship the artifact and run it under
`esrun`, which has no development surface to attack.

## [Unreleased]

## [0.34.0] - 2026-12-31

### Added

- **Decorators (D313).** Standard decorators compile in `esdev <file>`,
  `esdev test`, `esdev start` and `esdev build`. A project whose `tsconfig.json`
  sets `experimentalDecorators` gets TypeScript's older ones in all four, where
  only a build compiled them. `accessor` fields with a computed or private name
  compile too. **Fixed with it:** a build left standard decorators and
  `accessor` fields in its output, which no engine runs.

- **`esdev create` sets up a linter and formatter (D309).** Choose Oxc, Biome,
  ESLint with Prettier, or, in a project that uses Bun, `bun lint` and `bun fmt`.
  `--lint=<name>` answers it unattended; with no answer nothing is added. The
  package manager is now asked before the template's own options.

- **Workspaces: `esdev` runs from inside a package of an npm, Yarn, pnpm or Bun
  workspace (D303).** `esdev test`, `esdev <file>`, plugins and Tailwind could not
  load what the workspace had installed at its root, the package's own
  dependencies included. They load now, with other packages of the workspace it
  depends on, whose edits are watched. Packages nothing declares do not load.
  `esdev typecheck` and `esdev init` find the workspace's TypeScript, lockfile and
  `packageManager` too.

- **`build.base` serves a release build under a path (D300),** such as `/docs/`.
  Every URL `esdev build` writes starts with it, `import.meta.env.BASE_URL` and a
  plugin's `ctx.base` say what it is, and `esdev preview` serves the site there.

- **A failed comparison shows what differs,** a line at a time, for objects,
  arrays, collections and text of several lines. The stack under it no longer
  lists the test runner's own frames.

- **`esdev.json` takes comments and trailing commas,** as `tsconfig.json` does.

- **`esdev start --host` prints the network address** beside the local one.

- **`ctx.sourcemap` in the plugin context.** Whether a `map` returned from
  `load` or `transform` is used, so a plugin can skip generating one.

### Changed

- **`esdev <file>` and `esdev test` assert the `worker` condition (D311),** as
  `esdev build` does, so they load the file of a package that the build ships.
  Tests with a document (`--dom`) resolve as before.

- **Breaking: on x86-64, a processor with AVX2 is required** (x86-64-v3: Intel
  Core from 2013, AMD from 2015). On an older one `esdev` stops with an illegal
  instruction error. A virtual machine may need its processor type set to the
  host's. Any 64-bit ARM processor works. See
  [Requirements](https://esrun.opentechf.org/docs/install#requirements).

- **The live-reload channel, `esdev inspect` and `esdev test --browser`'s
  WebDriver BiDi client use `otf-http-ws`,** the WebSocket code the runtime and
  the OTF browser share. Nothing about them changes for a project.

- **A plugin's `start` hook runs under `esdev test` and `esdev <file>` (D301),**
  once in each process, before the first module loads. It ran only in a build.
  **A plugin that calls `ctx.emit()` in `start` fails there;** check
  `ctx.command` first.

- **`esdev test --watch` runs the test files a change reaches (D299),** where it
  ran all of them on every save. `a` still runs everything.

- **A mistyped command or option is one line that names the nearest.** An unknown
  option printed the whole of `--help`, and `esdev biuld` was reported as a file
  that could not be read.

- **`esdev create` names the package the chosen template came from,** instead of
  every package it looked in.

- **A test file that calls `exit()` fails and says so,** with the results of the
  tests that finished. `exit(0)` used to pass, and any other code failed the
  file with no reason.

- **A test file ends when its tests have (D298).** A timer, a server or a socket
  left open used to hold the file for ever. It now gets one second, so a late
  error still fails the file. This also ends the hang in `npm test` of the
  `elysia` template, where Elysia itself leaves a long timer.

- **`esdev test --typecheck` fails when it runs a TypeScript test file that
  `tsconfig.json` does not include,** and `esdev typecheck` warns about one.
  `tsc` never read it, so its type assertions passed whatever they said.

- **A hot update's line reads `updated N modules`,** and is followed by `the page
  reloaded:` with the reason when a page could not take it. It said
  `hot-swapped` either way.

- **Rolldown 1.6.0 and Oxc 0.164 (D297),** from 1.3.2 and 0.158. Rolldown
  reports 9% to 27% less peak memory than 1.5.1 in its own benchmarks. The React
  Compiler moves from Oxc 0.143 to the same version, so esdev no longer carries
  two.

- **Hot reload keeps up in every tab (D297).** Each tab now asks for the code it
  lacks. A tab whose connection dropped takes the edits it missed when it
  reconnects, where it used to stay on the old code.

- **A bundle that imports a module nothing has is a failed build (D295).** It
  could not load, and the build exited 0 with a warning. **A build that relied
  on that now fails;** install the package, or point the import at a module of
  yours with `resolve.alias`.

- **Packages that `require` Node's modules are one short warning,** a line for
  each package with what it asked for, instead of a code frame for each call.

- **`public/` ships with a page without being named (D296).** An HTML target
  copies it to its output root, in `esdev start` and `esdev build`, as Vite
  does. A target whose `assets` name `public` or something in it is unchanged.
  **If your `public/` holds files you do not deploy, list the ones you do in
  `assets`.**

- **The headers of `Response.redirect()` are read-only.** The same change as
  `esrun`'s.

### Fixed

- **`--minify` keeps the unit of a zero that is not a length.** `0s`, `0deg`,
  `0dppx` and `0fr` were written as `0` in CSS. For a time or an angle that is
  invalid, so browsers ignored the declaration: `transition: opacity 0s` did
  nothing. `flex: 0px` keeps its unit too, since `flex: 0` means something else.

- **`--minify` keeps the spaces around `+` and `-` in every CSS math function.**
  `mod(5px + 1px, 2px)` was written as `mod(5px+ 1px,2px)`, which browsers
  ignore. Only `calc`, `min`, `max` and `clamp` were safe.

- **`--minify` keeps fallback declarations.** Of `height: 100vh; height: 100dvh`
  only the second was written, which left browsers that do not know `dvh` with no
  height. An earlier declaration is removed only when the later one is the same.

- **A package whose `import` entry is an ES module over its own CommonJS files
  loads (D311).** It failed with "does not provide an export named".

- **`esdev build` finds an entry in a folder whose name starts with a dot,** such
  as `.dev/app.js`, without `./` before it.

- **`esdev test` runs a test file named by its path** wherever it is, a folder
  whose name starts with a dot included. `./a.test.js` matches as `a.test.js` does.

- **CommonJS in your own code is reported as that,** with the file, the line and
  what to write instead, and a linked package that `package.json` does not list
  says how to list it.

- **A new folder's subfolders are always watched on Linux.** One created just as
  `esdev` began watching its parent could be missed, and edits in it did nothing
  until a restart.

- **On Windows, a module a plugin generates can import a file by its path**
  (`C:/app/page.jsx`) under `esdev test` and `esdev <file>`, as in a build. The
  drive was read as a URL scheme: `unsupported module scheme "c"`.

- **A timer waits its whole delay when other work ran before it,** as in `esrun`
  (D304).

- **A linked package's workspace siblings load (D302).** A package linked from a
  monorepo could not import another package of it: `"workspace:*"` was refused
  with "resolves outside the project root". An edit to one is watched too.

- **A port an outgoing connection holds is reported as that.** `esdev start
  --port=<n>` and `esdev preview --port=<n>` said something was listening there.

- **Nested popovers in the `--dom` realm open and close as in a browser.**
  Opening a `popover="auto"` inside another closed the outer one, and hiding the
  outer one left the inner one open. One counts as nested when it is inside the
  other, or was opened by a button inside it. A popover that is removed, or whose
  `popover` attribute changes kind, is no longer open.

- **`esdev test --related` and `--changed` follow imports through plugins
  (D301).** A page behind a module a plugin generates, or a file a plugin named
  in `dependsOn`, reached no test, and the run passed without running any.

- **`ctx.resolve()` finds packages under `esdev test` and `esdev <file>`,** and
  asks the other plugins, as in a build. It answered `null`, so a plugin that
  chose a package's entry silently got another.

- **`esdev test --watch` runs for a file of any kind a test is made from,** such
  as an `.mdx` page a plugin compiles or a stylesheet a test imports.

- **Quieter output.** A restart no longer announces that it is draining requests
  when there are none, a failed build in `esdev start` no longer explains its
  output directory, `jsx` set in both `esdev.json` and `tsconfig.json` is not a
  warning, and `esdev typecheck` leaves out the package manager's update notice.

- **A plugin that fails to load is named,** without the frames of the program
  that loads it.

- **The numbered template list no longer calls its first entry the default.** It
  is shown where a terminal cannot draw the menu, and Enter chose it.

- **`--detect-async-leaks` accepts a top-level `await` between tests.** It
  stopped what the file was waiting for, and failed it.

- **`esdev start` no longer reports a server that exits as it starts as
  restarted,** and no longer waits five seconds for it.

- **`esdev init` pins exact versions,** as `esdev create` does, where it wrote
  `latest`. It still writes `latest` when it cannot reach the registry.

- **`esdev init --no-install` adopts a project without installing its types.** It
  was refused, with a message about `--install`.

- **A plugin with a top-level `await` no longer adds a second to every
  command.** The same fix as `esrun`'s.

- **`esdev start` removes its old chunks from `.dev`.** Every edit left one
  behind, for ever. The last eight changes are kept while it runs, and what an
  earlier session left goes at the next start. Only files esdev wrote are
  removed; a directory from an older version is cleaned once.

- **Hot reload works behind a mapped port or a reverse proxy.** A page esdev
  serves connects to the address it was loaded from, rather than to the port
  esdev bound.

- **A closed stdout is not a panic.** `esdev test | head` ended in a backtrace
  and exit code 101; the run now finishes with its own exit code.

- **A syntax error in `esdev test` and `esdev <file>` shows the file, the line
  and the source.** It said only `Unexpected token`.

- **The command a changed snapshot prints works for a file in a directory.** It
  named the file without its path.

- **A missing snapshot in CI names the `CI` variable** beside `--ci`, and an
  `html` hook that returns a string is told to return `{ html }`.

## [0.33.0] - 2026-12-22

### Security

- **`postgres` queries behind a connection pooler no longer run another client's
  statement.** The same fix as `esrun`'s (D293).

- **V8 is updated to 158.1, and other dependencies with it.** The same updates
  as `esrun`'s.

### Added

- **A failing test now shows the source line that failed**, with `>` on the
  line and a caret under the column, as the other runners do. The location is
  the first user frame already used for snapshots, so it is the file the
  developer wrote rather than a generated one, and a failure with no frame (a
  test that never finished) keeps its old report.

### Fixed

- **Deep data or SQL no longer ends `esdev` on `sqlite` databases.** The same
  fix as `esrun`'s (D292).

## [0.32.0] - 2026-12-09

### Added

- **`test.domSetup` (D267).** Setup modules imported after `test.setup`, only
  in the files that get the DOM (`--dom`, or a `test.dom` glob). A DOM
  library's cleanup no longer breaks the server tests in the same run, so one
  `esdev test` replaces a server run and a `--dom` run.

### Fixed

- **A linked workspace package's dependencies load (D266).** In a pnpm
  workspace, a `link:`/`workspace:` package's own dependencies are links into
  the workspace's `.pnpm` store, outside the app, and `esdev test` refused
  them ("resolves outside the project root"). What a linked package depends
  on, directly or through another, now loads.

- **`esdev upgrade` never installs a build for another machine.** A platform
  with no release (an architecture other than x86-64 or arm64, or an OS other
  than Linux, macOS or Windows) was treated as Linux x86-64 and downloaded
  that build. It is now told there is no build for it.

- **A build and a test report stay inside the project (D265).** A target's
  `entry`, `out` or `outDir`, a one-off build's entry or `--out`, and
  `--reporter-outfile` that lead outside the directory esdev runs in are
  refused. `--reporter-outfile` now needs a machine `--reporter` (it silently
  wrote nothing with the human one) and fails the run when it cannot write.

- **The import policy holds stylesheets too.** esdev bundles CSS itself, and
  the policy judged only the JavaScript bundler's graph, so a CSS target or a
  stylesheet an HTML page links shipped a denied package's `@import` and the
  files its `url()`s named. Both are now judged like a script.

- **`--trace-permissions` prints a line that runs as pasted.** It dropped the
  script's arguments, printed `-e=<code>` in place of the snippet, and left a
  name with a space unquoted, so the deploy line ran a different program or
  none. It now carries the arguments and the code, shell-quoted where needed.

- **Durable workers work under esdev.** Every `DurableWorker` call, and the
  alarm scheduler, failed with a path of `../` segments ending in `.durable`:
  the runtime looked for the working directory by a walk that esdev's
  whole-filesystem default let climb past `/`. State is now kept in the
  directory esdev runs in, as under esrun.

- **`--trace-permissions` no longer prints an esrun line that cannot run.** For
  a TypeScript or JSX entry it named the source file, which esrun refuses at
  its first `.ts` import. The line now ends in `<bundle>`, with a note to run
  `esdev build` and name the bundle it writes.

- **`esdev --help` fits in 80 columns and lists every capability.** The
  `<name>` lists for `--allow-<name>` left out `diagnostics` and
  `diagnostics-detail`, which the parser accepts, and the `-v` line was out of
  column. Every subcommand's help fits in 80 columns too.

### Changed

- **Dev and preview servers accept TLS 1.3 only (D271),** as `esrun`'s do.

- **The file watcher is notify 9.0.0** (from 8.2.0), its first stable release.
  It fixes rename and replaced-path handling on Linux, and drops a duplicate
  generation of `windows-sys` from the build: nine crates fewer.

- **The bundler is Rolldown 1.3.2** (from 1.3.1), with OXC 0.158 for both it
  and esdev's source transformer. No esdev behaviour changes; every template
  builds and passes its tests on it.

### Security

- **`esdev start` and `esdev preview` answer only names a developer reaches
  them by (D257).** They answered any `Host`, so a page that rebound its own
  name to `127.0.0.1` could read the build and every `proxy` route. The update
  channel accepted any `Origin`, so any open page could subscribe to build
  failures, which carry file names and source lines. Now a `Host` other than
  `localhost`, a `.localhost` name, an IP address or a name in the new
  `dev.allowedHosts` gets `403`, and the update channel refuses a page from any
  other name. A 404 no longer names the served directory's path on disk.

## [0.31.0] - 2026-11-26

### Security

- **Programs run by `esdev` cannot reach the op table either (D253).** The test
  runner's global-setup entry gets the two calls it needs from
  `runtime:test/global-setup` instead.

### Fixed

- **A test's options error lists every option** — `timeout`, `retry`,
  `repeats`, `concurrent` and `tags`; it named the first two.

- **A program whose top-level `await` nothing can settle fails instead of
  hanging** — the run is esrun's (D248).

- **An `--otel*` flag after the program is refused,** as every other run flag
  there is, instead of being passed to the program; `esdev start --otel` says
  it shapes a single run rather than "unknown option" (D244).

- **`--timeout` and `^C` stop a program during a long `crypto.subtle` or
  password-hashing call** — they now run on the blocking pool (runtime D241).

- **A throw out of an event listener fails a test file instead of only
  printing.** The test DOM reports listener errors through `reportError`, which
  is now an uncaught exception when nothing claims it (runtime D240) — the same
  as an error thrown from a timer.

- **A program run reports a failure when it happens, even while it waits at a
  top-level `await`** — the run is esrun's (D239). A timer exception or an
  unhandled rejection in a program parked on an await was never printed.

- **A program run that `--timeout` stopped exits `124`, and never `0`.** The
  run is esrun's (D238): an await that never settled could end in success, and
  running out of heap inside a timer did, silently. `esdev <file>` now exits
  `124` for a timeout and `1`, with the error, for the heap ceiling.

### Changed

- esdev's end-to-end tests move out of the one `tests/cli.rs` (22,211 lines)
  into `tests/cli/`, a file per command or area — build, `--lib`, `create`,
  `start`, `esdev test` and its DOM, browser runs, plugins, `runtime:build` and
  so on — still one test binary, `--test cli`. The same 473 tests, unchanged.

## [0.30.0] - 2026-11-19

### Added

- **A JSON Schema for `esdev.json`**, at
  `https://esrun.opentechf.org/esdev.schema.json`: an editor completes keys,
  shows what each one takes, and marks a misspelled one. It is generated from
  the keys the parser reads — a key added without a schema entry fails a test,
  and the published copy is checked against what the code builds — so the two
  cannot drift. `esdev init` and the bare scaffolds write `"$schema"`.

### Changed

- **Breaking: `dev.servers` is what `esdev start` runs and serves** (DECISIONS
  D235). One entry per service, on its own port, as in production. An entry
  naming an HTML target is served by esdev, with an `index.html` fallback and
  its `proxy` — the production gateway's routes, `"/api": "api"` or a URL. An
  entry naming a server target is run with `PORT` and restarted when it
  changes. Every project that starts has the key, a frontend too.
  `dev.run`, `dev.app`, `dev.server` and `dev.serve` are gone. `esdev init` and
  the bare scaffolds write `dev.servers`.
- **No old key is special-cased.** `outdir`, `dts-bundle`, `css-urls`, the
  removed `dev` keys and a target's `plugins` or `refresh` are unknown keys like
  any other, answered with the nearest key the file can have.
- **A proxied request waits for a server that is restarting.** A save used to
  answer a request for the restarting server with `502`; it now waits for the
  server to listen again, and a `GET`, `HEAD` or `OPTIONS` the old process
  closed unanswered is sent to the new one.
- **The update channel follows the page's host**, so a phone on your network or
  a forwarded port gets hot updates; `esdev start --host` opens esdev's own
  listeners to the network. They stay on loopback otherwise.

## [0.29.0] - 2026-11-18

### Changed

- **The development default reaches the whole filesystem** (DECISIONS D233).
  Under esdev's default grant and `-A`, an unscoped read or write was bound to
  the working directory while `--deny-all --allow-write=<dir>` could write
  anywhere — a default narrower than a grant it accepts. It is every path now.
  `--deny-all` with a bare `--allow-write`, which rehearses production, stays
  bound to the project as `esrun` is.
- **Breaking: every `esdev.json` key is camelCase** (DECISIONS D232). A
  target's `outdir` is `outDir` — the spelling `dev.outDir` already had —
  `dts-bundle` is `dtsBundle` and `css-urls` is `cssUrls`. The old spellings
  are refused with the new one named: `target "web" has \`outdir\`, which is
  spelled \`outDir\``. Flags keep their kebab-case (`--dts-bundle`,
  `--css-urls`). Every message about `dev` names a key the file has: the
  section was read by translating it into an older vocabulary first.
- **A `"then": "run"` step is no longer left in the build output.** A release
  build removes the step's own bundle (and its source map) once it has run and
  every plugin's `finish` has seen it; what the step wrote stays. The React
  static template's `dist/prerender.js` — the whole server-side render — was
  deployed beside the pages it rendered, on a public static host. A directory
  only the step wrote into goes too, and so does the copy an earlier build left.

### Fixed

- **An idle `esdev start` no longer holds a core and grows without bound.**
  Since 0.29.0 the watcher re-read `.gitignore` on any event about it — and
  reading it is an open, which inotify reports too, so every read caused the
  next: thousands a second, one core busy and memory climbing by about a
  megabyte a second (10 GB in under three hours on this repository's site).
  The file is read again on a change to it, and not otherwise.
- **A release build hashes every name one way, and `esdev preview` caches
  them.** Chunks were named with the bundler's base64 hash
  (`entry.client-BdxvPHKD.js`) and stylesheets and copied files with esdev's
  hex one (`styles-2bd75000.css`); every hashed name is now `<stem>-<8 hex>`.
  `esdev preview` served those with `Cache-Control: no-cache`, so it was not
  "the way it will be served"; a content-hashed asset is now `public,
  max-age=31536000, immutable` there, and the document stays `no-cache`.
- **A linked package loads** (DECISIONS D234). A `link:`, `file:` or
  `workspace:` dependency outside the project — developing a package against
  the app that uses it — built, but `esdev test` and `esdev <file>` refused it:
  "resolves outside the project root". A package the project's `package.json`
  declares that way is now a root of its own: its modules load, its own
  `node_modules` resolves its dependencies, a walk from inside it stops at it,
  and `esdev start`, `--watch` and `test --watch` rebuild when it changes,
  skipping what its own `.gitignore` names. A link nobody declared is still
  refused.
- **Messages that named what is gone.** The "nothing for `esdev start` to run or
  serve" error suggested `"start": { "run": … }`, a key the file no longer
  has; it says `"dev"` now, and a test parses each suggestion it makes.
  `esdev create --help` listed `spa` and `fullstack`, templates that no longer
  exist, and left out `app`: the templates are released apart from esdev, so
  the help points at `--list` instead of naming them. `--list` and `create`
  label the template packages they read as "Template packages:", which
  `--list` had printed as a second "Templates:". "needs a esdev.json" reads
  "needs an esdev.json".
- **A syntax error in the dev loop is reported once.** A hot update that could
  not be computed printed `esdev: no hot update — …` before the build printed
  the same parse error with its codeframe. It is said only when the build
  succeeds, which is when it is news.
- **`esdev start`, `--watch` and `test --watch` no longer watch what the
  project ignores.** On Linux a recursive watch is one inotify watch per
  directory, and the watch covered the whole project: this repository's site
  took 1,491, 1,084 of them under `node_modules` and 192 under `dist`, all
  walked at every start and every event from them discarded. Only directories
  the root `.gitignore` does not name are watched now (193 for the site), with
  `.git` and esdev's own output left out too, and a directory created later is
  watched when it appears. `--watch` and `test --watch` take the `.gitignore`
  rules as `esdev start` does. macOS and Windows keep their native recursive
  watch, filtered by the same rules. Running out of watches says which limit.
- **A CSS `@import` with `layer()` or `supports()` is bundled.** It was left
  as written, naming a path relative to a stylesheet now in `assets/` — a 404 in
  development and production, which broke the AFW docs starter's code
  highlighting. It is inlined inside `@media`, `@supports` and `@layer`, in the
  order CSS Cascade 5 applies them, and a named layer is declared where the
  import stood so it keeps its place in the layer order. A remote URL is still
  left for the browser.
- **A cold `esdev test` no longer fails at random on a CommonJS dependency.**
  With two or more test files, one could load a converted package before the
  packages it requires had been converted, and fail with `…/.esdev/deps/…mjs:
  No such file` — about one cold run in ten. A package's module is now written
  only after everything it requires is, so its being there means it is ready.
  A conversion that fails part-way no longer leaves a module behind that broke
  every later run.
- **`esdev build --minify` no longer leaves `@__PURE__` comments in its
  output.** Since 0.27.0's move to rolldown 1.3, annotation comments survived
  minification — 30,042 of them, about 540 KB of the 2,325 KB bundle, in the
  10,000-component benchmark app. Minified output drops them again; legal
  comments (`/*!`,
  `@license`) stay, and an unminified build keeps every annotation for the
  bundler that reads it next.

## [0.28.0] - 2026-11-17

### Added

- **`import.meta.env` under `esdev test`** (DECISIONS D226): the `PUBLIC_*`
  values a bundle has compiled in, from `.env` then the shell, with `MODE`
  `"test"`, in every module a test loads.
- **`test.dom`: which test files get the DOM** (DECISIONS D225) — globs
  relative to the project, a folder (`src/components/**`) or a convention
  (`**/*.dom.test.ts`); `--dom` still gives it to every file.
- **`dev.targets`: targets only `esdev start` builds** (DECISIONS D224). They
  take a build target's keys (not `then`), `dev.run` and `dev.servers` may run
  one, and `esdev build` never builds them — so a static site can render on a
  server in development without shipping that server.
- **`runtime:build`'s `build({ mode })` compiles `import.meta.env`** as
  `esdev build` does — `MODE`, `DEV`, `PROD` and `PUBLIC_*` from `.env`, then
  the environment — read as the program, under its own read and env grants
  (DECISIONS D223). A run with no env grant is refused. Without `mode`,
  nothing changes.
- **`import.meta.hot.on(event, cb)` and `off(event, cb)`,** Vite's names. A
  module's listeners are removed when it is replaced, so a save does not add
  a second one.
- **`esdev:server-update`,** sent to every open page once a restarted server
  is listening, with `{ servers, files }`: the servers that restarted and the
  changed sources, root-relative with a leading `/` (DECISIONS D219). A
  framework can refetch a route's data in place instead of losing the page.

### Changed

- **Templates can come from several packages** (DECISIONS D220). The root
  `@opentf/esdev-templates` lists the others esdev reads in its catalog
  (`"packages": […]`), and each package names where its templates are with
  `"esdev": { "templates": … }` in its `package.json`. Each is chosen and
  verified as the root is; one with no release this esdev reads is left out
  with a warning, and a template two packages define is refused. `--from` is
  repeatable.
- **A `tsconfig.json` above the project no longer applies to it**
  (DECISIONS D222). With no tsconfig at its root, a project inside a monorepo
  picked up the monorepo's, and its `paths` rerouted the project's imports to
  the monorepo's source — so a package loaded twice, once from there and once
  from a virtual module that took the installed copy. Only a tsconfig inside
  the project applies now, in builds and in `esdev test` alike.
- **A plain stylesheet can import a package's** —
  `@import "@opentf/afw-docs/theme"` resolves through the package's `exports`
  (the `style` condition, else `default`) and through pnpm's links, and is
  refused if it leaves the package. It worked only in a sheet Tailwind
  compiled.
- **A page asked for during `esdev start`'s first build waits for it.** The
  endpoint is bound before the build so a taken port fails at once; a request
  in between was a 404 for a page that existed a moment later.
- **`esdev init` and the deploy hints grant an address, not a port**
  (DECISIONS D221): `esrun --allow-listen=0.0.0.0:8080`. esdev reads grants
  with esrun's grammar, so `esdev --deny-all --allow-listen=8080` is refused
  the same way, naming the address to write.
- **Templates can express combinations and conditional questions**
  (DECISIONS D220). Overlays nest — `_option/language/ts/_option/server/yes/…`
  is written only when both are chosen, and the most specific file wins. An
  option may carry `when` (the earlier answers it is asked for) and
  `otherwise` (its value when not asked); a flag contradicting it is refused.
  Every overlay path is checked against the template's options when it is
  read, so a misspelt directory is an error rather than a missing file.
- **`esdev create` reads its templates from `@opentf/esdev-templates`**
  (DECISIONS D220), a package released on its own, instead of templates built
  into esdev: a template fix no longer waits for an esdev release. esdev takes
  the newest stable release whose `engines.esdev` range includes it, refuses a
  tarball that is not on the registry's own origin or does not match the
  registry's published sha512, and reads it in memory — regular files only,
  nothing outside the package. `--templates=<version>` pins a release;
  `--from=<dir>` reads a local copy, for writing templates. A newer release
  this esdev cannot read is named, with `esdev upgrade` as the way to it.
- **Templates are data** (DECISIONS D220). Each template is a directory with a
  `template.json` — its label, description, group and options — and what a
  choice does is files in `_option/<name>/<value>/` plus three declared edits:
  files withheld, `devDependencies` and `scripts` added. The TypeScript,
  Tailwind and blog variants are files instead of patches applied by esdev,
  and `create` names no template in its code. Every scaffold is byte for byte
  what it was. A template's options are generic flags, `--<option>=<value>`
  or `--<option>`/`--no-<option>`, and `esdev create --list` shows each
  template's. An option a template does not ask is refused naming the
  templates that do ask it. `--list` counts the files written with every
  default, so `docs` (no blog by default) shows 16 rather than 19.
- **A server restart no longer reloads a page whose own output is unchanged**
  (DECISIONS D219). An edit to a loader, a middleware, an API route or a
  server function changes only the server bundle; the page kept being
  reloaded, throwing away form input, component state and scroll position for
  code the browser never runs. It is now left alone and told with
  `esdev:server-update`. An edit to what the page loads still patches it, or
  reloads it when nothing accepts the change.

- **Server templates develop on port 3000**, the port Bun.serve, Hono and
  Next.js default to: `api`, `hono`, `elysia` and `react --mode=fullstack`
  move from 8080, in `dev.app.port`, the `start` script's `--allow-listen`, the
  code's `PORT` fallback and the README, as `fullstack` already did. Frontends
  keep the dev loop's default, 5173. The `docs` template no longer pins port
  3005, so it takes that default and moves when it is taken, and the
  `micro-ui` README names 5173, where it runs, instead of 8080.

- **esdev's WebSockets are the runtime's own** (DECISIONS D217): the live
  update channel, the `--inspect` endpoint and the WebDriver BiDi client of
  `esdev test --browser` run on the same RFC 6455 framing as `esrun`'s
  `WebSocket`, and `tokio-tungstenite` no longer ships in `esdev`. The BiDi
  client is one task for both directions and answers the browser's pings
  while it waits.

### Fixed

- **`esdev start` no longer says "ready" after a failed build.** A first build
  that failed printed the ready banner and the app's address, though nothing
  was running and every route answered a blank 404 (or, with a server of its
  own, refused the connection). It now says the build failed, and prints the
  ready banner once a save fixes it. Until then, a page request with nothing
  built to load is answered with the failure — status 500, the error as text —
  and that page reloads itself when the build succeeds. A missing asset is
  still a 404.
- **The fullstack servers answer a directory with a 404.** The `fullstack`
  and `react --mode=fullstack` templates served any path that existed, so
  `/assets/` sent a `200`, failed reading a directory, and cut the response
  off. They serve only a regular file now, typed by the runtime's own table
  (`file().type`) instead of a short list of their own.
- **`esdev preview` and `esdev start` type a site's feeds and sitemap.**
  `rss.xml`, `atom.xml`, `sitemap.xml`, a `.webmanifest`, and `.md`, `.csv`,
  `.pdf`, font and media files were sent as `application/octet-stream`, so the
  browser downloaded them instead of displaying them.
- **Tailwind finds a package stylesheet's own imports under pnpm.** A
  stylesheet `@import`ed from a package is now read from its real location,
  symlinks followed, so the packages it imports in turn are found beside it.
  The `docs` template failed to build when installed with pnpm (`cannot find
  the stylesheet "@opentf/syntax-highlighter/themes/shared.css"`).
- **A failure message no longer prints two different values alike.**
  `expect(new Set([1])).toEqual([1])` failed correctly but read `expected [1]
  to equal [1]`: values went through `JSON.stringify`, which prints a Set as an
  array, a Date as its string and an Error as `{}`, and drops `undefined`. They
  now print as `Set {1}`, `Map {"a" => 1}`, `Date("…")`, `Uint8Array [1,2]`,
  `Error("a")`, `Point {"x":1}`, with `undefined`, `NaN`, `-0` and
  `[Circular]` kept. Plain objects and arrays print as before, and so do the
  `test.each` names made from them.

## [0.27.0] - 2026-11-11

### Added

- **A `plugins` entry may be several plugins** (DECISIONS D214). An export, or
  what its factory returns, may be a list of plugins, and the list takes the
  entry's place in order, so a package made of several plugins needs one
  `esdev.json` entry. Nested lists flatten and `null`/`false` are skipped.
  `runtime:build`'s `build({ plugins })` reads its list the same way and also
  awaits promises, as Rollup does. A `0` or `""` is refused rather than
  skipped. This used to fail with `plugin-0: unknown hook "0"`.

- **The `fullstack` template's server is the generated AFW handler**
  (`@afw/server`): API routes, loaders, middleware, server functions and
  server-rendered pages all come through one `createHandler`, so a new route
  needs no edit to `server.js`. It ships a server-function sample
  (`app/todos/todos.server.js`) that the todos page calls and its loader calls
  directly. In TypeScript the sample is typed; that needs
  `@opentf/esdev-plugin-afw` with its `.tsx` type fix (after 0.7.0).

- **`dev.servers`** (DECISIONS D208): `esdev start` runs several servers —
  each with its own `target`, `port`, `env`, `args`, started `after` the ones
  it names — restarts only those whose output changed, and shows each one's
  errors on the page under its name. `dev.server.proxy` may name a server,
  making esdev the front door: one address for the page, the update channel
  and every server, with the page's `Host` kept. `dev.run` is unchanged.

- **Server errors in the overlay** (DECISIONS D207). When the server
  `esdev start` runs fails a request or crashes, open pages show it under
  **Server error**, with the request's method, path and trace id.
- `esdev start` and its server are linked: a restart drains in-flight
  requests on every platform, Windows included (it used to kill the server
  there), the loop learns the server is listening when `serve()` binds, and a
  server whose `esdev start` is killed exits instead of holding its port.
- **An outbound proxy** (DECISIONS D205). `fetch`, the `WebSocket` client
  and the `--otel` exporter — in the programs esdev runs, `esdev start`'s
  server, `esdev create`'s registry lookups and `esdev upgrade` — follow
  `HTTPS_PROXY`/`HTTP_PROXY`/`NO_PROXY` (lowercase first), as npm and git do.
  `--proxy=<url>` and `--no-proxy=<list>` override them; `--no-proxy=*` turns
  the proxy off.

### Changed

- **`esdev create` and `esdev init` ask in Clack's layout and colours**, as
  create-afw does (`@clack/prompts` 1.8): a gray gutter joining the questions
  under a cyan title badge, the question being asked in cyan with a
  `↑/↓ to navigate • Enter: confirm • Esc: back` footer, `●`/`○` options with
  the hint beside the focused one, an inline `● Yes / ○ No` for yes/no
  questions, and a text input with its default as the placeholder. Outcomes
  are marked with ticks, crosses and warning signs: a green `✔` on each answer
  and on `created`, a red `✖` and struck-through answer on a cancel, a gray `–`
  on a skipped question and a yellow `⚠` on a registry retry. The keys stay as
  they were (Esc steps back, a digit jumps). Esc on the install question now
  reads `Skipped`; it still installs nothing.

- **`esdev create --template=docs` leaves the blog out unless asked**, as
  create-afw does: the question is now "Add a blog?" and starts on No, and an
  unattended run without `--blog` writes docs only. `--blog` adds `app/blog/`
  with a sample post, a Blog link, and RSS and Atom feeds; `--no-blog` is
  still accepted.

- **`esdev upgrade` also updates the `esrun` installed beside it**
  (DECISIONS D204), each to its own newest release, checked against its
  `checksums.txt`. `--only=esdev` or `--only=esrun` (install.sh's spelling)
  limits it to one, and `--dry-run` reports on both. An `esrun` elsewhere on
  `PATH` is left alone. This replaces `esrun upgrade`, which is removed.
- **The bundler moves to rolldown 1.3.1 and oxc 0.157.** Among rolldown's
  fixes since 1.2.3: a use-after-free in async transforms that read a
  `tsconfig.json`, side effects dropped by tree-shaking (through import
  cycles, after `exports.x` writes, and when an exported constant was inlined),
  several renaming collisions, chunk execution order, and module namespace
  objects that are now null-prototype and non-extensible. oxc fixes TypeScript
  enums exported across namespace blocks and the lowering of private class
  members and `using`. The React Compiler pass stays on the oxc it targets.
- **A library build names a non-JavaScript module's output after the whole
  file**: `button.module.css` becomes `button.module.css.js` (was
  `button.module.js`), and `data.json` becomes `data.json.js`, as Rollup and
  Vite library builds name them. A module can no longer collide with a
  `button.module.js` beside it. The imports, `require`s and declarations the
  build writes name the new files; a package `exports` map that names one of
  the old paths needs updating.

### Fixed

- **`esdev create` no longer pins a prerelease that a package tagged
  `latest` by mistake** (DECISIONS D215). It pins the newest stable,
  non-deprecated release instead. elysia's `2.0.0-rc.4`, tagged `latest` on
  2026-11-08, made every new elysia project fail `test`, `typecheck` and
  `start`; it now gets `1.4.31`. A package with no stable release keeps its
  `latest`.

- `esdev upgrade` tries a download again when the network fails it (a
  dropped connection, a truncated or stalled body, a `5xx` or `429`), up to
  three attempts in all, and shows a progress bar for the archive when
  stderr is a terminal.

### Security

- **An import loads only what esdev turns into a module** (DECISIONS D209),
  as under esrun: module files, the TypeScript and JSX esdev compiles,
  `.css`, and whatever a plugin's `transform` filter admits. Anything else is
  refused with `ERR_UNKNOWN_FILE_EXTENSION` before it is read — it used to
  run as JavaScript. A plugin with no `id` filter on its `transform` still
  claims every file.
- **A web page can no longer attach to `--inspect`.** The debugger answered
  any `Host` and any `Origin`, so a page using DNS rebinding could read
  `/json/list`, attach and run code in the process — Node's CVE-2018-7160.
  It now answers only to `localhost` or an IP address, refuses a WebSocket
  upgrade carrying any `Origin` but Chrome DevTools' (`devtools://devtools`),
  and its session id comes from the OS random source rather than the clock.

## [0.26.0] - 2026-11-03

### Security

- `--tls-crl=<file>` (DECISIONS D202) is taken wherever `--tls-ca` is, and
  `esdev start` passes it to its server. Programs run by esdev get client
  certificates (D201) and `setSecureContext` (D200) as under esrun.

- `esdev upgrade` refuses a release whose archive is not listed in, or does
  not match, its `checksums.txt` (DECISIONS D198); it used to install the
  download unchecked. `esdev create`'s npm registry lookups and the program's
  `fetch` use the runtime's own HTTP client, as under esrun.

- `--tls-ca=<file|bundled>` (DECISIONS D197) is taken by every command that
  runs a program, and by `esdev start` and `esdev preview`, which use it for
  the server they start and for an `https` `dev.server.proxy` target. As under
  esrun, the program's `fetch` now verifies against the bundled roots or what
  `--tls-ca` lists, not the operating system's store.

- A program run by esdev no longer sends `fetch` requests or `--otel` spans
  through a proxy named by `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY`, the
  same as under esrun.

- esdev's dev proxy no longer trusts the eMudhra roots Mozilla removed after
  the October 2026 intermediate CA key compromise ("emSign Root CA - C1",
  "emSign ECC Root CA - C3"; `webpki-roots` 1.0.11).

### Fixed

- `esdev test --browser` resolves `runtime:test` again. The 0.25 alias plugin
  treated every URL-shaped specifier as a path and skipped it, so
  `runtime:test` — which parses as scheme `runtime` — was left as an external
  import the browser could not load. An exact alias match now always applies;
  only a prefix match on a path or URL is skipped.

## [0.25.0] - 2026-10-30

### Fixed

- One resolution rule for every importer (D196). A module takes the
  `tsconfig.json` nearest to it — or the reference of it that covers the
  file — whatever its extension: a `.mdx` page a plugin compiles gets the
  project's `paths`, where it got none, and a `.jsx` file in a project without
  `allowJs` no longer takes a parent folder's `paths`, `jsx` and decorator
  settings. A project nested in a workspace could bundle two copies of one
  package. `esdev.json`'s `resolve.alias` now applies before `paths` in a bundle,
  as it already did in `esdev test` and `esdev <file>`, and an alias that names
  nothing fails the build instead of resolving the specifier as written.
  esdev builds with a vendored oxc_resolver carrying this rule
  (`crates/vendor/oxc_resolver/PATCHES.md`).

## [0.24.0] - 2026-10-28

### Removed

- `esdev <file> --import-policy` (D194), with esrun's: a dependency policy is
  applied by `esdev build`, which names it in `esdev.json`.

### Added

- `esdev build` applies the import policy `esdev.json` names as
  `build.importPolicy` to what every build ships (D193): each module read into
  a bundle, for every target and the dev loop's builds. A deployed bundle
  inlines its packages, so the runtime loader never saw them and a policy
  governed nothing that shipped. A refusal lists every refused package and
  writes nothing; `"unlisted": "warn"` reports instead; build tools whose code
  does not ship are never judged.
- An import policy's `allow` entries can pin a package:
  `{ "package": "zod", "version": "3.23.8", "integrity": "h1:…", "reason": "…" }`.
  `esdev build` checks each shipped copy's installed version and, where
  `integrity` is given, Go's `h1:` hash of its installed files; a mismatch
  fails the build in every mode (D193).
- `esdev build --inventory=<file>` writes what the build shipped as a draft
  import policy — each package's version and `h1:` hash, an empty `reason`,
  and the project's own directories — for a security team to review and
  commit. The configured policy is still applied, and the draft is written
  even when it refuses; the reviewed file itself is never overwritten.
- `build.subresourceIntegrity` adds `integrity="sha384-…"` to every
  `<script>` and stylesheet, `preload` or `modulepreload` `<link>` a release
  HTML build writes, so a browser refuses a file that changed after the build.
  Off by default, as a CDN that rewrites files breaks it.

### Changed

- The programs esdev runs get `RUNTIME_ENV` when the shell has not set it
  (D192): `development` for `esdev <file>` and the server `esdev start` runs,
  `test` under `esdev test`, so `environment()` in `runtime:process` says
  where code is running. `esdev build` still defines only
  `process.env.NODE_ENV`, which describes the build.
- `esdev --install-types` adds its `compilerOptions.types` entry to a
  `tsconfig.json` with comments or trailing commas, keeping both and the
  file's layout, where it used to leave such a file alone and print the lines
  to add (D191). A file that is not valid JSONC is still left alone, and says
  so.
- The `spa`, `fullstack`, `docs` and `library` starters follow the framework's
  rename from OTF Web to [AFW](https://afw.opentechf.org): they depend on
  `@opentf/esdev-plugin-afw`, `@opentf/afw`, `@opentf/afw-docs`,
  `@opentf/afw-cli` and `@opentf/afw-test`, the docs config is
  `afw.config.js`, routes come from `@afw/routes`, and TypeScript projects get
  `afw-env.d.ts`. The menu group reads "AFW". Projects scaffolded earlier keep
  working on the `@opentf/web*` packages they were pinned to.

### Removed

- `esdev build` and `esdev start` no longer recognise a project built by the
  retired `otfw` CLI (an `otfw.config.js`, or scripts calling `otfw`) to point
  at its own toolchain. AFW projects are esdev projects with an `esdev.json`;
  a directory without one gets the ordinary missing-`esdev.json` error.

### Fixed

- `esdev build --minify` keeps the space after a closing `]` or `)` in a
  selector, which is the descendant combinator: `[data-theme="dark"] *` was
  written as `[data-theme="dark"]*`, which matches the themed element alone.
  Every Tailwind `dark:` utility built on a class or attribute variant matched
  only `<html>`, so a minified site's dark mode left its own components light.
  `[open] .x` and `:not(.a) .b` lost their space the same way.

- The `docs` starter builds its search index: its config named an unknown
  search provider (`otf`), so the build skipped the index and the navbar
  search had nothing to query. The fullstack starter's sample middleware
  sends `x-powered-by: afw`.
- The `docs` starter's root layout uses the theme's `afwd-shell` classes, so
  the navbar, page and footer stack as the theme lays them out.

### Testing / CI

- The hot-replacement tests attach to the browser's page rather than to the
  first target its debugger lists. Newer Chrome lists its own UI and its
  extensions' service workers first, so every test waited on a page that was
  not there and failed on the Ubuntu 26.04 runner. The browser's profile is
  now kept outside the watched project, where each write the browser made to
  it was a rebuild and a reload the test had not asked for.

## [0.23.0] - 2026-10-27

### Fixed

- On Windows, a deeply nested BSON or CBOR document (or deep JavaScript calling
  native code) could overflow the 1 MiB main-thread stack and abort `esdev`. It
  now reserves 8 MiB for the main thread, as Linux and macOS give (D189).

## [0.22.0] - 2026-10-23

### Changed

- The dev server types files with the runtime's table
  (`es_runtime_common::mime`), the one `file(path).type` uses in production,
  so a file is typed the same in development and once deployed. Same types as
  before.

### Fixed

- The dev-loop tests stop the supervisor by signalling its process group
  directly rather than running `kill -TERM -<pgid>`. Implementations of the
  `kill` binary disagree on how to spell a negative group: Ubuntu 24.04's
  (procps-ng 4.0.4) signals every process the user owns instead. That is
  what ended the Ubuntu CI job "cancelled", runner and all, at the first
  test to stop a supervisor,
  `a_browser_only_change_reloads_without_restarting_the_server`.

- `esdev upgrade` no longer asks "Do you want to continue?" after it was told
  to upgrade. Without a terminal — a container, a CI job, a provisioning
  script — the question could not be answered and the upgrade failed with
  "the update was not confirmed".

## [0.21.0] - 2026-10-21

### Fixed

- `cargo test` run from a terminal no longer hangs in the `create` tests. Tests
  that resolve a template's questions asked the real terminal whether it was
  one, so locally they opened a menu, put the terminal into raw mode and waited
  for a key; CI never saw it because it sets `CI`. Under test the prompt is
  never interactive.
- `esdev test --watch` started in the background (`esdev test --watch &`, or
  by a tool that gives it a process group of its own) no longer stops itself.
  It put the terminal into key-reading mode, and the kernel stops a background
  process that changes the terminal with SIGTTOU, so the first run never
  finished. It now takes the terminal's keys only from the foreground; in the
  background it runs and watches without them. The esdev test suite also
  never hands a spawned esdev the developer's terminal.

## [0.20.0] - 2026-10-17

### Fixed

- `esdev -e` now strips TypeScript, as the help always said it did. A snippet
  runs under the synthetic `[eval]` id, which has no extension to read a
  language from, so a type annotation reached the engine as
  `SyntaxError: Missing initializer in const declaration`. It compiles as
  TypeScript like the file it would have been. JSX in a snippet stays refused:
  a snippet has no file for a `jsx-runtime` import to resolve against
  (DECISIONS D168).
- `esdev init` detects a root `main.ts`, `main.js` or `main.mjs` as the entry,
  the Node convention `package.json` names. It is a candidate like `index.*`
  and `server.*`, so `esdev init -y` adopts such a project instead of
  reporting that there is no entry.
- `--setup` resolves its module against the project root, as the `setup` key
  already did. A relative path was left as written and imported by each test
  file, so it resolved against *that file's* directory: `--setup=./test/setup.ts`
  worked for a test at the root and failed for one under `src/`, while the same
  path in `esdev.json` worked for both.
- A stylesheet an HTML document both `<link>`s and its JavaScript imports is
  written once. The document's copy and the sheet the bundle's CSS collector
  produced were both emitted — two content-hashed files carrying the same CSS,
  both `<link>`ed — so a browser fetched the rules twice.
- The `esdev build` help no longer says a bundle needs no `--allow-imports`. It
  is true of a bundle that stays one file; a bundle that code-splits — a dynamic
  `import()`, or a module named with `new URL(…, import.meta.url)` — loads those
  chunks at run time, and that does need the grant.

## [0.19.0] - 2026-10-15

### Changed

- **Plugin module ids use forward slashes on every OS** (DECISIONS D165).
  On Windows, a hook's `id` and `importer`, `ctx.resolve()`'s answer, a
  chunk's `facadeModuleId` and `moduleIds`, a build failure's `id` and the
  id an `external` predicate is asked about are now `C:/app/src/a.jsx`, not
  `C:\app\src\a.jsx`, and `filter.id` matches that form. An id a plugin
  returns may use either separator. File paths (`watchFiles`, `dependsOn`,
  a target's `outDir`) keep the OS's form. A plugin that matched
  backslashes on Windows now matches `/`; `toSlash` from `runtime:path`
  converts a file path for comparison with an id.

### Fixed

- The dev-loop tests no longer use a port something else on the machine
  already listens on. Each started from a fixed port hashed from its name,
  and on the Ubuntu CI runner `a_browser_only_change_reloads_without_
  restarting_the_server` was stopped mid-test, with the runner, while
  sending requests to its port. A test now takes the first free port from
  its hashed one.
- The global-setup watch test no longer hangs CI. It sent ^C through the
  `kill` binary, which did not reach the watch on the Ubuntu runner, and
  then waited for the watch to end with no limit, so the job sat there until
  the next push cancelled it, with no error. It now signals the process
  group directly and fails after 5 seconds with the watch's stderr.
- macOS: `esdev --watch` could run a program twice with no edit, and the
  test and dev loops could rerun or rebuild the same way. FSEvents can
  deliver a write from before the watch began, and reports a later read
  still flagged as a modification. A change now counts only when the file's
  time or size moved (DECISIONS D167).
- `esdev start` no longer reloads the page when a file is created that
  nothing loads: a module nothing imports, a note, an editor's swap file.
  The page is told only when the build's output changed (DECISIONS D166),
  so a new file a target does pick up, such as one under a copied `public/`,
  still reloads it.
- A stack trace from TypeScript run directly named a line of the
  type-stripped output, not the line it was written on, when the file's
  directory needed percent-encoding in a URL (a space, for one), and on
  Windows for every file. The source map was registered under one spelling
  of the path and looked up under another.
- Windows: `esdev build --lib` wrote no nested modules. Their output names
  carried a backslash, which is not a directory in a file name there.
- Windows: bundling a stylesheet's `@import`s never matched a file already on
  the import stack, and `composes … from` wrote a `\\?\`-prefixed path into
  the emitted `@import`.
- Windows: `esdev test --changed` matched no test, because changed files and
  resolved imports were spelled differently.
- Windows: a watching `esdev test` that reads its keys from a pipe never
  came back after `esdev.json` changed. The waiting session's key reader was
  still blocked on the shared stdin, and Windows serializes I/O on one pipe,
  so the new session hung on its first look at stdin. The new session now
  gets a stdin of its own, and the old one forwards each key into it.
- The Windows build passes `clippy -D warnings` again (a `return` that only
  Unix needs), and the `mock.env` test runs on a host with no `HOME`.

## [0.18.0] - 2026-10-14

### Changed

- **Breaking:** `esdev create` has no default template. An unattended run
  without `--template` stops with where the names are listed instead of
  scaffolding `react`; on a terminal the question is asked as before.
  A package manager that is not one (`--install=cargo`) is still reported
  first, before the missing template.

### Added

- An `elysia` template: an HTTP app on Elysia — typed routes and schema
  validation behind one server. Routes are tested through `app.handle`,
  so no server is needed to test them. The app never calls Elysia's
  `listen()`, which serves through Bun; it exposes a fetch handler and
  `runtime:http` owns the socket. Its build splits chunks, so the `start`
  script grants `--allow-imports`.
- A `lit` template: Lit web components on the DOM — shadow DOM,
  client-rendered from `src/hello-world.ts`, with a DOM test beside the
  unit test. Takes `--styling` like the other page templates. Lit's
  decorator syntax is not compiled by esdev, so the element uses `static
  properties` and `customElements.define` instead.
- A `preact` template: Preact on the DOM — React's API in three kilobytes,
  client-rendered from `src/App.tsx`, with a DOM test beside the unit test.
  Takes `--styling` like the other page templates.
- A `hono` template: an HTTP app on Hono — routes, query validation and a
  server-rendered page behind one server, under the same narrow grant as the
  `api` template. Routes are tested through `app.request()`, so no server
  is needed to test them.

### Fixed

- `esdev test --browser` could finish its tests and never exit on Windows.
  A browser that outlived its session held a pipe esdev was still reading,
  and on Windows that read runs on the blocking pool, which esdev waited on
  without limit at exit. It now waits at most two seconds.

## [0.17.0] - 2026-10-06

### Changed

- **Breaking:** `esdev preview` serves a static site by default. A missing path
  is a `404`, with the output's top-level `404.html` as the page when it has
  one, instead of the home page with `200`. Pass `--spa` for the `index.html`
  fallback a client-side router needs. `esdev start` keeps the fallback (D154).
  The `spa` template's `preview` script passes `--spa`. Preview's startup
  output says which behaviour is in effect and names the flag.
- The `fullstack` template's server target enters through `server.js`; the
  `bootstrap.js` DOM shim is gone. `@opentf/esdev-plugin-web` 0.4.0 resolves
  framework imports in a server build to the DOM-free `@opentf/web/server`, so
  nothing needs `HTMLElement` before the server's modules evaluate.

### Added

- `--css-urls=<copy|inline>`, and `"css-urls"` on a library target: the files
  a library stylesheet names with `url()` are copied into `dist/assets/` under
  a content-hashed name (the default), or inlined as `data:` URLs. They used
  to be left out of the package, so the published `url()` named a missing
  file (D158).

### Fixed

- `new URL("./icon.svg", import.meta.url)`, and any other literal relative
  path to a file that is not a module, copies the file into the output under a
  content-hashed name and points the URL at the copy. Previously only module
  paths were handled, so the file was missing from `dist/` and 404'd. It works
  in builds, the dev loop, `esdev preview`, `esdev test --browser` and `--lib`
  builds (D155).
- A `--lib` module that imports its own stylesheet (`import "./button.css"`)
  no longer comes out importing an empty `button2.js` stub: the import is
  removed and no stub is written, and the stylesheet ships beside the module
  as before. When the package's `exports` cannot reach a copied stylesheet,
  the build warns and names the line to add (`"./*.css": "./dist/*.css"`).
  esdev never edits `package.json` (D156).
- A `--lib` build ships its CSS Modules scoped. `dist/button.module.css`
  declared `.btn` while the published JavaScript used `btn_c2e58308`, so its
  rules matched nothing. The scoped sheet is now written, a composed module is
  `@import`ed from it, and `url()`s stay relative (D157).
- A plugin's `ctx.info()` is printed by `esdev build` and `esdev start` as it
  already was by `esdev test`, and every command prints a plugin's `warn` and
  `info` the same way (`warning: <plugin>: …`, `info: <plugin>: …`).
  `ctx.debug()` is shown by none of them.
- A hook handler that declares more parameters than its hook passes is refused
  when the plugin is declared, naming the signature (`load takes (id, ctx)`),
  instead of failing later with `ctx` undefined. Calling `ctx.log()` names the
  methods that exist.
- The `--dom` test realm runs Testing Library's `userEvent`: `setup()`,
  typing into inputs and textareas, selection, `clear()`, copy and paste.
  `navigator` is an extensible `Navigator` (it was frozen, so the clipboard
  stub could not be installed); `<input>` gains `select()` and
  `setRangeText()`; `<textarea>` gains the whole selection API and
  `textLength`; `Selection` gains `setBaseAndExtent()`, `extend()`, a
  direction and `toString()`; and `FileReader` and a realm `ProgressEvent`
  are added. Each was checked against Chrome in the DOM parity probe.
- `esdev start` no longer panics in the bundler on the save that fixes a
  build error. A failed build leaves the bundler with no module graph, and
  the next hot update was computed against it anyway; it crashed whenever the
  changed file was one a plugin had named in `dependsOn` (an OTF Web page, for
  example). The first build after a failure now reloads the page, and hot
  updates resume from the edit after it.

## [0.16.0] - 2026-10-03

### Changed

- The esdev guide promotes plugins and the development loop in the sidebar:
  Plugins is a top-level section with a Rollup / Vite 8 comparison on its
  overview page, and the development loop sorts before the build reference.

### Fixed

- An HTML release build whose entry shares code with a route chunk no longer
  points the chunk at a file that is not on disk. Entry filenames are hashed
  by the bundler itself instead of renamed afterwards, so inter-chunk imports
  name the files that were written. This un-breaks OTF Web route mounting in
  `esdev preview`.
- The embedded OTF Web starters (`spa`, `fullstack`, `docs`, `library`) are
  native esdev projects: each emits a project-local `esdev.json` naming
  `@opentf/esdev-plugin-web`, installs it, and runs on `esdev`/`esrun`
  scripts instead of the retired `otfw` executable. The fullstack starter
  gains an explicit `server.js` (API, loaders, middleware, SSR, assets,
  hydration payloads) behind a DOM-shim bootstrap entry; the docs starter
  gains a release prerender target (`ssg.js`, `"then": "run"`) with search
  indexing; the library starter tests a rendered component under
  `esdev test --dom`.

## [0.15.0] - 2026-10-01

### Added

- Plugin `finish(targets, ctx)` hook. It runs once per `esdev build`, after
  every target and `"then": "run"` step and before the output is deployed.
  `targets` gives each target's staged `outDir`, `platform` and `files`, so a
  plugin can prerender pages or write a sitemap from inside the build. Files it
  writes there are deployed; a throw fails the build. `esdev start` does not
  call it.

### Fixed

- `esdev start` no longer bundles or runs `"then": "run"` targets, such as a
  static-site prerender, unless `dev.watch.targets` names them. These steps
  write the release output, which the dev loop does not serve; the `dev.run`
  target is always built.
- Regenerate the site version metadata so development pages display the
  current `esdev` release.
- Browser protocol commands fail after 30 seconds without a reply, naming the
  command that stalled. Setup, navigation and context cleanup can no longer
  wait indefinitely outside the test-file timeout. Late replies are discarded
  without affecting later commands.

## [0.14.0] - 2026-10-01

### Changed

- **Breaking: plugins are declared once, in the top-level `plugins`, and
  every command loads them** (DECISIONS D148). A target's own `plugins` and
  its `refresh` key are refused with where each went: move target plugins to
  the top level, and have a refresh plugin read `ctx.hot` instead of
  `ctx.refresh`. The React template does this already.
- **`esdev test` and `esdev <file>` call a plugin's `resolve` and `load`, not
  only `transform`.** A virtual module a plugin serves (a route map) and a file
  type a plugin loads work under test as they do in a build.

### Added

- **An `html` hook** (DECISIONS D151). A plugin shapes an HTML target's
  document in `esdev build` and `esdev start`: it returns a replacement, tags
  to insert (`{ tag, attrs, children, injectTo }`), or both. Ordered `pre`, it
  sees the source, so a script or stylesheet it adds is built like one the
  author wrote; otherwise it sees the written document with `ctx.bundle`, for
  `modulepreload` links and the like.
- **`dev.server.proxy` forwards API requests** (DECISIONS D150).
  `{ "/api": "http://localhost:8080" }` sends every request under `/api` from
  the page `esdev start` or `esdev preview` serves to that server, bodies,
  streams and WebSocket upgrades included, so a frontend calls its API with
  relative URLs in development as it does in production. `http` and `https`
  targets; not with `dev.run`, where the application owns the endpoint.
- **A plugin can hand esdev CSS** (DECISIONS D149). A module whose type is
  `css` is bundled, scoped and linked whatever its extension, from the code a
  plugin produced: a Sass plugin returns `{ code, type: "css" }` for
  `Card.module.scss`, and a `<link rel="stylesheet">` to a `.scss` is written as
  a hashed `.css`. A PostCSS-style plugin's rewrite of a `.css` is no longer
  replaced by the file on disk. esdev's CSS pass now runs `post`.
- **A plugin is told where it runs**: `ctx.command` (`build`, `start`,
  `test`, `run`), `ctx.platform` (`browser` or `server`), `ctx.target` (the
  target's name) and `ctx.hot`. One plugin entry can compile a component for
  the browser and for the server; a framework's SPA/SSG/SSR choice stays the
  plugin's own option.

### Fixed

- **Site development documentation matches the current tooling**: guard HMR
  examples outside hot builds, distinguish configured and programmatic plugin
  isolation, explain build-error overlays and development writes, correct the
  standalone watch root and template scripts, and document plugin changes in
  test selection and the unpublished reusable React refresh package.
- **`--related` and `--changed` count a plugin change.** A test's modules
  compile through the project's plugins, but the affected-test graph followed
  only the application's imports, so `esdev test --related plugin.mjs`
  selected no tests. A change to a plugin module, or to anything it imports,
  now affects every test.
- **Editing a plugin applies on the next rebuild.** `esdev start` keeps the
  loaded plugins across saves for the state they hold, and so kept applying
  the old transform after the plugin itself — or a module it imports — was
  edited. A change to any file the plugins were loaded from now loads them
  again, with a fresh bundler.
- **The dev loop rebuilds for any file a build read.** `esdev start` decided
  by a fixed list of extensions, so editing a `.scss` (or `.vue`, `.svelte`,
  `.mdx`) that a plugin compiles changed nothing until some other file was
  saved. It now also rebuilds for every file the last builds read — the module
  graph, a plugin's `dependsOn`, a linked stylesheet and its imports — and a
  change to one read as a stylesheet swaps it instead of reloading the page.
- **An unbundled module is compiled as the type a plugin gave it.** A plugin
  returning `{ code, type: "jsx" }` for `widget.component` built, and failed
  under `esdev <file>` and `esdev test` with `Unexpected token '<'`, because
  the compiler went by the file's name. It now goes by the type, as the
  bundler does.
- **A plugin's `load` error says what went wrong.** A `load` hook that threw
  was reported as "Could not load x — plugin `p` threw an error", in `build`
  and in `start`, with the plugin's own message and stack dropped. The report
  now names the plugin and the module and carries what the plugin said.
- **A test can import a stylesheet or an image.** `import styles from
  "./x.module.css"`, a plain `.css` and an imported `.png` failed with a
  syntax error, because CSS Modules and assets were handled only in a build.
  They now resolve as the build resolves them: scoped names, nothing, and the
  asset's URL.

- **Windows: `esdev create` applies every template patch again.** A Windows
  checkout converted the embedded templates to CRLF, so the Tailwind
  dependency, the TypeScript compiler and `typecheck` script, and the demo
  blog section were silently left out of scaffolded projects. The repository
  now pins LF line endings (`.gitattributes`).
- **Windows: `dev.outDir` refuses `/tmp/dev` and `C:dev`.** Windows does not
  call a rooted path without a drive, or a drive without a root, absolute, so
  both were accepted as a directory inside the project.
- **Windows: a path `alias` resolves.** A project directory in `\\?\C:\…`
  form treats `/` as part of a name, so `@lib/shared` resolved to a file that
  could not exist and `--changed`/`--related` never reached a test through
  the alias.
- **Source maps survive esdev's own passes.** A build with source maps no
  longer warns `SOURCEMAP_BROKEN … esdev:css-modules` on every CSS Module
  import. A file whose JSX pragma differs from the project's, and a module
  with `new URL(…, import.meta.url)`, now keep their maps too, so a stack
  frame in one names the line that was written.
- **`esdev test` maps failures through plugins.** A source map a plugin's
  `transform` returns is chained under the compiler's, so a failure in a
  plugin-compiled module (a framework's `.jsx`) names the source line rather
  than the plugin's output line.
- **`esdev test --config=<file>` reads that file.** The flag was accepted and
  ignored, so the run used `./esdev.json` and its plugins and `jsx` instead.

## [0.13.0] - 2026-09-29

### Added

- Programs run by `esdev` can use `runtime:net`'s new Unix domain sockets
  (`connect({ path })`, `listen({ path })`). esdev's default grant covers
  every socket path; under `--deny-all`, name each one with
  `--allow-net=unix:<path>` or `--allow-listen=unix:<path>`.

### Changed

- `esdev create` marks installed package managers in the manager menu and
  disables the rest, so the answer is always something the install step can
  run. The install step is then a yes/no for exactly that manager instead of
  the manager list repeated; a flag naming something not installed here still
  falls back to listing what is.
- Scaffolded `typecheck` scripts run `esdev typecheck` instead of bare `tsc`:
  the check uses the project's own compiler through its package manager, with
  an actionable error when it is not installed.
- The `react`, `vanilla` and `micro-ui` templates ship a shared plain
  `src/styles.css` linked from `index.html`, so a fresh page shows the CSS
  pipeline with nothing to install. `--styling=tailwind` replaces its contents
  with the Tailwind import instead of adding a second stylesheet.

### Fixed

- `esdev start` now reports accurately when a rebuild fails: its separate dev
  output may contain files from the failed build, while the deployment output
  stays untouched.
- **Source maps no longer name the machine that built them.** `sources` were
  absolute paths, so every deployed `.map` carried the build machine's
  directory layout (a CI runner's home directory, say). They are now relative
  to where the map is committed — not to the staging directory the build wrote
  it in — which is also what lets a deployment move and keep its mapping
  (DECISIONS D141, amending D86).
- An import that names a directory with no index module is refused by the
  specifier as written, with `ERR_IS_DIRECTORY`, instead of by the absolute
  `file://` URL it resolved to (DECISIONS D141).

## [0.12.0] - 2026-09-28

### Changed

- **Clarified esdev's project build and scaffold help.** A one-off build entry
  still uses project source settings, and non-interactive scaffolding uses
  defaults without suppressing progress output.
- **The React templates opt into OXC's experimental React Compiler.**
  `jsx.reactCompiler` runs the React 19 compiler before JSX lowering in browser,
  server, development, and release builds (using OXC's SSR mode for server
  targets); it remains opt-in for other projects.
- **`esdev create` resolves every template dependency from npm at scaffold
  time.** It writes the current `latest` dist-tag as an exact version,
  independent of the selected package manager, and reports resolved versions.
  Transient registry failures get three exponential backoffs; if they persist,
  the command reports the package and stops before writing. Static vanilla and
  React READMEs now show esdev's default frontend port, `5173`.
- **Grouped project configuration by concern.** Build outputs now live under
  `build.targets`, aliases under `resolve.alias`, and development settings
  under `dev`; `dev.watch.paths` replaces permission-shaped watch paths.
  Project permission blocks are rejected: development uses esdev's normal
  permissions, and deployment grants belong on `esrun`. Former root-level
  `targets`, `alias`, and `start` keys are rejected;
  move them to `build.targets`, `resolve.alias`, and `dev`.
- **`esdev start` runs its server child with esdev's development permissions.**
  `esdev.json` no longer supplies permission flags to that child; production
  grants belong on the `esrun` command. `dev.app.port` declares the app's
  default port and lets esdev pass a free replacement through `PORT` when the
  default is busy. API and React full-stack templates use this setting.
- **Renamed `esdev check` to `esdev typecheck`.** The old name no longer works;
  run `esdev typecheck [args...]` to run `tsc --noEmit` through the project's
  package manager.
- **The dev loop narrates itself.** `esdev start` prints a banner with ready
  timing and the URL once it is listening and built, then one line per save
  (`hot-swapped N modules`, `reloaded`, `restarted server`) with how long it
  took — instead of served-directory and watch-path plumbing, a raw `ws://`
  line, and silence between saves. Build reports moved from stdout to
  stderr, and the HMR failure line speaks words rather than a debug dump.
  `esdev run --watch` speaks the same language: a banner naming what is
  watched, then `✓ restarted in Nms` per restart.
- **The site `esdev/create` page follows the scaffolder.** It documents the
  package-manager question and `--package-manager`, the `preview` script in
  static templates, and the `typecheck` setup TypeScript mode scaffolds.
- **`esdev init` names the project's package manager too.** The bare README
  renders `{{pm}}` from `--package-manager` (asked, npm by default,
  `--install=<manager>` answering implicitly), and the bare manifests drop
  `build:debug` like the `create` templates did.

### Added

- **`esdev create` asks which package manager the project uses, and the docs
  name it.** `--package-manager=pnpm` (npm, bun, pnpm or yarn) renders into
  every usage line via `{{pm}}` instead of a fixed `npm`/`pnpm`;
  `--install=<manager>` answers the question implicitly, and unattended runs
  keep npm. The install menu starts on the chosen manager when it is at hand.
- **Build failures show in the page as an overlay.** The dev loop retains the
  current failure for pages that connect later, including after an initial
  failed build, and the page renders what the terminal prints until a
  successful build clears it.
- **Serving any static folder is documented** (site `esdev/start/preview`).
  `esdev preview --dir=<folder>` needs no project and no external package —
  just an `index.html` at the folder's root.
- **Full static semantics in the dev server** (DECISIONS D137). `esdev start`
  (frontend-only projects) and `esdev preview` answer validators (`ETag`,
  `Last-Modified`, `304`), single and multi-range requests (`206`,
  `multipart/byteranges`, `416`), `HEAD`, and symlink containment — so a
  preview revalidates and seeks the way production will. URL-encoded path
  segments resolve to their filesystem names, with traversal still refused.
  Development only;
  production static traffic still belongs on a CDN or proxy.

### Fixed

- **The React Fast Refresh template preserves source locations.** Its injected
  wrapper now returns a source map, avoiding the broken-sourcemap warning and
  keeping edits mapped to the original component code.
- **`esdev create --language=ts` scaffolds a `typecheck` script and the
  `typescript` dependency beside the `tsconfig.json`.** The OTF templates
  (`spa`, `fullstack`, `docs`, `library`) previously wrote a config nothing
  could act on; the script runs `esdev typecheck` and JavaScript mode gains
  neither.
- **`esdev create` no longer scaffolds a `build:debug` script.** The
  `api`, `vanilla`, `micro-ui`, and `react` (fullstack mode) templates ship
  only `build`; an unminified build is `esdev build` without `--minify`.
- **`esdev create` scaffolds a `preview` script in the static templates.**
  `vanilla`, `micro-ui`, `react` (static mode), and the OTF `spa`/`docs`
  starters serve `dist/` through `esdev preview`. Server templates keep
  `start`/`serve` — servers are run, not served — and libraries build a
  package, not a site, so neither gets one.
- **`esdev create` scaffolds the project's name into OTF titles.** The
  `spa`/`fullstack` documents and the `docs` document plus its
  `otfw.config.js` title and footer named fixed brands; all render
  `{{name}}` now, like the esdev templates already did.
- **Ignore files agree on what the toolchain leaves behind.** Every
  esdev-built template ignores `.esdev-build-*/` (a killed build's staging
  directory, beside the project) and `lib` ignores `.dev/`; the OTF ignores
  use directory slashes and cover `*.local`/`DS_Store`; nothing ignores
  `target/` or `.cache/`, which no tool here writes.
- **The OTF `fullstack` starter documents `serve` and tells the truth about
  its example route.** The README names the production serve command, and
  the page says `/api/hello` is its own example rather than the message's
  source.
- **Every scaffolded README points at the file to edit.** The entry,
  component, or docs convention is named up front, and the libraries show
  the consumer import.
- **The bare ignore file covers killed builds too.** `esdev init` projects
  ignore `.esdev-build-*/`, like every `create` template now does.
- **WebSocket upgrades require a complete opening handshake.** The dev and
  inspector endpoints now require HTTP/1.1 GET, `Connection: Upgrade`, the
  WebSocket upgrade token, version 13, and a single 16-byte base64 key before
  switching protocols. Conditional requests also check every `If-None-Match`
  field line. RFC 850 HTTP dates apply the 50-year rule to the full timestamp,
  including dates on the cutoff day.

## [0.11.0] - 2026-09-25

### Added

- **Tailwind CSS v4, built in** (DECISIONS D135). A stylesheet that imports
  `tailwindcss` or uses its directives is compiled wherever `esdev` reads one —
  linked from a document, imported from a module, a CSS Module, or named as an
  entry — by the project's own `tailwindcss`, with nothing to configure:

  ```css
  @import "tailwindcss";
  ```

  Class names are found the way Tailwind's own scanner finds them —
  `.gitignore` honoured, `@source`, `@source not` and `source(…)` followed —
  and the output goes through the same `url()` rewriting and minifying as any
  other stylesheet. `@plugin` loads a plugin beside the stylesheet or from a
  package, CommonJS ones included. A project without Tailwind installed is told to install it;
  Tailwind v3 is refused by name, since its configuration is run through
  PostCSS.
- **`esdev create --styling=tailwind` for `react`, `vanilla` and `micro-ui`.**
  The styling question the OTF templates ask is now asked by every template
  with a page: Tailwind adds `src/styles.css`, links it from `index.html` and
  adds `tailwindcss` to `devDependencies`. `api` and `lib` still refuse the
  flag.

### Changed

- **Styling has no default in `esdev create`.** The styling menu starts on
  nothing and has to be answered, and `spa` and `fullstack` no longer add
  Tailwind unless it is chosen. An unattended run without `--styling` writes
  the template as it is, adding nothing; `--styling=tailwind` adds it.
- **`esdev build` builds a module named by `new URL("./x.js", import.meta.url)`**
  as a content-hashed chunk of its own, and points the URL at it (DECISIONS
  D134). A built server that started `new Worker(new URL(…))`, or configured
  durable-worker shards with `module: new URL(…)`, looked for a file that was
  never emitted.

## [0.10.0] - 2026-09-25

### Changed
- **`esdev <file>` reads `esdev.json`**, like every other command: its
  `jsx`, `alias` and `plugins` apply, and a file that does not parse is an
  error rather than ignored.
- **`esdev build <entry>` reads the project's `jsx`, `alias` and `plugins`**
  when there is an `esdev.json`, with flags winning, and still ignores its
  targets. `esdev.json` is read in one place for every command now
  (DECISIONS D125).
- **Released esdev binaries include the V8 inspector**, so `esdev --inspect`
  and `esdev test --coverage` work in them. esrun is still never built with
  it (DECISIONS D108).
- **`toStrictEqual` is strict.** It was the same comparison as `toEqual`; it
  now also fails on a key set to `undefined` against a missing one, a hole in
  an array against an `undefined`, and a class instance against a plain object
  with the same fields, as in Jest and Vitest. A test that relied on the looser
  check fails and should use `toEqual`.
- **Every `esdev create` template is a hello world.** Each writes the smallest
  project that runs, builds and tests: a `hello(name)` function, a test for it
  using `runtime:test`, and an entry that shows the greeting. What each
  template is for is kept — `react`'s static and fullstack modes and Fast
  Refresh, `api`'s narrow grant, `lib`'s `.d.ts` output, the OTF starters'
  language, styling and blog options — and the example code around it is gone:
  routers and route tables, the fullstack HTTP helpers, `react-router`, the
  signal drain, stylesheets, and long comments and READMEs. `vanilla` ships a
  DOM test and a `test:dom` script. The `react` template goes from 34 files to
  19, and the esdev templates from about 2,800 lines to about 650.

### Fixed
-- **`esdev start` reads `.gitignore` again when it changes.** The rules were
  whatever the file said when the loop began, so a directory ignored afterwards
  (screenshots, a cache, a browser profile) kept triggering rebuilds and page
  reloads until esdev was restarted.
 **`--changed` and `--related` follow aliases.** A test that imports
  `@/db` is selected by a change to `src/db.ts`, and a change to an extended
  tsconfig (`tsconfig.base.json`) selects every test.
- **`esdev build` prints the bundler's warnings.** They were dropped, and the
  one that matters most was among them: an import the bundler could not
  resolve, which it keeps as an import while the build reports success.
- **Converted CommonJS packages no longer pile up.** Each install's
  conversions live in a directory named for the lockfile, and a new install's
  first conversion removes the previous one's.
- **`esdev test` removes the settings file it hands its children** when the
  run ends.
- **The `--help` links point at the pages themselves** rather than at an old
  path the site redirects.
- **A project build no longer ignores flags.** `--sourcemap` and `--alias`
  now apply to every target, and `--format`, `--no-types` and `--dts-bundle`
  are refused with where the setting belongs. Each was accepted and silently
  dropped before (DECISIONS D125).
- **`esdev <file>` reads the project's `jsx` and `plugins`**, as `esdev test`
  and `esdev build` do. A `.jsx` file run directly used to be refused in a
  project whose `esdev.json` said how JSX compiles.
- **A `"lib": true` target writes to its `outdir`.** It wrote `./dist` in the
  working directory whatever the target said.
- **A `"lib": true` target is built without the project's `alias`**, as
  `--lib` is: a published module keeps the specifier its source wrote.
- **`esdev test` runs the project's plugins.** A test file and everything it
  imports go through the `transform` hooks of the top-level `plugins` in
  `esdev.json` before they are compiled, as in `esdev build` — per-file runs,
  `--isolation=none`, global setup and `--browser` alike. A framework whose
  JSX compiler is a plugin can now be tested without precompiling its
  components. `--isolation=none` also compiles JSX with the project's `jsx`
  settings, which it ignored before.
- **The JUnit report of a run with no tests** says `time="0.000"`, not
  `time="-0.000"`.
- **`Date()` without `new` under a frozen clock** returns the time as a string
  instead of throwing.
- **`--dom`'s `requestAnimationFrame` passes the frame's `performance.now()`**
  to its callback, as a browser does, rather than `Date.now()`.
- **`clock.setSystemTime` refuses a time it cannot parse**, instead of setting
  the clock to `NaN`.
- **A browser-run file that fails to load names the error in Firefox.** The
  report showed only the stack, because Firefox's `error.stack` leaves out the
  message; the message now comes first, as in Chrome.
- **The `micro-ui` template's first run is green.** It shipped no
  `tsconfig.json` — so `npm run typecheck` printed the tsc help and checked
  nothing — and no test file, so `npm test` failed. It now ships both.
- **No template chooses a license.** `lib` and the OTF `library` starter wrote
  `"license": "MIT"` into `package.json`; the field is now left out for the
  user to decide.
- **`esdev test <filter>` matches the path inside the project**, not the
  absolute one. A filter that spelled part of the project's own location —
  `src` for a project under `~/src` — selected every file.
- **A browser test file with nothing to run no longer hangs.** A file whose
  tests were all skipped or filtered out queued none, and the run waited for a
  queue that would never drain.
- **`esdev start` and `esdev test --watch` stop on `SIGTERM`**, as they already
  did on ^C. A CI job being cancelled or a process manager stopping esdev used
  to leave the server `esdev start` had started still running.
- **`--reporter=json` output is JSON and nothing else.** What a test printed
  used to land on stdout between the JSON lines; it now goes to stderr, with
  every machine reporter.
- **A failing test in a TypeScript or JSX file names the line it was written
  on.** The transform reprints the file, so after the first stripped type the
  lines in a failure's stack were the reprinted code's. The transform now
  records a source map and failures are mapped back through it.
- **Snapshot keys stay stable.**
  - A test name containing a line break no longer corrupts the `.snap` file:
    it is stored as `\n` in the entry's heading.
  - Named snapshots are numbered per name. Adding a snapshot before a named
    one no longer renames it. A test that mixes named and unnamed snapshots
    gets new keys for the named ones: run `esdev test --update-snapshots`
    once to rewrite them.
  - A second test with the same name as one that takes snapshots is refused,
    instead of reading and overwriting the first test's snapshots.
  - Snapshots of skipped tests, tests left out by `.only`, and tests that did
    not pass are no longer listed as obsolete.
  - With `retry`, only the last attempt's snapshot results are counted.
- **A snapshot diff shows only what changed.** Every unchanged line was also
  printed a second time as an addition, which made any diff of a changed
  snapshot unreadable. Removed lines now come before the lines that replace
  them.
- **A browser that exits or crashes mid-run no longer hangs
  `esdev test --browser`.** The files still running fail with "the browser
  closed before the file finished", keeping what they had reported.
- **`esdev test --browser` closes its browser when stopped** with ^C or
  `SIGTERM`, and removes its temporary files. If a driver dies, the browser it
  started is stopped as well.
- **A Chrome, Chromium or Edge run no longer waits five seconds at the end** for
  its driver to exit.

### Added
- **`resolve(specifier, from)` in `runtime:build`** resolves a specifier as an
  `import` written at `from` would, so a dev server or build step finds the
  project's copy of a package rather than its own nested one. It goes through
  the run's own loader and needs `--allow-imports` (DECISIONS D127).
- **`--config=<path>` for `esdev test` and `esdev <file>`**, as `build`,
  `start` and `preview` already took it.
- **`esdev test --watch` restarts when `esdev.json` changes**, with global
  setup torn down and every setting read again, as Vitest restarts on a config
  change.
- **`jsconfig.json` `paths`** are honoured by `esdev build`, `esdev test` and
  `esdev <file>` in a JavaScript project with no `tsconfig.json`.
- **Aliases in unbundled runs.** `esdev test` and `esdev <file>` resolve
  imports through `esdev.json`'s `alias` and `tsconfig.json`'s `paths` and
  `baseUrl`, as `esdev build` does, so `import { db } from "@/db"` works in a
  test. `mock.module` resolves through them too, and a `--browser` run's
  bundle gets the project's `alias` (DECISIONS D124).
- **CommonJS packages run unbundled.** `esdev test`, `esdev <file>`, global
  setup and plugins convert a CommonJS dependency to an ES module the first
  time it is imported, caching it under `node_modules/.esdev/deps/`. Named
  imports, the default import and `mock.module` work as they do for an ES
  module package, and a package required by several others is loaded once.
  `esrun` still loads ES module packages only (DECISIONS D123).
- **A grant per test file**: `@permissions` in a file's `/** … */` comment
  runs its tests under those `esrun` flags, starting from nothing, as its
  deployment does. The command line's permission flags apply to the files that
  declare none (DECISIONS D121).
- **`toMatchScreenshot`** in browser runs, with Vitest's API. An element is
  compared with `__screenshots__/<file>/<name>-<browser>-<platform>.png`,
  using pixelmatch's comparison. A first run writes the reference and fails
  for review, a mismatch leaves the actual and diff images under
  `.esdev/screenshots/`, and `--update-snapshots` accepts changes
  (DECISIONS D120).
- **Several browsers in one run**: `--browser=firefox,chrome` or a list in
  `test.browser` runs every file in each. Each file's report names its
  browser, and `--reporter=json` adds `"browser"` to its line (DECISIONS D119).
- **Browser runs serve a test's assets**: the files a stylesheet's `url()`
  names, and the project's `public/` at the root, binary files included.
- **Watch-mode keys** for `esdev test --watch`, as Vitest has them: `a` or
  Enter reruns everything, `r` reruns, `f` reruns the files that failed, `u`
  updates snapshots, `p` and `t` filter by filename and test name, `h` shows
  the keys, and `q` quits. A key that starts a run cancels the one in
  progress. On a terminal on Linux and macOS (DECISIONS D118).
- **`esdev bench`** runs `*.bench.*` and `*.benchmark.*` files, one at a time,
  with `bench` in the test context: `bench(name, options?, fn)` registers a
  benchmark, `.run()` measures it, and `bench.compare(...)` measures several in
  turns and prints them as a table. `toBeFasterThan` and `toBeSlowerThan`
  compare results. `esdev test` does not run benchmark files (DECISIONS D116).
  - `writeResult` saves a result to a file, and `bench.from` reads it back to
    compare a run against an earlier one.
  - `b.start()` and `b.end()` time only part of each call.
  - Results warn when their margin is wide, when the work may have been
    optimised away, and when a timed section is too short for the clock.
  - `--reporter=json` writes a `bench` line for each result (DECISIONS D117).
- **Concurrent tests**: `test.concurrent`, `describe.concurrent`,
  `{ concurrent }` on tests and groups, `test.sequential`/`describe.sequential`,
  and `--max-concurrency` / `test.maxConcurrency` (5 by default). Each test's
  assertions, snapshots and `expect.assertions` stay its own, even through the
  global `expect` after an await (DECISIONS D115).
- **`expectTypeOf` and `assertType`** in `runtime:test`, Vitest's type
  assertions, checked by TypeScript and no-ops at run time, and
  **`esdev test --typecheck`**, which runs the project's `tsc --noEmit` before
  the tests and fails the run with it (DECISIONS D114).
- **Test tags**: `{ tags }` on tests and `describe`, `@module-tag` in a file,
  definitions with `timeout`/`retry`/`repeats`/`priority` under `test.tags` in
  esdev.json (`strictTags` on by default), `--tags-filter=<expr>` with
  `and`/`or`/`not`, `*` and parentheses, `--list-tags[=json]`, and
  `matchesTags` from `runtime:test` (DECISIONS D113).
- **Fixtures with `test.extend`**, in Vitest's builder syntax
  (`extend(name, options?, fn)` with `onCleanup`) and Playwright's object
  syntax (`use`), with `test`, `file` and `worker` scopes and `auto`. A test
  gets the fixtures it destructures. Every test body, `beforeEach` and
  `afterEach` now receives a context: `task`, `expect`, `skip()`,
  `onTestFinished` and `onTestFailed` (DECISIONS D112).
- **`esdev test --detect-async-leaks`** fails a file whose tests leave a timer,
  server, socket or other work pending, naming each and the line of the test's
  code that started it. The file then ends instead of waiting on it until
  `--timeout` (DECISIONS D110).
- **`esdev test --inspect[=<addr>]` and `--inspect-brk[=<addr>]`** debug the
  tests: the files run one at a time, each serving the debugger in turn on the
  one address, with the per-file `--timeout` off (DECISIONS D109).
- **`esdev test --coverage`** measures which statements, branches, functions
  and lines the tests ran, from V8's own counts, on the files as written:
  TypeScript is measured on its own lines. It reports in Istanbul's formats
  (`text`, `lcov`, `json`, `json-summary`). `test.coverage` in esdev.json sets
  `enabled`, `include`, `exclude`, `reporter`, `reportsDirectory` and
  `thresholds`, and a run below a threshold fails. `v8 ignore` comments are
  honoured (DECISIONS D108).
- **`esdev test --changed[=<since>]` and `--related <file>…`** run only the
  test files that reach, through their imports, what git says changed (or the
  files named). A change to esdev.json, package.json, tsconfig.json, a lockfile
  or a setup module runs everything (DECISIONS D107).
- **Global setup**: `test.globalSetup` in esdev.json, or `--global-setup`,
  names modules whose `setup` runs once before any test file and whose
  `teardown` runs after the last, in a process of their own. `provide(key,
  value)` hands JSON to the tests, which read it with `inject(key)` from
  `runtime:test`. Works with every isolation mode, `--watch` (torn down on ^C),
  `--file` and browser runs (DECISIONS D106).
- **`esdev test --shard=<index>/<count>`** runs one part of the test files, to
  split a suite across CI jobs. Files are assigned by a SHA-1 of their path, as
  Jest and Vitest assign them, in shards that differ by at most one file. A
  shard with no files passes and still writes its report.
- **More matchers**: `toHaveBeenCalledBefore`, `toHaveBeenCalledAfter`,
  `toHaveBeenCalledExactlyOnceWith`, `toHaveResolved`, `toHaveResolvedTimes`,
  `toHaveResolvedWith`, `toHaveLastResolvedWith`, `toHaveNthResolvedWith` and
  `toBeNullable`; `expect.arrayOf`, `expect.schemaMatching` (any Standard
  Schema) and `expect.fail`. A mock's record gains `settledResults`, `contexts`
  and `invocationCallOrder`.
- **`expect.addEqualityTesters` and `expect.addSnapshotSerializer`**, in the
  shapes Jest and Vitest use. A serializer lets a snapshot print a class
  instance (DECISIONS D104).
- **`clock.freeze()` fakes all of time**: `performance.now`, `Temporal.Now`,
  `Intl.DateTimeFormat`'s "now", and — where the realm has them —
  `setImmediate`, `requestAnimationFrame` and `requestIdleCallback`, beside the
  timers and `Date`. `clock.freeze({ now, toFake, toNotFake, loopLimit })`
  chooses what is replaced; `queueMicrotask` is faked only when named, with
  `clock.runMicrotasks()` to run it. **`clock.advanceToNextFrame()`** runs the
  next animation frame (DECISIONS D103).
- **`mock.when(spy)`** gives a mock an answer per set of arguments:
  `calledWith(…)` followed by `thenReturn`, `thenThrow`, `thenResolve` or
  `thenReject`, each with `{ times }` and a `…Once` form, plus an `onUnmatched`
  option and the `toHaveBeenExhausted` matcher. It follows Vitest's `vi.when`.
- **`mockThrow`, `mockThrowOnce`, `withImplementation` and
  `getMockImplementation`** on every mock, and **`using`** support:
  `using spy = mock.spyOn(…)` restores the method when the block ends.
- **`mock.env(name, value)`** sets a variable in `runtime:process`'s `env`, and
  `mock.restoreAll()` puts it back (DECISIONS D102).
- **`mock.module(specifier, factory)` and `mock.importActual(specifier)`**
  replace a module in `runtime:test`. The factory, given `importOriginal`,
  returns the exports, sync or async. Called at the top of a test file, the
  mock runs before that file's own imports, as `vi.mock` does; inside a test
  it applies to modules loaded afterwards. The specifier resolves as an
  `import` in the calling file would. Browser runs refuse it with a message
  (DECISIONS D101).
- **`esdev test --list`** names the tests each file registers, by full name,
  without running any test or hook. It combines with path filters and `-t`, and
  with `--reporter=json`, one `listed` case per line.
- **More reporters: `--reporter=junit`, `tap` and `dots`**, alongside `human`
  and `json`, and **`--reporter-outfile=<path>`**, which writes the report to a
  file while the terminal keeps the human one. JUnit follows the shape Vitest
  writes: a `<testsuite>` per file, the file as `classname`, the full test name
  as `name`, and per-test `time`. Works in normal and browser runs, and in
  `esdev.json`'s `reporter`.
- **`repeats`: `test(name, fn, { repeats: n })` and `esdev test --repeats=<n>`**
  run a test `n` more times after the first, as in Vitest and Bun; it fails if
  any run fails, and the report names the run.
- **`esdev test --randomize`** runs files, and tests within their groups, in a
  shuffled order, and prints the seed; **`--seed=<n>`** repeats an order. As
  in Jest and Bun, tests are shuffled among their siblings, so a group's
  `beforeAll` and `afterAll` still wrap its own tests. A browser run of the
  same seed runs the same order.
- **`esdev test --bail[=<n>]`** stops after `n` failed tests (1 by default), as
  in Vitest and Bun. Failures add up across files, the tests left in a file are
  counted as skipped with a `bail:` line, and the files not started are named.
  Works in normal, `--isolation=none` and browser runs.
- **`esdev test -t=<regex>` (`--test-name-pattern`) and
  `--test-skip-pattern=<regex>`** select tests by their full name, groups
  included, in normal, `--isolation=none` and browser runs. Tests left out are
  counted as skipped with a `filter:` line, and a group with none selected does
  not run its `beforeAll`. `-t` was an undocumented alias of `--timeout` in
  `esdev test`; it now means what it means in Vitest, Jest and Bun, and
  `--timeout` is unchanged.
- **Inline snapshots: `toMatchInlineSnapshot` and
  `toThrowErrorMatchingInlineSnapshot`**, as Jest and Vitest spell and write
  them. A missing snapshot is written into the test file on a local run, a
  different value fails with a diff, `--update-snapshots` rewrites it, and
  `--ci` refuses to write. Property matchers come first, as in Jest. A
  multi-line literal is compared with its added indentation removed, so one
  written by Jest or Vitest matches as it stands. Works in TypeScript files
  and in browser runs.
- **Snapshots in `esdev test --browser`.** `toMatchSnapshot`,
  `toMatchFileSnapshot` and `toThrowErrorMatchingSnapshot` work in the page,
  against the same `__snapshots__` files a normal run uses, with the same
  diffs, `--update-snapshots`, `--ci` and pruning.
- **More of the test vocabulary in `runtime:test`.**
  - **Test options:** `test(name, fn, { timeout, retry })`, or the options
    before the body, or a number of milliseconds; the same on `test.skip` and
    `test.only`. `test.fails` for a test that is expected to fail.
  - **`expect.extend`** for custom matchers, usable with `.not`, `.resolves`,
    `.rejects`, `expect.soft`, `expect.poll`, and asymmetrically
    (`expect.name(...)`, `expect.not.name(...)`). Async matchers are supported.
  - **`expect.soft`**, **`expect.assertions`**, **`expect.hasAssertions`** and
    **`expect.unreachable`**. Every matcher call, and each `assert*` call,
    counts as one assertion.
  - **`expect.poll`** and **`waitFor`**, which retry until a check passes and
    wait on real time even while the `clock` is frozen.
  - **`onTestFinished`** and **`onTestFailed`**, for cleanup registered inside a
    test.
  - **`toSatisfy`**, **`toBeOneOf`**, the asymmetric **`expect.closeTo`**, and
    **`expect.not`** with the inverted asymmetric matchers.
  - **DOM matchers**: `toBeInTheDocument`, `toBeVisible`,
    `toBeEmptyDOMElement`, `toContainElement`, `toContainHTML`,
    `toHaveTextContent`, `toHaveAttribute`, `toHaveClass`, `toHaveValue`,
    `toBeChecked`, `toBeDisabled`, `toBeEnabled`, `toBeRequired`,
    `toHaveFocus` and `toHaveStyle`. They read the DOM only, so they behave the
    same under `--dom` and `--browser`. A failure names the element, such as
    `<input id="name" class="field">`.
- **`esdev test --browser[=<name>]` runs the test files in a real browser**,
  and `"test": { "browser": "auto" }` says the same in `esdev.json` (the flag
  wins). The same files, importing the same `runtime:test`: each is bundled
  for the browser and loaded into a page with real layout, parsing and events
  (DECISIONS D99).
  - **One browser per run, one user context per file** — its own cookies,
    storage and cache, as a process gives a normal run — and `--jobs` files at
    once, each printed whole. One bundle per file, so a broken import fails
    only its file, and a `runtime:` module other than `runtime:test` is
    refused when bundling, by name.
  - **The same tally and report.** What the page logs is the file's output;
    an error nothing caught fails the file as a case of its own; a case that
    never finishes is reported as one. `--timeout`, `--reporter=json`,
    `--setup` and filters mean what they mean in a normal run.
  - **Stack frames point at the source.** They are source-mapped back to the
    file that was written, and frames inside the harness read `runtime:test`.
  - **`--watch`** runs the files again on every change, in the same browser,
    and **`--headed`** shows the browser window to watch a test run.
  - **WebDriver BiDi only, and nothing is downloaded.** Firefox serves BiDi
    itself; Chrome, Chromium and Edge need `chromedriver` or `msedgedriver` on
    `PATH`. A missing browser or driver is an error naming what to install.
  - **`auto` tries Chrome, Chromium, Firefox, Edge, then Safari**, takes the
    first one that can be driven, and prints (to stderr) what it chose and why
    it skipped each one ahead of it. A browser named outright never falls back.
  - **A driver must match its browser's major version.** Chrome and Chromium
    are separate choices. A mismatch (`chromedriver 131 … does not match
    chrome 120`) skips that browser instead of failing at session start.
  - **A session is opened the standard way for each browser.** Firefox is
    started with `--remote-debugging-port=0` and a throwaway profile, and gets
    a BiDi `session.new`. Chrome, Chromium and Edge are started by their
    driver through a classic `POST /session` asking for `webSocketUrl`. Both
    read back the port they were given rather than guessing one. A driver
    that refuses the session is reported with its own first line of reason.
  - Safari is refused until its BiDi support is ready. `--dom`, the permission
    flags and `--isolation=none` are refused beside `--browser`, since none of
    them means anything in a page.

### Fixed
- **A failure's detail says what failed in every engine**, not only in V8.
  `runtime:test` reported a failure as the error's `stack`, and a
  SpiderMonkey or JavaScriptCore stack starts at the first frame rather than
  with the error — so a failure in Firefox said where, and never what it
  expected. The error is now put in front when the stack left it out.

## [0.9.0] - 2026-09-23

### Changed
- **oxc 0.151**, up from 0.146, for transforms, type stripping and declaration
  emit. No output changes; every build, transform and declaration test passes
  unchanged.

### Fixed
- **Media lists and grouping rules are their interfaces.** A sheet's `media`
  was a string, and every at-rule block was a bare `CSSGroupingRule` whose
  `name` was the at-keyword. `MediaList` now exists. It serializes a query list
  as Chrome does (lowercased, `": "` in a feature, `not all` for an empty or
  invalid query), has `appendMedium` and `deleteMedium`, and is what
  `sheet.media` holds, assignable through `mediaText`. `@media`, `@supports`,
  `@container` and `@layer` blocks are `CSSMediaRule` (with `media`),
  `CSSSupportsRule`, `CSSContainerRule` and `CSSLayerBlockRule` (whose `name` is
  the layer's). Their `cssText` has Chrome's one-rule-per-line layout. A
  `<style media>` feeds its sheet's list, and `<style>` and `<link>` reflect
  `media`; `<link>` also reflects `href`, `rel`, `type` and `hreflang`.
- **A form's controls and a select's options are their interfaces.**
  - `form.elements` is one live `HTMLFormControlsCollection` for the form's
    life. It includes `object` and `output`, leaves out image buttons as the
    specification says, and a name several controls share is a
    `RadioNodeList`, whose `value` reads and checks the group.
  - `select.options` is one `HTMLOptionsCollection`, with `length`,
    `selectedIndex`, `add` and `remove`.
  - `fieldset.elements` is the same object on every read.
  - `<output>` reflects `name` and reports `type` as `"output"`.
- **Only interfaces are globals, and they are not enumerable.** The DOM's
  modules put their internal helpers on the global as well:
  `staticNodeList`, `ownAttributes`, `isDisabled`, `install`, `types` and
  more, which don't exist in a browser. Only interface objects are exposed
  now, non-enumerable, as Web IDL defines them.
- **A click activates, however it is dispatched.** Checkboxes, radios, submit
  and reset buttons, labels, links and `<summary>` acted only through their
  own `click()` methods. `dispatchEvent(new MouseEvent("click"))`, which is
  what testing-library's `fireEvent.click` does, did nothing, and a checkbox
  toggled after its listeners had run. Activation is now part of dispatch, as
  the DOM specifies:
  - The target, or the nearest ancestor of a bubbling click, is activated.
  - Its pre-activation step runs before any listener.
  - If a listener cancelled the click, it's undone.
  - A clicked checkbox or radio now fires `input` and `change`; it fired
    neither before.
  - A form outside the document doesn't submit.
  - A disabled control is checked when its behaviour runs, not when the
    click began.
  - A `<details>` summary toggles it.
  - A link with an `href` follows it as far as the location, and a
    fragment-only change fires `hashchange` (a new `HashChangeEvent`).

  `popstate` is a `PopStateEvent`, and the window's own `on…` handlers
  (`onhashchange`, `onpopstate`, `onmessage`, …) exist.
- **Links have their URL parts.** `<a>` had only `href`, and `<area>` not even
  that. Both now have `origin`, `protocol`, `username`, `password`, `host`,
  `hostname`, `port`, `pathname`, `search` and `hash`, each settable, plus the
  reflected `target`, `download`, `ping`, `rel` and `referrerPolicy`. `<a>`
  also has `hreflang`, `type` and `text`; `<area>` has `alt`, `coords` and
  `shape`. A missing `href` reads as `""`, not the page's URL, and resolves
  against the element's base URL.
- **`class extends HTMLTableElement` can be defined.** A customized built-in's
  constructor returns the element it upgrades, and the table element's private
  method couldn't be installed on it a second time, so defining one threw.
- **`compareDocumentPosition` is the specification's.** It climbed from a
  shadow root to its host, where a shadow tree is its own tree. It answered
  `PRECEDING` for two disconnected nodes in both directions, where the answer
  must be consistent either way. And it didn't place attributes by their owner
  element. All three follow the specification now; disconnected trees are
  ordered by a stable identity of their roots.
- **TreeWalker, NodeIterator and Range are complete.** TreeWalker had only
  `nextNode`. It now has `parentNode`, `firstChild`, `lastChild`,
  `previousSibling`, `nextSibling`, `previousNode` and a settable
  `currentNode`, each the specification's algorithm. A filter is called as the
  specification says, and one that uses its own traverser is an
  `InvalidStateError`. A NodeIterator walks back to its root, and its reference
  moves when that node is removed. Range gained `cloneRange`, `comparePoint`,
  `isPointInRange`, `intersectsNode` and `new Range()`. Setting a boundary in
  another tree collapses the range there instead of throwing, as in Chrome. A
  comment's or processing instruction's length is its data, `compareBoundaryPoints`
  converts its mode as Web IDL does, and `detach()` does nothing, as specified.
  `root`, `whatToShow` and `filter` are prototype attributes on both traversal
  interfaces. `Selection.addRange` ignores a range outside its document, or a
  second range, instead of throwing or replacing.
- **Live ranges no longer cost every mutation.** Every range ever created was
  kept and walked on each insert, removal and text edit. Ranges are now indexed
  by the nodes they are anchored in and held weakly, so a mutation touches only
  the ranges where it happened, and a document with no ranges does no range work.
  3,000 edits of a node holding 3,000 ranges took 6.2 s; they take 0.66 s.
- **One mutation, one record.** Inserting a fragment, `append(a, b)`,
  `textContent`, `innerHTML` and `replaceChildren` each queued a record per node.
  The specification queues one, with every added and removed node in it, and a
  fragment reports being emptied in a record of its own. `append`, `prepend`,
  `before`, `after` and `replaceWith` now "convert nodes into a node" and insert
  once, finding a viable sibling first so `el.before(el)` works. `replaceChild`
  adopts the new node before removing the old one, as the spec orders it, so a
  node replacing its sibling, or itself, reports leaving first; replacing a node
  with itself no longer returns without doing anything. `insertBefore(x, x)`
  uses the next sibling as the reference instead of hanging. `insertBefore`
  requires its second argument, as a node or null. `textContent` reads only
  descendant Text, and `undefined` clears it. `createCDATASection` works in an
  XML document.
- **Every way an attribute changes is one change.** Setting `attr.value` on an
  attached attribute changed it silently, with no mutation record, change steps
  or `attributeChangedCallback`. `attributes.setNamedItem` did the same, because
  the public map doubled as internal storage. `attributeChangedCallback` was
  delivered by wrapping four `Element` methods, so `setAttributeNode` and
  `removeAttributeNode` never reached it either. All of them now go through one
  attribute core, as in the specification. That core also changes three
  behaviours:
  - Mutation records carry the local name and `attributeNamespace`, and an
    `attributeFilter` never matches a namespaced attribute.
  - `setAttributeNS` on an existing attribute keeps its prefix.
  - `attributeChangedCallback` also fires when the value is unchanged, as in
    Chrome.

  `cloneNode` copies attributes as they are. Through `setAttributeNS` it would
  have refused a null-namespace name with a colon, like `v-on:click`.
- **Custom element names follow HTML's current rule.** A name only needs to be
  a valid element local name that starts with a lowercase ASCII letter, has no
  uppercase ASCII and has a hyphen, and isn't one of the eight names SVG and
  MathML reserve. So `a-🅱` defines, where the old `[a-z0-9._-]` pattern refused
  it, and `annotation-xml` is refused. `define()` checks in the specification's
  order and asks only that the class is a constructor. Whether it extends
  `HTMLElement` is checked when an element is constructed, as in Chrome.
- **Constants read from instances, and every node has a `nodeValue`.**
  `doc.DOCUMENT_NODE`, `event.AT_TARGET` and the other Web IDL constants were on
  the constructor only. They are on the prototype too now, non-writable, as in
  Chrome. `NodeFilter` gained its six missing modern `SHOW_*` flags, and a
  TreeWalker or NodeIterator shows every node type by them. The three flags
  and three node types the specification marks legacy are left out.
  `nodeValue` is `null` on elements, documents, fragments and doctypes, where
  it read `undefined`.
- **Insertion is validated as the specification says.** A doctype could be put
  into a fragment or an element, whitespace text into a document, and a host
  into its own shadow root. The pre-insert and replace checks now follow the
  specification step for step, in its order, so a bad reference child is a
  `NotFoundError` before anything else is checked.
- **A processing instruction or doctype in a tree serializes.** `innerHTML`
  threw on either. They write `<?target data?>`, as Chrome does, and
  `<!DOCTYPE name>`.
- **Documents are HTML or XML, and names follow the current DOM rules.**
  `new Document()` and `createDocument()` made HTML documents. They now make XML
  ones, as in Chrome: the case is kept, `createElement` makes a null-namespace
  element unless the document is XHTML, and `createDocument` returns an
  `XMLDocument` whose `contentType` follows its root's namespace. A template's
  inert contents document is of its template's kind. Name validation is the
  DOM's 2025 rules in place of the XML `Name` production, and a qualified name
  splits strictly, so `a:b:c` is prefix `a` and local name `b`.
  `createAttribute`, `setAttribute` and `createDocumentType` validate too, and
  case folding is ASCII only. `tagName` depends on the element's document, and
  `createElement("a:b")` has no prefix. Documents gained `contentType`, `URL`,
  `documentURI`, `characterSet`/`charset`/`inputEncoding`, `compatMode` and
  `location` (the window's document reports the window's), and nodes gained
  `baseURI`. `getElementsByTagName` matches the qualified name, and
  `getElementsByTagNameNS` exists. `isEqualNode` no longer compares `nodeName`,
  which separated an XHTML element from its HTML twin.
  `createDocumentType`/`createDocument` now require their arguments, as Chrome
  does.
- **`DOMTokenList` follows the specification.** Tokens are split on ASCII
  whitespace only; a no-break space is part of a token. `contains` does not
  validate, so `contains("")` is `false`. An edit that leaves the set empty
  doesn't create a missing attribute. `replace` is the ordered-set replace, and
  the list stringifies to its value. `classList` can be assigned. `relList`
  (`a`, `area`, `form`, `link`, SVG `a`), `htmlFor` (`output`), `sandbox`
  (`iframe`) and `sizes` (`link`) exist, and `supports()` answers with Chrome's
  token sets.
- **An unquoted attribute value keeps its slashes.** `src=/resources/a.js` was
  refused as a missing value, because the parser ended an unquoted value at a
  `/`; HTML ends one only at white space or `>`, and so does the parser now.
  Found by running WPT's `.html` pages, 88 of which it refused.
- **A `MutationObserver` callback that throws is reported, not fatal.** It
  escaped the delivery microtask, failing the running test and starving every
  observer after it of its records. It is now reported as a listener's exception
  is — an `ErrorEvent` on the global — and delivery carries on. Unhandled
  rejections are unchanged: they fail the test unless a listener calls
  `preventDefault()`, which the test guide now says.
- **A removed subtree stays observed until delivery.** Taking a node out of an
  observed tree silenced it at once, so anything done inside it before the
  records were delivered — removing its children, changing their attributes —
  was never reported, and code that tracks removal lost the notifications it
  needed. Removal now leaves the specification's transient registrations on the
  node until the next delivery. Two more gaps went with it: a registration on
  the node itself no longer hides a subtree registration further up (every
  registration is consulted, and the old value is kept if any asked for it), and
  trees in other documents — `DOMParser`, `createHTMLDocument` — are observable,
  where before only the main document was.
- **`<details>` and `<dialog>` fire `toggle`.** A `<details>` fires it whenever
  its `open` attribute appears or goes — by property, by attribute, attached or
  not — and a `name` group closes its other members as one opens. A dialog's
  `show()`/`showModal()` fire a cancelable `beforetoggle` and `close()` a
  non-cancelable one, each followed by a queued `toggle`, and `close` after it.
  All three togglers, popover included, now coalesce: a second change before
  the `toggle` fires updates it rather than queueing another, so opening and
  closing in one task reports `closed` → `closed` once. The events are
  `ToggleEvent`s, now a global; a popover's `beforetoggle` on hiding is no longer
  cancelable. `HTMLDetailsElement` reflects `open` and `name`. Every way of
  changing an attribute now runs one set of attribute-change steps, which is
  where this hangs.
- **Keyboard events carry their modifiers.** `KeyboardEvent` read `ctrlKey`,
  `shiftKey`, `altKey` and `metaKey` as `undefined`, which a filter comparing
  against `false` reads as held; they are now booleans, as on `MouseEvent`, with
  `location`, `isComposing`, the legacy `keyCode`/`charCode` and the
  `DOM_KEY_LOCATION_*` constants. Both events have `getModifierState`, answering
  the four flags and the `modifier*` init keys.
- **Lists iterate as Web IDL declares.** `NodeList` and `DOMTokenList` have
  `keys`, `values`, `entries` and `forEach` — Array's own functions, as in
  Chrome — and every list with an indexed getter iterates through
  `Array.prototype.values`, `CSSStyleDeclaration` included, which had no
  iterator. `HTMLCollection` keeps only `@@iterator`, which is all Chrome gives
  it. `querySelectorAll` and a mutation record's `addedNodes`/`removedNodes`
  were NodeList-shaped objects that failed `instanceof NodeList`; they are
  static `NodeList`s now.
- **`innerText` and `outerText` exist.** They were refused as layout-dependent,
  but the rendered text is defined over computed values the cascade already
  resolves, so they now read Chrome's answer: hidden text skipped, block
  boundaries and `<br>` as line breaks (two around a `<p>`), tabs between table
  cells, white space collapsed per `white-space`, `text-transform` applied, and
  `textContent` for an element that is not rendered. Writing either turns line
  breaks into `<br>`. Recorded as D98.
- **`CharacterData` can be edited in place.** `appendData`, `insertData`,
  `deleteData`, `replaceData`, `substringData` and `length` were missing, as were
  `Text.splitText` and `wholeText`. Each edit queues one mutation record and
  moves live ranges as the specification says; setting `data` is now a
  replace-all, which collapses a range inside the node to its start instead of
  clamping it. `Range.insertNode` into text now splits it as the specification
  and Chrome do — even at its end, leaving an empty Text node — and a collapsed
  range grows over what it inserted; `deleteContents` edits text with
  `deleteData`, so it queues one record per edit.
- **Computed `display` is blockified.** A float, an absolutely positioned box, a
  flex or grid item and the root element read their block-level display
  (`block`, `flex`, `table`, …) as they do in Chrome, rather than `inline`.
- **`<pre>` reads `white-space: pre`**, with `listing`, `xmp` and `plaintext`;
  `textarea` reads `pre-wrap` and `nobr` `nowrap`. `noscript` is `display: none`,
  since scripts run here.
- **A tie between two sheets is decided by sheet order.** The order counter that
  breaks a tie between two declarations of equal specificity restarted at zero
  for every sheet, so the first sheet's rule and the second's carried the same
  number and the winner came down to which was examined last. It now runs once
  across every sheet an element sees — a document's `<style>` elements in tree
  order, then its adopted sheets, which is the order the specification gives.
  Lit computed a 4px border where Chrome computes 3px, because the styles it
  adopts must beat the markup its render writes.
- **Flattening a slot recurses.** `assignedNodes({ flatten: true })` replaced a
  slotted element with nothing when that element was itself a `<slot>` in another
  component's light tree, which is what nesting two components produces; it now
  substitutes what the inner slot assigns, or its fallback content, however deep
  the nesting goes.

### Added
- `tsr test:dom-wpt-chrome -- <file>` runs one upstream WPT file in headless
  Chrome and reports each subtest. Triage rather than a gate: a subtest Chrome
  fails too is upstream running ahead of the browsers, and belongs in the
  expectations file rather than in a commit — `dom/events/relatedTarget` has
  three of them, which is how the remaining failures there were told apart from
  the one that was really ours.
- **Every HTML name has its interface.** `<script>` was an `HTMLElement`, and so
  were `<img>`, `<link>`, `<meta>`, `<iframe>`, `<video>`, the six headings and
  forty more; a test that branches on the interface, or logs one, read the wrong
  answer. All 112 element names now answer as Chrome does, over the one shared
  base a browser has (`HTMLMediaElement`), each exposed as a global — generated
  from the name table rather than declared one by one, like the SVG table before
  it. A name the language does not have is an `HTMLUnknownElement`; a hyphenated
  one stays an `HTMLElement`, because it could still be defined.
- **A template's content lives in its own document.** `template.content.ownerDocument`
  was the template's own document; in a browser it is the *template contents
  owner*, a second inert document, and code reads the difference. Adopting the
  content is allowed and takes its children along; adopting the template
  *element* runs HTML's template adopting steps, so the content follows into the
  new document's contents owner, nested templates included. A shadow root — a
  fragment with a host — now refuses adoption with `HierarchyRequestError`.
- **A declaration block holds longhands, and serializes shorthands back out of
  them** — the CSS OM's own model, which is what `style.length`, `style.item()`,
  `cssText` and the `style` attribute all read from. `el.style.border = "1px
  solid red"` now stores seventeen longhands, enumerates them in the order a
  browser does, and prints `border: 1px solid red;`; overriding one of them drops
  to `border-width: 9px 1px 1px; border-style: solid; border-color: red;
  border-image: initial;`, exactly as Chrome does. Setting the four margins one
  at a time prints each until the family is whole, and then `margin: 1px 2px;`.
  Removing one longhand of a shorthand leaves the other three.

  Each family prints in its own order, read off Chrome family by family, because
  the order is not the one the longhands expand in: `border` prints width, style,
  colour while `outline` prints colour, style, width; `list-style` prints
  position, image, type; `text-decoration` prints line, thickness, style, colour;
  `font` and `background` and `border-image` place their slashes; `animation`
  prints all eight parts with the name last while `transition` omits a part at
  its default; `grid-template` interleaves its area strings with its row sizes.
  Normal declarations print before important ones. `box-shadow` and `text-shadow`
  print their colour first and `inset` last, whatever order they were written in.

  Two more differences went with it: a shorthand is now validated through its
  longhands, so `border-image: url(b.png) 30 fill / 10px / 2px round` is kept (a
  length is legal there only after a slash, which no probe of the shorthand alone
  can see), and `background-position` is the pair of axes a browser stores.
- **A computed shorthand is serialized from its longhands.** `getComputedStyle(el).border`
  answered the text that was written — `1px solid red` — where a browser answers
  `1px solid rgb(255, 0, 0)`, because a computed style holds no shorthands at all:
  only the parts, and a shorthand asked of it is assembled from them. It is
  assembled here now, for the families whose serialization is mechanical — the
  box edges and the radius with their 1-to-4 collapsing, the border and outline
  families, the per-side borders, `flex`, `flex-flow`, `gap`, `overflow`,
  `place-*`, `list-style`, `text-decoration`, `columns`, the logical edge pairs
  and the grid line pairs. With nothing declared the initial values collapse the
  same way, so `margin` reads `0px` rather than nothing. jsdom answers `""` here
  and happy-dom answers the uncomputed text.
- **A computed length is a length in pixels.** `font-size: 2em` read `2em` and
  `line-height: 1.5` read `1.5`; a browser answers `32px` and, at a 12px font,
  `18px`. Most of that conversion needs no layout, so it is done: the root font
  size is 16px, an absolute unit is a fixed multiple of a pixel, `em` is a
  multiple of the element's own font size and `rem` of the root's, the keyword
  sizes (`small`, `x-large`, `smaller`, …) are Chrome's own numbers, and
  `line-height` takes a number or a percentage of the font size. Every
  length-valued property is resolved, not just the two — `letter-spacing: 2em`
  is `20px` — and a border whose style is `none` has a width of `0px`, which is
  the one used-value rule that needs nothing measured. The user-agent sheet's
  headings are written in `em`, so `h1` now reports `32px` and `h3` `18.72px`,
  exactly as Chrome does.

  Left as written, because each needs a box, a font or a window this DOM does not
  measure: a percentage of the containing block (`text-indent: 50%`), `ex` and
  `ch`, the viewport and container units, and `line-height: normal`. The surface
  probe's *resolved font size* moved from a recorded difference to an agreement,
  taking esdev to 208 of 228.
- **A computed colour is a colour.** `getComputedStyle(el).color` answered `red`
  where a browser answers `rgb(255, 0, 0)`, which is the form every component
  test asserting on a theme reads. Colours now follow Chrome on both sides of
  the line, each case checked against it: a **name** survives the declaration
  and resolves when computed (`style.color = "RED"` reads `red`), a **hex or
  legacy function** is already canonical in the declaration (`#fff` and
  `hsl(0, 100%, 50%)` both read `rgb(…)` there), `transparent` computes to
  `rgba(0, 0, 0, 0)`, `currentcolor` to the element's own computed `color` —
  inherited through the tree — and a **modern** colour keeps the space it was
  written in, because converting `oklch()` would be a wrong answer rather than a
  better one. CSS Color 4's space-separated syntax is accepted. All twenty-one
  colour properties are resolved, and only those.

  The 148 names and the conversion arithmetic come from `@opentf/std`'s
  `color()`, bundled with our own `esdev` into
  `crates/dev-cli/src/dom/std-color.js` (8.7 KB, generated by `tsr build` in
  `crates/dev-cli/js`, drift-checked in CI beside `serialization.js`). It is
  reachable only from `runtime:dom/colors`, which is reachable only from `esdev
  test --dom`: `esrun`'s crate graph does not include `dev-cli`, and `start`,
  `build` and the plugin host never register the DOM extension, so a dev server
  never compiles a byte of it. Measured before and after: peak RSS unchanged
  (63 → 64 MB under `--dom`, inside the noise), binary +20 KB.

  The colour syntaxes are Chrome's too, all of them: hex — including the 4- and
  8-digit forms, whose alpha is printed as short as it can be while still naming
  the same byte (`#ff000080` is `0.5`, `#f008` needs `0.533`) — `rgb()` and
  `hsl()` in both syntaxes with clamping, rounding and hue wrapping
  (`hsl(400 150% 50%)` is `rgb(255, 170, 0)`), and `hwb()`. `lab()`, `lch()`,
  `oklab()` and `oklch()` keep their space and lose their sugar: a percentage
  lightness becomes a number, a hue angle loses its unit. `color-mix()` drops
  `in oklab`, the space it can assume, and an sRGB mix resolves to the
  `color(srgb …)` a browser reports.

  One difference remains, recorded rather than approximated: a mix in a space
  other than sRGB stays unresolved, because matching Chrome's
  `oklab(0.539974 0.0962086 -0.0928316)` means reproducing its conversion to the
  sixth decimal, and a number that is nearly right is worse than a value that
  says it was not resolved.
- **Event handler content attributes.** `<button onclick="this.reset()">` and
  `el.setAttribute("onclick", …)` now do what they say: the attribute's value is
  a function *body* by specification, compiled with the element and the document
  in scope, so an unqualified `value` inside an `oninput` resolves against the
  input. Only the IDL half (`el.onclick = fn`) worked before, so a suite that
  wrote handlers as markup — Vue's, among others — dispatched into silence. The
  two halves share one slot the way a browser shares it: assigning the property
  does not write the attribute, changing the attribute takes the slot back, and
  removing it empties the slot. Text that does not compile is reported and
  leaves the handler `null`, as in a browser. This is the one place in the DOM
  where markup becomes code, and it lives in the window module for that reason.
  jsdom and happy-dom both answer this case wrongly, so the behaviour matrix now
  records a case where esdev is alone with Chrome.
- **`accessor x = 1` compiles.** The class auto-accessor is a private field and
  a getter/setter pair by definition, and that is what it becomes — on the
  prototype for an instance accessor, on the constructor for a `static` one,
  with the backing field per instance. V8 has not shipped the keyword (it
  belongs to the decorators proposal) and neither has the compiler this build
  uses, so a file carrying one died in the engine on `Unexpected identifier`,
  naming nothing: Lit's 4,000-line reactive-element suite could not be loaded
  over one use of it. A plain `.js` file is still returned byte for byte unless
  it really has one — the word in a comment triggers a parse and nothing else.
- **Decorators are refused by name.** A stage-3 proposal the engine has not
  shipped, and the compiler lowers only TypeScript's older, experimental form,
  which is a different language feature. Rather than a syntax error from the
  engine, the refusal says so and says what to write instead:
  `customElements.define(name, Class)` for `@customElement`, a static
  `properties` or `observedAttributes` for `@property`.
- **Named access on the window.** `window.someId` is the element with that id,
  and a `form` answers to its `name` too. It sits behind the window in the
  prototype chain, as in a browser, so a real window property is never shadowed
  by an id and `Object.hasOwn(window, "someId")` stays false — and it answers
  from the document rather than from a map that would have to be kept in step
  with it. Two elements sharing an id answer with a collection of them.
- **Customized built-ins.** `customElements.define(name, Class, { extends:
  "button" })` recorded nothing and `createElement("button", { is: name })`
  dropped the option, so the constructor never ran — a silent no-upgrade, not an
  error. Now: the is value is what an element was *created* as, carried by
  `createElement`/`createElementNS`, by the parser from the `is` attribute, by
  `cloneNode`, and printed by the serializer when no attribute carries it (a
  browser round-trips one that way). `new MyButton()` constructs a `button`, not
  a `my-button`. Setting `is` after creation customizes nothing, as in a
  browser, and `:defined` waits for the upgrade. `extends` is refused for a
  custom name or a name no HTML element has — including the legacy ones this DOM
  deliberately does not know, such as `marquee`.
- **Every SVG element has its own interface.** `<g>` was a bare `SVGElement`;
  Chrome says `SVGGElement`, and a renderer that branches on the interface reads
  the difference. 59 element names now map to their own class over the shared
  bases — `SVGGraphicsElement`, `SVGGeometryElement`, `SVGTextContentElement`,
  `SVGTextPositioningElement`, `SVGGradientElement`,
  `SVGComponentTransferFunctionElement`, `SVGAnimationElement` — each exposed as
  a global, with the table taken element by element from a headless Chrome run.
  Lookup is by exact local name, so `createElementNS(svg, "CIRCLE")` keeps the
  base interface, as in a browser.
- **JSX compiles the way the project says, and no other way.** An `esdev.json`
  `jsx` section says where the element function comes from — `importSource` for
  a package the compiler imports it from, or `factory` (with `fragment`) for one
  the module already has — and every command that compiles JSX reads it:
  `esdev test`, `esdev build`, `esdev start`. There is no mode to name: the key
  that is there says which, so React's `"classic"`/`"automatic"` vocabulary is
  not carried into a runtime that has no framework of its own. `"runtime"` is
  refused by name, answered with the two keys that exist.

  A file with JSX in it and nothing said about it anywhere is refused, naming
  both keys and both pragmas. A default would be a framework chosen for the
  project by its build tool, and a wrong one compiles silently: Preact elements
  built by `React.createElement`.

  A file overrides the project with the pragma comments it already carries:
  `@jsx`, `@jsxFrag`, `@jsxRuntime` and `@jsxImportSource` — in the bundler as
  well as the test runner. That is what makes a file borrowed from another
  project work unchanged, which is how this was found, porting Preact's own
  suite.

  A config may also carry only `jsx`, or only `test`, with no `targets` at all: a
  project that is tested and never bundled has something to configure too.
  `esdev build` in such a project says it names no targets instead of exiting
  successfully having built nothing. `start` still needs targets, because it
  builds and serves them.

- **The web-component surface is published.** Twenty-nine component probes and
  twenty-three behaviour cases run under Chrome, esdev, jsdom and happy-dom.
  esdev matches Chrome on every one; jsdom misses nine of the probes and
  happy-dom ten. The site's DOM testing page lists what is covered, and
  `docs/ESDEV-DOM.md` records scoped registries as the proposal-stage non-goal
  they are.

- **Web components, the second pass: namespaces, hosts, focus, paths and
  inertness.** `attributeChangedCallback` fires for a namespaced attribute and
  reports its local name and namespace. `attachShadow` refuses an element that
  cannot host a root — an `<input>` or an `<li>` — and accepts any custom
  element name. Focus inside a root is reported from both sides:
  `document.activeElement` is the host and `shadowRoot.activeElement` is the
  element. `composedPath()` is computed for the listener, so a closed root is
  not in the path something outside it sees. The ARIA mixin reflects:
  `element.role`, `element.ariaLabel` and the rest read and write their
  attributes and answer `null` when unset. A `slotchange` follows the `slot`
  attribute as well as the child list, and the slot a node left hears before the
  one it joined. A `<template>`'s content is inert, so a custom element written
  inside one is not `:defined` until the content is cloned into a tree.

- **Web components: the reactions, slots, registry and shadow styling that were
  missing.** `customElements.getName()`; a constructor can be defined under one
  name only, and a second `define` with it is a `NotSupportedError`; `new
  MyElement()` from script makes an element of the name the class was defined
  under; `node.assignedSlot`; a `slotchange` event, delivered once at the
  microtask checkpoint however many children moved; `formDisabledCallback`, from
  the element's own `disabled` and from an ancestor fieldset's; and a
  `clonable: true` shadow root is cloned with its host while one without it is
  not.

  Shadow styling works: `:host`, `:host(…)`, `:host-context(…)` and
  `::slotted(…)`, including `:host(.card) .inner` for something inside the root
  and `slot[name=x]::slotted(p)` for a node a named slot took in. `:host` styles
  a closed root's host too, and none of it leaks to the document.

  A `CustomElementRegistry` keeps its own definitions, so a second one no longer
  writes into the document's — which is what a scoped registry, still a
  proposal, would need to be separate from. Its definitions upgrade nothing.

- **`document.createEvent()`, for the modern interface names.** `"Event"`,
  `"CustomEvent"`, `"MouseEvent"`, `"KeyboardEvent"`, `"UIEvent"`, `"FocusEvent"`
  and the rest of the interfaces this DOM has. The returned event is
  uninitialized until `initEvent`, so dispatching it before that is the
  `InvalidStateError` the specification asks for. The HTML4 aliases —
  `"HTMLEvents"`, `"UIEvents"`, `"MouseEvents"` — are refused by name with the
  constructor to use instead, which is a deliberate difference from a browser
  and is recorded as one in the parity document.
- **`document.createNodeIterator()`**, a real NodeIterator rather than a
  TreeWalker wearing its name: the position is between nodes, so going forward
  and then back lands on the same node, `referenceNode` and
  `pointerBeforeReferenceNode` say where it is, and `FILTER_REJECT` only skips —
  a NodeIterator has no reject. A sanitiser that walks a tree is the common
  consumer, and this is what it calls.
- **`implementation.createDocument()`** for a namespaced document with an
  optional root element and doctype. No XML parsing is involved; building a
  document to compare namespaces in is what it is for.
- **Every document is a whole document.** `createRange`, `styleSheets` and
  `adoptedStyleSheets` were installed on the realm's own document, so one from
  `DOMParser` or `createHTMLDocument` had no `createRange` at all. They are on
  the prototype now.
- `esdev init` starts a bare project or adopts an existing directory. An
  empty directory gets the bare minimal setup — a greeting server in JS or
  TS, built and run by esdev — asked by name, language and package manager.
  A directory with a project in it gets the one file it is missing: a
  working `esdev.json` with the detected entry, plus its types installed. An
  existing `esdev.json` is never overwritten, and each flow refuses the
  other's flags by name.
- `esdev check` typechecks the project with its own TypeScript: the
  project's package manager (found the way `--install-types` finds it) runs
  `tsc --noEmit`, with output and exit code handed back unchanged. Anything
  past `check` is `tsc`'s own. Missing dependencies fail with the install
  rather than fetching behind the toolchain's back.
- `esdev test` accepts the permission flags (`--deny-all`, `--deny-<name>`,
  `--allow-<name>[=<list>]`) to rehearse the production grant: each test file
  runs under the named capabilities, so a path the suite covers meets its
  deployment's grants before deployment. Forwarded to every child, resolved
  for `--isolation=none`, and refused up front when the combination cannot
  exist. Flags only, like the other per-run test options.
- `esdev start` writes development builds into a dev directory (`.dev` by
  default, `devdir` under `"start"` to name another) instead of into the
  deploy outputs, so a save never overwrites what `esdev build` wrote. Every
  target output is mirrored underneath it (`dist/server.js` is rebuilt as
  `.dev/dist/server.js`); the loop runs and serves those builds, and the
  watcher ignores the directory. The name refuses anything that would overlap
   a target's `out`/`outdir`, escape the project, or be the project root.
- **The DOM's parity with Chrome is published and gated.**
  `docs/ESDEV-DOM-PARITY.md` and the site's DOM parity page are generated from
  two recorded baselines: a behaviour matrix of 46 cases and a surface probe of
  192 features, both run under headless Chrome, esdev, jsdom and happy-dom with
  Chrome as the oracle. `tsr test:dom-surface` gates the probe against drift the
  way `tsr test:dom-matrix` already gates the matrix, `tsr docs:parity`
  regenerates the documents, and `tsr ci` checks they are current — from the
  baselines alone, so it needs no browser. A difference from Chrome with no
  recorded reason fails generation, which is what keeps the boundary from
  quietly moving.

- **Geometry answers zero instead of throwing, and rendering is knowable.**
  `getBoundingClientRect`, `getClientRects`, `offsetWidth`/`offsetHeight`/
  `offsetTop`/`offsetLeft`, `clientWidth`/`clientHeight`/`clientTop`/
  `clientLeft`, `scrollWidth`/`scrollHeight`, `scrollTop`/`scrollLeft`,
  `scrollIntoView`, `scroll`/`scrollTo`/`scrollBy` and the window's
  `scrollX`/`scrollY` exist and are zero or inert, so feature-detecting code
  runs instead of exploding — which is what `docs/ESDEV-DOM.md` has said all
  along. `DOMRect` and `DOMRectReadOnly` are exposed. Two members are real
  rather than stubbed, because they are algorithms over the tree and the
  cascade rather than measurements: `checkVisibility()` and `offsetParent`.

- **Stylesheets and the CSS cascade in `esdev test --dom`.** A `<style>`
  element has a real `sheet`, `document.styleSheets` lists them, `CSSStyleSheet`
  is constructable with `replaceSync`/`insertRule`/`deleteRule`, and
  `adoptedStyleSheets` works on a document and on a shadow root — whose sheets
  style what is inside it and nothing outside. Stylesheets are parsed by the
  build pipeline's own CSS parser, so a stylesheet means the same thing to
  `esdev build` and to `esdev test --dom`.

  `getComputedStyle` now resolves a **specified** value through the whole
  cascade: origin and importance (including that an important `style` attribute
  outranks an important author rule), specificity with the logical
  pseudo-classes counted as the specification says, source order, inheritance,
  custom properties, and the keyword initial values. A small user-agent sheet
  supplies `display`, `font-weight` and the other defaults a test asks about, so
  `getComputedStyle(div).display` is `block` and a `<span>`'s is `inline`. CSS
  nesting is flattened to `:is(parent)` selectors when a sheet is parsed.

  `@media` is evaluated against a declared viewport — `window.innerWidth` and
  `innerHeight` start at 1024×768 and are assignable — and `matchMedia` answers
  from the same state instead of always saying `false`. `@supports` is answered
  by what this DOM can parse. `CSS.supports` and `CSS.escape` exist.

  Still no used values: a length is what was written, so
  `getComputedStyle(h1).fontSize` is `2em` where a browser says `32px`. An
  element outside the tree has no computed style at all, as in a browser, and a
  pseudo-element rule is not applied to the element. `docs/ESDEV-DOM.md` states
  the boundary in full.
- **The pseudo-classes a real stylesheet is full of, in `esdev test --dom`.**
  `:hover`, `:active`, `:visited`, `:focus-visible` and their kind parse and
  match nothing — the same answer a browser gives when nothing is being hovered
  — instead of being a `SyntaxError` that no stylesheet could survive.
  `:any-link`, `:target`, `:focus-within`, `:valid`, `:invalid` (including a
  form-associated custom element's), `:indeterminate`, `:placeholder-shown`,
  `:read-only`, `:read-write`, `:default` and `:open` are computed from the tree
  and from control state. `location`'s parts (`hash`, `search`, `pathname`,
  `host`, …) are assignable, which is what `:target` needs and what a router
  does anyway.
- **The table element family in `esdev test --dom`:**
  `HTMLTableSectionElement`, `HTMLTableRowElement`, `HTMLTableCellElement`,
  `HTMLTableCaptionElement` and `HTMLTableColElement`, with `table.rows`,
  `table.tBodies`, `caption`, `tHead`, `tFoot`, `section.rows`, `row.cells`,
  `row.rowIndex`, `row.sectionRowIndex` and `cell.cellIndex`. `rows` is in the
  specification's order rather than tree order, so a `<tfoot>` written before
  the bodies still comes last.
- **The strict parser accepts the tags HTML allows to be omitted** in `esdev
  test --dom`: `</li>`, `</p>`, `</td>`, `</option>`, `</tr>`, the table
  section and ruby end tags, and an implied `<tbody>` before a `<tr>` that sits
  directly in a `<table>` — which is what every browser builds, and what a
  hydration fixture is compared against. Fragment parsing takes its context
  element into account, so `table.innerHTML = '<tr>…'` produces the same
  `<tbody>` while `tbody.innerHTML = '<tr>…'` does not. These are not repairs:
  broken markup is refused exactly as before — an unclosed `<i>`, misnested
  formatting, a truncated `<div>` — and a `<td>` outside a `<tr>` is now
  refused by name rather than quietly kept where no browser would put it.
- **`ElementInternals`, form-associated custom elements and `CustomStateSet` in
  `esdev test --dom`.** `attachInternals()` hands a defined custom element its
  own private surface — and only once, and only to a custom element. A class
  with `static formAssociated = true` is a control: it appears in
  `form.elements`, contributes whatever `setFormValue` last gave it to
  `FormData` under its own name, is found by a wrapping `<label>`, takes a
  `formResetCallback` when the form resets, and decides its own validity
  through `setValidity`, which the form's `checkValidity` honours.
  `internals.shadowRoot` reaches a closed root, where `element.shadowRoot`
  correctly does not. States added to `internals.states` are matched by
  `:state()`.

- **`:defined` and `:nth-child(An+B of S)` in `esdev test --dom`,** both of
  which used to be a `SyntaxError`. `:defined` answers for the element in front
  of it: a built-in is defined, a custom element is not until its definition
  lands, and `:not(:defined)` finds what is still waiting — which is how a test
  asserts on upgrade order at all. The `of` form counts only the siblings
  matching its selector list, and requires the element to be one of them;
  `nth-of-type` still refuses an `of` list, as the specification says.

- **The remaining exposed interfaces: `AbstractRange`, `StaticRange`,
  `SVGSVGElement`, `WheelEvent`, `DragEvent`, `ClipboardEvent`, and
  `document.defaultView`.** A range's boundary points are readonly now, as Web
  IDL says, and moved only by the tree adjustments that are meant to move them;
  a `StaticRange` records four values and never follows the tree afterwards,
  which is the whole difference between the two. `<svg>` is an `SVGSVGElement`,
  by `createElementNS` and by the parser. `document.defaultView` is the window
  for the test realm's document and `null` for one built by `DOMParser` or
  `createHTMLDocument`, as in a browser. `TouchEvent` stays out: `PointerEvent`
  is the modern path and is already here.

- **`DOMParser` builds whole documents in `esdev test --dom`,** `text/html`
  only: the strict parser's document path is wired through an op now, so a
  doctype is accepted where it is legal and nowhere else. A source that supplies
  its own `html`, `head` or `body` keeps them; a bare one gets them
  synthesized, with the head-only elements going to the head. The result is an
  isolated document with its own `head`, `body`, `title` and `getElementById`.
  An XML type is refused by name — XML is outside this DOM's scope — and any
  other type is a `TypeError`. A `Document` also has the ParentNode members it
  was missing: `children`, `firstElementChild`, `lastElementChild` and
  `childElementCount`.

- **Adjacent insertion, `setHTMLUnsafe` and `getHTML` in `esdev test --dom`.**
  `insertAdjacentHTML`, `insertAdjacentElement` and `insertAdjacentText` insert
  at all four positions, parsing `beforebegin`/`afterend` markup in the parent's
  context and refusing a sibling insertion with no element parent
  (`NoModificationAllowedError`) or an unknown position (`SyntaxError`).
  `setHTMLUnsafe` attaches declarative shadow roots — `<template
  shadowrootmode>`, nested, with `shadowrootdelegatesfocus`,
  `shadowrootclonable`, `shadowrootserializable` and
  `shadowrootslotassignment` — while `innerHTML` still leaves the template
  inert, as the specification requires of each. `getHTML` serializes a shadow
  root back to a template when `serializableShadowRoots` is set and the root is
  serializable, or when the root is named in `shadowRoots`. A shadow root now
  reports `clonable`, `serializable` and `slotAssignment`, and a
  manual-assignment root holds only the host children given to `slot.assign()`.

- **The node interfaces and comparison algorithms `esdev test --dom` was
  missing.** `isEqualNode` compares two trees by kind, name, attributes and
  children rather than by identity; `compareDocumentPosition` reports tree order
  against the common ancestor, with the `DOCUMENT_POSITION_*` constants;
  `normalize` merges adjacent text nodes and drops empty ones; `isSameNode` is
  there for completeness. `CharacterData`, `DocumentType`,
  `ProcessingInstruction`, `CDATASection`, `DOMImplementation` and `DOMStringMap`
  are exposed, so `instanceof` against them means something. The document now
  has a `<!doctype html>` node and answers `document.doctype`, holds at most one
  and only before the document element, and `document.implementation` provides
  `createDocumentType`, `createHTMLDocument` and `hasFeature`.
  `createProcessingInstruction` validates its target; `createCDATASection`
  refuses, as it must in an HTML document. `document.title` reads and writes the
  first `title` element, creating one in the head when there is none.

### Changed
- Record the strict parser's treatment of unclosed custom elements as the
  decision it is (`docs/DECISIONS.md` D93). `<my-widget><my-widget>` is refused,
  where a browser nests and auto-closes — the most common way a ported fixture
  meets the strictness. Auto-closing hyphenated names only, and browser-style
  recovery generally, were both weighed and rejected; the DOM docs and the site
  now say so, so a port that hits it knows it is a fixture to fix.
- Bump `oxc` 0.144 → 0.146, the newest release the pinned toolchain builds:
  0.147 and later require rustc 1.96. Nothing in the compiler's behaviour
  changed, and neither auto-accessors nor standard decorators are lowered
  upstream yet — checked through 0.151, where the `AccessorProperty` arm is
  still `// TODO: Not sure what we should do here` and `DecoratorOptions` still
  carries only `legacy`.
- Document direct CSS-entry builds, import and asset handling, minification,
  and stable library stylesheet exports in the build guides.

### Fixed
- **`relatedTarget` is retargeted, and the targets are wiped after a dispatch.**
  A node inside a closed shadow tree was handed to listeners outside it, and an
  event whose target and related target are the same node after retargeting was
  dispatched at all — a browser returns early and runs nothing. Both now behave
  as Chrome does, on all seven shapes probed: the related target climbs to the
  host of any tree the listener cannot see, and when either target is in a shadow
  tree both are set to null once the dispatch is over.
- **Setting an attribute adopts it.** `element.attributes.setNamedItem(attr)`
  left the attribute's `ownerDocument` pointing at the document it came from.
- **`event-global-extra.window.js` is out of scope**, and was failing as a
  harness error rather than saying so: its first line reaches for an iframe's
  `contentWindow`, so every case in it is about `window.event` across two
  globals. The scope filter also no longer skips a whole family for having
  "cross-document" in its name — `attributes-namednodemap-cross-document`
  needs no second realm, and its two subtests were the attribute-adoption bug
  above.
- **Removing the focused element fires nothing.** It fired `blur` and
  `focusout`, and a browser fires neither: the element that would receive the
  event has left the document. `document.activeElement` still returns to the
  body. Two upstream WPT subtests were failing on it, and one of ours asserted
  the old behaviour.
- **A value is checked against the property, from a table read out of Chrome.**
  The hand-written version of this knowledge was wrong twice — it thought `cx`
  took only a number, then that a bare `0` was a valid `transition-duration` —
  so it is no longer hand-written. `tsr gen:css-table` asks Chrome what each of
  the 436 properties accepts (number, length, percentage, time, angle,
  resolution, frequency, flex; and whether negatives are allowed) and what a
  bare `0` serializes as, and writes `crates/dev-cli/src/dom/css-table.js`;
  `tsr test:dom-matrix` re-asks and fails if the committed table has drifted.
  With it: `width: -5px` and `padding: -5px` are refused while `margin: -5px`
  and `letter-spacing: -5px` are kept, `transition-duration: 0` and `rotate: 0`
  are dropped as a browser drops them while `box-shadow: 0 0 2px red` is kept
  (a bare zero is a length, not a time or an angle), `aspect-ratio: 0`
  serializes as `0 / 1` and `background-position: 0` as `0px center`. Twenty-one
  of the twenty-two answers in the new matrix case are now identical to Chrome's,
  where happy-dom accepts every one of them and jsdom cannot run the case.
- Methods installed through a descriptor batch are **writable** as well as
  configurable, which Web IDL requires of an operation and a test needs to
  replace one (`el.focus = spy`). `document.activeElement` and
  `document.getSelection` moved from the instance to `Document.prototype`, where
  a browser has them, so a realm-wide stub can reach them.
- **A listener that throws is reported, not rethrown at the dispatcher.** The
  exception surfaced at whoever called `dispatchEvent` — or `click()` — and the
  remaining listeners never ran. The specification says to *report* it: it
  becomes an uncaught error on the global, through the runtime's own
  `reportError`, so an `addEventListener("error", …)` or `window.onerror`
  assertion sees it and the dispatch finishes. Inline handlers are covered the
  same way.
- **An interface member can be redefined.** Every property this DOM installed
  through a descriptor batch was non-configurable, so `vi.spyOn(input,
  "checked", "set")` — and any other stub — failed with `Cannot redefine
  property`. Web IDL makes interface members configurable and enumerable, and
  now so does this, across all twenty-nine batches in the tree, parser, window
  and select modules plus the handful defined one at a time. A symbol-keyed
  internal slot stays hidden and fixed, because it is this DOM's own bookkeeping
  rather than anything a browser exposes.
- **A control's value is filtered, never rewritten.** A `number` input holding
  `1.00` read back `1`, and `1e3` read back `1000`: the sanitizer was
  canonicalizing valid input, so a framework comparing what it wrote with what
  it read saw a change nobody made. It now only removes what is not a valid
  floating-point number. `range` is the specified exception and behaves like
  one — clamped to `min`/`max`, snapped to the nearest `step` (halfway rounds
  up), and defaulted to the midpoint when the value is no number at all, which
  is why an empty range reads `50`. `input.step` reflects, without which none of
  the snapping could be asked for.
- **`select.type`** answers `select-one` or `select-multiple`.
- **`input.size = 0` throws `IndexSizeError`** rather than clamping. A property
  "limited to only positive numbers" refuses zero after the `unsigned long`
  conversion — so `size = 4294967296` refuses too, since it wraps to zero — and
  a framework's warning path is written against that error.
- **An inline declaration answers for the properties its shorthands cover.**
  `el.style.border = "1px solid red"` left `borderTopWidth` and `borderBottom`
  empty: the cascade learned to expand shorthands, the declaration did not. A
  read now comes from the shorthand that covers it, in both directions —
  `borderTopWidth` is `1px`, `borderBottom` is `1px solid red`, `borderWidth` is
  `1px` — with the last declaration winning, as it does in the cascade. What was
  written is still what is stored, so `cssText` stays the `border: 1px solid
  red;` it was given. The one difference from a browser is enumeration:
  `style.length` and `style.item(0)` report the shorthand, where Chrome reports
  the seventeen longhands it expanded into.
- **A zero length serializes with its unit.** `style.width = 0` read back `0`;
  Chrome, and now this, say `0px` — component by component, so `margin: 0 1px`
  is `0px 1px`. Only where zero really is a length: `line-height`, `z-index`,
  `opacity`, `stroke-width`, `tab-size` and `scale` keep the bare `0`, and the
  SVG geometry properties (`cx`, `r`, `x`, …) take the unit, each checked
  against Chrome.
- **The runner's rejection handler is the handler of last resort.** A suite that
  listens for `unhandledrejection` itself and claims the event — which is how a
  framework's own error-handling tests are written — had its rejection taken by
  the runner first and its tests failed with the error they expected. The
  runner's listener is now re-armed before each case so it runs last, and it
  leaves an event another listener already claimed alone. Lit's exception suite
  went from 6 failures to none.
- **`String(location)` is the URL.** `Location` had no stringifier, so it read
  `[object Object]`, and `form.name` did not reflect its attribute.
- **A definition is read once, at `define()`.** `observedAttributes` was read
  lazily on every attribute write and never at definition time, so a class that
  finalizes itself in that getter — which is how Lit installs its accessors and
  its styles — was never asked. After `define()`, a Lit element had no
  properties and no styles: `elementProperties` and `elementStyles` were both
  empty, which is most of Lit's reactivity. The definition now freezes what a
  browser freezes: the lifecycle callbacks and, only when there is an
  `attributeChangedCallback` to call, the observed-attribute list. Replacing a
  prototype method or the getter afterwards changes nothing, and a getter that
  throws throws out of `define` leaving the name free — each verified against
  Chrome.
- **Shorthands become longhands in the cascade.** `border: 2px solid blue` left
  `border-top-width` at `0px`, because nothing expanded it: a computed style has
  no shorthands in it, and a component test that sets one and reads a longhand
  is asking for the expansion. The families whose grammar is decidable from the
  tokens are expanded — the box edges, the border and outline families,
  `border-radius`, `flex`, `flex-flow`, `gap`, `overflow`, `place-*`, `font`,
  `background`, `columns`, `list-style`, `text-decoration`, the logical edge
  pairs and the grid line pairs — with a longhand written after a shorthand
  still winning, since both are in the cascade at longhand granularity. A
  shorthand written with `var()` is split after substitution, the way a pending
  substitution value is.

  The comma-separated families expand too, layer by layer, with the answers
  joined back the way a browser reports them — `transition: opacity 2s ease-in
  1s, color 3s` gives `transition-duration: 2s, 3s`. A time is the duration the
  first time it appears and the delay the second; `animation`'s keywords each
  claim the slot still at its default, so `animation: spin 2s linear 1s infinite
  alternate both running` fills all eight longhands while `animation: 3s spin`
  takes the defaults for the rest. `grid-template` reads its rows before the
  slash and its columns after, with area strings interleaved among the rows and
  requoted with double quotes. `mask` is read by what each token can be, its
  size ending where the sizes end, so `center / cover no-repeat` does not
  swallow the repeat. `offset` takes its anchor after the slash. A `url()` or
  `path()` argument is stored quoted, as a browser stores it.
- **Inheritance follows the flat tree.** A shadow root's child inherited from
  nothing, so a custom property declared on `:host` never reached the markup
  inside it and every themed component computed the initial value. A child now
  inherits from the host, and a slotted element from the slot it was assigned
  to rather than from where it was written.
- **A computed `font-weight` is a number.** `bold` reads `700` and `normal`
  reads `400`, as in a browser. `bolder` and `lighter` are relative to the
  parent's and stay as written.
- **A case's trailing promises settle before its cleanup runs.** The runner
  reached `afterEach` after a single microtask turn, so a suite that leaves
  `resolve().then(assert)` un-awaited — the shape browser-era tests are written
  in — ran its assertion against a torn-down fixture. It now crosses one task
  boundary between the case and its cleanup, which is the only way to know the
  microtask queue is empty, and the boundary goes through the `setTimeout` the
  runner captured at load, so a file that freezes the clock cannot freeze the
  runner. Preact's suspense suite reported this as an engine scheduling
  difference; it was the runner, and the suite now passes whole.
- **`setTimeout(fn, 0)` no longer costs a millisecond.** The driver parked on a
  zero-length sleep for a timer that was already due, and tokio's timer wheel
  charges a tick for it: a thousand of them took 1.2 seconds, against 34ms now
  that the driver yields and re-ticks instead. Every `await new Promise(r =>
  setTimeout(r, 0))` in a suite, a server or a benchmark was paying it.
- **`textarea.maxLength` and `textarea.minLength`** reflect, with `-1` for an
  absent attribute. `input` had them; `textarea` answered `undefined`.
- **A stray promise costs one test, not the file's report.** An unhandled
  rejection tore the process down where it surfaced, so a file of a hundred
  passing tests printed nothing at all — a suite reported zero results because
  one async case left a promise rejected. The rejection now fails the case that
  was running, the way a thrown error does, and one that surfaces between cases
  is reported as a case of its own. After the run it stays the runtime's to
  report, because swallowing it there would hide a real error — but even then,
  and for anything else that kills a run, the cases that already finished are
  printed before the failure.
- **`var()` is substituted when a value is computed.** `getComputedStyle(el).color`
  answered the literal `var(--brand)`; there was no `var()` handling in the
  cascade at all. Custom properties now substitute from the ones in effect on
  the same element, including a chain of them. A name with no value — missing,
  or caught in a cycle — takes the fallback after the comma; with no fallback
  the declaration is invalid at computed-value time, so the property falls to
  its inherited or initial value, as in a browser. A cyclic custom property
  computes to the empty string.
- **A value a property cannot take is dropped.** `CSS.supports("mask-position",
  "23")` said yes, and `el.style.width = "23"` kept it: any non-empty text was a
  value. Values are now checked by type — a number only where a number is
  allowed, and then only with a known unit, zero excepted — so a bare number is
  refused for the 400-odd properties that want a length, and kept for the
  forty-odd that take one — and, within those forty, a length or a percentage
  only where the property takes one, so `opacity: 2px` and `border-image-slice:
  2px` go the way `mask-position: 23` does. `CSS.supports`, the inline
  declaration and a stylesheet rule's kept declarations all answer from that one
  check, which is how a browser behaves in standards mode. It is a check of value types, not of
  each property's full grammar: a browser also knows that `width` takes no
  negative length, and this does not.
- **Every interface says its own name.** `Object.prototype.toString.call(node)`
  answered `[object Object]` for everything, because no prototype carried the
  `Symbol.toStringTag` Web IDL gives it — so a logger or a type guard could not
  tell a comment from a plain object. Every DOM interface now carries its name,
  as does `window`. With it: the realm's document, a `DOMParser` text/html parse
  and `createHTMLDocument()` are `HTMLDocument` rather than `Document`, matching
  Chrome (`new Document()` and an XML `createDocument()` stay plain), and
  `IntersectionObserver` and `ResizeObserver` are two interfaces rather than one
  class under two names — `new ResizeObserver()` was an `IntersectionObserver`.
- **`Event.cancelBubble`.** Legacy, and still specified: it is the
  stop-propagation flag under an older name, returning `false` until
  `stopPropagation()` and settable to set it. A compatibility layer asking
  whether propagation was stopped — Preact's `isPropagationStopped()` — read
  `undefined`, which is not `false`.
- **One mutation is one observable operation.** `node.remove()` was implemented
  as `parentNode.removeChild(node)`, so a suite spying on `removeChild` — which
  is how a renderer's tests assert what a diff did — saw an operation nobody
  performed: Preact's keyed-diff suite logged `remove()` *and* `removeChild()`
  for one call, and six of its cases failed on it. A patching library wrapping
  `removeChild` saw the same phantom.

  Browsers make no public DOM call from inside another one, so neither does this
  DOM any more. Every convenience and markup mutation now goes through the
  internal tree primitives instead of a prototype method a spy, an override or a
  zone-style patch could see: `remove()`, `replaceWith()`, `appendChild()`,
  `normalize()`, `cloneNode()`, `textContent`, `insertAdjacentElement/Text/HTML`,
  `innerHTML`, `outerHTML`, `setHTMLUnsafe()`, `adoptNode()`, `select.add()`,
  `select.remove()`, `select.length`, `document.title`,
  `DOMImplementation.createDocument()`/`createHTMLDocument()`, the Range content
  operations, declarative shadow-root attachment and parser tree construction.
  The four primitives — `appendChild`, `insertBefore`, `removeChild`,
  `replaceChild` — still report when they are the operation, and a unit test in
  each half of the DOM patches all four and asserts the log.

  A duplicate `Node.prototype.replaceChildren` that the parser installed over
  the tree's own — via `textContent` and `append()`, two more visible calls — is
  gone with it.
- **A declaration list knows which properties exist.** `style.nonsenseProp` read
  `""` and `"nonsense" in getComputedStyle(el)` was true, so feature detection
  against a declaration — which is how a library asks whether a property exists —
  always said yes. A declaration is the surface of the known properties, as in a
  browser: an unknown name reads `undefined`, a known one that nothing set reads
  `""`, and a custom property is always known. `@supports` and `CSS.supports`
  answer from the same list, which closes the documented divergence where
  `@supports (made-up-property: 1)` used to apply its rules.
- **`document.cookie` is a document-level string store.** Setting and reading
  back works, `Max-Age=0` and a past `Expires` delete, and `Path`/`Secure`/
  `Domain` are accepted and ignored because there is no origin to scope them to.
  No network is involved; a sanitiser testing `"cookie" in document` to catch DOM
  clobbering now gets the answer a browser gives.
- **Selector escapes are resolved.** `#id\.with\.dots`, `.foo\:bar` and
  `#\31 leading` were a `SyntaxError`, so an id or class containing a dot, colon
  or leading digit — which is what `CSS.escape` exists to produce — could not be
  queried at all. Identifiers resolve their escapes now, including hex escapes
  and the space that terminates one, in `querySelector`, `matches`, `closest`,
  selector lists, combinators and specificity. Non-ASCII name characters work
  too, so `.café` is a class.
- **A radio group holds one checked button however it was checked.** The
  exclusivity lived in `click()`, so `input.checked = true` on two radios in the
  same group left both checked and a form serialized `pick=yes&pick=no`. The
  invariant belongs to checkedness itself now. Unchecking is not exclusive, a
  different `name` is a different group, and a radio with no name is in no group
  — as in a browser.
- **HTML element and attribute names are case-insensitive, as the specification
  says.** `document.createElement("DIV")` made nothing — it threw — and
  `<DIV CLASS=a>` was a parse error, where both are conforming HTML for a `div`
  with a class. Both lowercase now; a namespaced name keeps its case, so
  `createElementNS(svg, "linearGradient")` and `viewBox` are untouched.
- **`new DocumentFragment()`, `new Text()` and `new Comment()` belong to a
  document.** They took one as an argument and got `undefined` from script, so
  the fragment had no `ownerDocument` and the first `appendChild` into a tree
  failed on adoption. They belong to the realm's document now, the way Web IDL
  says.
- **`element.focus` and `element.blur` are writable and configurable.** They were
  installed as bare values, so a test library replacing `focus` to record calls
  got a TypeError. Every Web IDL operation is writable; these are too.
- **A fragment and a shadow root answer `getElementById`.** NonElementParentNode
  is not only a document's; inside a shadow root it is the idiomatic call, and it
  threw.
- **`document.hasFocus()` answers true**, with `visibilityState` and `hidden`
  alongside it. A headless document is the focused one, and a suite that asks
  before dispatching key events was ending at the question.

- **A plugin that fails before it declares anything now says why.** The reason
  was printed from the plugin host's own thread while the build was already
  returning "the run that loads them ended before it declared any" and exiting,
  so which of the two you saw was a race — under load, the useful one lost. The
  thread hands the reason over instead, and the build reports it: `the project's
  plugins could not be loaded: … ./plugin.mjs has no default export`. This was
  a flaky test failing roughly one run in six, which is exactly what it looks
  like when a diagnostic races the process that should print it.
- Document `-V` in `esdev --help`, which printed the version all along like
  `-v` without ever being documented.
- Say `esdev --watch` is still watching after the program exits instead of
  going silent until the next save.
- Label `esdev start`'s update channel as what pages reconnect to on their
  own, so its WebSocket URL is not mistaken for the app to open.
- Warn in `--trace-permissions` that the report traces permissions, not
  scopes: the printed line grants every variable and every path, and the old
  footnote said so only for `--allow-read`. Narrowing examples included, so
  the deploy line is not mistaken for a narrow grant.
- Point at `otfw` from `esdev build` and `esdev start` in an OTF Web project
  instead of refusing with the missing `esdev.json`, which reads as a
  misconfiguration rather than a different toolchain in use. Recognised by
  what builds it — an `otfw.config.js`, or `package.json` scripts calling
  `otfw` — and left alone everywhere else, including `esdev test`, which the
  `library` template uses.
- Name both discovery conventions in the "no test files found" message, which
  still listed only `*.test.*` after `*.spec.*` discovery arrived. The message
  is derived from the suffix list now, so the two cannot drift apart again.


- Build a `.css` command-line entry as a bundled stylesheet instead of silently
  writing an empty JavaScript file; `--lib` now preserves source-relative CSS
  files at stable, exports-map-compatible paths. CSS minification also shortens
  safe hexadecimal colours and zero dimensions, collapses shorthand sides, and
  removes safely overridden adjacent declarations. `esdev build --help` now
  names the supported module and stylesheet entry types.
- **`template.content`, `input.validity` and `fieldset.elements` are the
  interfaces they claim to be.** `content` was an own data property of each
  template rather than a prototype accessor, so it was writable and invisible
  to anything reading the interface off the prototype. `validity` returned a
  fresh frozen record on every read, so `input.validity === input.validity` was
  false and `instanceof ValidityState` had nothing to be true of; it is now one
  `ValidityState` per control whose flags are computed when read, and
  `ValidityState` is exposed with no constructor, as Web IDL says. A fieldset
  had no `elements` at all — it now collects the listed controls it contains,
  live, which is a different question from the one a form's `elements` asks.
- **Events reach `window` in `esdev test --dom`.** The propagation path stopped
  at the document, so a `window.addEventListener` listener never ran and
  `composedPath()` was one entry short — outside-click handlers, global key
  handlers and delegated listeners silently did nothing. The window is now the
  event target it is meant to be: the global object itself, so
  `event.currentTarget === window` holds and the window is the last entry in
  the path. A `load` event dispatched at the document still stops there, as the
  HTML specification requires.
- Keep `AbortSignal` event dispatch in its original realm when `esdev test
  --dom` installs DOM event globals, including ordered propagation through
  `AbortSignal.any()` dependencies.
- Honor DOM `EventTarget` listener options in `esdev test --dom`, including
  passive listeners and signal validation; align constructed event state,
  `window.event`, and event dispatch cleanup with the DOM contract.
- Fail fast on `--inspect` when this build has no inspector compiled in, instead
  of printing `Debugger listening on …` and then erroring when the engine
  refuses to attach. The refusal is the engine's own sentence, shared rather
  than copied, so the two cannot drift apart.
- Refuse an `.html`/`.htm` file named as `esdev build <entry>` with where it
  belongs — an `esdev.json` target — instead of feeding the document to the
  module bundler, whose JSX parse error is three steps from the cause. The
  refusal happens before anything is staged, so no output directory is left
  behind.

## [0.8.0] - 2026-09-20

### Changed

- Document DOM-test isolation, strict modern-HTML parsing, browser-only
  boundaries, and the WPT audit policy in the site test guide.

### Added

- Add a JavaScript WPT DOM audit runner for the DOM, custom-elements, and
  Shadow DOM upstream suites.
- Add a 24-case esdev DOM behavior matrix that uses headless Chrome as the
  layout-free behavior oracle while reporting jsdom and happy-dom compatibility
  differences separately.
- Add esdev DOM element-child traversal accessors and `replaceChildren()`.
- Resolve esdev DOM form and submitter action properties against the in-memory
  location.
- Add esdev DOM `document.getElementById()` and indexed `NamedNodeMap` access.
- Add esdev DOM `Element.classList` token operations synchronized with `class`.
- Parse well-formed SVG foreign content in esdev DOM fragments, including SVG
  attribute casing and self-closing SVG elements.
- Add namespace-aware DOM attribute access, mutation, named-map lookup, and
  cloning through the `*AttributeNS` APIs.
- Add live `HTMLElement.dataset` data-attribute reflection with HTML property
  name conversion, enumeration, assignment, and deletion.
- Add non-reflecting `HTMLInputElement.indeterminate` state with a `false`
  default.
- Add inline event-handler dispatch for modern DOM compatibility tests.
- Add modern `document.createElementNS()` namespace identity and qualified-name support.
- Keep esdev DOM tree internals private so framework `_children` render bookkeeping
  does not break DOM collections.
- Begin esdev's DOM implementation with an in-tree strict modern-HTML parser.
  It parses explicit nesting, void elements, attributes, comments, templates,
  raw-text script/style elements and a constrained entity set, while rejecting
  malformed and browser-recovery-dependent input with byte-offset diagnostics.
- Add esdev's realm-local DOM tree core: linked nodes, mutation and adoption
  algorithms, document fragments, `Attr`/`NamedNodeMap`, cloning and text
  content. It remains internal until `esdev test --dom` installs it.
- Make esdev DOM `childNodes`, `children`, `getElementsByTagName` and
  `getElementsByClassName` live collections with indexed and named access.
- Add esdev DOM event dispatch with captured propagation paths, capture and
  bubble listeners, `once`, passive and abort-signal options, and the UI event
  constructor family. It remains internal until `esdev test --dom` installs it.
- Add the strict-parser bridge for esdev DOM: compact Rust parse records, JS
  decoding, context-aware fragment hooks, and `innerHTML`/`outerHTML`
  serialization. Operation registration remains part of the `--dom` phase.
- `esdev test --dom` now preloads a fresh, test-only DOM realm for each
  isolated test file. It exposes the current tree, event and strict
  `innerHTML` parser and serializer surface without making DOM globals
  available to ordinary `esdev` runs.
- Add esdev DOM's strict selector core: `querySelector`, `querySelectorAll`,
  `matches` and `closest`, with selector lists, type/ID/class and attribute
  selectors, and descendant/child/sibling combinators. Unsupported selector
  syntax raises `SyntaxError` rather than silently matching nothing.
- Add logical esdev DOM selector pseudo-classes: `:is()`, `:where()`, `:not()`,
  and relative `:has()` matching for descendant, child, and sibling selectors.
- Add structural esdev DOM selector pseudo-classes: root/empty, child and type
  positions, `:nth-*()` formulas, and focus-state matching.
- Add esdev DOM selector matching for form/link state and `:scope`.
- Add esdev DOM Range boundary points, text extraction, comparisons, and
  contextual fragment creation.
- Add esdev DOM Range insertion and deletion across text and node boundaries.
- Complete esdev DOM Range content operations with cloning, extraction,
  surrounding contents, and mutation-aware boundary adjustment.
- Add esdev DOM select, option, and textarea controls with form reset and
  live option/form collections.
- Add esdev DOM form ownership and `FormData(form)` serialization for text,
  checked checkboxes/radios, selects, and textareas.
- Add esdev DOM constraint validation and form `requestSubmit()` for common
  required, pattern, range, length, type, and custom-error constraints.
- Add esdev DOM fieldset and optgroup disabled inheritance for validation and
  form-data serialization.
- Add esdev DOM label/control association and form-scoped radio click behavior.
- Make esdev DOM form reset restore dirty input values and checked states from
  their default markup values.
- Add normalized number/date DOM input values with `valueAsNumber` and
  `valueAsDate`.
- Add esdev DOM form submission settings and validation-aware submit-button
  defaults without performing navigation.
- Add esdev DOM `input[type="submit"]` activation and reflected per-submitter
  form settings.
- Add esdev DOM button and input reset-control activation.
- Add esdev DOM's table-driven core HTML element reflection: common string,
  boolean and integer attributes, `HTMLElement` and input/button/form/label
  subclasses, and checkbox/radio/submit click defaults.
- Add esdev DOM's inline `CSSStyleDeclaration`: property and `cssText` writes
  stay synchronized with `style`, preserve `!important`, support custom
  properties and camel-case access, and reject malformed declarations.
- Add esdev DOM custom elements: `define`, `get`, `whenDefined` and `upgrade`,
  with existing-element upgrades plus connected, disconnected, adopted and
  observed-attribute reactions.
- Fix custom-element definition so it upgrades and connects only elements of
  the newly defined name, without replaying lifecycle callbacks on unrelated
  registered elements.
- Add esdev DOM's in-memory window surface: `location`/`history`, navigator,
  per-realm storage, timer-backed animation frames, inline-only
  `getComputedStyle`, and never-firing media, resize, and intersection stubs.
- Add layout-free esdev DOM focus tracking: `document.activeElement`, element
  `focus()`/`blur()`, focus events, and conservative native/tabindex focusability.
- Add esdev DOM `MutationObserver` support for child-list, attributes, and
  character data, including subtree, filtering, old-value, and microtask delivery.
- Benchmark the Elysia framework alongside Hono across Node, Bun, Deno and
  esrun (`bench/scripts/elysia.js`, new `rps_elysia` section in
  `bench/gen-bench-data.sh`). Elysia is measured on the esdev bundle every
  runtime serves, since a transitive dependency is CommonJS and esrun is
  ESM-only.
- Home page Benchmarks section below "Why ES-Runtime?", charting both
  frameworks' throughput and memory per runtime from the generated
  benchmark data.
- Dev-server startup benchmark (vite dev vs oj dev --bundle vs esdev start
  vs bun ./index.html on a generated 10,000-component React app,
  cold/warm/peak-RSS), published as `dev_server` and charted in a second tab
  of the home-page Benchmarks section.
- Production-build benchmark (same four tools, wall time plus output bytes),
  published as `build_time` and charted in a third tab. Memory is the peak
  RSS polled off the build child during the fastest rep.
- Postgres QPS benchmark (100 rows × 100 in flight, queries/sec plus peak
  RSS, across Node, Bun, Deno and esrun), published as `results_pg_qps` and
  charted in a fourth tab.
- Home page "Why ES-Runtime?" section links to the esrun vs Node.js · Bun ·
  Deno comparison page.
- `esdev create` scaffolds the OTF Web starter set (`spa`, `fullstack`,
  `docs`, `library`, embedded in the binary like the other templates) with
  its axes as flags: `--language=js|ts`, `--styling=css|tailwind` (spa,
  fullstack) and `--blog/--no-blog` (docs). The four choose behind an
  "OTF Web" group entry, and no template menu preselects — the template is
  chosen explicitly. Menus show proper names (`SPA`, `API`, `ReactJS`) while
  flags stay lowercase. `Esc` steps back to the previous question instead of
  cancelling the run, and `-y` takes every default without asking, even on
  a terminal. The library template's suite runs under `esdev test`
  instead of `bun test`.

### Added

- **The parity documents cover it all.** 224 surface features and 81 behaviour
  cases: esdev agrees with Chrome on 203 and matches on 79, against jsdom's 175
  and happy-dom's 176. `showPopover` and `dialog.showModal` have left the
  declined list.
- **`Element.moveBefore()`**, the state-preserving move: the node keeps what it
  was holding — a control's value, a `<details>` being open — because it is moved
  rather than removed and re-inserted. Its `disconnectedCallback` and
  `connectedCallback` still run, which is what Chrome does. It refuses a node
  that is not already in the tree, since that is an insertion and `insertBefore`
  is how you write one.
- **`Document.parseHTMLUnsafe()`**, which builds a whole document from markup and
  processes the declarative shadow roots in it. `ShadowRoot.parseHTMLUnsafe` is
  deliberately absent, as it is in a browser.
- **A dialog opens, closes and returns.** `show()`, `showModal()`, `close()`,
  `requestClose()`, `returnValue`, the `close` and `cancel` events, and `:modal`.
  The `close` event is fired from a queued task, so it has not happened yet when
  `close()` returns — which is observable, and is what a browser does. There is
  no top layer and no backdrop; what is implemented is the state.
- **The popover API**: `popover` reflection, `showPopover()`, `hidePopover()`,
  `togglePopover()`, `:popover-open`, and the `beforetoggle`/`toggle` events —
  the first synchronous and cancelable, the second queued, as in a browser.
  Showing an auto popover closes the other auto popovers. `CommandEvent` comes
  with it: a `<button command="show-popover" commandfor="id">` dispatches one at
  the element it names and then performs the command, including `show-modal`,
  `close` and `request-close` for a dialog.

### Fixed

- **An attribute name is ASCII-lowercased for an HTML element**, as the DOM
  specification requires: `setAttribute("tabIndex", 0)` sets `tabindex`, so
  `getAttribute("tabindex")` and the `tabIndex` property both see it, and
  `removeAttribute("contentEditable")` removes the attribute rather than leaving
  it behind. `getAttribute`, `hasAttribute`, `getAttributeNode` and
  `toggleAttribute` fold the name too. A namespaced element does not fold
  anything, because in SVG the case is the name — `viewBox` stays `viewBox`.
- **`document.textContent` is `null`, and assigning to it does nothing.**
  It was inherited from `Node`, so `document.textContent = ""` emptied the
  document — `documentElement` and all. A doctype answers `null` the same way.
- **Internal work no longer reads the public `attributes` accessor.** Setting,
  getting, removing, serializing, cloning and comparing all went through the IDL
  getter, so a test that spies on `Element.prototype.attributes` to assert that
  rendering does not read the DOM saw every internal operation. They read the
  element's own map now, as a browser's internals do: the spy counts zero.

- **Seven web-component answers that were wrong.** `adoptedCallback` fired even
  when `adoptNode` changed nothing, so a same-document adopt reported an adoption
  and a cross-document one reported two. `define()` swept document trees only, so
  a custom element inside a shadow root was never upgraded. `getHTML` looked at
  `element.shadowRoot`, which is null for a closed root, so
  `serializableShadowRoots` and a root named in `shadowRoots` — the two ways a
  *closed* root is meant to be serialized — dropped it. `form.reset()` left a
  form-associated custom element's submission value in place, so a reset form
  still submitted the old one. A custom element's own `disabled` attribute did
  not count toward its disabled state, so `formDisabledCallback` reported the
  wrong transition. And a constructor that threw propagated out of
  `document.createElement`, where the specification reports the exception and
  hands back an element that failed to upgrade — which is not `:defined`, and is
  not tried again.

- Restore structural esdev DOM selectors after the internal child iterator was
  renamed, and expose specialized HTML, SVG, and MathML element interfaces from
  `document.createElementNS()`.
- Add `HTMLDialogElement.open` boolean reflection so modern renderers serialize
  the `open` attribute with browser semantics.
- Make live DOM collections fully indexed properties so array-like consumers can
  copy hydrated child nodes.
- Bump `rustls` 0.23.42 → 0.23.45 (with `rustls-webpki` 0.103.15 and
  `aws-lc-rs` 1.18.1) to fix RUSTSEC-2026-0285 (TLS 1.3 handshake messages
  accepted across encryption-level boundaries). `cargo audit` and
  `cargo deny check` pass again.
- Drop the stale `Unicode-DFS-2016` allowance from `deny.toml`: `unicode-ident`
  is now `(MIT OR Apache-2.0) AND Unicode-3.0`, which was already allowed, so
  the entry matched nothing.
- `upgrade --help` (and `-h`) now prints usage instead of erroring, like every
  other subcommand the top-level help promises it for.
- `upgrade --dry-run` asks whether a newer release exists and changes nothing:
  the same listing as the upgrade, stopping at the comparison, naming the
  version to `upgrade` to (or that this platform has no build yet).
- `test --help` no longer claims every flag is also an `esdev.json` key:
  `--update-snapshots`, `--ci` and `--full-diff` are flags only, and the file
  refuses them as keys (only `setup`, `timeout`, `jobs`, `isolation` and
  `reporter` live under `"test"`).
- A `?raw`/`?url` import suffix no longer dies in the resolver naming a file
  that is really there: the `esdev:assets` pass refuses it by name, after
  every other plugin, and says what is importable instead.
- `tsr build:esdev` builds the release artifact with the V8 inspector compiled
  in, so `--inspect` works in it. Same switch a manual build uses
  (`ES_RUNTIME_INSPECTOR=1`), carried by the task so it can never leak into an
  `esrun` build. `esrun` is untouched and can never carry it (its build script
  still refuses).

## [0.7.0] - 2026-09-15

### Changed

- The snapshot guide documents file snapshots, property matchers, CI, pruning
  safeguards, and diff controls.

- Snapshot matcher placeholders are unquoted tokens, hinted keys carry their
  per-test counter, and Set/Map output is canonicalized by value.

- Error snapshots carry an `[error]` kind tag and include own error properties,
  including a non-enumerable `cause`.

- Snapshot creation now lists each written entry. Acceptance hints name the
  affected test file and are omitted in CI; UTF-8 control-byte files use the
  binary diagnostic rather than an unreadable text diff.

- Obsolete value and file snapshots are named when retained and are counted
  correctly before an unfiltered update removes them.

- Map and Set snapshots sort by their deterministic printed form, including
  object members, matching `assertEquals`' order-insensitive comparison.

- Snapshot format coverage now verifies typed values, cycles, error metadata,
  and text and binary file snapshots.

### Added

- **Versioned snapshots for `runtime:test`.**
  `expect(value).toMatchSnapshot(name?)` compares deterministic printed values
  with the test file's `__snapshots__/name.snap` file. Missing snapshots are
  created on a local run; `--ci` (or `CI`) requires them to be committed. `esdev test -u` /
  `--update-snapshots` explicitly creates and rewrites them; a mismatch reports
  a line-by-line unified diff.

- **File snapshots** use `expect(textOrBytes).toMatchFileSnapshot("name.ext")`.
  The name is confined to that test file's snapshot directory; text has a
  unified diff and bytes compare exactly.

- **Snapshot property matchers** mask volatile fields, for example
  `expect(user).toMatchSnapshot({ id: expect.any(Number) })`. Updating a
  complete, unfiltered file also removes entries whose tests no longer exist;
  filters, skipped, exclusive, failed, and unfinished runs never prune.

- **Snapshot diagnostics** truncate large text diffs by default; `--full-diff`
  prints every line; ordinary diffs keep three unchanged context lines around
  a change. Binary failures name sizes, the first different byte, and
  a short hexadecimal window. Text diffs make trailing whitespace, CRLF, and
  missing final newlines visible.

- **`esdev test --isolation=none`** runs selected files serially in one runtime,
  retaining their V8 and ES-module caches. It opts out of process isolation and
  therefore refuses file-scoped jobs, timeouts, and JSON reporting.

## [0.6.0] - 2026-09-01

### Added

- **`esdev test --setup=<path>`, `--timeout=<ms>` and `--reporter=json`**, each
  also an `esdev.json` key under `"test"` (with `jobs`). A flag beats the file.
  See the root [CHANGELOG.md](../../CHANGELOG.md).

- **`esdev.json` describes a library** — `"lib"`, `"format"`, `"types"` and
  `"dts-bundle"` as target keys, so `esdev build` publishes a package with its
  `assets` (the README and LICENSE) copied. A `--lib` build now copies them too;
  it never did.

- **Imports resolve the way `esdev build` resolves them.** `./util` finds
  `util.ts`, a directory finds its `index.*`, and `./util.js` finds the
  `util.ts` TypeScript tells you to spell that way.

  The two halves of this binary disagreed: `esdev build src/app.ts` bundled a
  source tree written for a build step without complaint, while `esdev
  src/app.ts` refused to run the same tree — and most published TypeScript is
  written that way. `esrun` is unchanged and still resolves only what the module
  spec says, so ship a build rather than the source. A miss reports the
  specifier the file wrote, not the last spelling tried.

- **`esdev test` discovers `*.spec.*` as well as `*.test.*`.** Both conventions
  are everywhere, and a runner that knows only one silently runs no tests in
  half the projects it is pointed at — which looks exactly like a suite that
  passes.

- **`runtime:test` gains `expect`, `mock` and `clock`.** See the root
  [CHANGELOG.md](../../CHANGELOG.md); the module is `esdev`'s, but the API is
  documented with the rest of the standard modules.

## [0.5.0] - 2026-08-19

### Added

- **`esdev.json` carries `plugins`.** A project that compiles something this
  toolchain does not know about — `.mdx`, Tailwind, another framework's
  components — could only be built by a *program* that called `build()` itself.
  `esdev build` and `esdev start` had nowhere to put a plugin, so a framework
  could not be a project's build; it had to be its own.

  ```json
  {
    "plugins": [
      "./plugins/mdx.js",
      { "module": "@otfw/compiler", "options": { "jsx": "automatic" } }
    ],
    "targets": {
      "server": { "entry": "src/server.ts", "out": "dist/server.js" },
      "browser": { "entry": "src/client.tsx", "outdir": "dist/client",
                   "platform": "browser", "plugins": ["./plugins/only-web.js"] }
    }
  }
  ```

  An entry is the module to import — a path in this project, or a package. The
  project's plugins apply to every target; a target's `plugins` are **added** to
  them rather than replacing them, so a project that compiles `.mdx` compiles it
  for the server bundle and the browser one. `export` names which export the
  plugin is, and `options` is what to call it with when that export is a
  factory.

  `options` is the one thing JSON cannot express on its own: `mdx({ … })` is a
  function application. So the file carries the argument and esdev makes the
  call — which is the whole of the difference from an executable config, and
  what keeps this file readable as *data*. `permissions` is still decidable
  without running anything, which was the reason the config was JSON to begin
  with.

  They load into an isolate of their own, started on the first build that needs
  one and held for the run. `esdev start` rebuilds on every save, and
  re-evaluating a plugin's module — and whatever it initialises: a compiler, a
  template cache, a Tailwind context — per keystroke would be a startup cost
  paid forty times a minute, and a plugin holding state across builds (every
  incremental compiler does) could not exist at all. The plugins run under
  `esdev`'s own grant, in the project directory, with the same `runtime:`
  namespace any other program gets.

  Their passes go into **one list with this toolchain's own**, so `order: "pre"`
  means before `esdev:css-modules` and not merely before the other plugins.

- **`runtime:build`: a `bundle` hook — what the build produced.** The sixth
  hook, and the one a plugin needed to work with the *result* of a build rather
  than only its inputs. It runs once, after the graph has been split into chunks
  and before any of it is written, with one entry per chunk (`fileName`, `name`,
  `isEntry`, `isDynamicEntry`, `facadeModuleId`, `moduleIds`, `imports`,
  `dynamicImports`) or asset.

  Route-level `modulepreload` is the case it exists for: which chunk an entry
  became, what went into it and what it imports do not exist until the split,
  and the split happens *after* `end`. That is why `end` is handed `null` and
  not the bundle — it fires when the module graph is finished, when there are no
  chunks yet.

  Read-only, and carrying no `code`. Rollup lets a plugin rewrite chunks in the
  equivalent hook, which is how one plugin comes to invalidate the source maps
  of every plugin after it; and the bytes are what `generate()` already returns,
  so copying every chunk into the isolate on each rebuild would be a cost paid
  by a hook that only wanted the shape.

- **A chunk says which module it is.** `facadeModuleId` — the entry a chunk was
  built for, or the module behind a dynamic import, and `null` for a shared
  chunk. Rollup and rolldown both report it and this did not, so code written
  against it read `undefined` and fell through to `find((c) => c.isEntry)` —
  which picks the wrong chunk the moment a build emits a worker, since an
  emitted worker chunk is an entry too.

- **A plugin can declare what the *compiler* has to do for it.** Not a hook: a
  hook is handed a module's source and hands source back, and that is enough for
  almost everything — but the JSX pass runs inside the bundler, where a plugin
  cannot reach.

  ```js
  export default {
    name: "react-refresh",
    jsx: { refresh: true },
    transform: { filter: { id: /\.[jt]sx$/ }, handler },
  };
  ```

  `jsx.refresh` asks for a registration per component and a signature per
  hook-using function — what a component-refresh scheme matches components up by
  so an edit re-renders in place instead of remounting. Finding those needs the
  syntax tree the compiler already has; the per-module half the plugin writes
  itself. Honoured only in a hot dev build of a target that named a `refresh`
  scheme, which is a safety property rather than a policy: the calls inserted
  reach globals that only a hot loop installs.

- **`runtime:test`: `beforeAll`, `afterAll`, `beforeEach`, `afterEach`.** Each
  may be registered more than once and all of them run, in registration order —
  a helper module and the test file both have a right to a `beforeEach`.
  `afterEach` runs after a test that failed, because it is cleanup; a
  `beforeAll` that throws fails every test in the file rather than letting them
  run against a fixture that was never built.

  ```js
  let db;
  beforeEach(async () => { db = await open(":memory:"); });
  afterEach(() => db.close());
  ```

- **A build error says where it happened.** `generate()` and `write()` throw a
  `BuildError` whose `errors` is **every** diagnostic of the batch, each with
  `{ message, id, plugin, kind, line, column, frame }` — line 1-based, column
  0-based in UTF-16 code units, which is what an editor counts in, and `frame`
  the offending line with the span underlined.

  ```js
  catch (err) {
    for (const e of err.errors) {
      overlay.show(`${e.id}:${e.line}:${e.column}`, e.frame ?? e.message);
    }
  }
  ```

  A failure used to be a string — the module id, a colon and *"Unexpected
  token"* — which is enough to open the right file and nothing more: an editor
  overlay could name the file and then had to stop. The bundler computed the
  rest all along for its own terminal output. `esdev build` prints the frame
  too, in place of the one-line summary.

- **`ctx.type` on `transform`** — what the module *is now*, which is not always
  what its extension says, since a pass ordered `pre` may already have changed
  it. It is how a pass declines work somebody else has done.

### Changed

- **Hot reloading is generic, and React moved out into a plugin.** **Breaking**
  for a project that set `"refresh": "react"` and did not create its
  `esdev.json` with a current `esdev create`.

  `esdev` implemented one framework's refresh scheme and knew its name, so
  `"react"` was both the only value `refresh` would take and the only thing that
  could implement it. Every other framework took a full page reload on each
  edit — not because the mechanism was missing (`import.meta.hot` is the same
  for everyone) but because there was nothing generic to hook into.

  What `esdev` provides now is the generic half, the same for everyone:
  `import.meta.hot` and the update channel; `ctx.refresh`, the scheme the target
  named, handed to its plugins and present only while the loop is running that
  target hot; and the compiler's component registrations, on request
  (`jsx: { refresh: true }`, above).

  Gone from the binary: the React Fast Refresh pass, the built-in scheme name,
  and the `== "react"` comparison that selected either. The pass is now
  `plugins/react-refresh.mjs`, written out with the `react` template and named
  by its `esdev.json`. React has no privileges left — delete that entry and the
  template loses Fast Refresh exactly as any other framework would.

  **To migrate:** add the plugin to the target that names the scheme.

  ```json
  "web": { "entry": "index.html", "outdir": "dist",
           "refresh": "react", "plugins": ["./plugins/react-refresh.mjs"] }
  ```

  A `refresh` on a target with **no plugins** is now refused, since nothing
  could implement it — and a `refresh` that silently did nothing is a project
  whose components stop keeping their state one day, with the reason sitting
  unread in a config file.

- **Tests run one at a time.** **Breaking** for a suite that relied on its
  async cases overlapping.

  `test()` used to call the function where it was written, so every async case
  in a file ran at once. Two tests sharing a database, a temp directory, a port
  or a module global interleave under that, and the failure is a flake nobody
  can reproduce — and a `beforeEach` cannot exist at all, because there is no
  "before": the next test has already started. Suites were writing a couple of
  hundred lines of scheduler to get around it.

  Registration and execution are now separate: `test()` appends to a queue, and
  the queue drains one case at a time, in the order the file wrote them, with
  the lifecycle hooks around each.

  The host is told about a case when it is **registered** rather than when it
  starts, so the report stays complete: a case that never got a turn because an
  earlier one hung is reported as *"the test never started — a test before it
  never finished"*, separately from the one that is actually stuck.

### Fixed

- **A filter regex that will not compile is refused, not ignored.** `\0` is
  rollup's virtual-module prefix, so `/\0virtual/` is the first filter every
  ported plugin writes — and Rust's `regex`, which matches filters on the host
  side, has no `\0` escape. A pattern that failed to compile became one that
  admitted *everything*, so a `load` hook scoped to virtual ids claimed the real
  entry module and replaced its contents.

  `\0` and `\/` are translated now, and whatever is left that will not compile —
  a backreference, a lookaround — is refused at the declaration, naming the
  pattern and why, rather than silently matching the whole graph. A pattern that
  is neither a string nor a `RegExp` is refused for the same reason instead of
  being dropped from the list.

- **`order: "pre"` claims a file type ahead of a built-in pass.** Putting a
  project's plugins in one list with `esdev`'s own was necessary and not
  sufficient: `esdev:css-modules` filters on the module *id*, which is still
  `.css` after a `pre` plugin has turned the stylesheet into JavaScript, and it
  re-reads the file off disk rather than transforming the code it was handed
  (deliberately — an `@import` chain is a set of files, not one string). A
  Tailwind-style plugin's work was read, discarded, and the build failed with
  *"imports tailwindcss, which is not there"*.

  A transform now knows what the module *is* (`ctx.type`), and the CSS Modules
  pass steps aside when it is no longer CSS.

## [0.4.0] - 2026-08-18

### Added

- **`esdev upgrade`** replaces this binary with the newest `esdev` release for
  your platform — the same command `esrun upgrade` has always been, now shared
  between the two rather than living in one of them.

  `install.sh` places both binaries and has since `esdev` shipped, so the
  binary a developer runs all day was the one they could not update from the
  tool itself. Each side resolves *its own* release: the two are tagged
  separately (`esrun@0.25.0`, `esdev@0.3.0`), and asking GitHub for the latest
  release would answer with whichever was published most recently — which is
  how an `esdev` upgrade would otherwise download `esrun`'s archive.

### Fixed

- **An installed program can find its dependencies.** Running a file inside
  `node_modules` — `esdev node_modules/@acme/cli/src/cli.js`, the entry point of
  any installed CLI — stopped the project-root detection at the *package's* own
  `package.json`, so the hoisted dependency beside it was unreachable and no
  npm-installed program could run.

  The root is now the working directory itself rather than one derived from the
  entry file, here and in `esrun` alike; `--watch` watches that same directory.
  Running a program from somewhere else — or in a filesystem root, or in your
  home directory — is refused rather than silently rooted somewhere surprising.
  See the root [CHANGELOG.md](../../CHANGELOG.md) (DECISIONS D79).

- **`--install-types` reads `"packageManager"` before it looks for a
  lockfile.** Detection was lockfile-only, so a project that declares its
  manager — the corepack field, which modern toolchains write and which is
  there *before* anything has been installed — was installed with npm anyway,
  leaving a `package-lock.json` in a bun project.

  The order is now the declaration, then the lockfile, then whatever manager is
  actually on the machine, and npm last. "npm is always there" is the
  assumption that produces `npm: command not found` in a container that ships
  only bun. A declared manager that is not installed is still the answer: it
  prints the line to run rather than quietly using a different one, since
  installing with the wrong manager is what leaves the wrong lockfile. A field
  naming something unrecognised falls through to the lockfile rather than
  failing.

  `esdev create --install` is deliberately unchanged: it asks, and away from a
  terminal it installs nothing (D70).

- **A failed build no longer leaves half a deployment.** `esdev build` wrote
  straight into `dist`, and a whole-project build emptied `dist` first — so a
  build that failed halfway both destroyed the deployment that was working and
  left the fragments of the one that did not. The react static template shows
  it exactly: with no `node_modules`, the browser assets, the `index.html` and
  the prerender bundle are all written, and then the prerender step exits
  non-zero. What is left is a site whose pages were never rendered, and in CI
  it is what gets uploaded.

  The build now runs in a staging directory beside the project and moves its
  output into place only once every target and every `"then": "run"` step has
  succeeded. A failure removes the staging directory and says what it did not
  do — a `dist` that was left alone looks exactly like one that was rebuilt.

  A whole-project build still *replaces* each `outdir`, so nothing stale
  survives; that is the old up-front emptying, moved to the end where a failed
  build cannot benefit from it. `--target=`, a single entry and an `out` file
  are overlaid instead, leaving whatever else is in the directory alone.
  `esdev start` is unchanged: the dev loop writes in place, because it rebuilds
  into a directory a running page is being served from and fetches its hot
  updates out of it. See DECISIONS D78.

- **`esdev test --help` documented an API that no longer exists.** It said a
  test file "arrives with the globals already defined" and listed `test`,
  `assert`, `assertEquals`, `assertThrows` and `assertRejects`. Those became
  imports from `runtime:test` in 0.2.0, so a file written from the help failed
  on its first line with `ReferenceError: test is not defined`.

  The help now shows the import, says outright that nothing is ambient, and
  links the reference and the guide. A test writes the file the help shows and
  runs it, so the claim cannot go stale again in silence.

- **The same five declarations were copied into every template's
  `src/esdev-env.d.ts`**, where they were worse than stale: `tsc` accepted a
  file the runner rejects. Deleted — `@opentf/esrun-types` has declared
  `runtime:test` since it shipped, and every template already depends on it.

### Changed

- **`esdev start` refuses the run flags it was dropping.** `--timeout`,
  `--max-heap`, `--env-file`, `--env-override` and `--import-policy` were
  accepted and then ignored: `start` does not run your program, it runs a
  build's output as a child process under `esdev.json`'s `permissions`. Each
  now fails with where it belongs instead. `--shutdown-grace` is unchanged —
  it is the one that applies, bounding the drain on a restart.

- **`--help` is a map, not a manual.** `esdev --help` was 118 lines and its four
  subcommands another 328 between them — the port-selection rule, the reload
  channel, the `esdev.json` target keys, the case for `--dts-bundle`. All of it
  is on the site, where it is one copy and can be corrected without shipping a
  binary, so each `--help` keeps the grammar, the flags and the shape of the
  command, and ends with the URL that has the rest.

  | | before | after |
  | --- | --- | --- |
  | `esdev --help` | 118 | 60 |
  | `esdev create --help` | 60 | 34 |
  | `esdev start --help` | 80 | 29 |
  | `esdev build --help` | 156 | 55 |
  | `esdev test --help` | 32 | 26 |


- **A template is a scaffold, not a demo.** Every template shipped an
  application inside it — a blog with three posts and a dynamic route, a task
  manager with a store and hand-written validation, an item list with add and
  remove, a `Result` type and a `retry` with backoff — and all of it had to be
  read and deleted before the project could become the one it was created for.

  What `esdev create` writes now is a project that runs and **one page**: its
  name, a line saying what it was built with and who it comes from, the file to
  edit, and three links. The `api` template answers the same in JSON on
  `GET /`. `styles/theme.css` and `styles/app.css` are byte for byte the same
  file in the `react` and `vanilla` templates.

  What is kept is what a project needs on its first day and would otherwise be
  assembled by hand: the route table, the layout, the error boundary that
  renders a real 404, one render shared by the server and the static build, Fast
  Refresh, the `URLPattern` router that tells a 405 from a 404, the security
  headers, the `SIGTERM` drain, the JSON access log, and a permission line that
  is already narrow. Each template keeps one test, since `esdev test` exits
  non-zero when it discovers nothing. See DECISIONS D76.

### Fixed

- **A scaffolded project gets the current type definitions.** Every template
  pinned `@opentf/esrun-types` to `^0.1.0`, and a caret on a `0.x` version does
  not cross the minor — so every project created after the definitions shipped
  0.2.0 quietly kept resolving 0.1.x, and typed against a runtime older than the
  binary sitting beside it. The templates ask for `latest`, which is what
  `esdev --install-types` has always done: it names no version, so the two doors
  into the same package now agree. Two tests hold it — one that no template
  pins the package, one that every template depends on it at all.

## [0.3.0] - 2026-08-17

### Changed

- **Hot replacement is on by default.** `esdev start` patches a changed module
  into the running page; `--no-hot` goes back to reloading it. What it costs is
  development-only — rolldown's dev mode forces treeshaking off, so the react
  template's dev bundle goes from 870 KB to 1.45 MB and a rebuild costs about
  20 ms more — and what it buys is the state in the page surviving a save.
  Nothing shipped is affected either way.

- **Two pages of the same app both stay hot.** A patch is trimmed against what
  has already been delivered, so a tab opened later — holding a bundle rather
  than the patches before it — could not apply the next one and reloaded itself.
  A page connecting now clears that record, so the next patch carries what the
  newest page needs and the older ones are handed a superset, which is what their
  own graph walk is built to filter. Verified with two tabs and two edits: both
  keep their state.

### Added

- **React components keep their state across an edit.** `esdev start --hot` on
  the react template now applies React Fast Refresh: change a component and the
  page shows it without reloading, with `useState`, scroll position and anything
  typed into a form still there.

  The split is deliberate. esdev owns the transform (oxc implements it, rolldown
  exposes it) and the per-module wrapper, because both need the module graph.
  The React half — the runtime bootstrap that must run before React itself
  loads — is `src/refresh.ts` **in the template**, where React was chosen. And it
  is an ordinary consumer of the generic API: the refresh runs as an
  `import.meta.hot.accept` callback, so a framework with its own scheme writes
  its own pass against the same contract.

  Enabled per target with `"refresh": "react"` in `esdev.json`, applied in the
  dev loop only. An unknown name is refused rather than ignored, because a
  scheme that is silently dropped is a project whose components stop keeping
  their state one day with the reason sitting unread in a config file.

  Verified in Chrome on both template modes: a counter clicked to 3 still reads
  3 after the component's markup is edited, with the edit visible and no reload.

- **`esdev start --hot` hot-replaces a changed module instead of reloading the
  page.** A module that says `import.meta.hot.accept(cb)` is a boundary: when it
  or anything it imports changes, esdev computes a patch, the page loads it,
  walks its own import graph up to that boundary, drops the affected modules from
  its cache, re-runs the boundary and calls the callback — with no page load, so
  scroll position, open dialogs and typed-in state all survive.

  When nothing on the way up accepts, the page reloads. That is not a failure: a
  module that says nothing about how to replace it has not earned being replaced,
  and reloading is the correct answer. The same fallback catches a patch that
  fails to load or throws while applying.

  The bundle is built in rolldown's dev mode, so modules are registered with a
  runtime rather than scope-hoisted into one another. The boundary walk is
  esdev's: rolldown's patch assembler is explicit that it ships no driver —
  *"the client walks its own graph, removes from its cache, and re-runs from the
  factory map"* — so what a patch does on arrival is entirely the consumer's to
  decide.

  It stays a flag, for now, because dev mode forces treeshaking off: the react
  template's dev bundle goes from 870 KB to 1.45 MB and a rebuild costs about
  20 ms more. And the react template has no `accept` in it yet, so a component
  edit still reloads — React needs Fast Refresh to keep hooks state across a
  swap, which is a plugin rather than anything esdev knows about.

  **One session, not one per page.** rolldown's API takes a list of clients with
  a ship map each, because two tabs opened at different times can need different
  patches. esdev keeps one and broadcasts: the pages of a dev loop have almost
  always loaded the same bundle, and the one that has not reloads itself when the
  patch does not fit its graph.

  Verified in Chrome, driven over CDP: a marker set on `window` survives the
  update when a module accepts (proving no reload happened) and is gone when
  none does (proving the fallback fires), with the DOM correct either way.

- **`import.meta.hot` is a full API, and it is framework-agnostic.** Nothing in
  it knows what React is; any framework — or none — hooks into the same surface:

  | | |
  | --- | --- |
  | `accept()` / `accept(cb)` | re-run this module in place |
  | `accept(dep, cb)` / `accept([deps], cb)` | re-run *that dependency* and notify me with its new exports |
  | `signal` | an `AbortSignal`, aborted just before this module is replaced |
  | `keep(key, make)` | a value made once and returned on every replacement after |
  | `dispose(cb)` / `data` | the conventional pair, for integrations ported from elsewhere |
  | `decline()` | refuse replacement; any change reaching this module reloads |
  | `invalidate()` | give up and try again from this module's importers |

  **`signal` is the one worth knowing about.** The commonest hot-reload bug
  anywhere is a listener or timer added on every re-run and removed on none, so
  the twentieth save has twenty; the usual cure is remembering to hand-write a
  `dispose` that undoes what the module did. The platform already solved this
  generally, and the whole platform already takes the solution as an argument:

  ```js
  addEventListener("resize", onResize, { signal: import.meta.hot.signal });
  ```

  That line is correct under replacement with no HMR-specific code at all, and
  it still works in a production build, where the signal is never aborted.
  `fetch`, observers and any library taking a signal come along for free.

  **`keep` is one call site where `data` is two.** Carrying state across a
  replacement conventionally means writing a bag in `dispose` and reading it at
  the top of the module — two places that must agree, failing silently when they
  do not. `const cache = import.meta.hot.keep("cache", () => new Map())` is made
  once and returned every time after.

  `accept(dep)` re-runs **the dependency**, not the acceptor — the contract the
  ecosystem shares, and the one rolldown builds to: a patch for `accept(dep)`
  ships the dependency's factory and not the acceptor's, so re-running the
  acceptor is not merely wrong but impossible.

  Every form verified in Chrome: `keep` surviving two consecutive replacements,
  exactly one listener firing after three module instances registered one
  (the earlier two aborted by `signal`), `dispose` writing into `data` for the
  next instance, `accept(dep)` receiving the dependency's new exports, and
  `decline()` reloading.

### Changed

- **The dev loop's reload channel is a WebSocket at `/@esdev/hmr`.** It was
  server-sent events at `/@esdev/reload`, which was the right shape for a channel
  carrying one word and the wrong one for what it is being built to carry.

  Two reasons, neither about today. A hot update is a **module's source** —
  multi-line JavaScript — and SSE is a line protocol, so every patch would be
  JSON-escaped or split across `data:` lines on the hot path for ever. And SSE
  **runs out of connections**: HTTP/1.1 caps a browser at roughly six per origin
  and a stream holds one open for as long as the page is, so the seventh tab of
  your own app simply stops updating with nothing saying why.

  The handshake and framing cost nothing here — `--inspect` already speaks
  WebSocket in its server role, in this binary, on this accept loop. What it cost
  is the reconnect loop `EventSource` provided for free: the injected client now
  backs off from 250 ms to a 5 s ceiling, because a dev server being restarted is
  the ordinary case rather than a failure.

  The message is typed (`{"type":"reload"}`) rather than a bare word, so the CSS
  swap and the module patch that follow are new variants rather than a new
  protocol. A plain `GET` of the endpoint answers `426 Upgrade Required` rather
  than hanging up, since that URL is what somebody reaches for to check whether
  the dev server is alive.

- **A save reaches the browser in 238 ms instead of 340 ms.** 120 ms of that
  cycle was `--watch`'s settle window — a fixed wait after every change, so that
  one editor save (a truncate, a write, sometimes a rename) became one rebuild
  rather than three. The window is right; its length was not. Those events land
  within a millisecond or two of each other, so **30 ms** clears them with an
  order of magnitude to spare, and the window still restarts on every event, so
  it is a lull rather than a delay. An editor that straggles past it costs one
  wasted rebuild, and a build that fails changes nothing.

  A burst can no longer hold a rebuild off indefinitely either: anything writing
  a steady stream into a watched tree — `git checkout`, an install, a formatter
  walking the project — used to reset the lull on every event, so the rebuild
  never came and the dev loop looked like it had stopped working. It is now
  capped at 500 ms: build what is there, and build again when the stream ends.

  Measured on the react fullstack template with a release binary: cold
  `esdev start` to serving a real request is 237 ms, a full build of both
  targets is 153 ms, and save-to-server-back-up went from 340 ms to 238 ms.

- **The react template answers `HEAD` with the headers and stops.** Every route
  is handled as though it were `GET` and the body is dropped once, centrally
  (`src/http/method.ts`), rather than in each handler.

  This is not a hang being fixed — the server never writes a body for a HEAD,
  and an earlier report that the template's `HEAD /` and `HEAD /assets/…` timed
  out does not reproduce. What it changes is what the handler leaves behind: an
  asset response is an open file being streamed, and handing it to a server that
  will not read it kept the handle alive until the collector got to it. It is
  now cancelled at once, and a page that nobody will receive is not rendered.

### Fixed

- **A release build clears the directories it owns.** Output filenames are
  content-hashed, so `app-1a2b.js` becoming `app-9f8e.js` left the old one in
  `dist` for ever — and beside it whatever `esdev start` had written, which is
  *not* hashed and so was never overwritten either. What shipped was every build
  the directory had ever seen, and a stale URL still reached a version of the app
  nobody was testing.

  Only `outdir` directories are cleared, only when **every** target is being
  built, and never for the dev loop. `--target=web` writes into a directory it
  may share with another target's output, and clearing it would delete a bundle
  that run is not going to write again; `esdev start` rebuilds on a keystroke
  into stable filenames, where nothing accumulates and clearing would break the
  page being served. An `outdir` that holds the project itself is refused rather
  than emptied.


- **Two projects can be in development at once, and `--port` is the port you
  open.** Both halves of that were wrong before. `esdev start --port` moved
  esdev's own endpoint out of the way when it was busy, but the *application's*
  port never moved: both projects ran their server on whatever `esdev.json`
  granted — 8080, because that is what the template came with — and the second
  one died on a bound address. And `--port`, the name every dev server uses for
  the address you type, pointed at the endpoint, which is the one thing here
  nobody types.

  `--port` is now **the port you open**: your server's when the project has a
  `run` target, esdev's listener when it does not. It follows the rule the
  endpoint always had — named is a promise and fails if taken, unnamed takes the
  port your `listen` grant names, or a free one if that is busy, and prints what
  it settled on. The child is handed it as `PORT`.

  esdev's own endpoint on a fullstack project is no longer a port you deal with:
  it carries one message to the page, the build writes its address into the page,
  and it takes a free one. There is no flag for it, because there is nobody to
  type one.

  A port is moved only for a project that says enough for the move to be safe,
  and both halves are grants that were already being written: `"listen":
  ["8080"]`, one port and no more, so there is a port to move; and `"env":
  ["PORT"]`, so the server can be told which one it got. Anything shaped
  differently is left exactly as it was. The rewritten grant is the same
  capability with a different number and never a wider one, so development still
  runs under the deployment's grant.

  **Breaking:** `--port` and `"start": { "port": … }` mean the application's port
  now for a project with a `run` target. Pinning esdev's endpoint is gone; it
  always takes a free one.

### Changed

- **The `react` template is one project again, not three.** It used to build a
  server, a browser bundle *and* a prerendered site from every scaffold, and
  leave you to work out which of the three you were shipping. It now comes in
  two modes, asked at `esdev create` and settled once:

  | `--mode=static` | `--mode=fullstack` |
  | --- | --- |
  | No server. `npm run build` prerenders every route to `dist/static/`; `npm run build:spa` builds the shell alone | A server of its own in `src/server.tsx`, rendered per request |
  | Nothing to grant, because nothing runs in production | `read`/`env`/`listen`/`signals`, the same in development and production |
  | Deploys to any static host | Deploys `dist/`, run under `esrun` |

  SSG and SPA are both `static`, on purpose: which one a site wants is a
  deployment decision that can change with the content, and both come out of the
  same routes and components with no file edited. Which routes are prerendered is
  `staticPaths()` in `src/paths.ts`; a route left out of it is rendered in the
  browser instead, so a mostly-static site with a couple of client-only routes is
  the same project with a shorter list.

  Neither mode carries the other's files. A static project has no `src/server.tsx`
  and no response-header module; a fullstack project has no prerender step. The
  static build no longer runs in `esdev start` either — rendering every route on
  every keystroke buys nothing when the components and loaders are the same ones
  already on screen.

  A template directory may now hold `_mode/<name>/`, and a scaffold is everything
  outside it plus one mode's files with the prefix stripped; an overlay may add a
  file or replace a shared one. `esdev create --list` names the modes and what
  each one weighs.

- **Every template's `npm run typecheck` works on a fresh scaffold.** All four
  declared the script but not what it needs, so the first run reported a dozen
  unresolved `runtime:*` imports until somebody found `esdev --install-types` in
  a README — and on `api`, `lib` and `vanilla` there was no `typescript` either,
  so it depended on one being installed globally. Both are dev dependencies now,
  and `@opentf/esrun-types` is named in `tsconfig.json`'s `types`.

  `api`, `lib` and `vanilla` therefore have a `devDependencies` block where they
  had none. Their claim is unchanged and is now stated as what it always meant:
  **nothing they ship depends on anything.** A compiler and a set of `.d.ts`
  files are not loaded by anything that runs, and the alternative was a
  `typecheck` script that did not work.

- **Templates build minified.** `npm run build` passes `--minify`; the
  unminified build is still there as `npm run build:debug` when you want to read
  the output. What a starter's `build` script produces is what people deploy.
  `lib` is the exception and stays unminified — a published package is minified
  by whoever bundles it, if at all.


- **esdev's own output is coloured.** Green for something produced (`built`,
  `bundled`, `created`), cyan for somewhere to go or look (a path, a URL), bold
  for a line to type, dim for the part you skip when skimming. Four colours, one
  meaning each, so a build report or a dev-loop banner can be read at a glance
  without being read.

  Nothing is red: red belongs to the error block, and a status line reaching for
  it is a status line competing with an actual failure. The gate is per stream
  rather than per process — `esdev build > build.log` writes a plain log while
  the `esdev start` in the next terminal stays coloured — and `NO_COLOR` turns it
  all off.

- **`esdev create` asks with a menu you can arrow through.** The questions were
  a numbered list read off stdin, which made choosing a template an exercise in
  counting lines and typing a digit. They are now drawn with
  [ratatui](https://ratatui.rs) into an **inline viewport**: arrow keys (or
  `j`/`k`) to move, `1`–`9` to jump, Enter to take it, Esc to cancel.

  Inline, and deliberately not the alternate screen. The menu is drawn where the
  cursor already is and is replaced in place by a single line naming the answer,
  so what is left in the scrollback afterwards is a transcript of what was asked
  and what was chosen. A full-screen TUI would hand the terminal back empty and
  take the record of a command that writes a project to disk with it.

  Esc at "which template?" now **cancels**, writing nothing and exiting zero —
  it does not silently mean "the default". Esc at "install the dependencies?"
  means no install, because by then the project is already on disk and
  cancelling the question is not cancelling the project.

  Nothing about the non-interactive path moved: the gate is still a TTY on both
  stdin and stderr with no `CI` set, every question still has a flag, colour
  still honours `NO_COLOR`, and a terminal that refuses raw mode still gets the
  numbered list.


- **There is one place a build becomes the bundler's options.** Both
  divergences above were two translations of the same idea drifting apart, and
  finding them by reading the two side by side is not a way of finding bugs.
  `crates/dev-cli/src/bundler.rs` now owns the option types every build in this
  binary describes itself with, and is the only place in the crate that
  constructs a `BundlerOptions`. The `build` subcommand, the client bundle it
  emits for a browser, and `runtime:build` fill in the same struct and call the
  same translation. It is checkable by grep rather than by reading.

  Two things follow, both visible:

  - **`--lib` is a target rather than a flag.** The library rules — assert no
    condition, define nothing, preserve modules, externalise everything that is
    not its own source — sit with the other targets instead of as `if lib`
    branches through a long struct literal.
  - **A `--lib` build is neutral even when its target says `browser`.** It used
    to take the browser platform, whose aliasing follows a package's `browser`
    field — which bakes the consumer's environment into a published package, the
    same objection that already stopped a library asserting conditions or
    defining `NODE_ENV`.

- **This toolchain's own passes go through the plugin contract too.** When
  `runtime:build`'s plugin API stopped being the bundler's, the claim was that
  our passes and a guest's plugin are the same kind of thing. They were not:
  the CSS Modules pass was written against **rolldown's** trait, and the
  contract had exactly one implementation — which is the same as saying it had
  never been tested.

  It is a `Pass` now, like a plugin declared in JavaScript is a `Pass`. One
  list, one order, one set of filter rules, one adapter — so swapping the
  bundler is one file for both kinds of pass, where before it was one file plus
  every pass we had written ourselves. The contract moved to the crate root,
  since it was never guest-only and a path is a claim.

- **`esdev start` restarts the server only when the build changed something it
  reads.** Every rebuild used to `SIGTERM` the child and start it again, so
  editing a stylesheet or a browser component cost every open connection, every
  warm cache the process had, and a window where requests were refused — to
  deliver a server byte for byte identical to the one just stopped.

  The build still runs on every change and the browser is still told to reload.
  What is conditional is the restart: after the build, esdev compares the
  **contents** of the run target's output and everything the build left beside
  it — its own `server.js`, the `index.html` a server splices its render into,
  a manifest it loads at startup — against what was there before. The client
  asset directory is excluded, because nothing in it is read by the server; the
  browser fetches it over HTTP from a URL that has not changed.

  Contents rather than timestamps, because a rebuild rewrites `server.js`
  whether or not a byte of it changed, and a modification time would say
  "different" every time. A child that is *not* running is started whatever the
  comparison says — the developer is fixing the reason it stopped.

- **`esdev start` finds a free port instead of refusing to start.** It bound
  5173 and failed if anything was there, so a second project in a second
  terminal — an ordinary afternoon — stopped at
  *cannot bind 127.0.0.1:5173: Address already in use*.

  A port nobody named is a convenience, so it now takes 5173 when it is free
  and any free port when it is not, printing the one it settled on:

  ```
  esdev: serving dist on http://127.0.0.1:39481
  esdev: 5173 was taken; use --port to pin one
  ```

  A port that **was** named — `--port=8080`, or `"port": 8080` in `esdev.json`
  — still binds that one or fails, and the failure now says what to do about
  it. Moving quietly off a port somebody chose would leave a bookmark, a proxy
  rule or a second terminal pointing at whatever is already there. `--port=0`
  asks for a free one explicitly, which is what a script reading the printed
  URL should pass.

  This is esdev's own endpoint — the one serving your output and the reload
  stream. The port your *server* listens on is your server's: it reads it from
  `PORT`, and `esdev.json`'s `permissions` is what says which one it may have.

### Fixed

- **A guest build resolves what `esdev build` resolves.** `esdev build` asserts
  the `worker` condition and the `module`/`main` fields; `runtime:build`
  asserted neither unless the caller named them, because it translated its
  options in a second place. Two silent wrong builds came out of that gap, and
  neither failed anything at build time:

  - A package with an `exports` map handed the guest its **`node:` build**
    where the subcommand got its Web build — `react-dom/server` resolving to
    the `node:stream` implementation instead of the Web Streams one, which
    fails at runtime, in the request.
  - A package too old to have an `exports` map **did not resolve at all**, and
    survived into the output as a bare `import { x } from "legacy"` — a bundle
    referring to something that is not there.

  The defaults now live in `crates/dev-cli/src/resolve.rs` and all three build
  paths read them from it: the subcommand, the client bundle it emits for a
  browser, and `runtime:build`. `platform: "neutral"` (the default) asserts
  `worker`, `"browser"` asserts `browser`, and `"node"` leaves resolution to the
  bundler's own knowledge of Node.

  A caller's `resolve.conditionNames` **append** to the target's — matching what
  `--conditions` does on the subcommand, so naming one cannot cost you `worker`
  — and `resolve.mainFields` **replace** them, because there is one ordered list
  and a caller who writes one means it.

  This is the second divergence of its kind between the two paths, after
  `runtime:build` not installing the CSS Modules pass. Both were found by
  looking, not by a test failing — which is why the fix went further than the
  defaults, under **Changed** above.

- **An `@import`ed stylesheet is watched.** A `.module.css` that `@import`s
  another file, or reaches one through `composes … from`, depends on a file
  **nothing imports** — the reference is inside the CSS, and only this project's
  own CSS bundler follows it. Neither reached `watchFiles`, so a `--watch` save
  to one of them rebuilt nothing and the page kept the rules it had.

  This is the first thing the contract caught rather than the reviewer: a hook
  *returns* what it depends on, and the pass had nowhere to put it while it was
  written against a trait where you call `this.addWatchFile()` or you forget.
  It forgot.

## [0.2.0] - 2026-08-15

### Added

- **Three `runtime:` modules that only this binary has.** `esdev` now serves
  modules of its own on top of the runtime's, through the seam `esrun` 0.25.0
  added (`Runtime::register_module`). They are development surface, so `esrun`
  does not merely leave them unwired — it does not contain them, and importing
  one there fails at load with *unknown built-in module*. Ship the artifact, not
  the tool that built it.

- **`runtime:build` — the bundler, callable from a program.**
  rolldown is already inside `esdev`; it is what `esdev build` runs. What was
  missing was a way for *guest code* to reach it — and without that, a
  framework's dev server has to import a bundler from npm, which is a napi
  addon this runtime does not load, so the dev server has to be a Node program.

  ```js
  import { build } from "runtime:build";

  const bundle = await build({
    input: "app/main.jsx",
    external: (id) => id.startsWith("/__route/"),
    plugins: [mdx()],
  });
  const { output, watchFiles } = await bundle.generate({ codeSplitting: false });
  serve(output[0].code);            // never written to disk
  ```

  **Real plugin hooks, taking real functions.** `buildStart`, `resolveId`,
  `load`, `transform`, `buildEnd`, with rollup's arguments and rollup's `this`
  — `this.resolve()`, `this.addWatchFile()`, `this.emitFile()`, `this.warn()`.
  Piping source through a subprocess was considered and cannot work:
  `resolveId` + `load` serve modules that exist on no disk, and there is
  nothing to pipe.

  **`watchFiles` comes back with the output**, including whatever a plugin
  declared it depends on. Paired with `runtime:watch`, that is what lets a dev
  server drop the three cached chunks a save invalidated and keep the other
  thirty-seven.

  The bundler runs on a thread of its own with a multi-threaded runtime, so its
  parallel graph walk is not serialized onto the isolate's thread. Hooks cannot
  follow it there — an isolate belongs to one thread — so a hook posts a request
  and waits, and the guest's pump answers it. Several are in flight at once.

- **`runtime:build`'s plugin system is the project's own, not the bundler's
  passed through.** A `runtime:` module is a versioned contract, and an API
  defined by a third party's Rust trait moves when that trait moves — a hook
  renamed in a bundler's patch release would be a breaking change in this
  runtime's standard library. There is now a contract layer between them:
  rolldown is an implementation of it, named in exactly one file.

  ```js
  const mdx = {
    name: "mdx",
    transform: {
      filter: { id: /\.mdx$/ },
      handler(code, id, ctx) {
        const { js, meta } = compile(code, id);
        return { code: js, type: "jsx", dependsOn: [meta] };
      },
    },
  };
  ```

  Five hooks — `start`, `resolve`, `load`, `transform`, `end` — and four things
  in the shape are deliberately not rollup's:

  - **A filter is declarative**, and matched on the host's side. In rollup a
    hook returning `null` costs a function call; here it costs a round trip into
    the isolate, so an unfiltered `transform` is one crossing *per module in the
    graph*. A pattern the host cannot evaluate stops filtering rather than
    failing — excluding modules a plugin was meant to see is the expensive way
    to be wrong.
  - **Dependencies are returned** (`dependsOn`), not declared by calling
    `this.addWatchFile()`. A call you can forget produces a build that serves
    stale output; a field of the value you return does not fail that way.
    Relative paths resolve like any other path in a run.
  - **A virtual module says `virtual: true`**, instead of being signalled by a
    NUL byte glued to the front of its id.
  - **The context is the last argument, not `this`** — so an arrow-function
    handler keeps it.

  Plus `order: "pre" | "post"`, which rolldown supports and was never surfaced.

  **Breaking, and with no fallback:** a hook is an object carrying a `handler`.
  Rollup's bare-function shorthand is refused, with a message saying what to
  write instead; so is a misspelled hook name (which names the one it was
  nearly), a filter on a whole-build hook, a `code` filter on anything but
  `transform`, and an unknown `order`. All of it is checked by `build()`, at the
  line that wrote the declaration.

- **`runtime:test` — the test API, imported rather than ambient.**

  ```js
  import { test, assert, assertEquals, assertThrows, assertRejects } from "runtime:test";

  test("adds", () => assertEquals(add(2, 3), 5));
  ```

  **Breaking:** `test` and the four assertions are no longer globals. A test
  file must import them. Every test file in this repository and in the `esdev
  create` templates was updated; the API itself is unchanged.

  They were globals prepended to each test file's own source, folded onto a
  single physical line so the file's line 1 stayed line 1, with an epilogue
  appended to await and report. Three things were wrong with that, and an
  import fixes all of them: this runtime hands out no ambient names anywhere
  else; only the *entry* was wrapped, so a shared `test-helpers.ts` beside the
  test file could not call `assertEquals`; and there was nowhere to declare
  them, so a `.ts` test file referenced five undeclared names and `tsc
  --noEmit` failed on a suite that ran perfectly.

  The tally moved into the host, which removes the appended epilogue too — so
  what runs is now byte for byte the file on disk. Two things follow:

  - **`esdev app.test.ts` works on its own.** A test file is an ordinary
    module, and any run that imported `runtime:test` prints the same report.
  - **A test that never settles is a failure**, reported as *"the test never
    finished"*. The epilogue used to `await` every pending promise, so such a
    test hung the file forever.

- **`runtime:watch` — file-change events in guest JS.** A dev
  server cannot answer a save the way `esdev --watch` does. That watcher
  `SIGTERM`s the program and starts another, which is right for *rerun this
  script* and wrong for a server holding forty compiled chunks, an open
  websocket to a browser and a warm compile server: it has to **stay up** and
  drop only what changed.

  ```js
  import { watch } from "runtime:watch";

  const changes = watch(["app", "lib"], { recursive: true });
  for await (const { kind, path } of changes) {
    invalidate(path);
    for (const dep of rebuild()) changes.add(dep);   // the set grows as it runs
  }
  ```

  The watch set is mutable because it is not knowable up front — which files a
  bundle depends on is known only after it is built. Events are debounced per
  path, so one editor save is one event rather than three, and what a burst adds
  up to is reported honestly: create-then-write is a create, and the
  remove-then-create every editor does on save is a modification.

  Gated on `FileRead` and scoped by the same `--allow-read` list as reading —
  watching a directory tells you which files exist and when they are touched.

- **`esdev create` asks on a terminal** (D70): which template, and whether to
  install. Away from one — a pipe, a CI job, anything with `CI` set — it takes
  the defaults and says nothing, because a prompt in a script is a script that
  hangs.

  Every question has a flag, so nothing is only reachable by answering one:

  ```sh
  esdev create my-app --template=api --install=bun
  esdev create my-app --yes            # defaults, no questions
  esdev create my-app --no-install
  ```

  Only package managers this machine actually has are offered, detected by
  running `--version` rather than walking `PATH`. Unattended runs still install
  nothing: D64's objection was to *guessing* which package manager a project
  uses, and asking resolves that at the root.

- **Three more templates** for `esdev create`, so it offers a real choice:

  | | |
  | --- | --- |
  | `api` | A JSON API — routing on `URLPattern`, validation, error mapping. **No dependencies**, 9.9 KB bundled |
  | `vanilla` | TypeScript and the DOM, no framework |
  | `lib` | A publishable package — module tree preserved, `.d.ts` emitted, `exports` wired |

  Each is dependency-free, which is the point of an `api` template on a server
  runtime: `URLPattern`, `Request`, `Response` and `crypto.randomUUID()` are all
  web standards this runtime already has, so a router is a table and a loop. Its
  permission line grants **no filesystem at all** — not even read.

  Having no React also means nothing reaches CommonJS, so `esdev test` can run
  every module: 20 tests in `api`, 9 in `lib`, covering the router's 405-with-
  `Allow`, the error-to-response mapping, the validation, and the retry
  backoff's abort path.

  A new end-to-end test scaffolds every dependency-free template and runs its
  own suite and build, because a template is a project nobody builds until
  somebody depends on it.

- **`esdev build` bundles stylesheets** (D67). A `<link rel="stylesheet">` in an
  `index.html` target is now an entry, the way a `<script type="module">`
  already was: it and everything it `@import`s become one hashed file, and a
  relative `url()` is followed so fonts and images travel with the stylesheet
  instead of arriving as 404s once it moves to `/assets`. `--minify` drops
  comments and collapses whitespace.

  The hash is computed **after** `url()` substitution, so editing an `@import`ed
  file changes the entry's URL. Hashing the source would have left a stale-cache
  bug visible only in production.

  **It adds no dependency.** The pipeline is a real implementation of
  [CSS Syntax Level 3](https://www.w3.org/TR/css-syntax-3/) — tokenizer, syntax
  tree, parser, printer — with the `@import` and `url()` passes on top. It stays
  small because it follows the spec's own two-layer design: the *generic*
  grammar every rule obeys is closed and complete, so the tree has no selector
  or media-query type and holds `@property`, `@container` and whatever ships
  next year without knowing anything about them.

  It is **lossless by construction**: every token keeps its verbatim text and
  nothing is discarded, so `print(parse(x)) == x` for any input, valid CSS or
  not. A pass that does not touch something cannot change it — which is the
  guarantee that makes CSS tooling safe to run in a build.

  lightningcss was used first and withdrawn: it is MPL-2.0, and while that
  licence never reached `esrun` or anyone's application, it would have meant a
  standing seven-crate copyleft exception in a `deny.toml` that opens by
  refusing copyleft. `deny.toml` is back to `exceptions = []`.

- **CSS Modules** (D69). A `*.module.css` imported from JavaScript is scoped to
  the file that declares it, and the import resolves to the mapping:

  ```js
  import styles from "./Button.module.css";  // { button: "button_a1b2c3d4" }
  ```

  Class selectors, id selectors and `@keyframes` are renamed — the animation
  references too, since a renamed `@keyframes` with an un-renamed reference is
  an animation that silently stops running. `:global(…)` opts a name out, and
  the wrapper is removed on the way through.

  The scoped name is derived from the file's **path**, not its contents or a
  counter. So a server build and a browser build arrive at the same name without
  talking to each other (SSR hydrates cleanly), two machines building one commit
  agree, and editing a component does not rename its classes.

  Every module's CSS is collected into **one hashed stylesheet, linked from the
  document** — never injected from script. Injecting costs a flash of unstyled
  content, puts styling behind script execution, and needs
  `style-src 'unsafe-inline'`, which the React template's own policy does not
  grant.

  **`composes`** reuses a class without repeating its rules, in all three forms
  — `composes: a b` (same file), `composes: a from "./x.module.css"`, and
  `composes: a from global`. The mapping's value becomes a list of class names
  and the element carries all of them. It is **transitive**: composing a class
  that itself composes gets the whole chain, because a class only styles an
  element that actually carries it. Cycles are refused, and a composed module's
  rules are emitted even though nothing imported it.

  **A plain `import "./x.css"`** — anything not `.module.css` — is emitted
  unscoped. That is what third-party stylesheets need: a library's own
  JavaScript emits its class names as hardcoded strings, so scoping them would
  rename half of a contract the library has with itself. The alternative, copying
  the file out of `node_modules` and `<link>`ing it, goes stale on the next
  upgrade.

  Not included, deliberately: syntax lowering and vendor prefixing (nesting and
  `color-mix()` are supported across the target browsers), value-level
  minification, and per-file typed class names.

- **`esdev` is installed by the one-liner.** The install script places both
  binaries into `~/.es-runtime/bin`; `--only=esdev` (or `$env:ES_RUNTIME_ONLY`
  on Windows) installs just this one, and `ESDEV_VERSION` pins it.

  `esdev` has **no self-upgrade**, unlike `esrun` — re-run the installer. A
  development tool that rewrites its own executable is one more thing to go
  wrong on the machine where re-running one command is the fix.

### Changed

- **`esdev test` assertions compare properly** — and the second argument to
  `assertThrows` / `assertRejects` is now what the error must be, not a label.

  `assertEquals` compared through `JSON.stringify`, which *throws* on a
  `BigInt` — so on this runtime the assertion an int64 test most needs could
  not be written. It also rendered a `Uint8Array` as `{"0":1,"1":2}` instead of
  comparing bytes, and cared about object key order. It now walks the values:
  `BigInt` and `NaN`, typed arrays and `ArrayBuffer` as bytes, `Map` and `Set`
  by contents, objects by key set, and cycles terminate.

  ```ts
  assertEquals(reader.int64(), -9223372036854775808n);   // used to throw
  assertThrows(() => s.decode("M", bytes), /field number 0/);
  assertThrows(() => validateTitle(body), HttpError, "accepted a string");
  ```

  **Breaking:** `assertThrows(fn, "TypeError")` used to treat `"TypeError"` as
  the text to print on failure, so it asserted nothing — any throw passed. It
  is now the expectation (an error name or message substring, a `RegExp` over
  the message, or a constructor for an `instanceof` check), and the failure
  label moved to the third argument. Every call site in this repository was
  already written the new way.

- **`.ts` stack traces name the line you wrote.** The harness is folded onto one
  physical line so it cannot renumber the file, but it was being prepended
  *before* type-stripping — and the stripper re-prints through oxc's codegen,
  which unfolded it again. An assertion on line 2 of a `.ts` file reported line
  44. Stripping now happens first. `.js` was never affected.

- **The `react` template is rebuilt on react-router 8** (D68), and is now a
  starting point rather than a demonstration. A real route table — nested
  layouts, dynamic segments, per-route loaders, error boundaries — read by the
  server, the browser and the prerender step alike. A loader that throws a
  `Response` produces a real status, so a 404 is a 404 rather than a 200 that
  says "not found".

  The server does what a deployed one has to: a Content-Security-Policy with a
  per-response nonce (the one inline script is admitted by nonce, never
  `'unsafe-inline'`), `nosniff`, `referrer-policy` and `permissions-policy`;
  `SIGTERM` closes the listener and drains before exiting; immutable caching on
  hashed assets; a `/healthz` that touches neither router nor data source; and
  one JSON log line per request.

  Fixed along the way, all silent: `globalThis.process.env.PORT` was read on a
  runtime that has no `process` global and was `undefined` forever (it is now
  `env` from `runtime:process`, granted `--allow-env=PORT`); a 404 shipped the
  client bundle with no matching route, so `entry.client.tsx` threw into the
  console of every 404; `render.tsx` claimed to stream the head first and did
  not; and the README named a test file that did not exist and told the reader
  to run `<pm> install`, a placeholder nothing substitutes.

  `src/serialize.ts` is gone — `<StaticRouterProvider>` emits the hydration
  script itself, escaped, and takes the nonce. The template's most
  security-sensitive hand-rolled code is now the library's.

- **`esrun` now grants nothing by default; `esdev` still grants everything**
  (DECISIONS D65). Along with the modules above, this is where the two binaries
  differ, and it is deliberate: a dev loop that dies on an unnamed capability at
  every `--watch` save is the friction D59 put this binary here to absorb. The
  flags, scope lists, rules and error text are one implementation in
  `es-runtime-cli-common`, parameterised by a single baseline — so the two
  cannot drift on what `--allow-net=…` means, only on where a flagless line
  starts.

  `--allow-all` / `-A` is accepted here and restates the default, mirroring
  `--deny-all` on `esrun`. `--allow-<name>` still requires `--deny-all`, because
  against "everything granted" there is nothing for it to add.

  Three things keep the gap visible rather than letting a permissive dev loop
  hide what a deployment will need: `esdev --trace-permissions` prints the
  `esrun` line a run needs; `esdev start` spawns its child under `esdev.json`'s
  `permissions`, so a real project's dev loop already runs under the production
  grant; and `esdev create` scaffolds that block from the first commit.

- **`--trace-permissions` prints a shorter line.** It used to emit
  `esrun --deny-all --allow-read --allow-net app.js`; the `--deny-all` is now a
  no-op, so it emits `esrun --allow-read --allow-net app.js`. This is the
  command that closes the gap between the two defaults — run it once and paste
  the result into your deploy line.

- **`esdev.json`'s `permissions` is validated as the deploy grant.** A block with
  only grants — `{"allow": {"read": ["./dist"]}}` — is now valid on its own,
  where it used to need `"deny": ["all"]` beside it. The flags handed to the
  `esdev start` child carry an explicit `--deny-all`/`--allow-all`, so the block
  means the same thing whichever binary reads it. `"deny": ["all"]` still
  parses; the React template drops it. A block that subtracts writes
  `"allow": {"all": true}` alongside its denials.

### Fixed

- **A guest build now runs the same owned passes as `esdev build`.**
  `runtime:build` installed only the guest's plugins, while the `build`
  subcommand also installs this project's CSS Modules pass — so the same project
  produced a scoped `styles.button` from one path and an unscoped one from the
  other, and markup that did not match its own stylesheet. Both paths now build
  through one plugin list.

- **The React template's Content-Security-Policy blocked its own live reload.**
  `esdev start` injects its reload client as an inline script that cannot carry
  a per-response nonce, and serves its endpoint from another loopback port — so
  `script-src 'nonce-…'` and `connect-src 'self'` blocked the two halves and the
  page silently never updated on a save. A development build now allows inline
  script (dropping the nonce, since a policy that carries one *ignores*
  `'unsafe-inline'`) and admits loopback on any port. The production policy is
  unchanged.

  The dev/production flag is now passed into `src/http/` rather than read there.
  Those modules have no imports on purpose, so `esdev test` can run them
  unbundled — where `process.env.NODE_ENV` has been replaced by nothing and
  there is no `process` global to fall back on.

- **The React template's error page rendered unstyled.** A route's
  `ErrorBoundary` replaces its own route's element, and the boundary sits on the
  layout — so a 404 arrived with no shell, no masthead, and no way back except
  the browser's Back button.

- Markdown backticks in the template's sample posts rendered literally, there
  being no markdown renderer; a `<Link>` styled as a button was underlined.

## [0.1.0] - 2026-08-13

### Added

- **`esdev create`** (DECISIONS D64) — a project that already works.

  ```sh
  esdev create my-app
  esdev create --list
  ```

  Everything the four increments above built is only reachable if somebody can
  get to a working project without assembling one: an `esdev.json` with the
  right targets, an `index.html` whose script tag names the entry, a server that
  reads its template from beside itself, and a permission line that is narrow
  from the first run rather than widened to `--allow-all` on the way to a demo.

  **The templates are baked into the binary** (a build script walks
  `crates/dev-cli/templates`), so `create` works offline and always writes a
  project the `esdev` that wrote it can build. A scaffolder that downloaded
  could hand you something this binary was never tested against — and remote
  module imports are a stated non-goal, which a template download would be by
  another name. What a *running* template leaves behind — `node_modules`,
  `dist`, a lockfile — is skipped, and a test asserts it: embedding an installed
  `node_modules` would put tens of megabytes of somebody else's code in this
  binary and nothing about the build would complain.

  **It writes files and stops.** No install (there is no lockfile yet to say
  which package manager this project uses, and guessing wrong leaves the wrong
  one behind), no `git init`, no prompts — every other command here is a flag
  grammar that works in a script.

  **It never overwrites.** `esdev build --lib` empties its output because the
  build owns it; this owns nothing, so a non-empty directory is refused, and
  `--force` writes *among* what is there while still leaving every existing file
  alone.

  The project's name comes from the directory, into `package.json` and the
  document's `<title>`, lowercased and hyphenated if npm would reject it.
  `_gitignore` is written as `.gitignore` — as itself, it would apply to the
  template in this repository and untrack the file it means to ship.

- **A React template** (DECISIONS D63) — server-rendered, hydrated, and
  prerenderable to static HTML, from one project and one build.

  ```sh
  esdev build       # → dist/
  ```

  | Deploy | Run |
  | --- | --- |
  | `dist/` | `esrun --deny-all --allow-read=./dist --allow-listen=8080 dist/server.js` |
  | `dist/static/` | any static host |
  | `dist/index.html` + `dist/assets/` | any static host, with a fallback to `index.html` |

  **One build produces all three, and one client bundle serves them**, because
  the browser entry hydrates what it finds and renders from scratch when it
  finds an empty root. The prerendered pages go to `dist/static/` rather than
  over `dist/index.html`, which is the *template* the server splices into — a
  rendered page is not a template.

  What makes it one project rather than three is that the render is one
  function: `src/render.tsx` streams a document, and the server and the
  prerender step both call it. A page cannot come out one way live and another
  way static.

  It is deliberately short of a framework. Navigation is `<a href>`; the route
  table is three fields (path, component, loader) and no dependency; the loader
  runs on the server and its result reaches the browser in a `<script>` that
  escapes `<`, so a string in your data cannot close the tag it is inside.

  Two constraints it works within rather than around, both `esdev`'s and both
  documented in its README: there is **no CSS pipeline**, so `styles.css` is
  linked from `index.html` and copied by the build; and **component tests
  cannot run**, because `esdev test` runs each file unbundled and React ships
  CommonJS — the one test it ships covers a module that imports nothing.

- **`esdev start`** (DECISIONS D62) — the dev loop: build, run, rebuild, reload.

  ```sh
  esdev start
  ```

  It is `esdev build` on a loop. **A dev build differs from a release build in
  two ways** — `process.env.NODE_ENV` is `"development"`, and nothing is
  content-hashed — and in nothing else: a dev and a prod that disagree about how
  a module resolves is the failure this toolchain is arranged to prevent.

  | | |
  | --- | --- |
  | `"start": { "run": "server" }` | The named target's output **is** your server. esdev runs it as a child under the config's `permissions`, and restarts it with a `SIGTERM` — so a request in flight when you save is answered rather than dropped |
  | No `run` target | A static site or SPA has no server to be that, so esdev serves the output directory: files, an `index.html` fallback for client-side routes, nothing else |
  | A failed build | **Changes nothing.** The rebuild happens *before* anything is stopped, so the server you were about to fix it on keeps answering — during the build as well as after a failed one |
  | Reload | A few lines injected into each built document, opening an `EventSource` against esdev. Sent *after* the restart: a page told to reload while the server is coming back gets a connection refused and stays blank |

  The reload endpoint is **esdev's**, not the application's, so no template ships
  dev-only code and the file you edit is never written to. Server-sent events
  rather than a WebSocket: one direction, one word, and `EventSource` reconnects
  by specification — which matters, because the thing it is connected to is a
  build tool the developer will restart.

  It is a full page load, not hot module replacement: nothing is preserved.

  **Two fixes fell out of building it**, both of which applied to `esdev build`
  already:

  - A bundler failure printed its `Debug` representation —
    `BatchedBuildDiagnostic([BuildDiagnostic { kind: "PARSE_ERROR", … }])`. It
    now names the file and says what happened: `src/App.tsx: Unexpected token`.
  - The watcher matched its ignored directory names (`node_modules`, `dist`,
    `target`, …) **anywhere in the path**, so a project living in a directory
    called `target` — or a test fixture under `target/tmp` — had every one of its
    files ignored, and the symptom was a watcher that started, reported, and
    then reacted to nothing. They are matched below the watch root now.

- **An `index.html` target** (DECISIONS D61) — the document is the entry, and
  the tags in it name the build's inputs.

  ```json
  { "targets": { "web": { "entry": "index.html", "outdir": "dist" } } }
  ```

  ```html
  <!-- written -->                          <!-- built -->
  <link rel="stylesheet" href="./styles.css">
  <script type="module" src="./src/entry.client.tsx"></script>

  <link rel="stylesheet" href="/assets/styles-621d3b66.css">
  <script type="module" src="/assets/entry.client-fccaa347.js"></script>
  ```

  A server bundle's entry is a module, because the runtime starts at one. The
  browser does not — it starts at a **document**, and the module is something
  that document happens to reference. Naming the client entry in a config file
  *and* its built URL in the HTML meant two places that were one rename apart
  from disagreeing, with nothing to catch it.

  | | |
  | --- | --- |
  | `<script type="module">` | An **entry**: it and everything it imports become one browser bundle |
  | Everything else relative | **Copied** — stylesheets, favicons, images, classic scripts |
  | Both | **Content-hashed** into `<outdir>/assets`, so a deployment can cache the whole directory immutably |
  | Everything else in the file | **Untouched, byte for byte** — the title, the meta tags, the Open Graph block, the inline analytics snippet |

  That last row is literally true, and it is why the parser is a tokenizer that
  reports **byte spans** (`html5gum`, MIT). The rewrite is a splice into the
  original text, so the doctype's casing, the author's single quotes, their
  `&mdash;` and their stray whitespace inside a tag are never read, let alone
  rewritten — only the attributes being changed move. A tree-based parser would
  print the whole document back and normalise all of it.

  It is also a real tokenizer rather than a search for `src=`, which matters
  more than it sounds: a URL inside a `<script>` string, a CSS comment, an HTML
  comment or a `<textarea>` is **text**, and a build that treated one as a
  reference would fail on a page that is perfectly correct.

  **A relative path is an input; anything else is a URL.** `/assets/vendor.js`,
  `https://…`, `//cdn…` and `data:` are left exactly as written — one line of
  rule, and the escape hatch for anything the build should keep out of. A
  relative path that names nothing stops the build, because the alternative is
  finding it in a browser.

- **`esdev.json`** (DECISIONS D60) — what a project builds, in a file rather
  than on a command line.

  ```sh
  esdev build                      # every target
  esdev build --target=browser     # one of them
  ```

  ```json
  {
    "targets": {
      "server":    { "entry": "src/server.ts", "out": "dist/server.js",
                     "assets": ["index.html", "public"] },
      "browser":   { "entry": "src/entry.client.tsx", "outdir": "dist/client",
                     "platform": "browser" },
      "prerender": { "entry": "src/prerender.ts", "out": "dist/prerender.js",
                     "then": "run" }
    }
  }
  ```

  Every knob in this tool has been a flag until now, and for a *run* that is
  right: a flag is typed by a person, in view, once. A **build** is not that. An
  application that renders on the server and hydrates in the browser is two
  bundles from two entries with two shapes of output, and the site it prerenders
  is a third that has to *run* — none of which one command line can say. Spelled
  out in `package.json` scripts instead, it gets spelled out twice, once for the
  dev loop and once for the release, where the two quietly drift.

  Four keys carry the difference between the stacks, and nothing else changed:

  | | |
  | --- | --- |
  | `out` **vs** `outdir` | One file, or a directory. A dynamic `import()` emits a chunk beside its entry, and a build whose whole output is one named file has nowhere to put a second one |
  | `platform` | `server` (default) or `browser` — see below |
  | `assets` | Copied into the output: a file by name, a **directory by its contents**, so `public/styles.css` is served at `/styles.css` with nothing rewriting an href |
  | `then: "run"` | Execute the output once it is built. How a static site is generated without `esdev` knowing what one is: the bundle runs, and what it writes is the build's real output |

  A backend is one `out`; a frontend is a browser `outdir` plus a prerender
  target; a fullstack app is both. `esdev build <entry>` still ignores the file
  entirely, and a flag still beats it — `--minify` takes a release build of a
  project whose day to day is unminified.

  **`platform: "browser"` fixes a bug that was silent.** An application build
  asserts the `worker` condition, which is how `react-dom/server` hands over its
  Web Streams implementation rather than its `node:stream` one — correct for a
  server bundle and wrong for a client one, which wants `browser`. Conditions
  match in the order the *package author* wrote them (D40), so asserting
  `worker` at all was enough to win, and the failure was not at build time but
  in somebody's browser. A browser target now asserts `browser` instead, and
  gets rolldown's browser platform with it — the `browser` field, which predates
  `exports` and is still how a good deal of the registry redirects away from
  `node:` builtins.

  **The file is data, not a program.** Vite and Next both take an executable
  config and both are right to: theirs carry plugins, and a plugin is a
  function. `esdev` has no plugin API, no resolver hooks and no transform
  pipeline to configure, so a `.ts` config here would be a program whose entire
  content is data — and this file carries `permissions`, which means executing
  it to learn what a run may do would mean running guest code before that has
  been decided. The key names are chosen so a future `esdev.config.ts` can
  export the same shape and leave every existing `esdev.json` valid.

  **`esrun` does not read it, and will not.** A production binary that picks up
  a checked-in file granting itself capabilities is precisely what the
  capability model exists to prevent. `permissions` in the file shapes the child
  a developer's machine runs, which is how you develop *under* production's
  grants without being able to ship them by accident.

  A mistyped key is an error naming the key it was nearly (`outDir` →
  `outdir`), never a setting that silently does nothing; and `permissions` is
  translated into the flags it stands for and handed to the parser `esrun` uses,
  so the file cannot mean anything a command line could not.

- **`esdev build --lib`** (DECISIONS D59) — a source tree in, a publishable
  library out.

  ```sh
  esdev build --lib src            # src/** → dist/**.js + dist/**.d.ts
  ```

  `esdev build` was written for the artifact that gets *deployed*, and all four
  of its settings are right for that and wrong for a **library** — which is why
  this repository's own two drivers were built by `tsc` rather than by their own
  runtime's tool. A library is not the end of the line; it is an input to
  somebody else's build, so each of those decisions belongs to *them*:

  | | |
  | --- | --- |
  | Dependencies stay **external** | Inlining one publishes a private copy nobody can dedupe, override or patch |
  | Module structure **preserved** | A subpath in your `exports` map has to *be* a file |
  | **Nothing** defined, **no** condition asserted | `NODE_ENV` and `worker` freeze the consumer's environment into your package |
  | **`.d.ts`** beside each module | A library is a typed contract |

  **It takes a directory, not an entry, and that is the decision the rest
  follows from.** A bundle has one root — that is what makes it one file. A
  library has none: which modules a consumer may import is decided by your
  `exports` map, long after this build ran. So every module under the directory
  is built, and built as an *entry*, which is what keeps an export that no
  current caller uses. Found the hard way — an earlier version that took an
  entry shook `BLOCKING_COMMANDS` out of the Redis driver because only a test
  imported it, and the failure was a `SyntaxError` in the consumer rather than
  anything the build said. **An export nothing uses yet is not dead code in a
  library; it is the API.** Whatever really is dead, the consumer's build
  removes.

  Skipped: `*.test.*` and `.d.ts` files. `--out=<dir>` moves the tree
  (default `dist`).

  **The output directory is emptied first**, because the build owns it. Delete a
  module from `src` and without this its `.js` and `.d.ts` stay in `dist` for
  ever — and `"files": ["dist"]` puts them in the tarball, where a consumer can
  still import a module the library no longer has. An `--out` that holds your
  source or your project is *refused* rather than emptied: it is a path off a
  command line, and `--out=src` is one keystroke from `--out=dist`. An
  application build does not clean — its `--out` names one file, in a directory
  that may hold other builds and other people's files.

- **Declarations, derived from the source's own annotations** (DECISIONS D59) —
  emitted by `--lib` unless `--no-types` says otherwise.

  They are read off what the source *says*, never worked out by a checker: the
  same "erased, never checked" contract type-stripping has, and microseconds per
  file rather than a typechecker's pass. The price is TypeScript's
  `isolatedDeclarations` rule — an exported signature has to state its type:

  ```ts
  export const driver = defineDriver({ … });                     // ✗
  export const driver: Driver<Conn, Opts> = defineDriver({ … });  // ✓
  ```

  One that does not **fails the build with the whole list**, rather than getting
  a declaration that had to be guessed — a wrong `.d.ts` is worse than none,
  because it is believed. Measured before it was committed to: this
  repository's two drivers needed **nine annotations between them**.

  Verified against those packages, which is the only validation of a library
  builder worth having: both build into the tree `tsc` produced, their
  declarations typecheck under `tsc --noEmit` and a consumer resolves through
  them, and their unit suites pass unchanged under `esrun` against the
  `esdev`-built `dist/`.

- **`esdev build --lib --dts-bundle`** (DECISIONS D59) — every declaration in
  the library, linked into one `.d.ts`.

  ```sh
  esdev build --lib src --dts-bundle    # → dist/index.d.ts
  ```

  A package whose `exports` map has a single entry wants one declaration file,
  not a mirror of a source layout nobody outside the package should have to know
  about. **Nothing off the shelf does this**: `tsc` emits one `.d.ts` per source
  file and has no declaration-bundling mode (`--outFile` is a legacy
  `module: none/amd/system` feature), and rolldown's Rust crates have no `.d.ts`
  support at all — `rolldown-plugin-dts`, which its ecosystem uses, is an npm
  package rather than a crate. So the linker is written here, over the `oxc`
  parser and semantic analysis already in the tree.

  What it does, and each is a property a test pins against real output:

  | | |
  | --- | --- |
  | **Reachable, not everything** | Everything the entry's exports name, transitively |
  | **Inlined but not exported** | A type reachable only *through* a public one is present without widening your surface |
  | **Collisions renamed** | Two modules with `Options` become `Options` and `Options$1`, every site rewritten |
  | **Cycles followed** | `Tree` ↔ `Leaf` is ordinary in a type graph |
  | **Dependencies stay imports** | The same line `--lib` draws for JavaScript, and `import type` is kept |
  | **JSDoc byte for byte** | It is what an editor shows on hover |

  **Declarations travel as text, not as an AST.** Each one carries the bytes
  that produced it plus the byte ranges where a module-scope name appears, so a
  rename is a splice. That is what keeps JSDoc exactly as written — reprinting
  an AST reflows it — and it means no parser arena has to outlive the module it
  came from.

  **A rename is only sound if every site was found**, so the sites come from
  semantic analysis rather than a walk over the type syntax: `extends`, a mapped
  type's `keyof`, both branches of a conditional type, a default type argument.
  A hand-written walk would silently miss the corner nobody enumerated.

  A construct that cannot be linked into one file — a namespace import,
  `export =`, a module augmentation — **stops the build and names itself**,
  rather than being dropped into output that looks fine. A `.d.ts` is believed:
  nothing runs it and no test covers it. Build without `--dts-bundle` and the
  construct stands as written.

  Keep the per-module declarations if your `exports` map has subpaths —
  `@you/pkg/pool` has to find a real `pool.d.ts`.

  Verified against the two drivers again: `@opentf/esrun-postgres`'s 8 modules
  link into one 253-line declaration and `@opentf/esrun-redis`'s 14 into one of
  1269, both typecheck under `tsc --noEmit`, and consumers resolve through them
  — including the three names redis had to rename, whose public spellings the
  export block restores (`MessageContext$1 as MessageContext`). A deliberately
  wrong consumer is still rejected, which is what says the renames kept their
  identities rather than merely compiling.

## [0.1.0] - 2026-08-12

The first release. Everything below landed as one increment per feature
(DECISIONS D59) and is published together.

### Added

- **`esdev`, a second binary for local development** (DECISIONS D59). `esrun` is
  the production server runtime and stays narrow on purpose — no inspector port,
  no file watcher, no test discovery, nothing that could weaken the capability
  model it exists to enforce. That narrowness bills the developer's inner loop,
  and `esdev` is the binary that pays it.

  ```sh
  cargo build-dev          # → target/release/esdev
  esdev app.mjs            # the same run esrun gives, same flags, same grants
  ```

  This first increment is the foundation rather than the features: `esdev` runs
  a module or an inline snippet with `esrun`'s entire flag vocabulary, and does
  it by *sharing* the code rather than copying it. Watching, the inspector, the
  REPL, `test` and `build` land on top of this.

  **A program cannot behave differently under the two.** Everything that decides
  how a run behaves — the baked prelude snapshot, the D38 permission grammar,
  the provider wiring, the drive loop, graceful shutdown, the error block — moved
  into a new internal crate, `es-runtime-cli-common`, which both binaries sit on.
  Neither has a second copy of any of it, so they cannot drift; the dependency
  order is now `… → default-providers → cli-common → {runtime-cli, dev-cli}`.
  The snapshot is built once there too, so a second binary costs no second V8
  snapshot build.

  `esrun` is unchanged — same flags, same messages, same behaviour, verified by
  its existing 290-test suite passing untouched. `esdev` is **not** a deployment
  target and its `--help` says so; it is deliberately absent from the release
  manifest, so nothing new is published yet.

- **TypeScript and JSX in `esdev`** (DECISIONS D59) — `.ts`, `.tsx`, `.mts`,
  `.cts` and `.jsx` are stripped to JavaScript as they load, via
  `oxc_transformer`.

  ```sh
  esdev app.ts        # types erased on the way in
  esdev app.tsx       # …and JSX compiled
  ```

  It applies to the **entry file and everything it imports** — two different
  code paths, since the entry is read directly and imports come through the
  loader, and a transform wired into only one of them works on a hello-world
  and fails on every real program.

  **Types are erased, never checked**, the same contract Node's
  `--experimental-strip-types` and Bun have: a type error is your editor's job
  and `tsc --noEmit`'s, not something to put on the critical path of every run.

  **Import specifiers are left exactly as written.** `import './app.ts'` names
  the file that exists; there is no extension guessing, and `./app.js` does not
  resolve to `app.ts`. Resolution stays the loader's contract (D21/D40) — a
  transform that widened it would make `esdev` resolve differently from
  `esrun`, which is the one thing these two binaries must never do.

  JSX targets the automatic runtime, `react/jsx-runtime` by default, redirected
  per file with `/** @jsxImportSource remix/ui */`. A `.js` file is passed
  through untouched rather than reprinted, so its stack traces keep their own
  line numbers.

  **`esrun` is unaffected and still refuses the same file** — a test asserts
  exactly that, because the moment it passes, TypeScript has leaked into the
  production binary. `oxc` is a dependency of `dev-cli` alone.

- **`esdev build`** (DECISIONS D59) — a server entry and its dependencies, as
  one ES module, via `rolldown`.

  ```sh
  esdev build server.mjs                 # → dist/server.js
  esdev build src/app.ts --out=dist/app.js --minify
  ```

  **This is what makes the npm ecosystem reachable without weakening `esrun`.**
  The runtime loads ES modules only (D22) and much of the registry — React
  among it — still ships CommonJS. The conversion happens here, at build time,
  on the developer's machine; what `esrun` receives is ordinary ESM and the
  non-goal holds completely.

  **And it shortens the production command line.** An unbundled program needs
  `--allow-imports`, because the loader must walk `node_modules` at runtime. A
  bundle has no imports left to resolve:

  ```sh
  esrun --deny-all --allow-imports --allow-listen=8080 app.js    # unbundled
  esrun --deny-all --allow-listen=8080 dist/app.js               # bundled
  ```

  Four settings are why this is a command rather than a note telling you which
  flags to pass, and each fails *silently* when wrong: `runtime:*` stays
  **external** (it is served by the runtime and has no file behind it —
  inlining it yields a bundle that dies on its first import); output is
  **ESM**; `process.env.NODE_ENV` is **defined** to `"production"` (packages
  branch on it before doing anything, and this runtime has no `process`
  global); and the **`worker` condition** is asserted, which is how a package
  hands over its Web-API build instead of its `node:` one.

  `--conditions=<list>` adds to the defaults rather than replacing them, and
  `--define=<name>=<value>` overrides or extends the replacements. The runtime's
  own condition set stays standards-only (D40) — a condition changes which code
  runs, so it is chosen in a build you ran on purpose, not by a server resolving
  imports under load.

  Verified end-to-end: React 19 streaming SSR behind Hono, from CommonJS npm
  packages, bundled and then served by `esrun --deny-all --allow-listen` — one
  capability, and none of the four settings passed by hand.

- **`esdev --watch`** (DECISIONS D59) — rerun the program when its source
  changes.

  ```sh
  esdev --watch --deny-all --allow-listen=8080 server.mjs
  ```

  **A restart drains rather than drops.** The program runs in a child process
  and a restart is a `SIGTERM` — the same graceful stop production gets, so the
  Phase 14 shutdown path stops accepting, answers the requests already in
  flight, and only then exits. Saving a file while a request is open does not
  kill that request; verified with a two-second handler edited mid-request,
  which still returned its response. `--shutdown-grace` bounds the wait, after
  which the process is killed.

  A child process rather than an in-place teardown, because a fresh process
  cannot carry anything forward — no leaked socket, no wedged isolate poisoning
  the next run — and the prelude snapshot makes starting one cheap.

  Watched: the project root (nearest `package.json`, the same root the loader
  detects) or the entry's directory, minus `node_modules`, `.git`, `dist`,
  `target` and `.cache`, and only for source extensions. A program that exits
  leaves the watcher up, waiting for the next change.

- **`esdev test`** (DECISIONS D59) — find the test files, run each in its own
  process, report.

  ```sh
  esdev test              # every *.test.{js,mjs,ts,tsx,jsx}
  esdev test math         # ...whose path contains "math"
  esdev test --file=x.test.ts
  ```

  **One process per file.** A file that wedges, exhausts its heap or calls
  `exit()` cannot decide the fate of the others, and a global one file leaves
  behind is not visible to the next.

  **The test file is the entry**, not something a generated driver imports —
  which is not a stylistic choice: module resolution is jailed to the project
  root detected from the entry's own directory (D25), so a driver in a temp
  directory could not import a test file in the project at all. The harness is
  prepended to the file's own source through the same `SourceTransform` seam
  that strips TypeScript, so the file keeps its path, its jail, its relative
  imports and its `.ts` handling.

  The globals are the ones this repository's own conformance suite uses —
  `test`, `assert`, `assertEquals`, `assertThrows`, `assertRejects` — so a
  developer reading the runtime's tests and writing their own does not learn two
  vocabularies. `test` accepts async functions; failures are collected rather
  than aborting the file.

  The harness is injected as a **single line**, so a failing assertion still
  names the line the developer wrote rather than one thirty lines further down.

- **`esdev --inspect`** (DECISIONS D59) — a debugger, over the Chrome DevTools
  Protocol, in the binary that is not a deployment target.

  ```sh
  ES_RUNTIME_INSPECTOR=1 cargo build-dev     # the build that has one

  esdev --inspect app.ts            # 127.0.0.1:9229; attach and set breakpoints
  esdev --inspect-brk app.ts        # ...and stop before the first statement
  esdev --inspect=9300 app.ts       # a port, an address, or both
  ```

  Chrome's `chrome://inspect`, VS Code and any other CDP client attach to it:
  the `/json/version` and `/json/list` endpoints describe the target, sources
  arrive with their real `file:` URLs so breakpoints set by URL land in the file
  you are looking at, and a paused program is genuinely stopped — locals read
  through `Debugger.evaluateOnCallFrame`, nothing else running meanwhile.

  **Off unless the build asked for it, and `esrun` cannot have it at all.** An
  inspector port is a total bypass of the capability model: attach and you own
  the isolate, whatever `--deny-all` said. So the V8 half is compiled only when
  `ES_RUNTIME_INSPECTOR=1` is set for the build — an environment variable read
  by a build script rather than a Cargo feature, because Cargo unifies features
  across everything built in one invocation and a feature declared by `esdev`
  would also be on in the `esrun` beside it. `esrun`'s build script now *refuses
  to build* while that variable is set, so one invocation can never produce
  both. A build without it accepts `--inspect` and fails with the line telling
  you how to get one, rather than listening on nothing.

  The endpoint binds loopback by default and warns — rather than refuses — when
  told to bind elsewhere, and `esdev --watch --inspect` reclaims its port across
  a restart. **Known limitation:** `console.log` still goes to the terminal, not
  the debugger's console pane.

- **`esdev --trace-permissions`** (DECISIONS D59) — run the program once, and be
  told the `esrun` line to deploy it with.

  ```sh
  esdev --trace-permissions app.mjs
  ```
  ```text
  esdev: the permissions this run used

    read      fs_read
    imports   import
    net       fetch
    env       process_env

    esrun --deny-all --allow-read --allow-imports --allow-net --allow-env app.mjs
  ```

  This is the gap D59 was written about: `esrun` grants everything by default and
  can be narrowed to nothing, but **nothing helped a developer arrive at the
  right flags**, so in practice they shipped the default.

  What it records is the capability check itself, at op dispatch — the only place
  that knows what a program *reached for* rather than what it was handed. So it
  reports the ones it asked for and **was refused** too, which are listed and
  deliberately left out of the line: whether a refusal was correct is not a
  trace's call. Workers are traced into the same report, on their own threads and
  their own isolates — their grants are set at the spawn, which is where they are
  hardest to get right. The report is printed however the run ended, including
  the `process.exit()` and `^C` paths, which for a server is every run.

  Scopes are not traced: the line grants each capability unnarrowed, and narrowing
  it (`--allow-read=./data`) is still yours. The hook is an `Option` read once per
  dispatch and `None` in every `esrun` run.

- **`esdev --install-types`** (DECISIONS D59) — the `runtime:*` type
  definitions, in your editor.

  ```sh
  esdev --install-types
  ```

  It adds [`@opentf/esrun-types`](https://www.npmjs.com/package/@opentf/esrun-types)
  as a dev dependency — with the package manager your lockfile names (bun, pnpm,
  yarn, npm) — and registers it in `compilerOptions.types`, creating a
  `tsconfig.json` if there is none or merging into an existing one without
  touching your other settings. A JSONC config (comments, trailing commas) is
  left untouched with the lines to add printed instead, because re-emitting it
  from a JSON value would silently delete the comments.

  This was `esrun types --install`, and it is rewritten rather than moved: the
  definitions are published to npm, so nothing fabricates a package under
  `node_modules/@opentf/esrun` any more and no binary carries a copy of them.
  A command whose entire effect is to write into `node_modules` and rewrite a
  `tsconfig.json` is development tooling; `esrun` is the binary that should have
  none.
