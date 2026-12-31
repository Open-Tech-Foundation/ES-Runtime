# Changelog for `@opentf/esrun-types`

All notable changes to **`@opentf/esrun-types`**, the TypeScript definitions for
ES Runtime's `runtime:` standard modules, are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

This package describes a surface it does not implement, so its releases track
the runtime's: a `runtime:` module that gains, loses or changes an export shows
up here in the same release that ships it. The project is pre-`1.0` and that
namespace is unstable until the API freeze (SPEC §14), so a type can change in a
minor release. See the root [CHANGELOG.md](../../CHANGELOG.md) for the runtime
itself.

## [Unreleased]

## [0.28.0] - 2026-12-31

### Added

- `runtime:queue`: `TaskQueue`, `defineTask()`, `sqlite()` and their types.
- `sourcemap` on `PluginContext`: whether a `map` a hook returns is used.
- `base` on `PluginContext`, and `BASE_URL` on `import.meta.env`: the path a build
  is served under.

## [0.27.0] - 2026-12-22

### Added

- `executeScript()` on `SqliteConnection`, and `SqlitePooled`, the type of a
  pooled SQLite connection.

## [0.26.0] - 2026-12-09

### Added

- `ServeOptions.maxRequestBodySize`.

### Changed

- `WorkerOptions.permissions` says that naming a permission the spawning agent
  does not hold throws `NotAllowedError` (`ERR_CAPABILITY_DENIED`), as esrun
  now does.
- `WorkerOptions.memory` says it holds `ArrayBuffer` storage too, and that
  the out-of-memory error carries `ERR_WORKER_OUT_OF_MEMORY` on `code`.

## [0.25.0] - 2026-11-26

### Added

- `runtime:images`: animations (`animated` and `pages` options, `frame()`,
  `stackFrames()`, `loop`/`delay` on `gif()`, `webp()` and `jxl()`, GIF's
  `interFrameMaxError`, `interPaletteMaxError` and `keepDuplicateFrames`,
  `metadata().frames`), `rotate(angle, { background })` by any angle,
  `affine()`, `timeout()`, and `{ signal }` on every terminal (runtime D255).

### Changed

- `Isolate.prepare` documents what a prepared isolate costs and that a count
  past 90% of the memory limit rejects (runtime D250).

- `IsolateOptions.cpuTime` documents its default, `1000`, and that there is no
  unbounded value (runtime D237).

## [0.24.0] - 2026-11-18

### Fixed

- `FsFile.type` is declared: the media type a file's extension names, which the
  runtime has had and the React fullstack template reads. Its absence failed a
  freshly created project's `typecheck`.

## [0.23.0] - 2026-11-17

### Added

- `Isolate`, `IsolateOptions`, `IsolateCode`, `IsolateExports` and `host` in
  `runtime:workers` (DECISIONS D227): small sandboxed agents on a shared pool,
  reached through their exports and the `host` functions they are handed.
  `permissions` is typed `never`, since an isolate can be granted nothing.
- `IsolateOptions.cpuTime`: the most CPU milliseconds one turn of an isolate
  may use.
- `Isolate.prepare(count)`: isolates built ahead of time.
- `import.meta.env` — `MODE`, `DEV`, `PROD` and `PUBLIC_*` names
  (`string | undefined`) — as `esdev build` compiles it into a bundle; the
  `ImportMetaEnv` interface merges, so a project can declare its own variables.
  `MODE` includes `"test"`, what `esdev test` gives it.
- `runtime:build`'s `mode` option (DECISIONS D223).

- `import.meta.hot.on(event, cb)` and `off(event, cb)`, and the
  `EsdevServerUpdate` payload of `esdev:server-update`, which `esdev start`
  sends after a server restart (DECISIONS D219).

## [0.22.0] - 2026-11-11

### Added

- `secureTransport`, `cert` and `key` on `runtime:websocket`'s `serve()`.
- `decompress` on `RequestInit` (D210): `false` returns a compressed response
  body as the server sent it.

