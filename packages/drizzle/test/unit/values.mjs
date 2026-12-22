import { exit } from "runtime:process";
import { toDriverValue as fromMysql } from "../../dist/v0/mysql/values.js";
import { toDriverValue } from "../../dist/v0/postgres/values.js";
import { is, ok, report } from "../assert.mjs";

const T = Temporal;
is(
  toDriverValue(T.Instant.from("2026-01-02T03:04:05.678901Z"), 1184),
  "2026-01-02 03:04:05.678901+00",
  "instant",
);
is(
  toDriverValue(T.PlainDateTime.from("2026-01-02T03:04:05"), 1114),
  "2026-01-02 03:04:05",
  "timestamp",
);
is(toDriverValue(T.PlainDate.from("2026-01-02"), 1082), "2026-01-02", "date");
is(toDriverValue(T.PlainTime.from("10:20:30.5"), 1083), "10:20:30.5", "time");
is(toDriverValue(T.Duration.from("P1DT2H"), 1186), "P1DT2H", "interval");
is(toDriverValue(new Date(0), 1184), "1970-01-01 00:00:00.000+00", "Date with a zone");
is(toDriverValue(new Date(0), 1114), "1970-01-01 00:00:00.000", "Date without one");
is(toDriverValue([new Date(0), null], 1115), ["1970-01-01 00:00:00.000", null], "an array");
ok(Number.isNaN(toDriverValue(new Date(Number.NaN), 1184).getTime()), "an invalid Date passes");
is(toDriverValue(Infinity, 1184), "infinity", "infinity");
is(toDriverValue([-Infinity, null], 1182), ["-infinity", null], "-infinity in an array");
is(toDriverValue(Infinity, 701), Infinity, "an infinite float is a number");
is(toDriverValue({ a: 1 }, 3802), { a: 1 }, "a document is left alone");
is(toDriverValue(null, 1184), null, "null");
is(toDriverValue("x", 25), "x", "text");

const FLOAT = { type: 4 };
const OTHER = { type: 12 };
is(fromMysql(Math.fround(1.1), FLOAT), 1.1, "mysql: a float, as short as it can be");
is(fromMysql(Math.fround(16777217.5), FLOAT), Math.fround(16777217.5), "mysql: a long float");
is(fromMysql(1.100000023841858, { type: 5 }), 1.100000023841858, "mysql: a double is left alone");
is(
  fromMysql(T.PlainDateTime.from("2026-01-02T03:04:05.678901"), OTHER),
  "2026-01-02 03:04:05.678901",
  "mysql: datetime",
);
is(
  fromMysql(T.Instant.from("2026-01-02T03:04:05Z"), OTHER),
  "2026-01-02 03:04:05",
  "mysql: timestamp",
);
is(fromMysql(T.PlainDate.from("2026-01-02"), OTHER), "2026-01-02", "mysql: date");
is(fromMysql(T.Duration.from("-PT101H2M3.5S"), OTHER), "-101:02:03.5", "mysql: time");
is(fromMysql("10:00:00.500000", { type: 11 }), "10:00:00.5", "mysql: time as text");
is(fromMysql("10:00:00", { type: 11 }), "10:00:00", "mysql: a whole time");
is(fromMysql("0000-00-00", OTHER), "0000-00-00", "mysql: the zero date is text already");
is(fromMysql(new Date(0), OTHER), "1970-01-01 00:00:00.000", "mysql: Date");

exit(report("values"));
