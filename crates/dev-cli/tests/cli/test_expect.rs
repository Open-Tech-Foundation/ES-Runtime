//! `esdev test`: the matchers, their failure messages, and the `expect` extension points.

use super::*;

/// Call order, resolved values, exactly-once calls, `toBeNullable`,
/// `expect.fail`, and the `arrayOf` and `schemaMatching` asymmetric matchers.
#[test]
fn test_matchers_for_call_order_resolved_values_and_schemas() {
    let dir = build_dir("t_matchers_more");
    write_in(
        &dir,
        "m.test.ts",
        r#"import { expect, mock, test } from "runtime:test";

test("call order", () => {
  const a = mock.fn().mockName("a"), b = mock.fn().mockName("b"), never = mock.fn();
  a(); b(); a();
  expect(a).toHaveBeenCalledBefore(b);
  expect(b).toHaveBeenCalledAfter(a);
  expect(b).not.toHaveBeenCalledBefore(a);
  expect(never).not.toHaveBeenCalledBefore(a);
  expect(never).toHaveBeenCalledBefore(a, false);
  expect(a).not.toHaveBeenCalledBefore(never);
  expect(() => expect(b).toHaveBeenCalledBefore(a)).toThrow("expected b to have been called before a");
  expect(() => expect(a).toHaveBeenCalledBefore(() => {})).toThrow("needs another mock");
  expect(a.mock.invocationCallOrder[0]).toBeLessThan(b.mock.invocationCallOrder[0]);
});
test("exactly once with", () => {
  const f = mock.fn();
  f("apples", 10);
  expect(f).toHaveBeenCalledExactlyOnceWith("apples", 10);
  f("apples", 10);
  expect(f).not.toHaveBeenCalledExactlyOnceWith("apples", 10);
});
test("contexts", () => {
  const f = mock.fn();
  const o = { f };
  o.f();
  expect(f.mock.contexts).toEqual([o]);
});
test("resolved", async () => {
  const sell = mock.fn((p: string) => (p === "x" ? Promise.reject(new Error("no")) : Promise.resolve({ p })));
  const pending = sell("apples");
  expect(sell).not.toHaveResolved();
  await pending;
  await sell("bananas");
  await sell("x").catch(() => {});
  expect(sell).toHaveResolved();
  expect(sell).toHaveResolvedTimes(2);
  expect(sell).toHaveResolvedWith({ p: "apples" });
  expect(sell).not.toHaveLastResolvedWith({ p: "bananas" });
  expect(sell).toHaveNthResolvedWith(2, { p: "bananas" });
  expect(sell.mock.settledResults.map((r) => r.type)).toEqual(["fulfilled", "fulfilled", "rejected"]);
  const sync = mock.fn(() => 1);
  sync();
  expect(sync).toHaveResolvedWith(1);
});
test("nullable, fail, arrayOf", () => {
  expect(null).toBeNullable();
  expect(undefined).toBeNullable();
  expect(0).not.toBeNullable();
  expect(() => expect(0).toBeNullable()).toThrow("expected 0 to be null or undefined");
  expect(() => expect.fail("boom")).toThrow("boom");
  expect(["a", "b"]).toEqual(expect.arrayOf(expect.any(String)));
  expect([{ id: 1 }]).toEqual(expect.arrayOf(expect.objectContaining({ id: expect.any(Number) })));
  expect(["a", 1]).toEqual(expect.not.arrayOf(expect.any(String)));
  expect("a").not.toEqual(expect.arrayOf("a"));
});
test("schemaMatching", () => {
  const email = { "~standard": { version: 1, vendor: "mini", validate: (v: unknown) => (typeof v === "string" && v.includes("@") ? { value: v } : { issues: [{ message: "not an email" }] }) } };
  expect({ email: "a@b.c" }).toEqual({ email: expect.schemaMatching(email) });
  expect({ email: "nope" }).not.toEqual({ email: expect.schemaMatching(email) });
  expect("nope").toEqual(expect.not.schemaMatching(email));
  const slow = { "~standard": { version: 1, vendor: "slow", validate: async () => ({ value: 1 }) } };
  expect(() => expect(1).toEqual(expect.schemaMatching(slow))).toThrow("validates asynchronously");
  expect(() => expect.schemaMatching({})).toThrow("needs a Standard Schema");
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("6 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failure message prints two values the comparison tells apart differently:
/// a Set is not printed as an array, nor an Error as `{}`, nor a Date as its
/// string. Plain data prints as JSON does, as it always has.
#[test]
fn test_failure_messages_keep_the_types_they_compare() {
    let dir = build_dir("t_failure_types");
    write_in(
        &dir,
        "m.test.ts",
        r#"import { expect, test } from "runtime:test";

function message(run: () => void): string {
  try { run(); } catch (error) { return (error as Error).message; }
  throw new Error("the assertion passed");
}
class Point { constructor(public x: number) {} }

test("distinct types print distinctly", () => {
  expect(message(() => expect(new Set([1])).toEqual([1]))).toBe("expected Set {1} to equal [1]");
  expect(message(() => expect(new Map([["a", 1]])).toEqual({ a: 1 })))
    .toBe('expected Map {"a" => 1} to equal {"a":1}');
  expect(message(() => expect(new Date(0)).toEqual("1970-01-01T00:00:00.000Z")))
    .toBe('expected Date("1970-01-01T00:00:00.000Z") to equal "1970-01-01T00:00:00.000Z"');
  expect(message(() => expect(new Error("a")).toEqual(new Error("b"))))
    .toBe('expected Error("a") to equal Error("b")');
  expect(message(() => expect(new Uint8Array([1, 2])).toEqual([1, 2])))
    .toBe("expected Uint8Array [1,2] to equal [1,2]");
  expect(message(() => expect(new Point(1)).toStrictEqual({ x: 1 })))
    .toBe('expected Point {"x":1} to strictly equal {"x":1}');
});

test("what JSON drops is kept", () => {
  expect(message(() => expect({ a: undefined }).toStrictEqual({})))
    .toBe('expected {"a":undefined} to strictly equal {}');
  expect(message(() => expect([NaN]).toEqual([null]))).toBe("expected [NaN] to equal [null]");
  expect(message(() => expect(-0).toBe(0))).toBe("expected -0 to be 0");
  expect(message(() => expect(1n).toBe(2n))).toBe("expected 1n to be 2n");
  const cycle: Record<string, unknown> = { name: "c" };
  cycle.self = cycle;
  expect(message(() => expect(cycle).toBe({}))).toBe('expected {"name":"c","self":[Circular]} to be {}');
  const shared = { n: 1 };
  expect(message(() => expect([shared, shared]).toBe([])))
    .toBe('expected [{"n":1},{"n":1}] to be []');
  function named() {}
  expect(message(() => expect(named).toBe(1))).toBe("expected [Function named] to be 1");
});

test("plain data prints as JSON", () => {
  expect(message(() => expect({ a: 1, b: [1, "x", null, true] }).toEqual({})))
    .toBe('expected {"a":1,"b":[1,"x",null,true]} to equal {}');
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("3 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Equality testers apply at every depth and in every deep comparison, and a
/// serializer prints a class instance a snapshot otherwise refuses.
#[test]
fn test_equality_testers_and_snapshot_serializers_extend_expect() {
    let dir = build_dir("t_expect_extend_utils");
    write_in(
        &dir,
        "x.test.ts",
        r#"import { expect, mock, test } from "runtime:test";

class Volume {
  constructor(public amount: number, public unit: "L" | "mL") {}
  ml() { return this.unit === "L" ? this.amount * 1000 : this.amount; }
}
class Shelf { constructor(public name: string, public volumes: Volume[]) {} }

function areVolumesEqual(a: unknown, b: unknown) {
  const isA = a instanceof Volume, isB = b instanceof Volume;
  if (isA && isB) return a.ml() === b.ml();
  if (isA === isB) return undefined;
  return false;
}
function areShelvesEqual(this: { equals(a: unknown, b: unknown): boolean }, a: unknown, b: unknown) {
  if (a instanceof Shelf && b instanceof Shelf) return a.name === b.name && this.equals(a.volumes, b.volumes);
  return undefined;
}
expect.addEqualityTesters([areVolumesEqual, areShelvesEqual]);

test("testers decide their pairs, at any depth", () => {
  expect(new Volume(1, "L")).toEqual(new Volume(1000, "mL"));
  expect({ v: [new Volume(2, "L")] }).toEqual({ v: [new Volume(2000, "mL")] });
  expect(new Shelf("a", [new Volume(1, "L")])).toEqual(new Shelf("a", [new Volume(1000, "mL")]));
  expect(new Volume(1, "L")).not.toEqual(new Volume(1, "mL"));
  const f = mock.fn();
  f(new Volume(1, "L"));
  expect(f).toHaveBeenCalledWith(new Volume(1000, "mL"));
  expect([new Volume(1, "L")]).toContainEqual(new Volume(1000, "mL"));
});

expect.addSnapshotSerializer({
  test: (v) => v instanceof Volume,
  serialize: (v: Volume) => `Volume<${v.ml()}mL>`,
});
expect.addSnapshotSerializer({
  test: (v) => v instanceof Shelf,
  serialize: (v: Shelf, config: any, indentation: string, depth: number, refs: any, printer: any) =>
    `Shelf ${v.name} ${printer(v.volumes, config, indentation, depth, refs)}`,
});
test("serializers print what they take", () => {
  expect(new Volume(1, "L")).toMatchInlineSnapshot(`Volume<1000mL>`);
  expect({ shelf: new Shelf("top", [new Volume(5, "mL")]) }).toMatchInlineSnapshot(`
    {
      "shelf": Shelf top [
        Volume<5mL>,
      ],
    }
  `);
});
test("a class with no serializer names the fix", () => {
  class Other {}
  expect(() => expect(new Other()).toMatchInlineSnapshot(`x`)).toThrow("expect.addSnapshotSerializer can print one");
});
test("bad arguments", () => {
  expect(() => expect.addEqualityTesters([1 as any])).toThrow("an array of functions");
  expect(() => expect.addSnapshotSerializer({} as any)).toThrow("needs { test(value)");
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("4 passed, 0 failed"), "{text}");
    assert!(
        text.contains("snapshots: 2 matched, 0 failed, 0 written"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_to_strict_equal_checks_undefined_keys_holes_and_types() {
    let dir = build_dir("t_strict_equal");
    write_in(
        &dir,
        "s.test.ts",
        r#"import { expect, test } from "runtime:test";
class Stock { constructor(public type: string) {} }
test("strict", () => {
  expect(new Stock("apples")).toEqual({ type: "apples" });
  expect(new Stock("apples")).not.toStrictEqual({ type: "apples" });
  expect(new Stock("apples")).toStrictEqual(new Stock("apples"));
  expect({ a: undefined, b: 2 }).toEqual({ b: 2 });
  expect({ a: undefined, b: 2 }).not.toStrictEqual({ b: 2 });
  // eslint-disable-next-line no-sparse-arrays
  expect([, 1]).not.toStrictEqual([undefined, 1]);
  expect([undefined, 1]).toStrictEqual([undefined, 1]);
  expect({ deep: [{ x: undefined }] }).not.toStrictEqual({ deep: [{}] });
  expect(new Map([[1, { a: undefined }]])).not.toStrictEqual(new Map([[1, {}]]));
  expect({ n: 1, when: expect.any(Number) }).toStrictEqual({ n: 1, when: 5 });
  expect(() => expect({ a: undefined }).toStrictEqual({})).toThrow("to strictly equal");
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("1 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The DOM matchers, against esdev's DOM — the browser run of the same file is
/// covered by the real-browser test. Every one is used, and a failure names the
/// element it was about.
#[test]
fn dom_matchers_read_the_dom() {
    let dir = build_dir("t_dom_matchers");
    write_in(
        &dir,
        "dom.test.js",
        r##"
import { test, expect, beforeEach } from "runtime:test";

beforeEach(() => {
  document.body.innerHTML = `
    <form>
      <input id="name" class="field big" value="Ada" required>
      <input id="age" type="number" value="36">
      <input id="ok" type="checkbox" checked>
      <select id="multi" multiple><option value="a" selected>A</option><option value="b">B</option><option value="c" selected>C</option></select>
      <fieldset disabled><legend><button id="inlegend">L</button></legend><button id="off">Off</button></fieldset>
      <div role="switch" aria-checked="true" id="sw"></div>
      <p id="text">  Hello,
         world  </p>
      <div id="empty"><!-- note --></div>
      <div id="gone" style="display: none"><span id="inner">x</span></div>
      <div id="styled" style="color: rgb(255, 0, 0); margin-top: 4px"></div>
    </form>`;
});

const $ = (id) => document.getElementById(id);

test("presence and visibility", () => {
  expect($("name")).toBeInTheDocument();
  expect(document.querySelector("#missing")).not.toBeInTheDocument();
  expect(document.createElement("div")).not.toBeInTheDocument();
  expect($("text")).toBeVisible();
  expect($("inner")).not.toBeVisible();
});

test("text, attributes, classes", () => {
  expect($("text")).toHaveTextContent("Hello, world");
  expect($("text")).toHaveTextContent(/^Hello/);
  expect($("name")).toHaveAttribute("required");
  expect($("name")).toHaveAttribute("value", "Ada");
  expect($("name")).not.toHaveAttribute("disabled");
  expect($("name")).toHaveClass("field");
  expect($("name")).toHaveClass("big field", { exact: true });
  expect($("name")).not.toHaveClass("small");
});

test("values and state", () => {
  expect($("name")).toHaveValue("Ada");
  expect($("age")).toHaveValue(36);
  expect($("multi")).toHaveValue(["a", "c"]);
  expect($("ok")).toBeChecked();
  expect($("sw")).toBeChecked();
  expect($("off")).toBeDisabled();
  expect($("inlegend")).toBeEnabled();
  expect($("name")).toBeRequired();
  $("name").focus();
  expect($("name")).toHaveFocus();
  expect($("age")).not.toHaveFocus();
});

test("structure and style", () => {
  expect($("empty")).toBeEmptyDOMElement();
  expect($("text")).not.toBeEmptyDOMElement();
  expect($("gone")).toContainElement($("inner"));
  expect($("gone")).toContainHTML('<span id="inner">x</span>');
  expect($("styled")).toHaveStyle({ color: "rgb(255, 0, 0)", marginTop: "4px" });
  expect($("styled")).toHaveStyle("margin-top: 4px");
  expect($("gone")).toHaveStyle({ display: "none" });
});

test("MUSTFAIL named", () => { expect($("name")).toHaveClass("small"); });
test("MUSTFAIL not a node", () => { expect(null).toHaveTextContent("x"); });
test("MUSTFAIL checkbox value", () => { expect($("ok")).toHaveValue("on"); });
"##,
    );
    let out = esdev_in(&dir)
        .args(["test", "--dom"])
        .output()
        .expect("spawn esdev test --dom");
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("4 passed, 3 failed"), "{text}");
    assert!(
        text.contains(
            r#"expected <input id="name" class="field big"> to have the class small — found class="field big""#
        ),
        "{text}"
    );
    assert!(
        text.contains("expect(...).toHaveTextContent needs a DOM node, and null is not one"),
        "{text}"
    );
    assert!(
        text.contains("a checkbox or radio's state is toBeChecked()"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The utilities around the matchers: custom matchers, counted and soft
/// assertions, polling, per-test options, `test.fails`, and cleanup that belongs
/// to one test. Each is exercised both ways — a case that must pass, and a case
/// that must fail with its own message — because a utility that never fails
/// looks exactly like one that works.
#[test]
fn test_utilities_hold_and_fail_where_they_should() {
    let dir = build_dir("t_utilities");
    write_in(
        &dir,
        "utils.test.js",
        r#"
import { test, expect, onTestFinished, onTestFailed, waitFor, clock } from "runtime:test";

expect.extend({
  toBeWithin(received, lo, hi) {
    return { pass: received >= lo && received <= hi, message: () => `expected ${received} to be within ${lo}..${hi}` };
  },
  async toResolveTo(received, want) {
    return { pass: (await received) === want, message: () => `did not resolve to ${want}` };
  },
});

test("extend: direct, negated, asymmetric, async", async () => {
  expect(5).toBeWithin(1, 10);
  expect(50).not.toBeWithin(1, 10);
  expect({ n: 3 }).toEqual({ n: expect.toBeWithin(1, 5) });
  expect({ n: 30 }).toEqual({ n: expect.not.toBeWithin(1, 5) });
  await expect(Promise.resolve(2)).toResolveTo(2);
  await expect(Promise.resolve(4)).resolves.toBeWithin(1, 5);
});

test("assertions are counted once each", () => {
  expect.assertions(3);
  expect(1).toBe(1);
  expect(2).toStrictEqual(2);
  expect(3).not.toBe(4);
});

test("toSatisfy, toBeOneOf, closeTo, expect.not", () => {
  expect(4).toSatisfy((n) => n % 2 === 0);
  expect("b").toBeOneOf(["a", "b"]);
  expect({ x: 0.1 + 0.2 }).toEqual({ x: expect.closeTo(0.3, 5) });
  expect("hello").toEqual(expect.not.stringContaining("bye"));
});

test("poll and waitFor run on the real clock while time is frozen", async () => {
  clock.freeze();
  let n = 0;
  let ready = false;
  queueMicrotask(() => { ready = true; });
  await expect.poll(() => ++n, { interval: 1 }).toBeGreaterThan(3);
  expect(await waitFor(() => { if (!ready) throw new Error("not yet"); return "ok"; })).toBe("ok");
  clock.release();
});

let flaky = 0;
test("retry runs the case again", () => { flaky++; expect(flaky).toBe(3); }, { retry: 2 });

test.fails("a known failure passes", () => { expect(1).toBe(2); });

const order = [];
test("onTestFinished runs newest first", () => {
  onTestFinished(() => order.push("a"));
  onTestFinished(() => order.push("b"));
});
test("after the test it belonged to", () => { expect(order).toEqual(["b", "a"]); });

test("MUSTFAIL soft", () => {
  expect.soft(1).toBe(2);
  expect.soft("a").toBe("b");
  expect(true).toBe(true);
});
test("MUSTFAIL assertions", () => { expect.assertions(3); expect(1).toBe(1); });
test("MUSTFAIL hasAssertions", () => { expect.hasAssertions(); });
test("MUSTFAIL timeout", async () => { await new Promise(() => {}); }, 50);
test.fails("MUSTFAIL fixed", () => {});
test("MUSTFAIL onTestFailed", () => {
  onTestFailed((err) => console.log(`onTestFailed saw: ${err.message}`));
  throw new Error("boom");
});
test("MUSTFAIL poll", async () => { await expect.poll(() => 1, { timeout: 30, interval: 5 }).toBe(2); });
test("MUSTFAIL retry", () => { throw new Error("always"); }, { retry: 1 });
test("MUSTFAIL unreachable", () => { expect.unreachable("nope"); });
test("MUSTFAIL custom", () => { expect(0).toBeWithin(1, 2); });
"#,
    );
    let out = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("8 passed, 10 failed"), "{text}");
    for (case, want) in [
        (
            "soft",
            "2 assertions failed:\n      1. Error: expected 1 to be 2\n      2. Error: expected \"a\" to be \"b\"",
        ),
        ("assertions", "expected 3 assertions, and 1 ran"),
        (
            "hasAssertions",
            "expected at least one assertion, and none ran",
        ),
        ("timeout", "the test did not finish within 50ms"),
        ("fixed", "expected this test to fail, and it passed"),
        ("onTestFailed", "Error: boom"),
        (
            "poll",
            "expected 1 to be 2 (still failing after 30ms of polling)",
        ),
        ("retry", "failed 2 attempts; the last:\n    Error: always"),
        ("unreachable", "Error: nope"),
        ("custom", "expected 0 to be within 1..2"),
    ] {
        let heading = format!("  FAIL MUSTFAIL {case}\n");
        let at = text
            .find(&heading)
            .unwrap_or_else(|| panic!("{case} did not fail:\n{text}"));
        let rest = &text[at + heading.len()..];
        let section = &rest[..rest.find("  FAIL ").unwrap_or(rest.len())];
        assert!(
            section.contains(want),
            "{case} failed with the wrong message:\n{text}"
        );
    }
    // Said once, not repeated by the stack under it.
    assert_eq!(
        text.matches("still failing after 30ms").count(),
        1,
        "{text}"
    );
    assert!(text.contains("onTestFailed saw: boom"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