## [0.21.0] - 2026-11-03

### Added

- Mutual TLS, rotation and revocation (D200–D202): `runtime:net`'s
  `PeerCertificate`, `SecureContext` and `Pem`; `requestCert`, `ca` and `crl`
  on `listen` and `serve`; `cert`/`key` on `connect`; `setSecureContext` on
  `Listener` and `Server`; `peerCertificate` on `SocketInfo` and the `serve`
  handler's info; `tls` on `RequestInit`; `sslCert`/`sslKey` and MongoDB's
  `cert`, `key`, `tlsCertificateKeyFile` and `MONGODB-X509`.

### Changed

- `runtime:net` `connect`'s `ca` says it adds to the process trust store, the
  bundled roots or what `--tls-ca` lists (D197).

## [0.20.0] - 2026-10-28

### Added

- `environment()` in `runtime:process` (D192).
- `JSONC` and `JSON5` in `runtime:serialization`: `parse`, `stringify`,
  `validate` and `edit`, with `JSONPath`, `JSONReviver`, `JSONReplacer` and
  `JSON5StringifyOptions`.

### Changed

- The `resolve()` example in `runtime:build` names `@opentf/afw`, the package
  OTF Web was renamed to.

## [0.19.0] - 2026-10-27

### Added

- `runtime:pdf`: `PDF` and `PDFEdit`, with the open, save, encrypt and
  sanitize options and the page, text, character, outline, bookmark,
  destination, attachment and sanitize-report shapes.
- `runtime:serialization`: the `BSON` namespace — `encode`, `decode`,
  `validate`, and the `ObjectId`, `Decimal128`, `UUID`, `Timestamp`, `Binary`,
  `Code`, `BSONRegExp`, `MinKey`, `MaxKey` and `Double` classes.
- `runtime:db`: the `mongodb` driver, `MongoConnection`, `MongoDb`,
  `MongoCollection<T>`, `MongoCursor<T>`, `MongoSession`, `MongoTransaction`,
  `TransactionOptions`, `ReadPreference`, `MongoOptions`, `Filter<T>`,
  `UpdateFilter<T>`, the call and write options, and the write results.

## [0.18.0] - 2026-10-21

### Added

- `runtime:archive`: `Archive`, `ArchiveEntry`, the build/read input and
  options types, `ArchiveFilter`, `ExtractResult`, the entry metadata shape,
  and `Archive`'s async metadata iterator (DECISIONS D174). `ArchiveFilter` is a glob, a list of
  globs, a `RegExp` or a predicate; `ExtractOptions` adds `filter` to the
  limits `extract()` takes; `ArchiveOptions` adds `level`.
- `runtime:images` (DECISIONS D181): `Image.extend`, `trim`, `composite`,
  `keepExif`, `keepXmp`, `keepMetadata`, `withXmp`, `withMetadata`, `jxl` and
  `stats`; the format methods' new options; `"jxl"` in `ImageFormat`; and
  `Blend`, `ExtendOptions`, `TrimOptions`, `CompositeOverlay`,
  `ChromaSubsampling`, `PaletteOptions`, `ChannelStats` and `ImageStats`.
  `ImageMetadata` gains `channels` and sharp's optional source fields.
- `runtime:images` (DECISIONS D182): `ImageOptions.raw`, `{ create }` as an
  `ImageInput`, `Image.raw()` and `Image.convolve()`, `"raw"` in
  `ImageFormat`, `raw` on `CompositeOverlay`, and `RawOptions`,
  `CreateOptions` and `RawDepth`.

### Changed

- `CSVOptions` docs: `trim` also skips blanks around a quoted field, `comment`
  cannot be the delimiter, the quote or a line break, and `cast` keeps an
  integer past 2^53 - 1 as a string.

## [0.17.0] - 2026-10-17

### Added

