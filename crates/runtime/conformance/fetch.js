// WHATWG Fetch — the Headers / Request / Response object surface. No network
// is touched here; transport behaviour is covered by the runtime's own tests.
//
// Cases still written as `todo` are known deviations; see RESULTS.md.

// ---- Headers --------------------------------------------------------------

test("Headers are case-insensitive and iterate lower-cased in sorted order", () => {
  const h = new Headers({ "X-B": "2", "x-a": "1" });
  assertEquals(h.get("X-A"), "1");
  assertEquals([...h.keys()].join(","), "x-a,x-b");
});

test("Headers.append combines duplicate values with ', '", () => {
  const h = new Headers({ "x-a": "1" });
  h.append("x-a", "3");
  assertEquals(h.get("x-a"), "1, 3");
});

test("Headers.get returns null for a missing name", () => {
  assertEquals(new Headers().get("nope"), null);
});

test("Headers reject an invalid header name", () => {
  assertThrows(() => new Headers().set("a b", "v"), "TypeError");
});

test("Headers strip leading and trailing whitespace from values", () => {
  const h = new Headers();
  h.set("a", "  v  ");
  assertEquals(h.get("a"), "v");
});

test("getSetCookie returns each Set-Cookie separately", () => {
  const h = new Headers();
  h.append("set-cookie", "a=1");
  h.append("set-cookie", "b=2");
  assertEquals(h.getSetCookie().length, 2);
});

test("Headers reject a value containing NUL, CR or LF", () => {
  assertThrows(() => new Headers().set("a", "v\n1"), "TypeError");
  assertThrows(() => new Headers().set("a", "v\r1"), "TypeError");
  assertThrows(() => new Headers().set("a", "v\u00001"), "TypeError");
  assertThrows(() => new Headers().append("a", "v\r\nX-Evil: 1"), "TypeError");
  // A value that is only whitespace still normalises to the empty string.
  const h = new Headers();
  h.set("a", "\r\n");
  assertEquals(h.get("a"), "");
});

test("Headers constructor length matches WebIDL", () => {
  assertEquals(Headers.length, 0);
});

// ---- Request --------------------------------------------------------------

test("Request normalises the method and serialises the URL", () => {
  const r = new Request("https://a.example/p", { method: "post" });
  assertEquals(r.method, "POST");
  assertEquals(r.url, "https://a.example/p");
  assertEquals(r.bodyUsed, false);
});

test("Request rejects a relative URL with no base", () => {
  assertThrows(() => new Request("/p"), "TypeError");
});

test("Request rejects a body on GET or HEAD", () => {
  assertThrows(() => new Request("https://a.example/", { method: "GET", body: "x" }), "TypeError");
  assertThrows(() => new Request("https://a.example/", { method: "head", body: "x" }), "TypeError");
  // A body on any other method is fine.
  assertEquals(new Request("https://a.example/", { method: "POST", body: "x" }).method, "POST");
});

test("Request exposes a signal, defaulting to a fresh unaborted one", () => {
  const r = new Request("https://a.example/");
  assert(r.signal instanceof AbortSignal);
  assertEquals(r.signal.aborted, false);
});

test("Request adopts the signal from init", () => {
  const c = new AbortController();
  assertEquals(new Request("https://a.example/", { signal: c.signal }).signal, c.signal);
});

test("Request rejects a non-AbortSignal signal", () => {
  assertThrows(() => new Request("https://a.example/", { signal: {} }), "TypeError");
});

test("a cloned Request keeps the original's signal", () => {
  const c = new AbortController();
  const r = new Request("https://a.example/", { signal: c.signal });
  assertEquals(r.clone().signal, c.signal);
});

test("a cloned Request carries the body, and both halves are readable", async () => {
  const r = new Request("https://a.example/", { method: "POST", body: "payload" });
  const c = r.clone();
  assertEquals(await c.text(), "payload");
  assertEquals(await r.text(), "payload");
});

test("Request built from another Request inherits its body", async () => {
  const first = new Request("https://a.example/", { method: "POST", body: "carried" });
  assertEquals(await new Request(first).text(), "carried");
});

