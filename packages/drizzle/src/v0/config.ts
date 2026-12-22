import type {
  DrizzleConfig,
  ExtractTablesWithRelations,
  Logger,
  RelationalSchemaConfig,
} from "drizzle-orm";
import * as orm from "drizzle-orm";

/** The options every backend resolves the same way. */
export function resolveLogger(option: DrizzleConfig["logger"]): Logger | undefined {
  if (option === true) return new orm.DefaultLogger();
  return option === false ? undefined : option;
}

export function resolveSchema<TSchema extends Record<string, unknown>>(
  schema: TSchema | undefined,
): RelationalSchemaConfig<ExtractTablesWithRelations<TSchema>> | undefined {
  if (schema === undefined) return undefined;
  const { tables, tableNamesMap } = orm.extractTablesRelationalConfig(
    schema,
    orm.createTableRelationsHelpers,
  );
  return {
    fullSchema: schema,
    schema: tables as ExtractTablesWithRelations<TSchema>,
    tableNamesMap,
  };
}