- `runtime:serialization`: the `CSV` namespace with `CSV.parse`, `CSV.build`,
  `CSV.validate`, `CSV.DecoderStream`, `CSV.EncoderStream`, and the
  `CSVOptions`/`CSVValidateOptions` types (DECISIONS D169).

## [0.16.0] - 2026-10-15

### Added

- `runtime:path`: `toSlash`, the forward-slash form of a path.
- `runtime:images`: `Position` and the `position`/`withoutReduction` resize
  options, `modulate`'s `lightness`, the adjustments `negate`, `gamma`,
  `linear`, `threshold`, `tint`, `greyscale`, `recomb`, `ensureAlpha` and
  `removeAlpha`, the `page` open option and `ImageMetadata.pages`.

## [0.15.0] - 2026-10-14

### Added

- `runtime:hashing`: `totp` and `TotpOptions` (DECISIONS D164).
- `runtime:http`: `Webhook` and `WebhookVerificationError` (DECISIONS D163).
- `runtime:http`: `CSRF` with `CSRFGenerateOptions` and `CSRFVerifyOptions`
  (DECISIONS D162).
- `runtime:http`: `CookieMap.setSigned`/`getSigned`, `setSealed`/`getSealed`
  and the `CookieSecrets` type (DECISIONS D161).

## [0.14.0] - 2026-10-07

### Added

- `runtime:images`: `Image`, its options, `ImageMetadata` and the
  `ERR_IMAGE_*` codes (DECISIONS D159).

## [0.13.0] - 2026-10-01

### Added

- `Plugin.finish` and `FinishedTarget`: the hook a release `esdev build` calls
  once every target is staged (esdev D153).

## [0.12.0] - 2026-10-01

### Changed

- **Breaking: `runtime:build`'s `PluginContext` matches what esdev hands a
  hook.** `refresh` is gone; `command`, `platform`, `target` and `hot` are
  added (esdev D148). The obsolete `addWatchFile()` and `emitFile()`, left
  over from a second declaration of the interface that TypeScript merged into
  the first, are removed: a dependency is returned in `dependsOn`, and a file
  is emitted with `emit()`.

### Added

- `runtime:build`'s `Plugin.html` hook, with `HtmlResult`, `HtmlTag` and
  `PluginContext.bundle` (esdev D151).

- `runtime:db`'s built-in `postgres` driver, with `PgConnection`, `PgOptions`,
  `PgPooled`, `PgPoolOptions`, `PgRow`, `PgServerMessage` and `PgValue`.
- `runtime:db`'s built-in `mysql` driver, with `MySqlConnection`,
  `MySqlOptions`, `MySqlPooled`, `MySqlPoolOptions`, `MySqlRow` and
  `MySqlValue`.

## [0.11.0] - 2026-09-29

### Added

- `runtime:http` declares `Cookie`, `CookieMap`, `CookieInit` and
  `CookieStoreDeleteOptions`, and a handler's request is a `ServerRequest` with
  `cookies`.

- `runtime:process` declares `stdin` and its `StdIn` interface (`readable`,
  `lines()`, `question()`, `setRawMode()`, `isRaw`, `isTTY`).

- `runtime:process` declares `parseArgs` with `ParseArgsConfig`,
  `ParseArgsOptionConfig`, `ParseArgsToken` and `ParsedResults`. `values` is
  typed from the declared options: a `string` or `boolean` (an array for
  `multiple`), and present whenever the option has a `default`.

- `runtime:net` declares Unix domain sockets: `connect({ path })` with
  `UnixAddress` and `UnixConnectOptions`, and `listen({ path })` returning a
  `UnixListener` whose `addr` is `{ path }`.

## [0.10.0] - 2026-09-28

### Changed

- Update the `ExpectTypeOf` documentation to refer to `esdev typecheck`, the
  renamed command for checking type assertions.

## [0.9.0] - 2026-09-25

### Added