test("init.body wins over the input Request's body", async () => {
  const first = new Request("https://a.example/", { method: "POST", body: "old" });
  assertEquals(await new Request(first, { body: "new" }).text(), "new");
});

test("a cloned Request tees a stream body", async () => {
  const r = new Request("https://a.example/", {
    method: "POST",
    body: ReadableStream.from([new TextEncoder().encode("streamed")]),
    duplex: "half",
  });
  const c = r.clone();
  assertEquals(await c.text(), "streamed");
  assertEquals(await r.text(), "streamed");
});

test("cloning a Request whose body was consumed is a TypeError", async () => {
  const r = new Request("https://a.example/", { method: "POST", body: "x" });
  await r.text();
  assertThrows(() => r.clone(), "TypeError");
});

test("Request exposes the standard mode/credentials/redirect defaults", () => {
  const r = new Request("https://a.example/");
  assertEquals(r.redirect, "follow");
  assertEquals(r.credentials, "same-origin");
  assertEquals(r.mode, "cors");
  assertEquals(r.cache, "default");
  assertEquals(r.referrer, "about:client");
  assertEquals(r.integrity, "");
  assertEquals(r.keepalive, false);
});

test("every Request has a signal, and wrapping one carries it", () => {
  const plain = new Request("https://a.example/");
  assert(plain.signal instanceof AbortSignal);
  assertEquals(plain.signal.aborted, false);
  // Reading it twice must give the same signal, not a fresh one each time —
  // otherwise a listener added on one read would never fire.
  assert(plain.signal === plain.signal);

  const ac = new AbortController();
  const withSignal = new Request("https://a.example/", { signal: ac.signal });
  assert(withSignal.signal === ac.signal);
  // Re-wrapping carries the same signal through, so an abort still reaches it.
  assert(new Request(withSignal).signal === ac.signal);
  ac.abort();
  assertEquals(new Request(withSignal).signal.aborted, true);

  assertThrows(() => new Request("https://a.example/", { signal: "nope" }), "TypeError");
});

test("Request exposes formData()", () => {
  assertEquals(typeof Request.prototype.formData, "function");
});

test("Request init overrides the policy defaults and clone carries them", () => {
  const r = new Request("https://a.example/", {
    redirect: "manual",
    credentials: "include",
    mode: "no-cors",
    integrity: "sha256-abc",
    keepalive: true,
  });
  assertEquals(r.redirect, "manual");
  assertEquals(r.credentials, "include");
  assertEquals(r.mode, "no-cors");
  assertEquals(r.integrity, "sha256-abc");
  assertEquals(r.keepalive, true);
  assertEquals(r.clone().redirect, "manual");
});

test("Request accepts every RequestRedirect value and rejects any other", () => {
  for (const mode of ["follow", "error", "manual"]) {
    assertEquals(new Request("https://a.example/", { redirect: mode }).redirect, mode);
  }
  // An unrecognized enumeration value is a TypeError, not a silent default —
  // `redirect` decides whether a 3xx is followed, so a typo must not pass.
  assertThrows(() => new Request("https://a.example/", { redirect: "manaul" }), "TypeError");
  assertThrows(() => new Request("https://a.example/", { redirect: "" }), "TypeError");
});

// ---- Response -------------------------------------------------------------

test("Response reports status, ok and the default type", () => {
  const r = new Response("hi", { status: 201 });
  assertEquals(r.status, 201);
  assertEquals(r.ok, true);
  assertEquals(r.statusText, "");
  assertEquals(r.type, "default");
  assertEquals(r.url, "");
  assertEquals(r.redirected, false);
});

test("redirected is set by the runtime, never by a constructed Response", () => {
  // `redirected` reports what the network did. A script must not be able to
  // forge it, or a caller checking it is checking nothing.
  assertEquals(new Response("x", { redirected: true }).redirected, false);
  assertEquals(Response.redirect("https://a.example/").redirected, false);
  assertEquals(new Response("x").clone().redirected, false);
});

