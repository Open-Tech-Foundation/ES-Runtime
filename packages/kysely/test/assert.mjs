// A test harness small enough to own. The unit tests run under `esrun` rather
// than a test runner, because the code under test is written for this runtime —
// checking it somewhere else would be checking a different thing.
let failures = 0;
let checks = 0;

export function is(actual, expected, what) {
  checks++;
  const a = typeof actual === "string" ? actual : JSON.stringify(actual);
  const b = typeof expected === "string" ? expected : JSON.stringify(expected);
  if (a !== b) {
    failures++;
    console.log(`  FAIL ${what}\n       expected ${b}\n       actual   ${a}`);
  }
}

export function ok(condition, what) {
  checks++;
  if (!condition) {
    failures++;
    console.log(`  FAIL ${what}`);
  }
}

/** `fn` must throw, and the message (or its cause's) must match `pattern`. */
export async function throws(fn, pattern, what) {
  checks++;
  try {
    await fn();
  } catch (error) {
    const text = `${error.message} | ${error.cause?.message ?? ""} | ${error.cause?.code ?? ""}`;
    if (pattern.test(text)) return;
    failures++;
    console.log(`  FAIL ${what}\n       expected ${pattern}\n       actual   ${text}`);
    return;
  }
  failures++;
  console.log(`  FAIL ${what} — nothing was thrown`);
}

export function report(name) {
  console.log(`${failures === 0 ? "ok" : "FAILED"} ${name} (${checks} checks, ${failures} failed)`);
  return failures;
}
