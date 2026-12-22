import type { ErrorPayload } from "../driver.js";

/** SQLite's error in Prisma's terms. The engine only says it in prose. */
export function describeError(error: unknown): ErrorPayload | undefined {
  const { code, message } = error as { code?: string; message: string };
  if (typeof code !== "string" || !code.startsWith("ERR_DB_")) return undefined;
  // "UNIQUE constraint failed: user.email", or "post.(author, title)" for more
  // than one column.
  const [, table, list] = message.match(/constraint failed: (.+)\.(\([^)]+\)|\S+)/) ?? [];
  const fields = list?.replace(/[()]/g, "").split(", ");
  switch (code) {
    case "ERR_DB_UNIQUE_VIOLATION":
      return {
        kind: "UniqueConstraintViolation",
        constraint: fields && { fields },
        table,
      };
    case "ERR_DB_NOT_NULL_VIOLATION":
      return { kind: "NullConstraintViolation", constraint: fields && { fields } };
    case "ERR_DB_FOREIGN_KEY_VIOLATION":
      return { kind: "ForeignKeyConstraintViolation", constraint: { foreignKey: {} } };
    case "ERR_DB_BUSY":
      return { kind: "SocketTimeout" };
    case "ERR_DB_UNDEFINED_TABLE":
      return { kind: "TableDoesNotExist", table: message.match(/no such table: (\S+)/i)?.[1] };
    case "ERR_DB_UNDEFINED_COLUMN":
      return { kind: "ColumnNotFound", column: message.match(/no such column: (\S+)/i)?.[1] };
    case "ERR_DB_CLOSED":
      return undefined;
    default:
      return { kind: "sqlite", extendedCode: 1, message };
  }
}
