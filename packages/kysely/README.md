# @opentf/esrun-kysely

[Kysely](https://kysely.dev) on [esrun](https://esrun.opentechf.org):
PostgreSQL, CockroachDB, MySQL, MariaDB and SQLite through `runtime:db`.

```sh
npm install @opentf/esrun-kysely kysely@0.29
```

```js
import { connect, postgres } from "runtime:db";
import { Kysely } from "kysely";
import { dialect } from "@opentf/esrun-kysely/v0/postgres";

const pool = await connect("postgres://user@host/app", { driver: postgres, pool: true });
const db = new Kysely({ dialect: dialect(pool) });

const users = await db.selectFrom("users").selectAll().execute();
```

The Kysely version is in the path: `v0` is Kysely 0.29.

| Import | |
| --- | --- |
| `@opentf/esrun-kysely/v0/postgres` | `dialect(client, { migrationLock }?)` |
| `@opentf/esrun-kysely/v0/mysql` | `dialect(client)` |
| `@opentf/esrun-kysely/v0/sqlite` | `dialect(connection)` |

Connections, transactions, migrations and the differences from Kysely on Node
are in the [Kysely guide](https://esrun.opentechf.org/docs/db/kysely).

Requires an esrun later than 0.51.0.
