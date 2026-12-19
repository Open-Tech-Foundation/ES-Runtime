// Shared Hono application for the complete-stack benchmark.
//
// The same file runs on Node, Bun, Deno and esrun. Only the Postgres adapter
// and the server boot glue differ per runtime; every route, schema, SQL query
// and response shape is this file.
import { Hono } from "hono";
import { z } from "zod";
import { derivePassword, equalHex, signToken, verifyToken } from "./auth.mjs";
import { PBKDF2_ITERATIONS, TEST_USER_ID } from "./config.mjs";

const loginSchema = z.object({
  username: z.string().min(1).max(64),
  password: z.string().min(1).max(128),
});

const listQuerySchema = z.object({
  limit: z.coerce.number().int().min(1).max(100).default(20),
  offset: z.coerce.number().int().min(0).max(1_000_000).default(0),
  q: z
    .string()
    .min(1)
    .max(40)
    .regex(/^[a-z0-9-]+$/)
    .optional(),
  sort: z.enum(["id", "title", "priority"]).default("id"),
});

const createItemSchema = z.object({
  title: z.string().min(1).max(120),
  body: z.string().max(2000).default(""),
  priority: z.number().int().min(0).max(5).default(0),
});

const updateItemSchema = z
  .object({
    title: z.string().min(1).max(120).optional(),
    body: z.string().max(2000).optional(),
    priority: z.number().int().min(0).max(5).optional(),
  })
  .refine(
    (v) => v.title !== undefined || v.body !== undefined || v.priority !== undefined,
    { message: "at least one field" },
  );

const paramsSchema = z.object({
  id: z.coerce.number().int().positive().max(2_147_483_647),
});

function issuesOf(error) {
  return error.issues.map((issue) => ({
    path: issue.path.map(String).join("."),
    code: issue.code,
  }));
}

function validationError(c, issues) {
  return c.json({ error: "invalid_request", issues }, 400);
}

function itemJson(row) {
  return {
    id: row.id,
    user_id: row.user_id,
    title: row.title,
    body: row.body,
    priority: row.priority,
  };
}

async function readJson(c) {
  try {
    return { ok: true, value: await c.req.json() };
  } catch {
    return { ok: false };
  }
}

function bearerUser(c) {
  const header = c.req.header("authorization") ?? "";
  if (!header.startsWith("Bearer ")) return Promise.resolve(null);
  const token = header.slice(7).trim();
  if (!token) return Promise.resolve(null);
  return verifyToken(token);
}