- **Hibernatable WebSockets** — `DurableSocket`, the socket methods on
  `DurableContext`, the `webSocketMessage`/`webSocketClose`/`webSocketError`
  handlers, and references that accept a connection for a `DurableSocket`
  parameter.

## [0.8.0] - 2026-09-25

### Added

- `AlarmOptions.onError`'s third argument, the worker it happened to.
- `TaskInfo.id`/`parentId` describe a task (the root, a timer firing, a
  request), not a promise (DECISIONS D131).
- `DurableErrorCode.Cycle` (`ERR_DURABLE_CYCLE`, DECISIONS D130).
- **Durable-worker shards** — `shards`, `module` and `permissions` on
  `DurableConfig`, and `DurableErrorCode.ShardLost`.
- **`toMatchScreenshot`** on `Matchers`, and `ScreenshotOptions`.
- **Benchmarks** — `bench` in `TestContext`, `Bench` (with `from`),
  `BenchTask`, `BenchOptions`, `BenchTaskOptions` (with `writeResult`),
  `BenchTimer`, `BenchResult` (with `warnings` and `stored`),
  `BenchResultData`, `BenchStatistics`, and the `toBeFasterThan`/`toBeSlowerThan`
  matchers.
- **`test.concurrent`, `test.sequential`, `describe.concurrent`,
  `describe.sequential`** and `concurrent` in `TestOptions`/`DescribeOptions`.
- **`expectTypeOf` and `assertType`**, with `ExpectTypeOf`, `TypeMismatch` and
  `TypeCheckFailed`.
- **Tags** — `tags` in `TestOptions`, `DescribeOptions`, the augmentable
  `TestTags` and `TagName`, and `matchesTags`.
- **`test.extend` and the test context** — `TestAPI<Fixtures>`, `TestContext`,
  `FixtureOptions`, `FixtureHelpers`; `TestBody`, `Register` and `TestFn` take
  the fixtures as a type parameter, and `beforeEach`/`afterEach` take the
  context (`EachHook`).
- **`unrefTimer` and `refTimer`** in `runtime:process`.
- **`inject`**, with the `ProvidedContext` interface to declare provided keys
  and the `GlobalSetupContext` a global setup's `setup` receives.
- **The new matchers and `expect` utilities** — `toHaveBeenCalledBefore`,
  `toHaveBeenCalledAfter`, `toHaveBeenCalledExactlyOnceWith`, the
  `toHaveResolved*` family, `toBeNullable`, `expect.arrayOf`,
  `expect.schemaMatching`, `expect.fail`, `expect.addEqualityTesters` and
  `expect.addSnapshotSerializer` — with the `StandardSchemaV1`,
  `EqualityTester`, `TesterContext` and `SnapshotSerializer` types, and
  `settledResults`, `contexts` and `invocationCallOrder` on `MockRecord`.
- **`clock.freeze(options)`** with the `FreezeOptions` and `Fakeable` types, and
  `clock.advanceToNextFrame` and `clock.runMicrotasks`.
- **`mock.when`** with the `When`, `WhenOptions` and `AnswerOptions` types, and
  the `toHaveBeenExhausted` matcher; **`mock.env`**; and, on `Mock`,
  `mockThrow`, `mockThrowOnce`, `withImplementation`, `getMockImplementation`
  and `Disposable`.
- **`mock.module` and `mock.importActual`** in `runtime:test`. A `mock.module`
  call with an async factory is typed to return `Promise<void>`.
- **`runtime:test`'s new utilities** — test options (`timeout`, `retry`) and
  `test.fails`; `expect.extend` with the `MatcherResult`, `MatcherContext`
  and `CustomMatcher` types, and an `AsymmetricMatchers` interface to augment;
  `expect.soft`, `expect.assertions`, `expect.hasAssertions`,
  `expect.unreachable`, `expect.poll`, `expect.closeTo` and `expect.not`;
  `onTestFinished`, `onTestFailed` and `waitFor`; `toSatisfy`, `toBeOneOf` and
  the DOM matchers.
