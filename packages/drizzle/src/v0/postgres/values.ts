const TIMESTAMP = new Set([1114, 1115]);

/**
 * A column's value as Drizzle's PostgreSQL columns read it.
 *
 * `runtime:db` decodes dates to `Temporal` values (or to `Date`, with
 * `temporal: false`). Drizzle's columns start from the server's text, so that
 * is what a date becomes: `2026-01-02 03:04:05.678901+00`, in UTC. An interval
 * becomes its ISO 8601 form, which PostgreSQL reads back.
 */
export function toDriverValue(value: unknown, oid: number): unknown {
  if (typeof value !== "object" || value === null) return value;
  if (Array.isArray(value)) return value.map((element) => toDriverValue(element, oid));
  if (value instanceof Date) {
    // An `infinity` has no Date; the invalid one it became is passed on.
    if (Number.isNaN(value.getTime())) return value;
    const text = value.toISOString().replace("T", " ").replace("Z", "");
    return TIMESTAMP.has(oid) ? text : `${text}+00`;
  }
  switch ((value as { [Symbol.toStringTag]?: string })[Symbol.toStringTag]) {
    case "Temporal.Instant":
      return String(value).replace("T", " ").replace("Z", "+00");
    case "Temporal.PlainDateTime":
      return String(value).replace("T", " ");
    case "Temporal.PlainDate":
    case "Temporal.PlainTime":
    case "Temporal.Duration":
      return String(value);
    default:
      return value;
  }
}
