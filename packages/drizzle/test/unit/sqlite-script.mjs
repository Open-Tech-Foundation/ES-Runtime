import { exit } from "runtime:process";
import { splitStatements } from "../../dist/shared/sqlite-script.js";
import { is, report } from "../assert.mjs";

is(splitStatements("SELECT 1; SELECT 2"), ["SELECT 1", "SELECT 2"], "two statements");
is(splitStatements("SELECT 1;"), ["SELECT 1"], "a trailing semicolon adds nothing");
is(splitStatements(" \n;; -- only a comment\n /* and; another */ "), [], "nothing to run");
is(
  splitStatements("INSERT INTO t VALUES ('a;b''c;')"),
  ["INSERT INTO t VALUES ('a;b''c;')"],
  "text",
);
is(splitStatements('SELECT ";", `;`, [;]; SELECT 2').length, 2, "quoted names");
is(splitStatements("SELECT 1 -- a; b\n; SELECT /* ; */ 2").length, 2, "comments");
is(splitStatements("SELECT 1 /* never closed; "), ["SELECT 1 /* never closed;"], "open comment");

const trigger =
  "CREATE TRIGGER a AFTER INSERT ON t BEGIN UPDATE t SET n = CASE WHEN n > 1 THEN 1 ELSE 2 END; " +
  "DELETE FROM u; END";
is(splitStatements(`${trigger}; SELECT 1;`), [trigger, "SELECT 1"], "a trigger is one statement");
is(splitStatements(`create temp trigger ${trigger.slice(15)}; SELECT 1`).length, 2, "temp trigger");
is(splitStatements("CREATE TABLE trigger_log (a); SELECT 1").length, 2, "not a trigger");

exit(report("sqlite-script"));
