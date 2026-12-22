# @opentf/esrun-prisma

[Prisma ORM](https://www.prisma.io/docs/orm) on
[esrun](https://esrun.opentechf.org): PostgreSQL, CockroachDB,
MySQL, MariaDB and SQLite through `runtime:db`.

```sh
npm install @opentf/esrun-prisma @prisma/client@7
npm install --save-dev prisma@7
```

Set `runtime = "workerd"` in the generator block of `schema.prisma`, add the
plugin to `esdev.json`, and pass the adapter to the client:

```json
{ "plugins": ["@opentf/esrun-prisma/v7/plugin"] }
```

```ts
import { connect, postgres } from "runtime:db";
import { prismaAdapter } from "@opentf/esrun-prisma/v7/postgres";
import { PrismaClient } from "./generated/prisma/client.ts";

const pool = await connect("postgres://user@host/app", { driver: postgres, pool: true });
const prisma = new PrismaClient({ adapter: prismaAdapter(pool) });
```

The Prisma version is in the path: `v7` is Prisma 7.

| Import | |
| --- | --- |
| `@opentf/esrun-prisma/v7/postgres` | `prismaAdapter(client, { schema }?)` |
| `@opentf/esrun-prisma/v7/mysql` | `prismaAdapter(client)` |
| `@opentf/esrun-prisma/v7/sqlite` | `prismaAdapter(connection, { timestampFormat }?)` |
| `@opentf/esrun-prisma/v7/plugin` | The esdev plugin |

Setup, transactions, migrations and the differences from Prisma on Node are in
the [Prisma guide](https://esrun.opentechf.org/docs/db/prisma).

Requires an esrun later than 0.51.0.
