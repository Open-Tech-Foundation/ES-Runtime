import { type ArgType, ColumnType, type SqlResultSet } from "../driver.js";

export type TimestampFormat = "iso8601" | "unixepoch-ms";
type ColumnTypes = SqlResultSet["columnTypes"];

const { Int32, Int64, Text, Double } = ColumnType;

/** Declared types and the type Prisma reads them as. */
const DECLARED: Record<string, number> = {
  DECIMAL: ColumnType.Numeric,
  FLOAT: ColumnType.Float,
  DOUBLE: Double,
  "DOUBLE PRECISION": Double,
  NUMERIC: Double,
  REAL: Double,
  TINYINT: Int32,
  SMALLINT: Int32,
  MEDIUMINT: Int32,
  INT: Int32,
  INTEGER: Int32,
  SERIAL: Int32,
  INT2: Int32,
  BIGINT: Int64,
  "UNSIGNED BIG INT": Int64,
  INT8: Int64,
  DATETIME: ColumnType.DateTime,
  TIMESTAMP: ColumnType.DateTime,
  TIME: ColumnType.Time,
  DATE: ColumnType.Date,
  TEXT: Text,
  CLOB: Text,
  CHARACTER: Text,
  VARCHAR: Text,
  "VARYING CHARACTER": Text,
  NCHAR: Text,
  "NATIVE CHARACTER": Text,
  NVARCHAR: Text,
  BLOB: ColumnType.Bytes,
  BOOLEAN: ColumnType.Boolean,
  JSONB: ColumnType.Json,
};

/** From the declaration, or from the first value where there is none. */
export function columnTypes(
  columns: readonly { declType: string | null }[],
  rows: readonly (readonly unknown[])[],
): ColumnTypes {
  return columns.map(({ declType }, i) => {
    const declared = DECLARED[declType?.toUpperCase().replace(/\s*\(.*$/, "") ?? ""];
    if (declared !== undefined) return declared;
    const value = rows.find((row) => row[i] !== null)?.[i];
    switch (typeof value) {
      case "undefined":
        return Int32;
      case "string":
        return Text;
      case "bigint":
        return Int64;
      case "number":
        return ColumnType.UnknownNumber;
      default:
        return ColumnType.Bytes;
    }
  }) as ColumnTypes;
}

export function fromDriver(value: unknown, type: number): unknown {
  if (type === ColumnType.DateTime) {
    if (typeof value === "number" || typeof value === "bigint") {
      return new Date(Number(value)).toISOString();
    }
    // CURRENT_TIMESTAMP writes UTC without saying so.
    if (typeof value === "string" && /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(\.\d+)?$/.test(value)) {
      return `${value.replace(" ", "T")}+00:00`;
    }
  }
  if (typeof value === "bigint") return value.toString();
  // A column holds what it was given, whatever it was declared as.
  if (typeof value === "number" && (type === Int32 || type === Int64)) return Math.trunc(value);
  return value;
}

/** An argument from Prisma, as a parameter `runtime:db` can bind. */
export function toParam(arg: unknown, type: ArgType, format: TimestampFormat): unknown {
  if (arg === null || arg === undefined) return null;
  if (typeof arg === "string") {
    switch (type.scalarType) {
      case "bigint":
        return BigInt(arg);
      case "decimal":
        return Number.parseFloat(arg);
      case "bytes":
        return Uint8Array.fromBase64(arg);
      case "datetime":
        arg = new Date(arg);
    }
  }
  if (arg instanceof Date) {
    return format === "iso8601" ? arg.toISOString().replace("Z", "+00:00") : arg.getTime();
  }
  return arg;
}
