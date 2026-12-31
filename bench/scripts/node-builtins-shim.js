// Node's own modules, reached at run time for a bundle shared with runtimes
// that do not have them. Only the Node branch of scripts/elysia.js imports this;
// esrun, Bun and Deno take their own server branches and never evaluate it.
// `process.getBuiltinModule` avoids a static `node:` import that esdev's build
// would refuse as a module no non-Node runtime can serve.
const http = process.getBuiltinModule("node:http");
const http2 = process.getBuiltinModule("node:http2");
const stream = process.getBuiltinModule("node:stream");

export const STATUS_CODES = http.STATUS_CODES;
export const ServerResponse = http.ServerResponse;
export const createServer = http.createServer;
export const Http2ServerRequest = http2.Http2ServerRequest;
export const constants = http2.constants;
export const Readable = stream.Readable;
