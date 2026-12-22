import type { MySqlColumn } from "runtime:db";
import { type ArgType, ColumnType } from "../driver.js";

const { Int32, Int64, Text, Bytes } = ColumnType;

const LONG = 0x03;
const TIME = 0x0b;

/** The protocol's column types and the type Prisma reads them as. */
const TYPES: Record<number, number> = {
  0: ColumnType.Numeric,
  1: Int32, // tinyint
  2: Int32, // smallint
  [LONG]: Int32,
  4: ColumnType.Float,
  5: ColumnType.Double,
  6: Int32, // NULL
  7: ColumnType.DateTime, // timestamp
  8: Int64,
  9: Int32, // mediumint
  10: ColumnType.Date,
  [TIME]: ColumnType.Time,
  12: ColumnType.DateTime,
  13: Int32, // year
  16: Bytes, // bit
  242: Bytes, // vector
  245: ColumnType.Json,
  246: ColumnType.Numeric,
  255: Bytes, // geometry
};

/** A column's type. Strings and blobs share theirs, and the values say which. */
export function columnType(
  { type, unsigned }: Pick<MySqlColumn, "type" | "unsigned">,
  values: Iterable<unknown>,
): number {
  if (type === LONG && unsigned) return Int64;
  const known = TYPES[type];
  if (known !== undefined) return known;
  for (const value of values) if (value !== null) return value instanceof Uint8Array ? Bytes : Text;
  return Text;
}

/** A value `runtime:db` decoded, as Prisma's own MySQL adapter hands it over. */
export function fromDriver(value: unknown, columnType: number): unknown {
  if (value === null || value === undefined) return null;
  switch (columnType) {
    case ColumnType.Json:
      return JSON.stringify(value);
    case Int64:
      return String(value);
    case ColumnType.DateTime:
      return dateTime(value);
    case ColumnType.Date:
      return refuseZero(String(value));
    case ColumnType.Time:
      return time(value);
    default:
      return value;
  }
}

function dateTime(value: unknown): string {
  if (value instanceof Date) return value.toISOString().replace("Z", "+00:00");
  // An instant ends in Z; a DATETIME has no zone, and Prisma keeps it in UTC.
  return `${refuseZero(String(value)).replace("Z", "")}+00:00`;
}

/** `0000-00-00`, which MySQL can store and no calendar has. */
function refuseZero(text: string): string {
  if (/^\d{4}-(00|\d\d-00)/.test(text)) {
    throw new RangeError(`the date ${text} is not one a DateTime can hold`);
  }
  return text;
}

/** A TIME, which `runtime:db` gives as a duration, in the server's form. */
function time(value: unknown): string {
  if (typeof value === "string") return refuseLong(value);
  const { sign, hours, minutes, seconds, milliseconds, microseconds } = value as Temporal.Duration;
  const pad = (n: number, width = 2) => String(Math.abs(n)).padStart(width, "0");
  const fraction = Math.abs(milliseconds) * 1000 + Math.abs(microseconds);
  const text = `${sign < 0 ? "-" : ""}${pad(hours)}:${pad(minutes)}:${pad(seconds)}`;
  return refuseLong(fraction === 0 ? text : `${text}.${pad(fraction, 6)}`);
}

/** A TIME reaches 838 hours either way; Prisma keeps it as a time of day. */
function refuseLong(text: string): string {
  if (!/^([01]\d|2[0-3]):/.test(text)) {
    throw new RangeError(`the time ${text} is not one a DateTime can hold`);
  }
  return text;
}

/** An argument from Prisma, as a parameter `runtime:db` can bind. */
export function toParam(arg: unknown, type: ArgType): unknown {
  if (arg === null || arg === undefined) return null;
  if (typeof arg === "string") {
    if (type.scalarType === "bigint") return BigInt(arg);
    if (type.scalarType === "bytes") return Uint8Array.fromBase64(arg);
    if (type.scalarType === "datetime") arg = new Date(arg);
  }
  if (arg instanceof Date) {
    const [day, clock] = arg.toISOString().slice(0, -1).split("T") as [string, string];
    switch (type.dbType) {
      case "TIME":
        return clock;
      case "DATE":
        return day;
      default:
        return `${day} ${clock}`;
    }
  }
  return arg;
}
