// Runs the most common web APIs once while the snapshot is built, so that it
// holds them compiled (DECISIONS.md D306).
//
// Everything here is dropped when it returns. It must leave nothing behind: no
// global, no host handle, no timer, nothing drawn from the host's randomness —
// every process restores the same snapshot. So no FormData (its boundary is
// random), no object URLs, no streaming decoder. Add an API because a profile of
// a program's start shows it being compiled, not because it is common: what is
// compiled here is restored by every isolate.
(() => {
  "use strict";

  const headers = new Headers({ "content-type": "text/plain" });
  headers.set("x-a", "1");
  headers.append("x-a", "2");
  headers.get("x-a");
  headers.has("x-a");
  headers.delete("x-a");
  for (const _ of headers);

  const url = new URL("/path?a=1#b", "http://localhost:80");
  url.searchParams.get("a");
  url.pathname;
  url.href;

  const request = new Request(url, { method: "POST", headers, body: "{}" });
  request.method;
  request.url;
  request.headers.get("content-type");
  request.json();

  const response = new Response("text", { status: 200, headers });
  response.ok;
  response.clone().arrayBuffer();
  response.text();
  Response.json({ a: 1 }).json();

  new TextDecoder().decode(new TextEncoder().encode("text"));

  const target = new EventTarget();
  target.addEventListener("a", () => {}, { once: true });
  target.dispatchEvent(new Event("a"));
  new AbortController().abort();
})();
