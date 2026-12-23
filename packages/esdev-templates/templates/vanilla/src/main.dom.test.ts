import { expect, test } from "runtime:test";

// `test.dom` in esdev.json gives *.dom.test.ts files a document.
test("renders the greeting", async () => {
  document.body.innerHTML = '<main id="app"></main>';
  await import("./main.ts");
  expect(document.querySelector("#app h1")).toHaveTextContent("Hello, world!");
});