- **`toMatchInlineSnapshot` and `toThrowErrorMatchingInlineSnapshot`**.
- **The `repeats` test option.**

### Changed

- `DurableConfig.dir` says a relative path is relative to the working
  directory, not the entry file (DECISIONS D129).

## [0.7.0] - 2026-09-23

### Added

- **`runtime:test`'s `toHaveBeenCalledOnce()` and accessor `spyOn`** —
  `toHaveBeenCalledOnce()` asserts a mock was called exactly once, and
  `spyOn(object, key, accessType)` with `"get"` or `"set"` watches one
  accessor of a property while preserving the other.

## [0.6.0] - 2026-09-20

### Fixed

- Fix `tsr lint:ci` on main: apply Biome's format/organize-imports fixes in the
  type tests, add the unused `dropped` binding to its `void` tuple, and assert
  the two `void`-returning calls through a `() => void` (a `void` variable
  annotation and `return <void>` are both lint errors).

## [0.5.0] - 2026-09-15

### Added

- **`runtime:context`** — `Context<T>`, `ContextOptions<T>` and `TaskInfo`, with
  `createContext`, `snapshot`, `bind`, `withTrace` and `currentTask`.
  `createContext<T>()` carries its value type through `.get()` and `.run()`, so
  a context declared to hold a `Request` cannot be `run()` with a string.
  `bind<F>` returns the same signature it was given rather than widening to
  `Function`, which is what lets a bound callback stay assignable to the
  parameter it came from.

- **`runtime:diagnostics`** — `SpanRecord`, `Filter`, `Batch`, `Subscription`,
  `SpanKind`, `SpanStatus`, `AttributeValue`, `HandleGroup`, `Histogram`,
  `Metrics`, `ProcessMetrics`, `GcMetrics` and `Span`, with `subscribe`,
  `inventory`, `metrics` and `span`.
  - `span` is **two overloads**: the handle form `span(name, options?)` returns
    a `Span`, and the scoped form `span(name, options, fn)` returns exactly what
    `fn` returned — including its `Promise`. Declared in that order so a callback
    argument selects the second rather than being rejected by the first.
  - `attributes` is `Readonly<{ [key: string]: AttributeValue }>`, so a nested
    object is a type error where it would otherwise have been silently dropped
    host-side.

- **`runtime:process` gains `memoryUsage()`, `cpuTime()` and `uptime()`**, with
  `MemoryUsage`. All three are per **agent**, which the doc comments say at each
  one because the same names are process-wide in Node and the difference does not
  show up in the signature. `PermissionName` gains `diagnostics` and
  `diagnostics-detail`, without which `permissions.has("diagnostics")` — a call
  the runtime answers — did not compile.

- **`runtime:http`'s `ServeOptions` gains `trustTraceHeaders`**.

- **Type tests for both new modules** — `test/runtime-context.types.ts` and
  `test/runtime-diagnostics.types.ts`, run by `tsr typecheck`. They pin the
  overload resolution above and the `@ts-expect-error` cases that matter: a
  nested attribute value, a callback taking arguments, and the fields this
  surface deliberately does not have (`record.origin`, `Metrics.poolSaturation`,
  a per-space GC breakdown, a resource on a `HandleGroup`).

### Fixed

- **`PermissionName`'s documentation had detached from it.** The comment
  listing what each capability buys sat above `MemoryUsage` rather than above
  the type it describes, so the editor showed nothing on hover.

## [0.4.0] - 2026-09-01

### Added

- **`runtime:test`'s `it`, `suite`, and the table forms** — `Each`, `TestFn`,
  and `.todo`/`.skipIf`/`.runIf`/`.each` on both `test` and `describe`. A row
  written `as const` is a tuple and its body's parameters are checked against
  it; a plain array row infers as an array, which is TypeScript's rule rather
  than a looseness here, and the type test pins both.

