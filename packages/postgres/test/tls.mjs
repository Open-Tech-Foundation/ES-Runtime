import { connect } from "runtime:db";
import { env } from "runtime:process";
import { driver as postgres } from "../dist/index.js";

// No sslmode: the default is "require" (D274). This server has ssl off, so
// the connection is refused rather than downgraded.
try {
  await connect(
    (env.PG_URL ?? "postgres://postgres:esrun@127.0.0.1:5433/esrun_test").replace(/[?].*$/, ""),
    { driver: postgres },
  );
  console.log("default: connected (server has TLS)");
} catch (e) {
  console.log("default:", e.code, "|", /refused TLS/.test(e.message));
}
// "prefer", asked for by name, still falls back.
const db = await connect(
  (env.PG_URL ?? "postgres://postgres:esrun@127.0.0.1:5433/esrun_test").replace(/[?].*$/, "") +
    "?sslmode=prefer",
  { driver: postgres },
);
console.log("prefer:", (await (await db.query("SELECT 1 AS n")).first()).n);
await db.close();
try {
  await connect(
    (env.PG_URL ?? "postgres://postgres:esrun@127.0.0.1:5433/esrun_test").replace(/[?].*$/, "") +
      "?sslmode=require",
    { driver: postgres },
  );
  console.log("require: connected (server has TLS)");
} catch (e) {
  console.log("require:", e.code, "|", /refused TLS/.test(e.message));
}
