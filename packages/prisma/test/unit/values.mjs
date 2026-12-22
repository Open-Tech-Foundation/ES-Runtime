import { describeError } from "../../dist/v7/mysql/errors.js";
import {
  fromDriver as fromMysql,
  columnType as mysqlType,
  toParam as toMysql,
} from "../../dist/v7/mysql/values.js";
import { describeError as describePg } from "../../dist/v7/postgres/errors.js";
import { columnType, fromDriver, parseArray, toParam } from "../../dist/v7/postgres/values.js";
import {
  columnTypes,
  fromDriver as fromSqlite,
  toParam as toSqlite,
} from "../../dist/v7/sqlite/values.js";
import { is, report, throws } from "../assert.mjs";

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

const duplicate = (constraint) =>
  describePg({
    message: "duplicate",
    server: { code: "23505", constraint, detail: "Key (a, b)=(1, 2) already exists." },
  }).table ?? null;
is(duplicate("My_Table_a_b_key"), "My_Table", "the table, from the constraint's default name");
is(duplicate("by_hand"), null, "and not from another name");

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

// -- MySQL ---------------------------------------------------------------------

is(mysqlType({ type: 3, unsigned: false }, []), 0, "int");
is(mysqlType({ type: 3, unsigned: true }, []), 1, "int unsigned does not fit an Int32");
is(mysqlType({ type: 252, unsigned: false }, [null, "x"]), 7, "a text column");
is(mysqlType({ type: 252, unsigned: false }, [null, new Uint8Array(1)]), 13, "a blob column");
is(mysqlType({ type: 252, unsigned: false }, [null]), 7, "neither, when every value is null");
is(fromMysql(null, 10), null, "null");
is(
  fromMysql(Temporal.PlainDateTime.from("2026-01-02T03:04:05.123456"), 10),
  "2026-01-02T03:04:05.123456+00:00",
  "datetime",
);
is(
  fromMysql(Temporal.Instant.from("2026-01-02T03:04:05Z"), 10),
  "2026-01-02T03:04:05+00:00",
  "timestamp",
);
is(fromMysql(Temporal.Duration.from({ hours: 3, minutes: 4 }), 9), "03:04:00", "time");
is(
  fromMysql(Temporal.Duration.from({ hours: 23, milliseconds: 1, microseconds: 5 }), 9),
  "23:00:00.001005",
  "a time's fraction",
);
for (const long of [Temporal.Duration.from({ hours: 24 }), "-01:00:00"]) {
  await throws(() => fromMysql(long, 9), /not one a DateTime can hold/, "not a time of day");
}
is(toMysql(at, scalar("datetime", "DATE")), "2026-01-02", "a date argument");
is(toMysql(at, scalar("datetime", "TIME")), "03:04:05.678", "a time argument");
is(toMysql(at, scalar("datetime")), "2026-01-02 03:04:05.678", "a datetime argument");
is(toMysql("AQI=", scalar("bytes")), new Uint8Array([1, 2]), "a bytes argument");

const failed = (code, message) => {
  const { kind, constraint, table, column } = describeError(
    Object.assign(new Error(message), { server: { code, sqlstate: "HY000", message } }),
  );
  return [kind, constraint ?? table ?? column];
};
is(
  failed(1062, "Duplicate entry 'x' for key 'y' for key 'User.User_email_key'"),
  ["UniqueConstraintViolation", { index: "User_email_key" }],
  "a duplicate value that looks like the message",
);
is(
  failed(
    1452,
    "fails (`a`.`b`, CONSTRAINT `c d` FOREIGN KEY (`x`, `y`) REFERENCES `t` (`x`, `y`))",
  ),
  ["ForeignKeyConstraintViolation", { fields: ["x", "y"] }],
  "a foreign key of two columns",
);
is(failed(1146, "Table 'app.user' doesn't exist"), ["TableDoesNotExist", "user"], "no table");
is(
  failed(1406, "Data too long for column `app`.`Tag`.`name` at row 1"),
  ["LengthMismatch", "name"],
  "MariaDB's qualified column",
);
is(describeError(new TypeError("no")), undefined, "not a database error");

for (const oid of [1082, 1114, 1184]) {
  let message;
  try {
    fromDriver(-Infinity, oid);
  } catch (error) {
    message = error.message;
  }
  is(message, "the date -infinity is not one a DateTime can hold", `an infinite date, ${oid}`);
}
is(fromDriver(Infinity, 701), Infinity, "an infinite float is a number");
if (report("values") > 0) throw new Error("failed");
