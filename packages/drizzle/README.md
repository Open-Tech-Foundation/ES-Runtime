# @opentf/esrun-drizzle

[Drizzle ORM](https://orm.drizzle.team) on [esrun](https://esrun.opentechf.org):
PostgreSQL, CockroachDB, MySQL, MariaDB and SQLite through `runtime:db`, with migrations.

```sh
npm install @opentf/esrun-drizzle drizzle-orm@0.45
```

```js
import { connect, postgres } from "runtime:db";
import { drizzle } from "@opentf/esrun-drizzle/v0/postgres";
import * as schema from "./schema.js";

const pool = await connect("postgres://user@host/app", { driver: postgres, pool: true });
const db = drizzle(pool, { schema });

const users = await db.select().from(schema.users);
```

The Drizzle version is in the path: `v0` is Drizzle 0.45.

| Import | |
| --- | --- |
| `@opentf/esrun-drizzle/v0/postgres` | `drizzle(client, config?)` |
| `@opentf/esrun-drizzle/v0/postgres/migrator` | `migrate(db, { migrationsFolder })` |
| `@opentf/esrun-drizzle/v0/mysql` | `drizzle(client, config?)` |
| `@opentf/esrun-drizzle/v0/mysql/migrator` | `migrate(db, { migrationsFolder })` |
| `@opentf/esrun-drizzle/v0/sqlite` | `drizzle(client, config?)` |
| `@opentf/esrun-drizzle/v0/sqlite/migrator` | `migrate(db, { migrationsFolder })` |

Connections, transactions, migrations and the differences from Drizzle on Node
are in the [Drizzle guide](https://esrun.opentechf.org/docs/db/drizzle).

Requires an esrun later than 0.51.0.