test("Response infers Content-Type from the body type", () => {
  assertEquals(new Response("x").headers.get("content-type"), "text/plain;charset=UTF-8");
  assertEquals(
    new Response(new URLSearchParams("a=1")).headers.get("content-type"),
    "application/x-www-form-urlencoded;charset=UTF-8",
  );
  assertEquals(
    new Response(new Blob(["x"], { type: "application/x-thing" })).headers.get("content-type"),
    "application/x-thing",
  );
});

test("Response.json defaults to status 200", () => {
  assertEquals(Response.json({ a: 1 }).status, 200);
});

test("Response.json sets a JSON Content-Type unless init supplied one", () => {
  assertEquals(Response.json({ a: 1 }).headers.get("content-type"), "application/json");
  assertEquals(
    Response.json({ a: 1 }, { headers: { "content-type": "application/problem+json" } })
      .headers.get("content-type"),
    "application/problem+json",
  );
});

test("Response.json rejects a value JSON cannot serialise", () => {
  assertThrows(() => Response.json(undefined), "TypeError");
});

test("Response body is a ReadableStream and null for a null-body status", () => {
  assert(new Response("x").body instanceof ReadableStream);
  assertEquals(new Response(null, { status: 204 }).body, null);
});

test("Response rejects a status outside 200-599", () => {
  assertThrows(() => new Response("x", { status: 999 }), "RangeError");
  assertThrows(() => new Response("x", { status: 99 }), "RangeError");
  assertThrows(() => new Response("x", { status: 200.5 }), "RangeError");
  // The boundaries themselves are fine.
  assertEquals(new Response("x", { status: 200 }).status, 200);
  assertEquals(new Response("x", { status: 599 }).status, 599);
});

test("Response rejects a body on a null-body status", () => {
  // 101 and 103 are also null-body statuses but sit outside the constructor's
  // 200-599 range, so a script cannot reach them here at all.
  for (const status of [204, 205, 304]) {
    assertThrows(() => new Response("x", { status }), "TypeError");
    // The same status with no body is allowed.
    assertEquals(new Response(null, { status }).status, status);
  }
});

test("Response.error() produces an error-typed response", () => {
  const r = Response.error();
  assertEquals(r.type, "error");
  assertEquals(r.status, 0);
  assertEquals(r.ok, false);
});

test("Response.redirect() produces a redirect response", () => {
  const r = Response.redirect("https://a.example/", 302);
  assertEquals(r.status, 302);
  assertEquals(r.headers.get("location"), "https://a.example/");
  // Defaults to 302, and only redirect statuses are accepted.
  assertEquals(Response.redirect("https://a.example/").status, 302);
  for (const status of [301, 303, 307, 308]) {
    assertEquals(Response.redirect("https://a.example/", status).status, status);
  }
  assertThrows(() => Response.redirect("https://a.example/", 200), "RangeError");
  assertThrows(() => Response.redirect("not a url"), "TypeError");
});

test("a cloned Response tees a stream body so both halves read in full", async () => {
  // The shape every `fetch` response has: one consumable source. Sharing it
  // instead of teeing made the second read throw "stream is already locked".
  const r = new Response(ReadableStream.from([new TextEncoder().encode("streamy")]));
  const c = r.clone();
  assertEquals(await r.text(), "streamy");
  assertEquals(await c.text(), "streamy");
});

test("a cloned Response reads independently of the original", async () => {
  const r = new Response("bytes-backed");
  const c = r.clone();
  await r.text();
  assertEquals(r.bodyUsed, true);
  assertEquals(c.bodyUsed, false);
  assertEquals(await c.text(), "bytes-backed");
});

test("cloning a consumed or locked Response body is a TypeError", async () => {
  const consumed = new Response("x");
  await consumed.text();
  assertThrows(() => consumed.clone(), "TypeError");
  const locked = new Response("x");
  locked.body.getReader();
  assertThrows(() => locked.clone(), "TypeError");
});

test("a cloned Response keeps its type", () => {
  assertEquals(new Response("x").clone().type, "default");
});

