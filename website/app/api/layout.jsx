import { DocsLayout } from "@opentf/afw-docs";

import config from "../../afw.config.js";

// Explicit sidebar tree for the /api section (mirrors the original ApiShell). A
// single "Reference" group; passing `nav` keeps the curated order + group label.
const NAV = [
  {
    title: "Reference",
    items: [
      { title: "Overview", path: "/api" },
      { title: "CLI", path: "/api/cli" },
      { title: "Error codes", path: "/api/errors" },
      { title: "runtime:process", path: "/api/process" },
      { title: "runtime:path", path: "/api/path" },
      { title: "runtime:fs", path: "/api/fs" },
      {
        title: "runtime:db",
        items: [
          { title: "Overview", path: "/api/db" },
          { title: "Connections & pooling", path: "/api/db/connection" },
          { title: "Queries, rows & errors", path: "/api/db/queries" },
          { title: "MongoDB", path: "/api/db/mongodb" },
          { title: "Drivers", path: "/api/db/drivers" },
        ],
      },
      { title: "runtime:net", path: "/api/net" },
      { title: "runtime:http", path: "/api/http" },
      { title: "runtime:websocket", path: "/api/websocket" },
      { title: "runtime:serialization", path: "/api/serialization" },
      { title: "runtime:hashing", path: "/api/hashing" },
      { title: "runtime:images", path: "/api/images" },
      { title: "runtime:pdf", path: "/api/pdf" },
      { title: "runtime:archive", path: "/api/archive" },
      { title: "runtime:system", path: "/api/system" },
      { title: "runtime:workers", path: "/api/workers" },
      { title: "runtime:queue", path: "/api/queue" },
      { title: "runtime:context", path: "/api/context" },
      { title: "runtime:diagnostics", path: "/api/diagnostics" },
      { title: "runtime:wasi", path: "/api/wasi" },
      { title: "runtime:build", path: "/api/build" },
      { title: "runtime:test", path: "/api/test" },
      { title: "runtime:watch", path: "/api/watch" },
    ],
  },
];

export default function ApiSectionLayout(props) {
  return (
    <DocsLayout config={config.docs} nav={NAV} frame={false}>
      {props.children}
    </DocsLayout>
  );
}
