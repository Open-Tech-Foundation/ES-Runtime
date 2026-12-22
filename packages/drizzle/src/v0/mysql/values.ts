import type { MySqlColumn } from "runtime:db";

const FLOAT = 0x04;
const TIME = 0x0b;

/**
 * A column's value as Drizzle's MySQL columns read it.
 *
 * `runtime:db` decodes dates to `Temporal` values (or to `Date`, with
 * `temporal: false`). Drizzle's columns start from the server's text, so that
 * is what a date becomes: `2026-01-02 03:04:05.678901`, in UTC.
 */
export function toDriverValue(value: unknown, column: Pick<MySqlColumn, "type">): unknown {
  if (typeof value === "number") return column.type === FLOAT ? shortFloat(value) : value;
  if (typeof value === "string" && column.type === TIME) return value.replace(/(\.\d*?)0+$/, "$1");
  if (typeof value !== "object" || value === null) return value;
  if (value instanceof Date) return value.toISOString().replace("T", " ").replace("Z", "");
  switch ((value as { [Symbol.toStringTag]?: string })[Symbol.toStringTag]) {
    case "Temporal.Instant":
    case "Temporal.PlainDateTime":
      return String(value).replace("T", " ").replace("Z", "");
    case "Temporal.PlainDate":
      return String(value);
    case "Temporal.Duration":
      return time(value as Temporal.Duration);
    default:
      return value;
  }
}

/** The shortest number that is this FLOAT: 1.1, and not 1.100000023841858. */
function shortFloat(value: number): number {
  for (let digits = 6; digits < 9; digits++) {
    const short = Number(value.toPrecision(digits));
    if (Math.fround(short) === value) return short;
  }
  return value;
}

/** A TIME, which can be longer than a day or negative, in the server's form. */
function time({ sign, hours, minutes, seconds, milliseconds, microseconds }: Temporal.Duration) {
  const pad = (n: number, width = 2) => String(Math.abs(n)).padStart(width, "0");
  const fraction = Math.abs(milliseconds) * 1000 + Math.abs(microseconds);
  const text = `${sign < 0 ? "-" : ""}${pad(hours)}:${pad(minutes)}:${pad(seconds)}`;
  return fraction === 0 ? text : `${text}.${pad(fraction, 6).replace(/0+$/, "")}`;
}
