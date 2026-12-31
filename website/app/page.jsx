import BenchRoller from "../components/BenchRoller.jsx";
import CodeTabs from "../components/CodeTabs.jsx";
import CopyPrompt from "../components/CopyPrompt.jsx";
import DurableDiagram from "../components/DurableDiagram.jsx";
import FrameworkTabs from "../components/FrameworkTabs.jsx";
import ImagesDemo from "../components/ImagesDemo.jsx";
import IsolatesDiagram from "../components/IsolatesDiagram.jsx";
import RuntimeVersions from "../components/RuntimeVersions.jsx";
import SandboxDiagram from "../components/SandboxDiagram.jsx";
import StackIcon from "../components/StackIcon.jsx";
import StatusIcon from "../components/StatusIcon.jsx";

// The homepage keeps its own title rather than the template's, and carries the
// site's structured data: search and AI crawlers read it from the static HTML.
export const metadata = {
  title: { absolute: "ES Runtime — a secure, standards-based server runtime" },
  description:
    "V8-based ECMAScript runtime, WinterTC-compliant, I/O-injectable, capability-secured. ESM-only, built on Rust.",
  jsonLd: {
    "@context": "https://schema.org",
    "@graph": [
      {
        "@type": "WebSite",
        "@id": "https://esrun.opentechf.org/#website",
        "name": "ES-Runtime",
        "url": "https://esrun.opentechf.org/",
        "description": "V8-based ECMAScript runtime, WinterTC-compliant, I/O-injectable, capability-secured. ESM-only, built on Rust.",
        "inLanguage": "en",
        "publisher": {
          "@id": "https://opentechf.org/#org"
        }
      },
      {
        "@type": "SoftwareApplication",
        "@id": "https://esrun.opentechf.org/#software",
        "name": "ES-Runtime",
        "alternateName": "esrun",
        "applicationCategory": "DeveloperApplication",
        "operatingSystem": "Linux, macOS",
        "url": "https://esrun.opentechf.org/",
        "downloadUrl": "https://esrun.opentechf.org/docs/install",
        "softwareHelp": "https://esrun.opentechf.org/docs",
        "codeRepository": "https://github.com/Open-Tech-Foundation/ES-Runtime",
        "programmingLanguage": [
          "Rust",
          "JavaScript"
        ],
        "license": "https://www.apache.org/licenses/LICENSE-2.0",
        "description": "A secure, standards-based JavaScript runtime: V8-based, WinterTC-compliant Web APIs, ESM-only, built on Rust. Host features are exposed as asynchronous runtime: modules.",
        "author": {
          "@id": "https://opentechf.org/#org"
        },
        "offers": {
          "@type": "Offer",
          "price": "0",
          "priceCurrency": "USD"
        }
      },
      {
        "@type": "Organization",
        "@id": "https://opentechf.org/#org",
        "name": "Open Tech Foundation",
        "url": "https://opentechf.org",
        "sameAs": [
          "https://github.com/Open-Tech-Foundation"
        ]
      }
    ]
  },
};

// The two binaries are names, not prose. A tinted chip keeps them readable as
// identifiers without shouting — the site's <code> rule only sets a font, which
// left them looking like ordinary words in a sentence.
const BIN = "rounded-md bg-zinc-200/70 px-1.5 py-0.5 font-mono text-[0.9em] font-semibold text-zinc-900 dark:bg-zinc-800 dark:text-zinc-100";

