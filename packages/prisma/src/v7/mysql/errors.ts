import type { ErrorPayload } from "../driver.js";

interface MySqlFailure {
  code?: string;
  message: string;
  server?: { code: number; sqlstate: string; message: string };
}

/** MySQL's error in Prisma's terms, by its number. The details are only in its prose. */
export function describeError(error: unknown): ErrorPayload | undefined {
  const { server, code, message } = error as MySqlFailure;
  if (server === undefined) {
    return code === "ERR_DB_CONNECTION_LOST" ? { kind: "ConnectionClosed" } : undefined;
  }
  const quoted = (pattern: RegExp) => message.match(pattern)?.[1];
  switch (server.code) {
    case 1062: {
      // "for key 'User.User_email_key'"; MariaDB leaves the table out. The
      // duplicate value comes first and may hold anything.
      const key = quoted(/.* for key '(.+)'$/s);
      const dot = key?.lastIndexOf(".") ?? -1;
      return {
        kind: "UniqueConstraintViolation",
        constraint: key && { index: key.slice(dot + 1) },
        table: dot > 0 ? key!.slice(0, dot) : undefined,
      };
    }
    case 1451:
    case 1452: {
      const fields = quoted(/ FOREIGN KEY \(([^)]+)\)/)
        ?.split(", ")
        .map((field) => field.replaceAll("`", ""));
      return { kind: "ForeignKeyConstraintViolation", constraint: fields && { fields } };
    }
    case 1048:
    case 1364: {
      const field = quoted(/^(?:Column|Field) '(.+?)' /);
      return { kind: "NullConstraintViolation", constraint: field && { fields: [field] } };
    }
    case 1264:
      return { kind: "ValueOutOfRange", cause: message };
    case 1406:
      return {
        kind: "LengthMismatch",
        column: quoted(/for column (?:.*\.)?[`']([^`']+)[`'] at row/),
      };
    case 1049:
      return { kind: "DatabaseDoesNotExist", db: quoted(/'([^']+)'$/) };
    case 1007:
      return { kind: "DatabaseAlreadyExists", db: quoted(/database '(.+?)';/) };
    case 1044:
      return { kind: "DatabaseAccessDenied", db: quoted(/'([^']+)'$/) };
    case 1045:
      return { kind: "AuthenticationFailed", user: quoted(/user '(.*?)'@/) };
    case 1146:
      return { kind: "TableDoesNotExist", table: quoted(/'(?:[^'.]+\.)?([^']+)'/) };
    case 1054:
      return { kind: "ColumnNotFound", column: quoted(/'([^']+)'/) };
    case 1191:
      return { kind: "MissingFullTextSearchIndex" };
    case 1020: // MariaDB: the row changed since this transaction's snapshot
    case 1213:
      return { kind: "TransactionWriteConflict" };
    case 1040:
    case 1203:
      return { kind: "TooManyConnections", cause: message };
    default:
      return { kind: "mysql", code: server.code, message, state: server.sqlstate };
  }
}
