//! `esdev test`: the fake clock, `mock` and `mock.module`.

use super::*;

/// What `clock.freeze` replaces beyond timers — `Date()` as a function,
/// `performance.now`, `Temporal.Now`, `Intl` — and the choice of which.
#[test]
fn test_clock_fakes_what_it_is_asked_to_and_puts_it_back() {
    let dir = build_dir("t_clock_fakes");
    write_in(
        &dir,
        "clock.test.ts",
        r#"import { afterEach, expect, test, clock } from "runtime:test";

afterEach(() => clock.release());

test("Date called without new is a string of the frozen time", () => {
  clock.freeze(new Date("2020-01-01T00:00:00Z"));
  expect(Date()).toBe(new Date(1577836800000).toString());
  expect(new Date()).toBeInstanceOf(Date);
  expect(new Date().getTime()).toBe(1577836800000);
  expect(Date.UTC(2020, 0, 1)).toBe(1577836800000);
});
test("performance.now moves with the clock", () => {
  clock.freeze();
  const before = performance.now();
  clock.advance(250);
  expect(performance.now() - before).toBe(250);
});
test("Temporal.Now reads the frozen clock", () => {
  clock.freeze("2021-06-01T12:00:00Z");
  expect(Temporal.Now.instant().epochMilliseconds).toBe(Date.parse("2021-06-01T12:00:00Z"));
  expect(Temporal.Now.plainDateISO("UTC").toString()).toBe("2021-06-01");
  clock.advance(60_000);
  expect(Temporal.Now.zonedDateTimeISO("UTC").minute).toBe(1);
});
test("Intl formats the frozen now", () => {
  clock.freeze("2021-06-01T12:00:00Z");
  const f = new Intl.DateTimeFormat("en-US", { timeZone: "UTC", year: "numeric" });
  expect(f.format()).toBe("2021");
  expect(Intl.DateTimeFormat("en-US", { timeZone: "UTC", month: "long" }).formatToParts()[0].value).toBe("June");
  expect(f).toBeInstanceOf(Intl.DateTimeFormat);
});
test("toFake picks what is replaced", () => {
  const realSetTimeout = setTimeout;
  clock.freeze({ now: 0, toFake: ["Date"] });
  expect(Date.now()).toBe(0);
  expect(setTimeout).toBe(realSetTimeout);
});
test("toNotFake keeps Date real", () => {
  clock.freeze({ now: 0, toNotFake: ["Date"] });
  expect(Date.now()).toBeGreaterThan(0);
  let ran = false;
  setTimeout(() => (ran = true), 5);
  clock.advance(5);
  expect(ran).toBe(true);
});
test("queueMicrotask only when asked, then run by runMicrotasks", () => {
  clock.freeze({ toFake: ["queueMicrotask"] });
  const seen: number[] = [];
  queueMicrotask(() => { seen.push(1); queueMicrotask(() => seen.push(2)); });
  expect(seen).toEqual([]);
  clock.runMicrotasks();
  expect(seen).toEqual([1, 2]);
});
test("a timer's microtasks run with it", () => {
  clock.freeze({ toFake: ["setTimeout", "queueMicrotask"] });
  const seen: string[] = [];
  setTimeout(() => { queueMicrotask(() => seen.push("job")); seen.push("timer"); }, 1);
  clock.advance(1);
  expect(seen).toEqual(["timer", "job"]);
});
test("bad names and both lists are refused", () => {
  expect(() => clock.freeze({ toFake: ["nextTick" as any] })).toThrow('cannot fake "nextTick"');
  expect(() => clock.freeze({ toFake: ["Date"], toNotFake: ["Date"] })).toThrow("not both");
  expect(() => clock.freeze({ loopLimit: 0 })).toThrow("loopLimit");
  expect(clock.isFrozen()).toBe(false);
});
test("loopLimit", () => {
  clock.freeze({ loopLimit: 5 });
  setInterval(() => {}, 1);
  expect(() => clock.runAll()).toThrow("clock.runAll: 5 timers fired");
});
test("an unparseable time is refused", () => {
  clock.freeze();
  expect(() => clock.setSystemTime("not a date")).toThrow("is not a time");
});
test("release puts everything back", () => {
  const before = [setTimeout, Date, performance.now, Temporal.Now.instant, Intl.DateTimeFormat];
  clock.freeze();
  clock.release();
  expect([setTimeout, Date, performance.now, Temporal.Now.instant, Intl.DateTimeFormat]).toEqual(before);
  expect(Object.hasOwn(performance, "now")).toBe(false);
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("12 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_clock_advances_to_the_next_animation_frame() {
    let dir = build_dir("t_clock_frames");
    write_in(
        &dir,
        "frame.test.js",
        r#"import { afterEach, expect, test, clock } from "runtime:test";
afterEach(() => clock.release());
test("frames fall every 16ms", () => {
  clock.freeze();
  const start = performance.now();
  const stamps = [];
  requestAnimationFrame((t) => stamps.push(t - start));
  clock.advance(5);
  requestAnimationFrame((t) => stamps.push(t - start));
  expect(stamps).toEqual([]);
  clock.advanceToNextFrame();
  expect(stamps).toEqual([16, 16]);
  const id = requestAnimationFrame(() => stamps.push("no"));
  cancelAnimationFrame(id);
  clock.advanceToNextFrame();
  expect(stamps).toEqual([16, 16]);
  expect(Date.now() - clock.realNow()).toBeLessThanOrEqual(32 + 50);
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test", "--dom"])
        .output()
        .expect("spawn esdev test --dom");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("1 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The answers a mock gives beyond one implementation: throwing, for the
/// length of a callback, by argument, and for a block with `using` — and the
/// environment put back after `mock.env`.
#[test]
fn test_mock_answers_by_argument_and_puts_back_what_it_changed() {
    let dir = build_dir("t_mock_when");
    write_in(
        &dir,
        "w.test.ts",
        r#"import { expect, mock, test } from "runtime:test";
import { env } from "runtime:process";

test("mockThrow", () => {
  const f = mock.fn().mockThrowOnce(new Error("once")).mockThrow(new Error("always"));
  expect(() => f()).toThrow("once");
  expect(() => f()).toThrow("always");
  expect(f.mock.results.map((r) => r.type)).toEqual(["throw", "throw"]);
});
test("withImplementation", async () => {
  const f = mock.fn(() => "a");
  f.withImplementation(() => "b", () => expect(f()).toBe("b"));
  expect(f()).toBe("a");
  await f.withImplementation(() => "c", async () => { await null; expect(f()).toBe("c"); });
  expect(f()).toBe("a");
  expect(f.getMockImplementation()!()).toBe("a");
});
test("using restores a spy", () => {
  const o = { m: () => "real" };
  {
    using spy = mock.spyOn(o, "m").mockReturnValue("fake");
    expect(o.m()).toBe("fake");
    expect(spy).toHaveBeenCalledOnce();
  }
  expect(o.m()).toBe("real");
});
test("when", () => {
  const spy = mock.fn((k: string) => `orig ${k}`);
  const w = mock.when(spy).calledWith("theme").thenReturn("light").thenReturn("dark", { times: 2 })
    .calledWith(expect.any(Number)).thenReturnOnce("num");
  expect(w).not.toHaveBeenExhausted();
  expect(spy("theme")).toBe("dark");
  expect(spy("theme")).toBe("dark");
  expect(spy("theme")).toBe("light");
  expect(spy(4)).toBe("num");
  expect(spy(4)).toBe("orig 4");
  expect(w).toHaveBeenExhausted();
  w[Symbol.dispose]();
  expect(spy("theme")).toBe("orig theme");
});
test("when throw", async () => {
  const spy = mock.fn();
  using w = mock.when(spy, { onUnmatched: "throw" }).calledWith(1).thenResolve("one").calledWith(2).thenThrow(new Error("two"));
  await expect(spy(1)).resolves.toBe("one");
  expect(() => spy(2)).toThrow("two");
  expect(() => spy(3)).toThrow("has no answer for the arguments (3)");
});
test("exhausted failure message", () => {
  const spy = mock.fn().mockName("fetchUser");
  const w = mock.when(spy).calledWith(1, "a").thenReturnOnce("x");
  expect(() => expect(w).toHaveBeenExhausted()).toThrow('expected fetchUser to have used every answer; left: calledWith(1, "a").thenReturn (0 of 1)');
  expect(() => expect(mock.when(mock.fn())).toHaveBeenExhausted()).toThrow("to have answers, and it has none");
  expect(() => expect(spy).toHaveBeenExhausted()).toThrow("needs a mock.when");
});
test("env", () => {
  env.KEEP = "kept";
  // A host without HOME (Windows runners) would leave nothing to restore;
  // the mechanics under test are mock, delete and restore, not the host.
  if (env.HOME === undefined) env.HOME = "home";
  mock.env("KEEP", "changed").env("NEW_ONE", "1").env("HOME", undefined).env("MY_TOKEN", "abc");
  expect(env.KEEP).toBe("changed");
  expect(env.NEW_ONE).toBe("1");
  expect("HOME" in env).toBe(false);
  mock.restoreAll();
  expect(env.KEEP).toBe("kept");
  expect("NEW_ONE" in env).toBe(false);
  expect(typeof env.HOME).toBe("string");
  expect("MY_TOKEN" in env).toBe(false);
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("7 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_mock_env_needs_the_env_capability() {
    let dir = build_dir("t_mock_env_denied");
    write_in(
        &dir,
        "env.test.js",
        "import { mock, test } from \"runtime:test\";\n\
         test(\"stubs\", () => { mock.env(\"PORT\", \"1\"); });\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--deny-all"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("NotAllowedError: capability denied: Env"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_mock_module_at_the_top_replaces_the_files_own_imports() {
    let dir = module_mock_project("t_mock_module_hoisted");
    write_in(
        &dir,
        "src/signup.test.ts",
        "import { expect, mock, test } from \"runtime:test\";\n\
         import { signup } from \"./signup.ts\";\n\
         import greet from \"greeting\";\n\
         import * as mail from \"./mail.ts\";\n\
         \n\
         mock.module(\"./mail.ts\", async (importOriginal) => ({\n\
           ...(await importOriginal()),\n\
           send: mock.fn(() => \"mocked\"),\n\
         }));\n\
         mock.module(\"greeting\", () => ({ default: () => \"mocked greeting\" }));\n\
         \n\
         test(\"an import written above the mock is the mock\", () => {\n\
           expect(signup(\"ada\")).toBe(\"mocked\");\n\
           expect(mail.send).toHaveBeenCalledWith(\"ada\");\n\
         });\n\
         test(\"importOriginal keeps what the factory spreads\", () => {\n\
           expect(mail.provider).toBe(\"smtp\");\n\
         });\n\
         test(\"a package is mocked by its name\", () => {\n\
           expect(greet()).toBe(\"mocked greeting\");\n\
         });\n\
         test(\"importActual is the real module\", async () => {\n\
           const real = await mock.importActual<typeof import(\"./mail.ts\")>(\"./mail.ts\");\n\
           expect(real.send(\"ada\")).toBe(\"sent to ada\");\n\
         });\n\
         test(\"the line numbers are the file's\", () => {\n\
           expect(1).toBe(2);\n\
         });\n",
    );
    // A file that mocks nothing gets the real module: mocks are per file.
    write_in(
        &dir,
        "src/real.test.ts",
        "import { expect, test } from \"runtime:test\";\n\
         import { signup } from \"./signup.ts\";\n\
         test(\"unmocked\", () => { expect(signup(\"bo\")).toBe(\"sent to bo\"); });\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--jobs=1"])
        .output()
        .expect("spawn esdev test");
    let text = slash_paths(&stdout(&out));
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("4 passed, 1 failed"), "{text}");
    assert!(
        text.contains("FAIL the line numbers are the file's\n    Error: expected 1 to be 2"),
        "{text}"
    );
    assert!(text.contains("src/signup.test.ts:27:11"), "{text}");
    assert!(text.contains("src/real.test.ts\n"), "{text}");
    assert!(text.contains("1 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_mock_module_in_a_test_applies_to_what_is_imported_after_it() {
    let dir = module_mock_project("t_mock_module_later");
    write_in(
        &dir,
        "src/later.test.js",
        "import { expect, mock, test } from \"runtime:test\";\n\
         \n\
         test(\"a dynamic import after the mock gets it\", async () => {\n\
           await mock.module(\"./signup.ts\", () => ({ signup: () => \"stubbed\" }));\n\
           const { signup } = await import(\"./signup.ts\");\n\
           expect(signup(\"ada\")).toBe(\"stubbed\");\n\
         });\n\
         test(\"an async factory is waited for\", async () => {\n\
           await mock.module(\"./mail.ts\", async () => ({ send: () => \"later\" }));\n\
           const { send } = await import(\"./mail.ts\");\n\
           expect(send(\"ada\")).toBe(\"later\");\n\
         });\n",
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("2 passed, 0 failed"), "{text}");
    // Nothing loaded the real module.
    assert!(!text.contains("real mail evaluated"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_mock_module_says_what_is_wrong_with_a_call() {
    let dir = module_mock_project("t_mock_module_errors");
    write_in(
        &dir,
        "src/errors.test.js",
        "import { expect, mock, test } from \"runtime:test\";\n\
         \n\
         test(\"a factory is required\", () => {\n\
           expect(() => mock.module(\"./mail.ts\")).toThrow(\"needs a factory\");\n\
         });\n\
         test(\"the factory returns exports\", () => {\n\
           expect(() => mock.module(\"./mail.ts\", () => 42)).toThrow(\"must return an object of exports\");\n\
         });\n\
         test(\"a call not made by name has no file to resolve from\", () => {\n\
           const call = mock.module;\n\
           expect(() => call(\"./mail.ts\", () => ({}))).toThrow(\"must be called by name in the file\");\n\
         });\n\
         test(\"an unknown module is named\", () => {\n\
           expect(() => mock.module(\"./missing.ts\", () => ({}))).toThrow(\"missing.ts\");\n\
         });\n",
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("4 passed, 0 failed"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