// The stack, as icon tiles: official artwork where a brand exists, an
// original monochrome glyph where none does (same deal as RuntimeIcon's
// `oj` tile). Groups carry the meaning; labels name the tile. No
// paragraphs — the docs behind each tile already say it once.
const groups = [
  {
    name: "Connect",
    desc: "HTTP and WebSocket servers in the binary.",
    tiles: [
      { icon: "http", label: "HTTP", to: "/docs/http/basics" },
      { icon: "websocket", label: "WebSocket", to: "/docs/guides/websocket" },
    ],
  },
  {
    name: "Store",
    desc: "Embedded SQLite plus first-party Postgres, MySQL/MariaDB, MongoDB (beta), Redis, Valkey, and S3-compatible object storage.",
    tiles: [
      { icon: "sqlite", label: "SQLite", to: "/docs/db/sqlite" },
      { icon: "postgres", label: "PostgreSQL", to: "/docs/db/postgres" },
      { icon: "mysql", label: "MySQL", to: "/docs/db/mysql" },
      { icon: "mariadb", label: "MariaDB", to: "/docs/db/mysql" },
      { icon: "mongodb", label: "MongoDB", to: "/docs/db/mongodb" },
      { icon: "redis", label: "Redis", to: "/docs/db/redis" },
      { icon: "valkey", label: "Valkey", to: "/docs/db/valkey" },
      { icon: "s3", label: "S3", to: "/docs/guides/object-storage" },
    ],
  },
  {
    name: "ORM",
    desc: "Separate first-party packages for Drizzle, Prisma and Kysely — your schema and queries, backed by runtime:db drivers.",
    tiles: [
      { icon: "drizzle", label: "Drizzle", to: "/docs/db/drizzle" },
      { icon: "prisma", label: "Prisma", to: "/docs/db/prisma" },
      { icon: "kysely", label: "Kysely", to: "/docs/db/kysely" },
    ],
  },
  {
    name: "Speak",
    desc: "Parsers for every format your API touches.",
    tiles: [
      { icon: "xml", label: "XML", to: "/docs/serialization/xml" },
      { icon: "yaml", label: "YAML", to: "/docs/serialization/yaml" },
      { icon: "json", label: "JSONC", to: "/docs/serialization/jsonc" },
      { icon: "json", label: "JSON5", to: "/docs/serialization/json5" },
      { icon: "toml", label: "TOML", to: "/docs/serialization/toml" },
      { icon: "csv", label: "CSV", to: "/docs/serialization/csv" },
      { icon: "messagepack", label: "MessagePack", to: "/docs/serialization/msgpack" },
      { icon: "cbor", label: "CBOR", to: "/docs/serialization/cbor" },
      { icon: "protobuf", label: "Protobuf", to: "/docs/serialization/protobuf" },
    ],
  },
  {
    name: "Develop",
    desc: "Tests with DOM parity, real-browser runs, watch, HMR, plugins.",
    tiles: [
      { icon: "test", label: "Test runner", to: "/esdev/test" },
      { icon: "dom", label: "DOM", to: "/esdev/test/dom" },
      { icon: "watch", label: "Watcher", to: "/esdev/watch" },
      { icon: "browsers", label: "WebDriver BiDi", to: "/esdev/test/browser" },
      { icon: "plugins", label: "Plugins", to: "/esdev/plugins" },
      { icon: "hmr", label: "HMR", to: "/esdev/start" },
      { icon: "oxc", label: "Bundler", to: "/esdev/build" },
      { icon: "css", label: "CSS", to: "/esdev/build/css" },
      { icon: "tailwind", label: "Tailwind", to: "/esdev/build/tailwind" },
      { icon: "jsx", label: "JSX", to: "/esdev/build/project#jsx" },
    ],
  },
  {
    name: "Run on",
    desc: "A Rust core around V8, scripted in JavaScript and TypeScript.",
    tiles: [
      { icon: "wasm", label: "WebAssembly", to: "/docs/wasm" },
      { icon: "v8", label: "V8", to: "/docs/comparison" },
      { icon: "rust", label: "Rust", to: "/docs/comparison" },
      { icon: "javascript", label: "JavaScript", to: "/docs" },
      { icon: "typescript", label: "TypeScript", to: "/esdev/typescript" },
    ],
  },
  {
    name: "Built-in Utils",
    desc: "SMTP mail, archive handling, password-grade hashing, two-factor codes, cookies, CSRF tokens, and webhooks.",
    tiles: [
      { icon: "email", label: "Email", to: "/docs/guides/email" },
      { icon: "archive", label: "Archives", to: "/docs/guides/archive" },
      { icon: "hashing", label: "Hashing", to: "/docs/guides/hashing" },
      { icon: "cookies", label: "Cookies", to: "/docs/http/basics#cookies" },
      { icon: "csrf", label: "CSRF", to: "/docs/http/basics#csrf" },
      { icon: "webhooks", label: "Webhooks", to: "/docs/guides/webhooks" },
      { icon: "totp", label: "2FA", to: "/docs/guides/hashing#two-factor-sign-in" },
    ],
  },
  {
    name: "Message",
    desc: "AMQP 0-9-1, MQTT and NATS messaging.",
    tiles: [
      { icon: "rabbitmq", label: "RabbitMQ", to: "/docs/guides/rabbitmq" },
      { icon: "mqtt", label: "MQTT", to: "/docs/guides/mqtt" },
      { icon: "nats", label: "NATS", to: "/docs/guides/nats" },
    ],
  },
  {
    name: "Ships with",
    desc: "Native image processing, a PDF toolkit, durable state and sandboxed isolates.",
    tiles: [
      { icon: "images", label: "Images", to: "/docs/guides/images" },
      { icon: "pdf", label: "PDF toolkit", to: "/docs/guides/pdf" },
      { icon: "durable", label: "Durable workers", to: "/docs/guides/durable-workers" },
      { icon: "isolate", label: "Isolates", to: "/docs/guides/isolates" },
    ],
  },
  {
    name: "Secure",
    desc: "Deny by default on a capability-based runtime.",
    tiles: [
      { icon: "sandbox", label: "Deny by default", to: "/docs/guides/securing-runtime" },
      { icon: "capabilities", label: "Capabilities", to: "/docs/guides/securing-runtime/capabilities" },
    ],
  },
  {
    name: "Observe",
    desc: "OTLP spans to any collector, no SDK.",
    tiles: [{ icon: "otel", label: "OTel export", to: "/docs/guides/diagnostics" }],
  },
];


