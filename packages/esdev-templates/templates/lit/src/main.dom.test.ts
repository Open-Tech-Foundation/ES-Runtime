import { expect, test } from "runtime:test";
import type { HelloWorld } from "./hello-world.ts";

// `test.dom` in esdev.json gives *.dom.test.ts files a document.
test("renders the greeting", async () => {
  await import("./hello-world.ts");
  document.body.innerHTML = "<hello-world></hello-world>";
  const el = document.querySelector("hello-world") as HelloWorld;
  await el.updateComplete;
  expect(el.shadowRoot?.querySelector("h1")).toHaveTextContent("Hello, world!");
});
