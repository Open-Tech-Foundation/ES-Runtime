import type { PgServerMessage } from "runtime:db";
import type { ErrorPayload } from "../driver.js";

/** The table in a constraint's default name, for CockroachDB, which leaves it out. */
function tableOf(constraint: string | undefined, fields: string[] | undefined) {
  const suffix = `_${fields?.join("_")}_key`;
  return constraint?.endsWith(suffix) ? constraint.slice(0, -suffix.length) : undefined;
}

/** PostgreSQL's error in Prisma's terms, by its SQLSTATE. */
export function describeError(error: unknown): ErrorPayload | undefined {
  const { server, code, message } = error as {
    server?: PgServerMessage;
    code?: string;
    message: string;
  };
  if (server === undefined) {
    return code === "ERR_DB_CONNECTION_LOST" ? { kind: "ConnectionClosed" } : undefined;
  }
  const { detail, constraint, column, table } = server;
  const quoted = message.match(/"((?:[^"]|"")*)"/)?.[1]?.replaceAll('""', '"');
  switch (server.code) {
    case "22001":
      return { kind: "LengthMismatch", column };
    case "22003":
      return { kind: "ValueOutOfRange", cause: message };
    case "22P02":
      return { kind: "InvalidInputValue", message };
    case "23505": {
      const fields = detail?.match(/^[^(]*\((.+?)\)=/)?.[1]?.split(", ");
      return {
        kind: "UniqueConstraintViolation",
        constraint: constraint ? { index: constraint } : fields && { fields },
        table: table ?? tableOf(constraint, fields),
      };
    }
    case "23502":
      return { kind: "NullConstraintViolation", constraint: column && { fields: [column] } };
    case "23503":
    case "23001":
      return {
        kind: server.code === "23503" ? "ForeignKeyConstraintViolation" : "RestrictViolation",
        constraint: column ? { fields: [column] } : constraint && { index: constraint },
      };
    case "3D000":
      return { kind: "DatabaseDoesNotExist", db: quoted };
    case "28000":
      return { kind: "DatabaseAccessDenied" };
    case "28P01":
      return { kind: "AuthenticationFailed", user: quoted };
    case "40001":
    case "40P01":
      return { kind: "TransactionWriteConflict" };
    case "42P01":
      return { kind: "TableDoesNotExist", table: quoted };
    case "42703":
      return {
        kind: "ColumnNotFound",
        column: message.match(/^column (.+) does not exist$/)?.[1]?.replaceAll('"', "") ?? quoted,
      };
    case "53300":
      return { kind: "TooManyConnections", cause: message };
    default:
      return {
        kind: "postgres",
        code: server.code,
        severity: server.severity,
        message,
        detail,
        column,
        hint: server.hint,
      };
  }
}