// Durable workers: each point is a property the test suite or the shop
// benchmark proves, not a number — the measurements live on the internals page,
// generated by the committed scripts, and are linked rather than restated.
const durablePoints = [
  {
    title: "One call at a time, per worker",
    body: "Calls to one worker queue and run in order, so two customers cannot both take the last item. No lock to take, no row to contend for.",
  },
  {
    title: "Answered once it is on disk",
    body: "A result is released only after the writes behind it have committed. A crash is a call that never returned, never one that returned a lie.",
  },
  {
    title: "Timers that outlive the process",
    body: "An alarm is stored beside the state and runs after a restart: retries, abandoned carts, a nightly roll-up, without a scheduler service.",
  },
  {
    title: "Nothing else to run",
    body: "State lives in embedded SQLite, one file per worker, under the same read and write grants as everything else. No Redis, no queue, no database server.",
  },
];

// Isolates: properties, as for durable workers — the costs are measured on the
// workers internals page by a committed script, and linked rather than restated.
const isolatePoints = [
  {
    title: "Thousands, not dozens",
    body: "Isolates share a pool of threads, one per core. A Worker costs an OS thread of its own; an isolate costs a small heap.",
  },
  {
    title: "Computation only",
    body: "No files, no network, no environment — and no grant that adds them. A refusal says so, and says what to do instead.",
  },
  {
    title: "Only what you hand it",
    body: "Host functions are the one way out. Hand over getUser(id), not fetch: each runs in your program, with your permissions.",
  },
  {
    title: "Stopped when it runs away",
    body: "A cpuTime budget ends a loop that never yields, and terminate() ends an isolate whenever you say. The others carry on.",
  },
];

// runtime:images, said as properties: the demo above them shows the work, and
// its numbers come from the script that made the pictures.
const imagePoints = [
  {
    title: "No native addon",
    body: "Every codec is Rust in the binary: JPEG, PNG, WebP, AVIF, GIF, TIFF and JPEG XL, read and written the same on every OS.",
  },
  {
    title: "Off the event loop",
    body: "The pipeline runs on worker threads, tile by tile, so the server keeps answering while it works.",
  },
  {
    title: "Bombs refused at the header",
    body: "An image declaring more pixels than maxPixels is rejected before any memory is set aside for it.",
  },
  {
    title: "Stops when the client leaves",
    body: "Pass request.signal to the terminal, or set a timeout, and the work stops at its next tile.",
  },
];

// What the *production* binary deliberately lacks — each one available in esdev,
// on your machine. These used to sit in the red list below, which read as "you
// cannot", when the truth is "not in the binary you deploy".
const devItems = [
  "TypeScript & JSX",
  "CommonJS (converted by esdev)",
  "Bundler",
  "Test runner",
  "Watch mode",
  "Debugger",
  "Permission discovery",
];

// Non-goals for the whole project, not a division of labour between binaries.
const scopeItems = [
  "Node.js compatibility",
  "CommonJS at runtime",
  "Package installer",
  "Linter / formatter",
  "FFI",
  "Native addons",
  "Remote module imports",
  "SharedWorker / data: worker URLs",
];

