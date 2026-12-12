import { H3, createError, getQuery, setResponseHeader } from "h3";
import { hello } from "./hello.ts";

function page(name: string): string {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${name}</title>
<style>body{font-family:system-ui,sans-serif;max-width:40rem;margin:4rem auto;padding:0 1rem}</style>
</head>
<body>
<h1>${hello("world").message}</h1>
<p>Built with <a href="https://h3.dev">h3</a> on ES Runtime. Edit
<code>src/app.ts</code> to make it yours.</p>
<ul>
<li><a href="/api/hello">/api/hello</a> — the greeting as JSON</li>
<li><a href="/api/greet?name=you">/api/greet?name=you</a> — validated input</li>
<li><a href="https://h3.dev/guide">h3 docs</a></li>
</ul>
</body>
</html>
`;
}

/**
 * The application: routes and validation. No server here — see server.ts.
 * `app.fetch` is a Web-standard handler, so `runtime:http` owns the socket.
 */
export function createApp(): H3 {
  const app = new H3();

  app.get("/api/hello", () => hello("world"));

  app.get("/api/greet", (event) => {
    const name = getQuery(event).name;
    if (typeof name !== "string" || name === "") {
      throw createError({
        statusCode: 400,
        statusMessage: "pass ?name=<someone>",
      });
    }
    return hello(name);
  });

  app.get("/", (event) => {
    setResponseHeader(event, "content-type", "text/html; charset=utf-8");
    return page("{{name}}");
  });

  return app;
}
