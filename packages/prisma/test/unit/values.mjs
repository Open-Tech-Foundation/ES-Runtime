import { columnType, fromDriver, parseArray, toParam } from "../../dist/v7/postgres/values.js";
import {
  columnTypes,
  fromDriver as fromSqlite,
  toParam as toSqlite,
} from "../../dist/v7/sqlite/values.js";
import { is, report } from "../assert.mjs";

// -- PostgreSQL ----------------------------------------------------------------

is(columnType(23), 0, "int4");
is(columnType(1007), 64, "int4[]");
is(columnType(3807), 75, "jsonb[]");
is(columnType(1041), 71, "inet[] is text[]");
is(columnType(99999), 7, "an enum is text");

is(fromDriver(null, 23), null, "null");
is(fromDriver(12n, 20), "12", "a bigint is text");
is(fromDriver("x", 3802), '"x"', "JSON is text again");
is(
  fromDriver(Temporal.Instant.from("2026-01-02T03:04:05.678901Z"), 1184),
  "2026-01-02T03:04:05.678901+00:00",
  "timestamptz",
);
is(
  fromDriver(Temporal.PlainDateTime.from("2026-01-02T03:04:05"), 1114),
  "2026-01-02T03:04:05+00:00",
  "timestamp",
);
is(fromDriver(new Date(0), 1114), "1970-01-01T00:00:00.000+00:00", "a Date");
is(fromDriver(Temporal.PlainDate.from("2026-01-02"), 1082), "2026-01-02", "date");
is(fromDriver("03:04:05.1-08:30", 1266), "03:04:05.1", "timetz");
is(fromDriver("-$1,234.50", 790), "-1234.50", "money");
is(fromDriver("{$1.00,NULL}", 791), ["1.00", null], "money[]");

is(parseArray("{}"), [], "an empty array");
is(parseArray('{a,"b,{}\\"\\\\",NULL,"NULL",""}'), ["a", 'b,{}"\\', null, "NULL", ""], "quoting");
is(parseArray('{"two\nlines"}'), ["two\nlines"], "a newline");

const scalar = (scalarType, dbType) => ({ scalarType, dbType, arity: "scalar" });
const at = "2026-01-02T03:04:05.678Z";
is(toParam(null, scalar("int")), null, "a null argument");
is(toParam(at, scalar("datetime")), at, "a date keeps its zone");
is(toParam(at, scalar("datetime", "DATE")), "2026-01-02", "for a date column");
is(toParam(new Date(at), scalar("datetime", "TIME")), "03:04:05.678", "for a time column");
is([...toParam("AAH/", scalar("bytes"))], [0, 1, 255], "bytes");
is(
  toParam(["AAH/", null], { scalarType: "bytes", arity: "list" }),
  ["\\x0001ff", null],
  "a list of bytes",
);
is(toParam([1, 2], scalar("json")), [1, 2], "an array that is not a list");

// -- SQLite --------------------------------------------------------------------

const types = (declType, ...values) =>
  columnTypes(
    [{ declType }],
    values.map((v) => [v]),
  )[0];
is(types("INTEGER"), 0, "INTEGER");
is(types("decimal(10, 2)"), 4, "a declaration with a size");
is(types(null, null, "x"), 7, "no declaration: the first value that is not null");
is(types(null, 1n), 1, "a bigint");
is(types(null, 1.5), 128, "a number");
is(types(null, new Uint8Array(1)), 13, "bytes");
is(types(null), 0, "no rows");
is(types("GEOMETRY", "x"), 7, "a declaration Prisma does not know");

is(fromSqlite(0, 10), "1970-01-01T00:00:00.000Z", "milliseconds");
is(fromSqlite("2026-01-02 03:04:05", 10), "2026-01-02T03:04:05+00:00", "CURRENT_TIMESTAMP");
is(fromSqlite("2026-01-02T03:04:05+02:00", 10), "2026-01-02T03:04:05+02:00", "a date with a zone");
is(fromSqlite(12n, 1), "12", "a bigint is text");
is(fromSqlite(1.9, 0), 1, "a fraction in an integer column");

is(toSqlite("12", scalar("bigint"), "iso8601") === 12n, true, "a bigint argument");
is(toSqlite("1.5", scalar("decimal"), "iso8601"), 1.5, "a decimal argument");
is(toSqlite(at, scalar("datetime"), "iso8601"), "2026-01-02T03:04:05.678+00:00", "a date as text");
is(toSqlite(at, scalar("datetime"), "unixepoch-ms"), Date.parse(at), "a date as milliseconds");
is(toSqlite("x", scalar("string"), "iso8601"), "x", "text");

if (report("values") > 0) throw new Error("failed");
