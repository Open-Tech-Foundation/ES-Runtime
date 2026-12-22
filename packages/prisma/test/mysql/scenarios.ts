// What a Prisma application does on MySQL and MariaDB, as named results.
// `mysql.ts` checks them on esrun. The expectations were taken from Prisma's own
// adapter (`@prisma/adapter-mariadb`) running this same file on Node.
import { failure } from "../postgres/scenarios.ts";

type Client = any;

const at = new Date("2026-03-04T05:06:07.089Z");

export async function scenarios(
  db: Client,
  Prisma: any,
  report: (name: string, value: unknown) => void,
): Promise<void> {
  const ann = await db.user.create({
    data: {
      email: "ann@x",
      name: "Ann",
      role: "ADMIN",
      created: at,
      posts: { create: [{ title: "one", tags: { create: [{ name: "js" }] } }, { title: "two" }] },
    },
    include: { posts: { include: { tags: true } } },
  });
  report("nested create", ann);
  report(
    "createMany",
    await db.user.createMany({ data: [{ email: "bob@x" }, { email: "cat@x", visits: 5 }] }),
  );
  report(
    "createMany skipDuplicates",
    await db.user.createMany({ data: [{ email: "bob@x" }], skipDuplicates: true }),
  );
  await db.tag.createMany({ data: [{ name: "a" }, { name: "b" }] });
  const key = await db.key.create({ data: { name: "generated" } });
  report("a key Prisma generates", [key.id.length, key.name]);
  const users = { select: { email: true, role: true, visits: true }, orderBy: { id: "asc" } };
  report("find", await db.user.findMany({ ...users, where: { email: { contains: "B@" } } }));
  report(
    "find in",
    await db.user.findMany({ ...users, where: { id: { in: [1, 3] }, created: { gte: at } } }),
  );
  report("enum filter", await db.user.findMany({ ...users, where: { role: { in: ["ADMIN"] } } }));
  report("page", await db.user.findMany({ ...users, skip: 1, take: 1 }));
  report("cursor", await db.user.findMany({ ...users, cursor: { id: 2 }, take: 2 }));
  report(
    "relations",
    await db.post.findMany({
      where: { author: { email: "ann@x" } },
      include: { tags: true, author: { select: { email: true, _count: true } } },
      orderBy: { title: "desc" },
    }),
  );
  report(
    "increment",
    await db.user.update({
      ...{ select: users.select },
      where: { id: 2 },
      data: { visits: { increment: 3 } },
    }),
  );
  report(
    "updateMany",
    await db.user.updateMany({ where: { visits: { gt: 1 } }, data: { name: "busy" } }),
  );
  report(
    "upsert",
    await db.user.upsert({
      select: users.select,
      where: { email: "bob@x" },
      update: { visits: 9 },
      create: { email: "bob@x" },
    }),
  );
  report(
    "aggregate",
    await db.user.aggregate({
      _sum: { visits: true },
      _avg: { visits: true },
      _max: { created: true },
      _count: true,
      where: { id: 1 },
    }),
  );
  report(
    "groupBy",
    await db.user.groupBy({ by: ["role"], _count: true, orderBy: { role: "asc" } }),
  );

  const everything = {
    bool: true,
    bit: true,
    tiny: -7,
    small: -300,
    medium: 8000000,
    uint: 4000000,
    big: 9007199254740993n,
    ubig: 18446744073709551615n,
    year: 2026,
    float: 1.1,
    double: 0.1,
    dec: "12345678901234567890.123456789",
    char: "ab",
    text: 'ü "quoted" \\ \n',
    json: { a: [1, "x", null], b: { c: true } },
    jsons: "just a string",
    bytes: new Uint8Array([0, 1, 255]),
    binary: new Uint8Array([1, 2]),
    datetime: at,
    micros: at,
    seconds: new Date("2026-03-04T05:06:07Z"),
    timestamp: at,
    date: at,
    time: at,
    role: "ADMIN",
  };
  await db.everything.create({ data: { id: 1, ...everything } });
  const stored = await db.everything.findUnique({ where: { id: 1 } });
  for (const [column, value] of Object.entries(stored)) report(`value ${column}`, value);
  await db.everything.create({ data: { id: 2 } });
  report("nulls", await db.everything.findUnique({ where: { id: 2 } }));
  for (const field of [
    "big",
    "ubig",
    "dec",
    "bit",
    "datetime",
    "timestamp",
    "date",
    "bytes",
  ] as const) {
    report(
      `filter by ${field}`,
      await db.everything.count({ where: { [field]: everything[field] } }),
    );
  }
  report("filter by time", await db.everything.count({ where: { time: at } }));
  report(
    "json path",
    await db.everything.count({ where: { json: { path: "$.b.c", equals: true } } }),
  );
  report("json null", [
    await db.everything.update({
      where: { id: 2 },
      data: { jsons: Prisma.JsonNull },
      select: { jsons: true },
    }),
    await db.everything.count({ where: { jsons: { equals: Prisma.JsonNull } } }),
    await db.everything.count({ where: { jsons: { equals: Prisma.DbNull } } }),
  ]);

  report(
    "queryRaw",
    await db.$queryRaw`SELECT count(*) AS n, ${"a"} AS s, CAST(${5} AS SIGNED) + 1 AS i, 1.50 AS d, NULL AS z,
      x'0102' AS b, TIME('01:02:03') AS t, DATE('2026-01-02') AS day, 1.5e0 AS f, TRUE AS yes FROM User`,
  );
  report("raw columns", (await db.$queryRaw`SELECT * FROM Everything WHERE id = 1`)[0]);
  report("queryRaw without rows", await db.$queryRaw`SELECT 1 AS n FROM User WHERE 1 = 0`);
  report("executeRaw", await db.$executeRaw`UPDATE User SET visits = 1 WHERE id < ${3}`);

  report("unique", await failure(db.user.create({ data: { email: "ann@x" } })));
  report("compound unique", await failure(db.post.create({ data: { title: "one", authorId: 1 } })));
  report("foreign key", await failure(db.post.create({ data: { title: "x", authorId: 99 } })));
  report("restrict", await failure(db.user.delete({ where: { id: 1 } })));
  report("not found", await failure(db.user.update({ where: { id: 99 }, data: { name: "x" } })));
  report("too long", await failure(db.tag.create({ data: { name: "far too long" } })));
  report("out of range", await failure(db.$executeRaw`UPDATE User SET visits = 3000000000`));
  report("null", await failure(db.$executeRaw`INSERT INTO Tag (name) VALUES (NULL)`));
  report("no table", await failure(db.$queryRaw`SELECT * FROM nope`));
  report("no column", await failure(db.$queryRaw`SELECT nope FROM User`));
  report("syntax", await failure(db.$queryRaw`SELEC 1`));

  const count = () => db.user.count();
  report("interactive commit", [
    await db.$transaction(
      async (tx: Client) => {
        await Promise.all([1, 2, 3].map((n) => tx.user.create({ data: { email: `t${n}` } })));
        return tx.user.count();
      },
      { isolationLevel: "Serializable" },
    ),
    await count(),
  ]);
  report("interactive rollback", [
    await failure(
      db.$transaction(async (tx: Client) => {
        await tx.user.create({ data: { email: "gone" } });
        throw new Error("no");
      }),
    ),
    await count(),
  ]);
  report("batch rollback", [
    (
      (await failure(
        db.$transaction([
          db.user.create({ data: { email: "gone" } }),
          db.user.create({ data: { email: "ann@x" } }),
        ]),
      )) as { code: string }
    ).code,
    await count(),
  ]);
  report("batch commit", [
    (await db.$transaction([db.tag.create({ data: { name: "x" } }), db.tag.count()]))[1],
  ]);
}