- **`runtime:test`'s `expect`, `mock` and `clock`** — `Matchers`,
  `AwaitedMatchers` and `Assertion` for the matcher vocabulary (including
  `.not`, `.resolves`/`.rejects` and the asymmetric factories on `expect`
  itself), and `Mock`/`MockRecord` for a recording function. Without these a
  `.ts` test file referenced undeclared names and `tsc --noEmit` failed on a
  suite that ran perfectly — the failure `runtime:test` was made a module to
  avoid.

- **`runtime:test`'s `describe`**, and `.skip`/`.only` on it and on `test`.
  `test` becomes a callable object rather than a function declaration so the two
  can hang off it.

- **`runtime:fs`'s `symlink(target, path, options?)`**, with `SymlinkOptions`.

### Fixed

- **`PooledConnection` declared that it implements `Connection` and did not.**
  It was missing `subscribe`, `unsubscribe`, `subscribed`, `subscriptions`,
  `usable` and `reusable` — all six of which the implementation has — so the
  class was a `TS2420` for anyone who type-checked this package's declarations
  rather than skipping them. `subscribe` and `unsubscribe` return `Promise<never>`,
  because a pool refuses both: a subscription needs a connection of its own.

  Found by giving the package a `tsconfig.json` with `skipLibCheck: false` and
  a `test/` of `@ts-expect-error` cases, now run by `tsr typecheck`. These
  declarations describe a surface they do not implement, so nothing else could
  catch them being wrong — the runtime's own suite proves the code works and
  would go on passing while the types beside it said something else.

### Changed

- **`HookFilter` names `id`, `code` or both.** It was an interface with two
  optional keys, which made `filter: {}` — and, through structural typing, a
  bare `filter: /\.mdx$/` — legal to write and a catch-all to run. It is a
  union of the two one-key-required shapes now, so the editor refuses what the
  runtime refuses.

### Fixed

- **`EmittedFile` was declared twice** in `runtime-build.d.ts`, which is a
  duplicate-identifier error for anyone typechecking against it. One copy left.

## [0.3.0] - 2026-08-19

### Added

- **`runtime:workers` — the durable-worker surface**, in a declaration file of
  its own (`runtime-workers.d.ts`), referenced from `index.d.ts`.

  `DurableWorker` and `DurableRef<T>` are the pair that carries the design into
  the type system: `Cart.get("u_42")` is a *reference*, not an instance, so
  every method on it comes back as a promise whether the class wrote it `async`
  or not — which is what a call that crosses into the runtime actually is.

  With them: `DurableState` and `DurableContext`, the collection surface
  (`DurableCollection`, `DurableQuery`, `DurableSchema`, `DurableWhere`,
  `DurableTest`, `DurableField`, `DurableKeyRange`), the alarm surface
  (`DurableAlarm`, `AlarmScheduler`, `AlarmOptions`), `DurableWorkerInfo`,
  `DurableConfig`, `configure()`, and `DurableError` with its `DurableErrorCode`
  table. See the root [CHANGELOG.md](../../CHANGELOG.md) for the runtime side
  (DECISIONS D80–D82).

- **`runtime:process`: `stdout` and `stderr`.** A `StdStream` — `write(chunk)`
  for exactly those bytes with **no newline added**, plus `isTTY`, `columns` and
  `rows`. The size members are `number | undefined`, deliberately: a host that
  cannot answer says so rather than reporting a plausible 80, and the type is
  what makes a caller write `stdout.columns ?? 60`.

- **`runtime:test`: the lifecycle hooks.** `beforeAll`, `afterAll`, `beforeEach`
  and `afterEach`, and the `Hook` type they take.

- **`runtime:build`: what a failed build is.** `BuildError` and `BuildFailure` —
  `errors` is the whole batch, each with `message`, `id`, `plugin`, `kind`,
  `line`, `column` and `frame`. The nullable members are typed `| null` rather
  than optional, because a diagnostic that pointed at no place still carries the
  field.