export default function HomePage() {
  return (
    <div>
      {/* Hero */}
      <section className="relative overflow-hidden border-b border-zinc-200 dark:border-zinc-800">
        <div className="hero-dot-grid pointer-events-none absolute inset-0 opacity-[0.4] dark:opacity-[0.25]" />
        <div className="relative mx-auto grid max-w-6xl gap-12 px-6 py-20 lg:grid-cols-2 lg:items-center lg:py-24">
          <div>
            <span className="inline-flex items-center gap-1.5 rounded-full bg-brand-50 px-3 py-1 text-xs font-semibold uppercase tracking-wider text-brand-700 ring-1 ring-inset ring-brand-200 dark:bg-brand-950/50 dark:text-brand-300 dark:ring-brand-800">
              <span className="h-1.5 w-1.5 rounded-full bg-brand-500" />
              Alpha
            </span>
            <h1 className="mt-4 text-4xl font-bold leading-[1.05] tracking-tight text-zinc-900 dark:text-zinc-50 sm:text-5xl lg:text-[3.4rem]">
              A secure, standards-based
              <span className="text-brand-600 dark:text-brand-400"> server runtime.</span>
            </h1>
            <p className="mt-6 max-w-xl text-lg leading-relaxed text-zinc-600 dark:text-zinc-400">
              V8-based ECMAScript runtime for the server. WinterTC-compliant,
              capability secured.
            </p>
            <div className="mt-8 flex flex-wrap items-center gap-3">
              <a
                href="/docs"
                className="inline-flex items-center gap-2 rounded-full border border-zinc-200 bg-white px-5 py-3 text-sm font-semibold text-zinc-900 shadow-sm transition-colors hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700 dark:bg-zinc-900 dark:text-zinc-100 dark:hover:border-zinc-600 dark:hover:bg-zinc-800"
              >
                <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" className="text-brand-500"><path d="M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09z"/><path d="m12 15-3-3a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-3.05 11a22.35 22.35 0 0 1-3.95 2z"/><path d="M9 12H4s.55-3.03 2-4c1.62-1.08 5 0 5 0"/><path d="M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5"/></svg>
                Get started
              </a>
              <CopyPrompt />
            </div>
            <div className="mt-6 max-w-xl">
              <CodeTabs />
            </div>
          </div>

          {/* Benchmark card hugs the right edge; the text column hugs the left. */}
          <div className="w-full lg:max-w-md lg:justify-self-end">
            <div className="rounded-2xl border border-zinc-200 bg-white p-6 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <BenchRoller />
              <a
                href="/docs/benchmarks"
                className="mt-5 inline-block text-xs font-medium text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
              >
                See full benchmarks →
              </a>
            </div>
          </div>
        </div>
      </section>

      {/* Why ES-Runtime? */}
      <section className="border-b border-zinc-200 bg-zinc-50 dark:border-zinc-800 dark:bg-zinc-950">
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="mb-12 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              Why ES-Runtime?
            </h2>
          </div>

          {/* Two explicit columns, not CSS masonry: only placement puts
              Develop top-right on purpose. Cards keep their own heights. */}
          <div className="mx-auto grid max-w-5xl gap-6 sm:grid-cols-2">
            {[
              ["Connect", "Store", "ORM", "Speak", "Ships with", "Secure"],
              ["Develop", "Run on", "Built-in Utils", "Message", "Observe"],
            ].map((column, ci) => (
              <div className="space-y-6">
                {column.map((name) => {
                  const gi = groups.findIndex((g) => g.name === name);
                  const g = groups[gi];
                  return (
                    <div
                      className="why-card group relative overflow-hidden rounded-2xl border border-zinc-200 bg-white p-6 transition duration-200 hover:-translate-y-0.5 hover:border-brand-200 hover:shadow-md dark:border-zinc-800 dark:bg-zinc-900 dark:hover:border-brand-900"
                      style={{ animationDelay: `${gi * 70}ms` }}
                    >
                      {/* Faint brand wash, only on hover. */}
                      <div className="pointer-events-none absolute -right-10 -top-10 h-28 w-28 rounded-full bg-brand-500/0 blur-2xl transition-colors duration-300 group-hover:bg-brand-500/15" />
                      <h3 className="relative text-xs font-bold uppercase tracking-widest text-zinc-500 dark:text-zinc-400">
                        {g.name}
                      </h3>
                <p className="relative mt-1.5 border-l-2 border-brand-500 pl-3 text-sm leading-relaxed text-zinc-600 dark:text-zinc-400">
                  {g.desc}
                </p>
                      <div className="relative mt-4 flex flex-wrap gap-x-6 gap-y-5">
                        {g.tiles.map((t) => (
                          <a
                            href={t.to}
                            className="tile-link flex w-20 flex-col items-center gap-2 rounded-lg text-center transition duration-200 hover:-translate-y-0.5 focus-visible:outline-2 focus-visible:outline-brand-500"
                          >
                            <StackIcon name={t.icon} />
                            <span className="text-[13px] font-medium leading-tight text-zinc-700 dark:text-zinc-300">
                              {t.label}
                            </span>
                          </a>
                        ))}
                      </div>
                    </div>
                  );
                })}
              </div>
            ))}
          </div>

          <p className="mx-auto mt-10 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            Choosing a runtime?{" "}
            <a
              href="/docs/comparison"
              className="font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              How esrun compares to Node.js, Bun and Deno →
            </a>
          </p>
        </div>
      </section>

      {/* Durable workers: the one thing here no other runtime ships in the
          box, shown as the story the shop example tells rather than as code.
          Properties, not numbers — the numbers are on the internals page,
          where the scripts that produce them are named. */}
      <section id="durable-workers" className="border-b border-zinc-200 dark:border-zinc-800">
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="mb-12 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              State without infrastructure
            </h2>
            <p className="mt-4 text-lg text-zinc-600 dark:text-zinc-400">
              <span className="font-semibold text-brand-600 dark:text-brand-400">Durable workers</span>: addressable state that outlives the process.
            </p>
          </div>
          <div className="mx-auto max-w-5xl rounded-2xl bg-zinc-900 p-6 shadow-xl ring-1 ring-white/10 sm:p-8 dark:shadow-none">
            <DurableDiagram />
          </div>
          <div className="mx-auto mt-12 grid max-w-5xl gap-8 sm:grid-cols-2 lg:grid-cols-4">
            {durablePoints.map((p) => (
              <div>
                <h3 className="text-base font-semibold text-zinc-900 dark:text-zinc-100">{p.title}</h3>
                <p className="mt-2 text-sm leading-relaxed text-zinc-600 dark:text-zinc-400">{p.body}</p>
              </div>
            ))}
          </div>
          <p className="mx-auto mt-10 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            Killed with <code className="font-mono">SIGKILL</code> under load, the example shop loses no
            order it acknowledged.
          </p>
          <div className="mt-4 flex flex-wrap justify-center gap-x-6 gap-y-2">
            <a
              href="/docs/internals/durable-workers#on-real-storage"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              What it costs on real storage →
            </a>
            <a
              href="/api/workers"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              Durable workers API →
            </a>
          </div>
        </div>
      </section>

      {/* Isolates: code the program does not control, run where it can only
          compute. Shown as the pool at work rather than as code; properties,
          not numbers — those are on the internals page, from the script that
          measures them. */}
      <section id="isolates" className="border-b border-zinc-200 bg-zinc-50 dark:border-zinc-800 dark:bg-zinc-950">
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="mb-12 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              Run code you don't control
            </h2>
            <p className="mt-4 text-lg text-zinc-600 dark:text-zinc-400">
              <span className="font-semibold text-brand-600 dark:text-brand-400">Isolates</span>: plugins, customer rules and code a model wrote, in a box that can only compute.
            </p>
          </div>
          <div className="mx-auto max-w-5xl rounded-2xl bg-zinc-900 p-6 shadow-xl ring-1 ring-white/10 sm:p-8 dark:shadow-none">
            <IsolatesDiagram />
          </div>
          <div className="mx-auto mt-12 grid max-w-5xl gap-8 sm:grid-cols-2 lg:grid-cols-4">
            {isolatePoints.map((p) => (
              <div>
                <h3 className="text-base font-semibold text-zinc-900 dark:text-zinc-100">{p.title}</h3>
                <p className="mt-2 text-sm leading-relaxed text-zinc-600 dark:text-zinc-400">{p.body}</p>
              </div>
            ))}
          </div>
          <div className="mt-10 flex flex-wrap justify-center gap-x-6 gap-y-2">
            <a
              href="/docs/guides/isolates"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              Isolates guide →
            </a>
            <a
              href="/docs/internals/workers#isolates"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              What one costs →
            </a>
          </div>
        </div>
      </section>

      {/* Images: four chains run on one photo, each beside the file esrun
          made from it. The pictures and sizes are generated by
          scripts/images-demo/build.mjs, never drawn or typed. The photo is
          CC BY 4.0, so its credit and the changes made stay visible here. */}
      <section id="images" className="border-b border-zinc-200 dark:border-zinc-800">
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="mb-12 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              Native Image Processing, without unsafe system libraries
            </h2>
            <p className="mt-4 text-lg text-zinc-600 dark:text-zinc-400">
              Resize, convert, watermark with text or images, rotate and animate with runtime:images. No sharp, no libvips.
            </p>
          </div>
          <div className="mx-auto max-w-5xl rounded-2xl bg-zinc-900 p-6 shadow-xl ring-1 ring-white/10 sm:p-8 dark:shadow-none">
            <ImagesDemo />
          </div>
          <p className="mx-auto mt-4 max-w-5xl text-center text-xs leading-relaxed text-zinc-500 dark:text-zinc-400">
            <a
              href="https://images.nasa.gov/details/carina_nebula"
              className="underline decoration-zinc-300 underline-offset-2 hover:text-zinc-700 dark:decoration-zinc-600 dark:hover:text-zinc-200"
            >
              “Cosmic Cliffs” in the Carina Nebula
            </a>
            , James Webb Space Telescope. Credit: NASA, ESA, CSA, STScI.{" "}
            <a
              href="https://creativecommons.org/licenses/by/4.0/"
              className="underline decoration-zinc-300 underline-offset-2 hover:text-zinc-700 dark:decoration-zinc-600 dark:hover:text-zinc-200"
            >
              CC BY 4.0
            </a>
            . Cropped, resized, rotated, watermarked, animated and re-encoded by runtime:images.
          </p>
          <div className="mx-auto mt-12 grid max-w-5xl gap-8 sm:grid-cols-2 lg:grid-cols-4">
            {imagePoints.map((p) => (
              <div>
                <h3 className="text-base font-semibold text-zinc-900 dark:text-zinc-100">{p.title}</h3>
                <p className="mt-2 text-sm leading-relaxed text-zinc-600 dark:text-zinc-400">{p.body}</p>
              </div>
            ))}
          </div>
          <div className="mt-10 flex flex-wrap justify-center gap-x-6 gap-y-2">
            <a
              href="/docs/guides/images"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              Images guide →
            </a>
            <a
              href="/api/images"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              runtime:images API →
            </a>
            <a
              href="/docs/comparison#images-feature-by-feature"
              className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              Against sharp and Bun.Image →
            </a>
          </div>
        </div>
      </section>

      {/* Frameworks and dev servers: throughput per runtime, startup per
          tool. A full viewport, like a slide — the comparison is the whole
          point, so it gets the whole screen rather than sharing one. The
          numbers come from the generated benchmark data, never typed by
          hand. */}
      <section className="flex min-h-screen flex-col justify-center border-b border-zinc-200 dark:border-zinc-800">
        <div className="mx-auto w-full max-w-6xl px-6 py-20">
          <div className="mb-8 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              Benchmarks
            </h2>
          </div>
          <FrameworkTabs />
        </div>
      </section>

      {/* Sandbox Section. The section follows the site theme like every other;
          only the diagram itself is dark in both, because the brand orange and
          the six host colours need a dark ground to carry — and a single dark
          slab on a light page is what marks it as the one thing here that is
          ours rather than table stakes. */}
      <section>
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="mb-12 text-center">
            <h2 className="text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
              Deny by default
            </h2>
            <p className="mt-4 text-lg text-zinc-600 dark:text-zinc-400">
              A run reaches what the command line named, and nothing else.
            </p>
          </div>
          <div className="mx-auto max-w-5xl rounded-2xl bg-zinc-900 p-6 shadow-xl ring-1 ring-white/10 sm:p-8 dark:shadow-none">
            <SandboxDiagram />
          </div>
          <p className="mx-auto mt-6 max-w-5xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            Eleven capabilities: <code className="font-mono">read</code>, <code className="font-mono">write</code>,{" "}
            <code className="font-mono">imports</code>, <code className="font-mono">net</code>,{" "}
            <code className="font-mono">listen</code>, <code className="font-mono">env</code>,{" "}
            <code className="font-mono">run</code>, <code className="font-mono">signals</code>,{" "}
            <code className="font-mono">workers</code>, <code className="font-mono">diagnostics</code>,{" "}
            <code className="font-mono">diagnostics-detail</code>. The gate is the op, not the import.
          </p>
        </div>
      </section>

      {/* Scope / non-goals teaser */}
      <section className="border-t border-zinc-200 bg-zinc-50 dark:border-zinc-800 dark:bg-zinc-950">
        <div className="mx-auto max-w-6xl px-6 py-20 lg:py-24">
          <div className="grid gap-12 lg:grid-cols-2 lg:items-center lg:gap-16">
            <div>
              <h2 className="text-2xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
                Two binaries.
              </h2>
              <p className="mt-4 text-zinc-600 dark:text-zinc-400">
                <code className={BIN}>esrun</code>{" "}
                runs your service and nothing else — no watcher, no debugger port,
                no transform. That narrowness is what a capability flag is worth.
              </p>
              <p className="mt-3 text-zinc-600 dark:text-zinc-400">
                <code className={BIN}>esdev</code>{" "}
                pays for it on your machine: same runtime, same flags, plus the
                toolchain to get there.
              </p>
              <div className="mt-6 flex flex-wrap gap-x-6 gap-y-2">
                <a
                  href="/esdev"
                  className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
                >
                  <code className="font-mono font-semibold">esdev</code> docs →
                </a>
                <a
                  href="/docs/scope"
                  className="text-sm font-semibold text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
                >
                  Scope &amp; non-goals →
                </a>
              </div>
            </div>
            <div className="grid gap-8 sm:grid-cols-2">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-500">
                  In <code className="font-mono normal-case text-zinc-700 dark:text-zinc-300">esdev</code>, not in production
                </h3>
                <ul className="mt-4 space-y-3.5 text-sm leading-snug text-zinc-600 dark:text-zinc-400">
                  {devItems.map((label) => (
                    <li className="flex min-h-7 items-center gap-3 py-1">
                      <span className="flex size-[18px] shrink-0 items-center justify-center">
                        <StatusIcon status="yes" className="block size-[18px] text-emerald-500" />
                      </span>
                      <span>{label}</span>
                    </li>
                  ))}
                </ul>
              </div>
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-500">
                  Not goals at all
                </h3>
                <ul className="mt-4 space-y-3.5 text-sm leading-snug text-zinc-600 dark:text-zinc-400">
                  {scopeItems.map((label) => (
                    <li className="flex min-h-7 items-center gap-3 py-1">
                      <span className="flex size-[18px] shrink-0 items-center justify-center">
                        <StatusIcon status="no" className="block size-[18px] text-rose-500" />
                      </span>
                      <span>{label}</span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* CTA */}
      <section className="border-t border-zinc-200 dark:border-zinc-800">
        <div className="mx-auto max-w-6xl px-6 py-16 lg:py-20">
          <h2 className="text-center text-3xl font-bold tracking-tight text-zinc-900 dark:text-zinc-100">
            Ship a runtime you can trust.
          </h2>
          <div className="mt-12 grid gap-10 sm:grid-cols-2 text-left">
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 dark:border-zinc-800 dark:bg-zinc-900">
              <h3 className="text-xl font-bold text-zinc-900 dark:text-zinc-100">Start building</h3>
              <p className="mt-3 text-zinc-600 dark:text-zinc-400">
                Install both binaries with one command, and run your first module. Standards-based, fast, ESM-only.
              </p>
              <div className="mt-6">
                <a
                  href="/docs"
                  className="inline-flex items-center rounded-lg bg-zinc-900 px-5 py-3 text-sm font-semibold text-white transition-colors hover:bg-zinc-800 dark:bg-zinc-100 dark:text-zinc-900 dark:hover:bg-zinc-200"
                >
                  Read the docs
                </a>
              </div>
            </div>
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 dark:border-zinc-800 dark:bg-zinc-900">
              <h3 className="text-xl font-bold text-zinc-900 dark:text-zinc-100">Ship it locked down</h3>
              <p className="mt-3 text-zinc-600 dark:text-zinc-400">
                Nothing is granted unless the command line says so. Build the deploy line that states exactly what your service may touch.
              </p>
              <div className="mt-6">
                <a
                  href="/docs/guides/securing-runtime"
                  className="inline-flex items-center rounded-lg border border-zinc-300 bg-transparent px-5 py-3 text-sm font-semibold text-zinc-900 transition-colors hover:bg-zinc-100 dark:border-zinc-700 dark:text-zinc-100 dark:hover:bg-zinc-800"
                >
                  Securing a deployment
                </a>
              </div>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