export function createApp(db) {
  const app = new Hono();

  app.get("/health", async (c) => {
    const row = await db.one("SELECT 1 AS ok");
    return c.json({ ok: row?.ok === 1 });
  });

  app.post("/auth/login", async (c) => {
    const body = await readJson(c);
    if (!body.ok) return c.json({ error: "invalid_json" }, 400);
    const parsed = loginSchema.safeParse(body.value);
    if (!parsed.success) return validationError(c, issuesOf(parsed.error));

    const { username, password } = parsed.data;
    const user = await db.one(
      "SELECT id, username, salt, password_hash FROM users WHERE username = $1",
      [username],
    );

    // Derive even for a missing user, so this path does the same PBKDF2 work.
    const salt = user ? user.salt : "dummy-salt-for-missing-user";
    const derived = await derivePassword(password, salt);
    const expected = user ? user.password_hash : "0".repeat(64);
    const good = Boolean(user) && equalHex(derived, expected);

    if (!good) return c.json({ error: "invalid_credentials" }, 401);
    const token = await signToken(user);
    return c.json({
      token,
      token_type: "Bearer",
      expires_in: 3600,
      user: { id: user.id, username: user.username },
    });
  });

  app.use("/api/*", async (c, next) => {
    const user = await bearerUser(c);
    if (!user) return c.json({ error: "unauthorized" }, 401);
    c.set("user", user);
    await next();
  });

  app.get("/api/me", (c) => {
    const user = c.get("user");
    return c.json({ id: user.id, username: user.username });
  });

  app.get("/api/items", async (c) => {
    const user = c.get("user");
    const parsed = listQuerySchema.safeParse(c.req.query());
    if (!parsed.success) return validationError(c, issuesOf(parsed.error));
    const { limit, offset, q, sort } = parsed.data;

    const params = [user.id];
    let where = "user_id = $1";
    if (q !== undefined) {
      params.push(`${q}%`);
      where += ` AND title LIKE $${params.length}`;
    }
    const order =
      sort === "title"
        ? "title ASC, id ASC"
        : sort === "priority"
          ? "priority DESC, id ASC"
          : "id ASC";

    const totalRow = await db.one(`SELECT COUNT(*)::int AS total FROM items WHERE ${where}`, params);
    const selectParams = [...params, limit, offset];
    const rows = await db.rows(
      `SELECT id, user_id, title, body, priority FROM items WHERE ${where} ` +
        `ORDER BY ${order} LIMIT $${params.length + 1} OFFSET $${params.length + 2}`,
      selectParams,
    );

    return c.json({
      items: rows.map(itemJson),
      total: totalRow?.total ?? 0,
      limit,
      offset,
    });
  });

  app.get("/api/items/:id", async (c) => {
    const user = c.get("user");
    const params = paramsSchema.safeParse(c.req.param());
    if (!params.success) return validationError(c, issuesOf(params.error));
    const row = await db.one(
      "SELECT id, user_id, title, body, priority FROM items WHERE id = $1 AND user_id = $2",
      [params.data.id, user.id],
    );
    if (!row) return c.json({ error: "item_not_found" }, 404);
    return c.json(itemJson(row));
  });

  app.post("/api/items", async (c) => {
    const user = c.get("user");
    const body = await readJson(c);
    if (!body.ok) return c.json({ error: "invalid_json" }, 400);
    const parsed = createItemSchema.safeParse(body.value);
    if (!parsed.success) return validationError(c, issuesOf(parsed.error));
    const { title, body: text, priority } = parsed.data;

    const row = await db.transaction(async (tx) => {
      const created = await tx.one(
        "INSERT INTO items (user_id, title, body, priority) VALUES ($1, $2, $3, $4) " +
          "RETURNING id, user_id, title, body, priority",
        [user.id, title, text, priority],
      );
      await tx.execute(
        "INSERT INTO audit (user_id, item_id, action) VALUES ($1, $2, 'create')",
        [user.id, created.id],
      );
      return created;
    });

    return c.json(itemJson(row), 201);
  });

  app.patch("/api/items/:id", async (c) => {
    const user = c.get("user");
    const params = paramsSchema.safeParse(c.req.param());
    if (!params.success) return validationError(c, issuesOf(params.error));
    const body = await readJson(c);
    if (!body.ok) return c.json({ error: "invalid_json" }, 400);
    const parsed = updateItemSchema.safeParse(body.value);
    if (!parsed.success) return validationError(c, issuesOf(parsed.error));

    const sets = [];
    const values = [params.data.id, user.id];
    for (const field of ["title", "body", "priority"]) {
      if (parsed.data[field] !== undefined) {
        values.push(parsed.data[field]);
        sets.push(`${field} = $${values.length}`);
      }
    }

    const row = await db.transaction(async (tx) => {
      const updated = await tx.one(
        `UPDATE items SET ${sets.join(", ")} WHERE id = $1 AND user_id = $2 ` +
          "RETURNING id, user_id, title, body, priority",
        values,
      );
      if (!updated) return null;
      await tx.execute(
        "INSERT INTO audit (user_id, item_id, action) VALUES ($1, $2, 'update')",
        [user.id, updated.id],
      );
      return updated;
    });

    if (!row) return c.json({ error: "item_not_found" }, 404);
    return c.json(itemJson(row));
  });

  app.delete("/api/items/:id", async (c) => {
    const user = c.get("user");
    const params = paramsSchema.safeParse(c.req.param());
    if (!params.success) return validationError(c, issuesOf(params.error));

    const removed = await db.transaction(async (tx) => {
      const row = await tx.one(
        "DELETE FROM items WHERE id = $1 AND user_id = $2 RETURNING id",
        [params.data.id, user.id],
      );
      if (!row) return false;
      await tx.execute(
        "INSERT INTO audit (user_id, item_id, action) VALUES ($1, $2, 'delete')",
        [user.id, row.id],
      );
      return true;
    });

    if (!removed) return c.json({ error: "item_not_found" }, 404);
    return c.body(null, 204);
  });

  app.notFound((c) => c.json({ error: "not_found" }, 404));

  app.onError((err, c) => {
    console.error(err);
    return c.json({ error: "internal_error" }, 500);
  });

  return app;
}

export const CONFIG_NOTE = {
  pbkdf2: { algorithm: "PBKDF2-HMAC-SHA256", iterations: PBKDF2_ITERATIONS, bits: 256 },
  test_user_id: TEST_USER_ID,
};
