import { exit } from "runtime:process";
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
is(toDriverValue({ a: 1 }, 3802), { a: 1 }, "a document is left alone");
is(toDriverValue(null, 1184), null, "null");
is(toDriverValue("x", 25), "x", "text");

exit(report("values"));