test("Response exposes formData()", () => {
  assertEquals(typeof Response.prototype.formData, "function");
});

test("formData() parses application/x-www-form-urlencoded", async () => {
  const r = new Response("a=1&b=two+words&a=3", {
    headers: { "content-type": "application/x-www-form-urlencoded" },
  });
  const fd = await r.formData();
  assertEquals(fd.getAll("a").join(","), "1,3");
  assertEquals(fd.get("b"), "two words");
});

test("formData() round-trips a multipart body built by FormData", async () => {
  const sent = new FormData();
  sent.append("field", "plain value");
  sent.append("file", new File(["file contents"], "note.txt", { type: "text/plain" }));
  const parsed = await new Response(sent).formData();
  assertEquals(parsed.get("field"), "plain value");
  const f = parsed.get("file");
  assert(f instanceof File);
  assertEquals(f.name, "note.txt");
  assertEquals(f.type, "text/plain");
  assertEquals(await f.text(), "file contents");
});

test("formData() rejects a body it cannot parse", async () => {
  let name = null;
  try {
    await new Response("x", { headers: { "content-type": "text/plain" } }).formData();
  } catch (e) {
    name = e.name;
  }
  assertEquals(name, "TypeError");
});

test("a body stream chunk that is not bytes is a TypeError", async () => {
  // Consuming a body sized chunks by `.length` and never checked their type, so
  // a string chunk was accepted and `Uint8Array.set` coerced each character to
  // NaN — `text()` returned that many NUL bytes rather than failing.
  const mk = (chunks) => new ReadableStream({
    start(c) { for (const x of chunks) c.enqueue(x); c.close(); },
  });
  const bytes = new TextEncoder().encode("a");
  for (const chunk of ["hello", 42, { x: 1 }, null, undefined, true]) {
    let name = null;
    try { await new Response(mk([bytes, chunk])).text(); } catch (e) { name = e.name; }
    assertEquals(name, "TypeError");
  }
});

test("a body stream chunk is measured in bytes, not elements", async () => {
  const mk = (chunks) => new ReadableStream({
    start(c) { for (const x of chunks) c.enqueue(x); c.close(); },
  });
  // `.length` on a Uint32Array is its element count, a quarter of its bytes, and
  // an ArrayBuffer has no `.length` at all — it used to arrive empty.
  const u32 = new Uint32Array([1, 2]);
  const out = new Uint8Array(await new Response(mk([u32])).arrayBuffer());
  assertEquals(out.length, 8);

  const buf = new Uint8Array([9, 9, 9]).buffer;
  const fromBuffer = new Uint8Array(await new Response(mk([buf])).arrayBuffer());
  assertEquals(fromBuffer.length, 3);

  // A view onto part of a buffer contributes only its own window.
  const view = new Uint8Array([1, 2, 3, 4, 5]).subarray(1, 3);
  const fromView = new Uint8Array(await new Response(mk([view])).arrayBuffer());
  assertEquals(fromView.length, 2);
  assertEquals(fromView[0], 2);
  assertEquals(fromView[1], 3);
});

test("the headers of Response.redirect() and Response.error() are read-only", () => {
  const made = [
    Response.redirect("https://a.example/"),
    Response.error(),
    Response.redirect("https://a.example/").clone(),
  ];
  for (const { headers } of made) {
    const before = [...headers].join();
    assertThrows(() => headers.append("x-test", "1"), "TypeError");
    assertThrows(() => headers.set("location", "/elsewhere"), "TypeError");
    assertThrows(() => headers.delete("location"), "TypeError");
    assertEquals([...headers].join(), before);
  }
});

test("headers copied from a redirect can be changed", () => {
  const redirect = Response.redirect("https://a.example/", 303);
  const headers = new Headers(redirect.headers);
  headers.append("set-cookie", "a=1");
  const response = new Response(null, { status: redirect.status, headers });
  response.headers.append("x-test", "1");
  assertEquals(response.headers.get("location"), "https://a.example/");
  assertEquals(response.headers.get("x-test"), "1");
});
