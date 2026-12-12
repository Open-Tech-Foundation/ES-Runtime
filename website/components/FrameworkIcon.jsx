// Colored framework marks for the home-page throughput cards (Hono, Elysia,
// h3), each on a small white chip so the artwork reads in both themes.
//
// Sources, all vendored under public/img/brands/ so the site makes no external
// requests: Hono's mark from honojs/hono (`docs/images/hono-logo.svg`), Elysia's
// from elysiajs/documentation (`docs/public/assets/elysia.svg`), and h3's from
// h3.dev (`icon.svg`). The marks are their projects' trademarks.
//
// Compiler quirks to respect (see components/StatusIcon.jsx): branch on
// `name` via JSX conditionals, NOT body `if`s — a body read leaves `name` as
// the raw signal, so the lookup misses and no icon renders.
const CHIP =
  "shrink-0 rounded-[6px] bg-white object-contain p-0.5 ring-1 ring-zinc-900/10 dark:ring-white/25";

export default function FrameworkIcon({ name, size = "size-6" }) {
  const chip = size + " " + CHIP;
  return (
    <>
      {name === "hono" && (
        <img src="/img/brands/hono.svg" alt="" aria-hidden="true" draggable="false" className={chip} />
      )}
      {name === "elysia" && (
        <img src="/img/brands/elysia.svg" alt="" aria-hidden="true" draggable="false" className={chip} />
      )}
      {name === "h3" && (
        <img src="/img/brands/h3.svg" alt="" aria-hidden="true" draggable="false" className={chip} />
      )}
    </>
  );
}
