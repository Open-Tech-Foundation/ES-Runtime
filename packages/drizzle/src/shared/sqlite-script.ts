// A quoted string or name, a comment, a word, a semicolon, or anything else.
const TOKEN =
  /'(?:[^']|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|\[[^\]]*\]|--[^\n]*|\/\*[\s\S]*?(?:\*\/|$)|[A-Za-z_][\w$]*|;|\s+|[\s\S]/g;

/**
 * Splits a SQLite script into its statements.
 *
 * `runtime:db` runs one statement per call. A trigger holds semicolons of its
 * own and ends at `; END ;`, which is the rule `sqlite3_complete()` uses.
 */
export function splitStatements(script: string): string[] {
  const statements: string[] = [];
  let text = "";
  let words: string[] = [];
  let previous = "";
  let beforePrevious = "";

  const finish = () => {
    if (previous !== "") statements.push(text.trim());
    text = "";
    words = [];
    previous = "";
    beforePrevious = "";
  };

  for (const [token] of script.matchAll(TOKEN)) {
    const blank = /^\s/.test(token) || token.startsWith("--") || token.startsWith("/*");
    if (blank) {
      text += token;
      continue;
    }
    if (token === ";") {
      const trigger = /^CREATE (?:TEMP |TEMPORARY )?TRIGGER\b/.test(words.join(" "));
      if (!trigger || (previous === "END" && beforePrevious === ";")) {
        finish();
        continue;
      }
    }
    text += token;
    beforePrevious = previous;
    previous = token.toUpperCase();
    if (words.length < 3) words.push(previous);
  }
  finish();
  return statements;
}
