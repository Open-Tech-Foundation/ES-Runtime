import { expect, test } from "runtime:test";

// `test.dom` in esdev.json gives *.dom.test.ts files a document.
test("renders the greeting", async () => {
  const { HelloWorld } = await import("./hello-world.ts");
  document.body.innerHTML = "<hello-world></hello-world>";
  const el = document.querySelector("hello-world") as InstanceType<typeof HelloWorld>;
  await el.updateComplete;
  expect(el.shadowRoot?.querySelector("h1")).toHaveTextContent("Hello, world!");
});
