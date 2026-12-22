import { ARRAY, type ArgType, ColumnType } from "../driver.js";

const { Int32, Int64, Float, Double, Numeric, Text, Date: Day, Time, DateTime, Json } = ColumnType;

const MONEY = 790;
const TIMETZ = 1266;

/** Type OIDs and the type Prisma reads them as. Any other is read as text. */
const SCALARS: Record<number, number> = {
  16: ColumnType.Boolean,
  17: ColumnType.Bytes,
  20: Int64,
  21: Int32,
  23: Int32,
  26: Int64, // oid
  114: Json,
  700: Float,
  701: Double,
  [MONEY]: Numeric,
  1082: Day,
  1083: Time,
  1114: DateTime,
  1184: DateTime,
  [TIMETZ]: Time,
  1700: Numeric,
  2950: ColumnType.Uuid,
  3802: Json,
};

/** Array type OIDs and their elements'. */
const ELEMENTS: Record<number, number> = {
  143: 142, // xml
  199: 114,
  651: 650, // cidr
  791: MONEY,
  1000: 16,
  1001: 17,
  1002: 18, // "char"
  1003: 19, // name
  1005: 21,
  1007: 23,
  1009: 25,
  1014: 1042, // char(n)
  1015: 1043,
  1016: 20,
  1021: 700,
  1022: 701,
  1028: 26,
  1041: 869, // inet
  1115: 1114,
  1182: 1082,
  1183: 1083,
  1185: 1184,
  1231: 1700,
  1270: TIMETZ,
  1561: 1560, // bit
  1563: 1562, // varbit
  2951: 2950,
  3807: 3802,
};

export function columnType(oid: number): never {
  const element = ELEMENTS[oid];
  const type = element === undefined ? SCALARS[oid] : ARRAY + (SCALARS[element] ?? Text);
  return (type ?? Text) as never;
}

/** A value `runtime:db` decoded, as Prisma's own PostgreSQL adapter hands it over. */
export function fromDriver(value: unknown, oid: number): unknown {
  if (value === null || value === undefined) return null;
  const element = ELEMENTS[oid];
  if (element === undefined) return scalar(value, oid);
  // The driver leaves the array types it does not know as their literal.
  const items = typeof value === "string" ? parseArray(value) : (value as unknown[]);
  return items.map((item) => fromDriver(item, element));
}

function scalar(value: unknown, oid: number): unknown {
  if (SCALARS[oid] === Json) return JSON.stringify(value);
  switch (typeof value) {
    case "bigint":
      return value.toString();
    case "number":
      if (!Number.isFinite(value) && (SCALARS[oid] === Day || SCALARS[oid] === DateTime)) {
        throw new RangeError(
          `the date ${value > 0 ? "infinity" : "-infinity"} is not one a DateTime can hold`,
        );
      }
      return value;
    case "string":
      // "$1,234.50": Prisma wants the number.
      if (oid === MONEY) return value.replace(/[^\d.-]/g, "");
      if (oid === TIMETZ) return value.replace(/[+-][\d:]+$/, "");
      return value;
    case "object":
      break;
    default:
      return value;
  }
  if (value instanceof Uint8Array) return value;
  if (value instanceof Date) return value.toISOString().replace("Z", "+00:00");
  const text = String(value);
  switch ((value as { [Symbol.toStringTag]?: string })[Symbol.toStringTag]) {
    case "Temporal.Instant":
      return text.replace("Z", "+00:00");
    case "Temporal.PlainDateTime":
      return `${text}+00:00`;
    default:
      return text;
  }
}

/** One-dimensional, which is all a Prisma list can be. */
export function parseArray(literal: string): (string | null)[] {
  const items: (string | null)[] = [];
  const pattern = /[{,](?:"((?:[^"\\]|\\.)*)"|([^",{}]+))/gs;
  for (const [, quoted, plain] of literal.matchAll(pattern)) {
    if (quoted !== undefined) items.push(quoted.replace(/\\(.)/gs, "$1"));
    else items.push(plain === "NULL" ? null : plain!);
  }
  return items;
}

/** An argument from Prisma, as a parameter `runtime:db` can bind. */
export function toParam(arg: unknown, type: ArgType): unknown {
  if (arg === null || arg === undefined) return null;
  if (Array.isArray(arg) && type.arity === "list") {
    return arg.map((item) => {
      const value = toParam(item, type);
      return value instanceof Uint8Array ? `\\x${value.toHex()}` : value;
    });
  }
  if (type.scalarType === "datetime" && typeof arg === "string") arg = new Date(arg);
  if (arg instanceof Date) {
    const iso = arg.toISOString();
    switch (type.dbType) {
      case "TIME":
      case "TIMETZ":
        return iso.slice(iso.indexOf("T") + 1, -1);
      case "DATE":
        return iso.slice(0, iso.indexOf("T"));
      default:
        // With its zone. Without one, the server reads a `timestamptz` in the
        // session's time zone; a `timestamp` ignores it.
        return iso;
    }
  }
  if (type.scalarType === "bytes" && typeof arg === "string") return Uint8Array.fromBase64(arg);
  return arg;
}
