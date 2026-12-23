import { DocsLayout } from "@opentf/afw-docs";

import config from "../../afw.config.js";

// Explicit sidebar tree for the /esdev section. The groups follow the order in
// which a developer normally learns the tool: start a project, build it, run
// the loop, then test and diagnose it.
const NAV = [
  {
    title: "Getting started",
    items: [
      { title: "Overview", path: "/esdev" },
      { title: "Your first app", path: "/esdev/tutorial" },
      { title: "Starting a project", path: "/esdev/create" },
      { title: "TypeScript setup", path: "/esdev/typescript" },
      { title: "From Vite, Vitest or Jest", path: "/esdev/migration" },
    ],
  },
  {
    title: "Development loop",
    items: [
      { title: "The dev loop", path: "/esdev/start" },
      { title: "Hot module replacement", path: "/esdev/start/hmr" },
      { title: "Watch mode", path: "/esdev/watch" },
      { title: "Previewing a release", path: "/esdev/start/preview" },
    ],
  },
  {
    title: "Build",
    items: [
      { title: "Bundling", path: "/esdev/build" },
      { title: "Project builds", path: "/esdev/build/project" },
      { title: "Browser builds", path: "/esdev/build/browser" },
      { title: "CSS", path: "/esdev/build/css" },
      { title: "Tailwind CSS", path: "/esdev/build/tailwind" },
      { title: "Libraries", path: "/esdev/build/library" },
    ],
  },
  {
    title: "Plugins",
    items: [
      { title: "Overview", path: "/esdev/plugins" },
      { title: "Lifecycle & hooks", path: "/esdev/plugins/lifecycle" },
      { title: "Dependencies & modules", path: "/esdev/plugins/dependencies" },
      { title: "Context & ordering", path: "/esdev/plugins/context" },
      { title: "Runtime & troubleshooting", path: "/esdev/plugins/runtime" },
    ],
  },
  {
    title: "Testing",
    items: [
      { title: "Overview", path: "/esdev/test" },
      { title: "Writing tests", path: "/esdev/test/writing" },
      { title: "Running & isolating", path: "/esdev/test/running" },
      { title: "Snapshots", path: "/esdev/test/snapshots" },
      { title: "Fixtures", path: "/esdev/test/fixtures" },
      { title: "Tags", path: "/esdev/test/tags" },
      { title: "Type tests", path: "/esdev/test/type-tests" },
      { title: "Benchmarks", path: "/esdev/test/bench" },
      { title: "Screenshots", path: "/esdev/test/screenshots" },
      { title: "Mocks & fake timers", path: "/esdev/test/mocks" },
      { title: "Configuration", path: "/esdev/test/configuration" },
      { title: "Global setup", path: "/esdev/test/global-setup" },
      { title: "Reporters", path: "/esdev/test/reporters" },
      { title: "Coverage", path: "/esdev/test/coverage" },
      { title: "Imports", path: "/esdev/test/imports" },
      { title: "DOM testing", path: "/esdev/test/dom" },
      { title: "DOM parity", path: "/esdev/test/dom/parity" },
      { title: "Browser testing", path: "/esdev/test/browser" },
    ],
  },
  {
    title: "Diagnostics",
    items: [
      { title: "Debugging", path: "/esdev/debugging" },
      { title: "Tracing permissions", path: "/esdev/permissions" },
      { title: "Troubleshooting", path: "/esdev/troubleshooting" },
    ],
  },
];

export default function EsdevSectionLayout(props) {
  return (
    <DocsLayout config={config.docs} nav={NAV} frame={false}>
      {props.children}
    </DocsLayout>
  );
}
