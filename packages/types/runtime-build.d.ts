declare module "runtime:build" {
  export type EmittedFile =
    | { type: "asset"; name?: string; fileName?: string; source: string | Uint8Array }
    | { type: "chunk"; id: string; name?: string; fileName?: string };

  /** What `load` and `transform` may return. `null` means "not mine". */
  export type ModuleResult =
    | null
    | undefined
    | {
        code: string;
        /** How the code should be treated. Omit to keep the backend's guess. */
        type?: "js" | "jsx" | "ts" | "tsx" | "json" | "css" | "text" | (string & {});
        /** A source map, as an object or as JSON. */
        map?: unknown;
        /**
         * Files this module depends on that the graph cannot discover — the
         * frontmatter a generated module was built from. **Returned**, not
         * declared by a call you can forget: forgetting it produces a build
         * that serves stale output. Relative paths resolve like any other path
         * in a run.
         */
        dependsOn?: string[];
      };

  /** What `resolve` may return. `null` means "not mine". */
  export type ResolveResult =
    | null
    | undefined
    | {
        id: string;
        external?: boolean | "absolute" | "relative";
        /**
         * There is no file behind this id — the plugin's `load` will provide
         * it. Replaces rollup's convention of prefixing the id with a NUL byte.
         */
        virtual?: boolean;
      };

  /**
   * A hook's context — the bundler's own, live only while that hook runs.
   *
   * The **last argument** of every handler, not `this`: an arrow-function
   * handler keeps it, where rollup's context-as-`this` is silently lost.
   */
  export interface PluginContext {
    /** Asks the bundler's resolver, mid-hook. `null` if nothing resolves. */
    resolve(
      source: string,
      importer?: string,
      options?: { skipSelf?: boolean },
    ): Promise<{ id: string; external: boolean } | null>;
    /** Adds a chunk or an asset to a build that is already running. */
    emit(file: EmittedFile): string;
    /** A diagnostic, surfaced in the build's `warnings`. */
    warn(log: string | { message: string }): void;
    info(log: string | { message: string }): void;
    debug(log: string | { message: string }): void;
    /** Fails the build with this message. Throws — it does not return. */
    error(log: string | Error | { message: string }): never;
    /** On `resolve`: whether the specifier being resolved is an entry. */
    readonly isEntry?: boolean;
    /**
     * On `transform`: what the module **is now** — `"css"`, `"jsx"`, `"js"`, …
     *
     * Not always what the extension says: a pass ordered `pre` may already have
     * changed it. This is how a pass declines work somebody else has done.
     */
    readonly type?: string;
    /**
     * Where this hook is running: `"build"`, `"start"`, `"test"` or `"run"`.
     * Absent from a `build()` a program starts, which describes its own build.
     *
     * Facts, not modes: esdev does not know what a framework's SPA, SSG or SSR
     * mean. A plugin combines its own options with these to decide what to
     * emit.
     */
    readonly command?: "build" | "start" | "test" | "run";
    /**
     * What the compiled code runs against. `"browser"` for a browser target
     * and for `esdev test --dom` / `--browser`; `"server"` for this runtime
     * (`platform: "neutral"` in `build()`); `"node"` when `build()` asked for
     * it. Absent for a library build.
     */
    readonly platform?: "browser" | "server" | "node";
    /** The `esdev.json` target being built, by name. Absent outside one. */
    readonly target?: string;
    /**
     * `true` only for a browser build in `esdev start`'s hot loop, where
     * modules are replaced in place. A refresh scheme installs its per-module
     * wrapper when this is set and nowhere else: the wrapper makes every module
     * a hot boundary, which is exactly wrong in what you ship.
     */
    readonly hot: boolean;
    /**
     * Whether a `map` returned from `load` or `transform` is used: the build
     * writes source maps, or `esdev test` / `esdev <file>` is about to run the
     * module. When `false`, generating one is work nobody reads.
     */
    readonly sourcemap: boolean;
    /**
     * The path the output is served under: `build.base` in a release build,
     * otherwise `/`. It starts and ends with a slash.
     */
    readonly base: string;
    /**
     * On an `html` hook that is not ordered `pre`: what the build produced,
     * with `fileName` relative to the output directory — the URL is `base` + it.
     * What a `modulepreload` for the chunks an entry imports is written from.
     */
    readonly bundle?: BundledFile[];
  }

  /** One element an `html` hook adds to the document. */
  export interface HtmlTag {
    tag: string;
    /** `true` writes the attribute bare; `false`, `null` or absent leaves it out. */
    attrs?: Record<string, string | number | boolean | null | undefined>;
    /** Written as given: a script's or a style's text, or markup. */
    children?: string;
    /** Where it goes. Default: `"head"`, before `</head>`. */
    injectTo?: "head" | "head-prepend" | "body" | "body-prepend";
  }

  /**
   * What an `html` hook may return: a replacement document, tags to insert, or
   * both — the replacement first. `null` leaves the document alone.
   */
  export type HtmlResult = null | undefined | { html?: string; tags?: HtmlTag[] };

  /** One pattern: a string is an **exact** match, a RegExp is tested. */
  export type FilterPattern = string | RegExp | (string | RegExp)[];

  /**
   * Which modules a hook wants. Matched **on the host's side, before the call
   * crosses into this isolate** — which is why it is declarative rather than a
   * predicate you write. An unfiltered `transform` is one crossing per module
   * in the graph.
   *
   * **It has to name `id`, `code` or both**, and it has to be an object: a
   * filter with no key this contract knows is not a narrower hook, it is every
   * module in the graph. A bare `filter: /\.mdx$/` — the spelling before
   * 0.5 — is refused at the declaration for that reason, as is a typo'd key
   * and rollup's `include`.
   */
  export type HookFilter =
    | {
        /** Matched against the module id — or, for `resolve`, the specifier. */
        id: FilterPattern;
        /** Matched against the module's source. `transform` only. */
        code?: FilterPattern;
      }
    | {
        id?: FilterPattern;
        code: FilterPattern;
      };

  /** Where a hook runs relative to the plugins that did not say. */
  export type HookOrder = "pre" | "post";

  /**
   * One hook. **This is the only form** — a bare function is rollup's
   * shorthand and is refused, because accepting it would make the filter, the
   * order and the context argument optional extras on somebody else's design.
   */
  export interface Hook<H> {
    handler: H;
    filter?: HookFilter;
    order?: HookOrder;
  }

  /** A hook that runs once for the whole build, so it cannot be filtered. */
  export interface WholeBuildHook<H> {
    handler: H;
    order?: HookOrder;
  }

  /**
   * A plugin: a name, and hooks.
   *
   * The system is **ours**, not the bundler's passed through — a `runtime:`
   * module is a versioned contract, and an API defined by a third party's trait
   * moves when that trait moves.
   *
   * A plugin is guest code: it runs in this isolate under the same capability
   * model as the rest of the program, so a plugin that reads a file needs
   * `FileRead`.
   */
  /**
   * What a plugin needs the **compiler** to do, which no hook can express.
   *
   * A hook is handed a module's source and hands source back, and that is
   * enough for almost everything — but the JSX pass runs *inside* the bundler,
   * and a plugin has no way to reach it.
   */
  export interface PluginJsx {
    /**
     * Insert a registration per component and a signature per hook-using
     * function — what a component-refresh scheme matches components up by.
     * Finding them needs the syntax tree the compiler already has; the
     * per-module half you write yourself, in a `transform`.
     *
     * Honoured **only in a hot dev build** (`ctx.hot`), because the calls it
     * inserts reach globals that only a hot loop installs.
     */
    refresh?: boolean;
  }

  export interface Plugin {
    name?: string;
    /** What the compiler has to do for this plugin. */
    jsx?: PluginJsx;
    start?: WholeBuildHook<(ctx: PluginContext) => void | { dependsOn?: string[] } | Promise<void | { dependsOn?: string[] }>>;
    resolve?: Hook<
      (source: string, importer: string | null, ctx: PluginContext) =>
        | ResolveResult
        | Promise<ResolveResult>
    >;
    load?: Hook<(id: string, ctx: PluginContext) => ModuleResult | Promise<ModuleResult>>;
    transform?: Hook<
      (code: string, id: string, ctx: PluginContext) => ModuleResult | Promise<ModuleResult>
    >;
    end?: WholeBuildHook<(error: string | null, ctx: PluginContext) => void | Promise<void>>;
    bundle?: WholeBuildHook<
      (output: BundledFile[], ctx: PluginContext) => void | Promise<void>
    >;
    /**
     * An HTML target's document; `id` is its path. Ordered `pre`, it sees the
     * **source**, before esdev reads its references, so a script or stylesheet
     * it adds is built like one the author wrote. Otherwise it sees the
     * **written** document, with `ctx.bundle` describing the output. esdev
     * only: a `build()` a program starts has no document.
     */
    html?: Hook<
      (html: string, id: string, ctx: PluginContext) => HtmlResult | Promise<HtmlResult>
    >;
    /**
     * A release `esdev build` is complete: every target is written to staging
     * and nothing is deployed yet. Write files into a target's `outDir` and
     * they are deployed with the rest; throw and nothing is. esdev only, and
     * never in `esdev start`: a `build()` a program starts does not call it.
     */
    finish?: WholeBuildHook<
      (targets: Record<string, FinishedTarget>, ctx: PluginContext) => void | Promise<void>
    >;
  }

  /** One target of a finished `esdev build`, as `finish` is shown it. */
  export interface FinishedTarget {
    readonly platform: "browser" | "server";
    /**
     * The absolute staged directory the target was written to: its `outDir`,
     * or the directory of its `out` file.
     */
    readonly outDir: string;
    /**
     * The chunks and assets the bundler wrote there, plus an HTML target's
     * document. `fileName` is relative to `outDir`.
     */
    readonly files: BundledFile[];
  }

  /**
   * One file a build produced, as the `bundle` hook describes it.
   *
   * The graph, not the bytes: no `code`, because `generate()` already hands the
   * code back and copying every chunk into this isolate on every rebuild is a
   * price a hook that wanted the shape should not pay.
   */
  export type BundledFile =
    | {
        type: "chunk";
        fileName: string;
        name: string;
        isEntry: boolean;
        isDynamicEntry: boolean;
        /** The module this chunk *is*; `null` for a shared chunk. */
        facadeModuleId: string | null;
        moduleIds: string[];
        /** The chunks it imports, by file name — the edges a preload walks. */
        imports: string[];
        dynamicImports: string[];
      }
    | { type: "asset"; fileName: string };

  export interface ResolveOptions {
    /** `find` → what to try instead, in order. */
    alias?: Record<string, string | string[]>;
    /** Extensions tried for an extensionless specifier. */
    extensions?: string[];
    /**
     * Extra `exports` conditions, **appended** to the ones the platform
     * already asserts — `worker` for `neutral`, `browser` for `browser` — so
     * naming one of your own cannot silently drop the condition that decides
     * whether a package hands over its Web build or its `node:` one.
     */
    conditionNames?: string[];
    /**
     * `package.json` fields to fall back on when a package has no `exports`
     * map. Naming them **replaces** the default `["module", "main"]`: there is
     * one ordered list and a caller who writes one means it.
     */
    mainFields?: string[];
  }

  export interface OutputOptions {
    format?: "esm" | "cjs" | "iife" | "umd";
    /** Where `write()` puts things. Ignored by `generate()`. */
    dir?: string;
    file?: string;
    entryFileNames?: string;
    chunkFileNames?: string;
    assetFileNames?: string;
    /**
     * `false` puts everything reachable in one chunk, dynamic `import()`
     * included — what a server holding one route's bundle in memory wants.
     */
    codeSplitting?: boolean;
    sourcemap?: boolean | "inline" | "external" | "hidden";
    banner?: string;
    footer?: string;
  }

  export interface BuildOptions extends OutputOptions {
    /** The entry, or entries: one path, a list, or `{ name: path }`. */
    input: string | string[] | Record<string, string> | { name?: string; import: string }[];
    /**
     * What to leave unbundled. A **predicate** as well as a list, because a
     * dev server externalises a shape (`/__route/*`) rather than a set.
     */
    external?: string | string[] | ((id: string, importer: string | null, resolved: boolean) => boolean);
    /**
     * Which environment the output runs in. Decides `exports` conditions:
     * `neutral` (the default, and what this runtime is) asserts `worker`,
     * `browser` asserts `browser`, and `node` leaves resolution to the
     * bundler's own knowledge of Node. The same defaults `esdev build` uses.
     */
    platform?: "neutral" | "browser" | "node";
    resolve?: ResolveOptions;
    /**
     * Compile-time replacements: `{ "process.env.NODE_ENV": '"development"' }`.
     * Wins over `mode`'s replacement for the same name.
     */
    define?: Record<string, string>;
    /**
     * Compiles `import.meta.env` in, as `esdev build` does: `MODE`, `DEV`,
     * `PROD`, and `PUBLIC_*` from `.env` in `cwd`, then the environment — read
     * as this program, under its read and env grants. Refused without an env
     * grant. Omitted,
     * nothing is compiled in.
     */
    mode?: "development" | "production";
    plugins?: (Plugin | null | undefined)[];
    minify?: boolean;
    treeshake?: boolean;
    /** Where the build runs. Defaults to the entry module's directory. */
    cwd?: string;
  }

  /** One diagnostic of a failed build, and where it happened. */
  export interface BuildFailure {
    /** What went wrong, without the module or the excerpt. */
    message: string;
    /** The module it happened in, when the diagnostic names one. */
    id: string | null;
    /** The plugin that reported it, for a failure that came from one. */
    plugin: string | null;
    /** The bundler's classification: `PARSE_ERROR`, `UNRESOLVED_IMPORT`, … */
    kind: string;
    /** 1-based. */
    line: number | null;
    /** 0-based, in UTF-16 code units — the unit an editor counts in. */
    column: number | null;
    /** The offending line, with the span underlined. Uncoloured. */
    frame: string | null;
  }

  /**
   * What `generate()` and `write()` throw. `errors` is **every** diagnostic of
   * the batch, not the first: hiding the other four behind "and 4 more" is how
   * a build error becomes a bug report.
   *
   * ```ts
   * catch (err) {
   *   for (const e of (err as BuildError).errors) {
   *     overlay.show(`${e.id}:${e.line}:${e.column}`, e.frame ?? e.message);
   *   }
   * }
   * ```
   */
  export class BuildError extends Error {
    name: "BuildError";
    errors: BuildFailure[];
  }

  export interface OutputChunk {
    type: "chunk";
    fileName: string;
    name: string;
    code: string;
    isEntry: boolean;
    isDynamicEntry: boolean;
    /**
     * The module this chunk *is*: the entry it was built for, or the module
     * behind a dynamic import. `null` for a shared chunk, which is nobody's
     * facade.
     *
     * How you find a particular entry's chunk. `output.find((c) => c.isEntry)`
     * is not that question — an emitted worker chunk is an entry too.
     */
    facadeModuleId: string | null;
    /** Every module that went into this chunk. */
    moduleIds: string[];
    imports: string[];
    dynamicImports: string[];
    /** The source map as JSON, when one was asked for. */
    map: string | null;
  }

  export interface OutputAsset {
    type: "asset";
    fileName: string;
    source: string | Uint8Array;
  }

  export interface BuildResult {
    output: (OutputChunk | OutputAsset)[];
    /**
     * Every file the build read, plus every file a plugin's hook returned in
     * `dependsOn`. Pair it with `runtime:watch` to drop exactly the cached
     * chunks a change invalidates.
     */
    watchFiles: string[];
    warnings: string[];
  }

  export interface Bundle {
    /** Builds, and returns the chunks and assets **in memory**. */
    generate(output?: OutputOptions): Promise<BuildResult>;
    /** The same build, written under `dir`. Needs `FileWrite` as well. */
    write(output?: OutputOptions): Promise<BuildResult>;
    /** Releases the build. */
    close(): Promise<void>;
    /** What the last `generate()`/`write()` read. Empty before the first. */
    readonly watchFiles: string[];
    readonly warnings: string[];
  }

  /**
   * Starts a build.
   *
   * **`esdev` only.** A production binary that could bundle would have to carry
   * a bundler, and a deployment has nothing to bundle — so `esrun` does not
   * serve this module, and importing it there fails at load.
   *
   * Needs `FileRead`; `write()` needs `FileWrite` as well.
   *
   * ```ts
   * const bundle = await build({ input: "app/main.jsx", plugins: [mdx()] });
   * const { output, watchFiles } = await bundle.generate({ codeSplitting: false });
   * serve(output[0].code);
   * ```
   *
   * The bundler runs on a thread of its own; plugin hooks run here, in this
   * isolate, several at a time.
   */
  export function build(options: BuildOptions): Promise<Bundle>;

  /**
   * The URL `specifier` names when imported from `from` — an absolute URL, and
   * a directory when it ends in `/` — rather than from the calling module.
   *
   * What a dev server or a build step needs to resolve a package the way the
   * project it serves would: the project's copy, not one nested under the tool.
   * It answers as an `import` written at `from` would — the run's root jail,
   * import policy, aliases and CommonJS conversion — so the target must exist.
   *
   * **`esdev` only**, like the rest of this module. `import.meta.resolve` takes
   * one argument, as the standard defines it.
   *
   * Needs `--allow-imports`, as importing does.
   *
   * ```ts
   * const root = new URL("./", `file://${cwd()}/`);
   * resolve("@opentf/afw", root);
   * ```
   */
  export function resolve(specifier: string, from: string | URL): string;

  const _default: { build: typeof build; resolve: typeof resolve };
  export default _default;
}
