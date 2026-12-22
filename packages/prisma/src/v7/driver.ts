import type { SqlDriverAdapterFactory } from "@prisma/client/runtime/client";

// Prisma exports the factory's type and nothing under it.
export type { SqlDriverAdapterFactory };
export type SqlDriverAdapter = Awaited<ReturnType<SqlDriverAdapterFactory["connect"]>>;
export type SqlQuery = Parameters<SqlDriverAdapter["queryRaw"]>[0];
export type SqlResultSet = Awaited<ReturnType<SqlDriverAdapter["queryRaw"]>>;
export type SqlTransaction = Awaited<ReturnType<SqlDriverAdapter["startTransaction"]>>;
export type IsolationLevel = NonNullable<Parameters<SqlDriverAdapter["startTransaction"]>[0]>;
export type ArgType = SqlQuery["argTypes"][number];

/** Prisma's numbers for column types. They cross into its WASM compiler. */
export const ColumnType = {
  Int32: 0,
  Int64: 1,
  Float: 2,
  Double: 3,
  Numeric: 4,
  Boolean: 5,
  Text: 7,
  Date: 8,
  Time: 9,
  DateTime: 10,
  Json: 11,
  Bytes: 13,
  Uuid: 15,
  UnknownNumber: 128,
} as const;

/** What an array's column type adds to its element's. */
export const ARRAY = 64;

/** A database error in the terms Prisma maps to its `P2xxx` codes. */
export type ErrorPayload = { kind: string; [detail: string]: unknown };

/** Prisma recognises this error by its name and its `cause`. */
export class DriverAdapterError extends Error {
  override readonly name: string = "DriverAdapterError";
  override readonly cause: ErrorPayload;

  constructor(payload: ErrorPayload) {
    super(typeof payload.message === "string" ? payload.message : payload.kind);
    this.cause = payload;
  }
}
