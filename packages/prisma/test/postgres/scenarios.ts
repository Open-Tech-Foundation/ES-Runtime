// What a Prisma application does, as named results. `postgres.ts` checks them on
// esrun. The expectations were taken from Prisma's own adapter
// (`@prisma/adapter-pg`) running this same file on Node.

type Client = any;

export const json = (value: unknown): string =>
  JSON.stringify(value, (_, v) => {
    if (typeof v === "bigint") return `${v}n`;
    if (v instanceof Uint8Array) return `bytes:${[...v].join(",")}`;
    return v;
  });

export const failure = async (work: Promise<unknown>): Promise<unknown> => {
  try {
    return { resolved: await work };
  } catch (error) {
    const { code, message, meta } = error as { code?: string; message: string; meta?: unknown };
    const cause = (meta as { driverAdapterError?: { cause?: unknown } } | undefined)
      ?.driverAdapterError?.cause;
    return { code, cause: cause ?? null, message: message.split("\n").at(-1) };
  }
};

const at = new Date("2026-03-04T05:06:07.089Z");

export async function scenarios(
  db: Client,
  Prisma: any,
  report: (name: string, value: unknown) => void,
  missing: readonly string[] = [],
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
  report(
    "createManyAndReturn",
    await db.tag.createManyAndReturn({ data: [{ name: "a" }, { name: "b" }] }),
  );
  const users = { select: { email: true, role: true, visits: true }, orderBy: { id: "asc" } };
  report(
    "find",
    await db.user.findMany({ ...users, where: { email: { contains: "B@", mode: "insensitive" } } }),
  );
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
    small: -7,
    big: 9007199254740993n,
    oid: 4000000,
    float: 1.5,
    double: 0.1,
    dec: "12345678901234567890.123456789",
    money: "1234.5",
    char: "ab",
    uuid: "6b1f9c1e-6a0b-4c39-9d5f-0a7f5d8e3a11",
    xml: "<a>1</a>",
    inet: "10.0.0.1",
    bit: "1011",
    json: { a: [1, "x", null], b: { c: true } },
    jsonb: "just a string",
    bytes: new Uint8Array([0, 1, 255]),
    ts: at,
    tstz: at,
    date: at,
    time: at,
    timetz: at,
    role: "ADMIN",
    bools: [true, false],
    ints: [1, -2],
    bigs: [1n, 9007199254740993n],
    doubles: [0.5, -1],
    decs: ["1.10", "99999999999999999999.5"],
    monies: ["1234.5", "0.05"],
    strings: ['a "quoted" \\ one', "comma, {brace}", "", "NULL", "ü\n"],
    chars: ["a", "bcd"],
    uuids: ["6b1f9c1e-6a0b-4c39-9d5f-0a7f5d8e3a11"],
    inets: ["10.0.0.1", "::1"],
    jsons: [{ a: 1 }, [1, 2], "s", 5],
    bytesList: [new Uint8Array([1, 2]), new Uint8Array([])],
    tss: [at],
    tstzs: [at],
    dates: [at],
    times: [at],
    roles: ["ADMIN", "USER"],
  };
  for (const column of missing) delete (everything as Record<string, unknown>)[column];
  await db.everything.create({ data: { id: 1, ...everything } });
  const stored = await db.everything.findUnique({ where: { id: 1 } });
  for (const [column, value] of Object.entries(stored)) report(`value ${column}`, value);
  await db.everything.create({ data: { id: 2 } });
  report("nulls and empty lists", await db.everything.findUnique({ where: { id: 2 } }));
  for (const field of ["big", "dec", "uuid", "ts", "tstz", "date", "bytes"] as const) {
    report(
      `filter by ${field}`,
      await db.everything.count({ where: { [field]: everything[field] } }),
    );
  }
  report("filter by time", await db.everything.count({ where: { time: at } }));
  report(
    "list has",
    await db.everything.count({
      where: { strings: { has: "comma, {brace}" }, ints: { hasEvery: [1, -2] } },
    }),
  );
  report(
    "list push",
    (await db.everything.update({ where: { id: 1 }, data: { ints: { push: 9 } } })).ints,
  );
  report(
    "json path",
    await db.everything.count({ where: { json: { path: ["b", "c"], equals: true } } }),
  );
  report("json null", [
    await db.everything.update({
      where: { id: 2 },
      data: { jsonb: Prisma.JsonNull },
      select: { jsonb: true },
    }),
    await db.everything.count({ where: { jsonb: { equals: Prisma.JsonNull } } }),
    await db.everything.count({ where: { jsonb: { equals: Prisma.DbNull } } }),
  ]);

  report(
    "queryRaw",
    await db.$queryRaw`SELECT count(*) AS n, ${"a"}::text AS s, ${at}::timestamptz AS t, ${5} + 1 AS i,
      1.50::numeric AS d, '{"a":1}'::jsonb AS j, ARRAY[1,2] AS l, true AS b, NULL::text AS z, ''::bytea AS e FROM "User"`,
  );
  report("executeRaw", await db.$executeRaw`UPDATE "User" SET visits = 1 WHERE id < ${3}`);

  report("unique", await failure(db.user.create({ data: { email: "ann@x" } })));
  report("compound unique", await failure(db.post.create({ data: { title: "one", authorId: 1 } })));
  report("foreign key", await failure(db.post.create({ data: { title: "x", authorId: 99 } })));
  report("restrict", await failure(db.user.delete({ where: { id: 1 } })));
  report("not found", await failure(db.user.update({ where: { id: 99 }, data: { name: "x" } })));
  report("too long", await failure(db.tag.create({ data: { name: "far too long" } })));
  report("out of range", await failure(db.$executeRaw`UPDATE "User" SET visits = 3000000000`));
  report("bad input", await failure(db.$queryRaw`SELECT ${"x"}::uuid`));
  report("null", await failure(db.$executeRaw`INSERT INTO "Tag" (name) VALUES (NULL)`));
  report("no table", await failure(db.$queryRaw`SELECT * FROM nope`));
  report("no column", await failure(db.$queryRaw`SELECT nope FROM "User"`));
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