- **`runtime:build`: the `bundle` hook**, with `BundledFile` — the discriminated
  union of `{ type: "chunk", … }` and `{ type: "asset", fileName }` a plugin is
  handed after the graph is split. It carries no `code`, and the type says so.

- **`runtime:build`: `facadeModuleId` on `OutputChunk`** — the module a chunk
  *is*, `string | null`.

- **`runtime:build`: `PluginJsx`**, the `jsx` a plugin declares alongside its
  hooks — what it needs the *compiler* to do, which no hook signature can
  express.

- **`runtime:build`: `PluginContext` gains `type` and `refresh`.** Both
  optional, because both are present only for the hook and the build that has
  them: `type` on `transform`, `refresh` only while the dev loop is running that
  target hot.

### Changed

- **`test()`'s documentation says tests run one at a time.** No signature moved.
  The old doc comment promised the opposite — *"tests are not queued: each one
  starts when `test()` is called"* — which is now false, and a doc comment that
  is false about ordering is worse than none: it is what a reader reaches for
  before writing a suite that shares a database.

## [0.2.0] - 2026-08-17

### Added

- **`import.meta.hot`**, the hot-replacement API `esdev start` provides:
  `accept` in its four forms, `signal`, `keep`, `dispose`, `data`, `decline` and
  `invalidate`.

  Not a `runtime:` module, and here for the same reason `runtime:build` is — the
  surface exists only under `esdev`, and a project written against it still has
  to typecheck. It is **optional** (`hot?`), because `esrun` injects nothing and
  a deployed build has no such property, which makes `if (import.meta.hot)` the
  shape that compiles for both.

### Changed

- **`runtime:build`'s options say what they do.** `conditions` are *appended* to
  the ones the platform already asserts (`worker` for `neutral`, `browser` for
  `browser`), `mainFields` *replaces* the default `["module", "main"]`, and
  `platform` decides which conditions those are. No type changed shape; what
  changed is that the ones that were easy to read backwards now say which way
  they go.

## [0.1.0] - 2026-08-15

### Added

- **Type definitions for the `runtime:` standard modules**, as ambient
  `declare module` blocks — add the package to `compilerOptions.types` (or
  reference it from one file) and the imports are typed:

  ```ts
  import { file, write } from "runtime:fs";
  ```

  Covered: `process`, `path`, `fs`, `db`, `net`, `http`, `websocket`,
  `serialization`, `hashing`, `wasi`, `system`, `build`, `test`, and `watch`,
  plus the few globals whose shape here differs from the standard libs. Web
  globals (`URL`, `Blob`, `ReadableStream`, `Response`, …) are not redeclared:
  esrun targets the WinterTC surface, so those come from your `lib`.

- **`runtime:build`** — the bundler's types, including the plugin contract:
  five hooks (`start`, `resolve`, `load`, `transform`, `end`), each an object
  carrying a `handler` with a declarative `filter`, and a context passed as the
  last argument rather than as `this` so an arrow function keeps it.

- **`runtime:test`** — the test API, imported rather than ambient, so nothing is
  declared globally that only exists under a test run.

- **`runtime:watch`**, and the definitions for the `runtime:` modules a binary
  adds on top of `esrun`'s.

- **`esdev --install-types` installs this package** and registers it in
  `compilerOptions.types`, creating a `tsconfig.json` if there is none. Nothing
  fabricates a package under `node_modules/@opentf/esrun` any more, and no
  binary carries a copy of the definitions.

### Fixed

- **`files` is a glob, not a list.** The hand-maintained list had drifted:
  `globals.d.ts` and `runtime-websocket.d.ts` were referenced by `index.d.ts`
  and not published, so an installed package could not resolve its own
  references. A glob cannot fall behind a new module.

[Unreleased]: https://github.com/Open-Tech-Foundation/ES-Runtime/commits/main/packages/types
