// Safe parts of an error for an error report (Sentry). The page and the server send no error text they cannot
// vouch for: messages can hold plan text, names and keys.

/** The errors that the JavaScript engine makes. */
const engineErrors = new Set(["TypeError", "RangeError", "ReferenceError", "SyntaxError", "URIError", "EvalError"]);

// An expression of code, as the engine names it in a message: `e.map`, `this.props.x`, `(intermediate value)`.
const code = String.raw`[\w$.\[\]()]{1,80}`;
/** Engine messages, after their quoted parts became `…`. The rest of such a message names code, not data. */
const engineMessages = [
  String.raw`Cannot (?:read|set) properties of (?:undefined|null) \((?:reading|setting) '…'\)`,
  String.raw`Cannot destructure property '…' of '…' as it is (?:undefined|null)\.`,
  String.raw`${code} is not (?:a function|a constructor|defined|iterable|an object)`,
  String.raw`${code} is (?:undefined|null)`,
  String.raw`can't access property …, ${code} is (?:undefined|null)`,
  String.raw`Cannot access '…' before initialization`,
  String.raw`Assignment to constant variable\.`,
  String.raw`Maximum call stack size exceeded`,
  String.raw`Invalid (?:array length|time value|Date|string length)`,
  String.raw`Unexpected token '…', "…"(?:\.\.\.)? is not valid JSON`,
  String.raw`Unexpected (?:end of JSON input|non-whitespace character after JSON at position \d+(?: \(line \d+ column \d+\))?)`,
  String.raw`JSON\.parse: [a-z ]{1,60} at line \d+ column \d+ of the JSON data`,
  String.raw`Failed to fetch|Load failed|NetworkError when attempting to fetch resource\.`,
  String.raw`Failed to fetch dynamically imported module|Importing a module script failed\.`,
  String.raw`The operation was aborted\.|signal is aborted without reason|The user aborted a request\.`,
].map((pattern) => new RegExp(`^(?:${pattern})$`));

/**
 * The message of an engine error, when it has a known form, with its quoted parts replaced and its address
 * removed. Any other message is undefined: a library can put data in the text of a `TypeError`, and a quoted part
 * can be data too (`JSON.parse` quotes the text it read, and a property name can be a project name).
 */
export function engineMessage(type: string | undefined, message: unknown): string | undefined {
  if (!type || !engineErrors.has(type) || typeof message !== "string") return undefined;
  const text = message
    .replace(/(["'`])(?:(?!\1)[^\n])*\1/g, "$1…$1")
    .replace(/: https?:\/\/\S+$/, "")
    .replace(/\s+/g, " ")
    .trim();
  return engineMessages.some((pattern) => pattern.test(text)) ? text : undefined;
}

/** A class name of a thrown error: safe, because the code names it. */
export function errorClass(error: unknown): string | undefined {
  if (!(error instanceof Error)) return undefined;
  const name = error.name !== "Error" ? error.name : error.constructor?.name;
  return typeof name === "string" && /^[A-Z][A-Za-z]{0,40}$/.test(name) ? name : undefined;
}

/** The value of a reported exception: its safe text and the code of the error, or the fallback when it has neither. */
export function reportValue(text: string | undefined, error: unknown, fallback: string): string {
  const code = errorCode(error);
  return [text, code && `(code ${code})`].filter(Boolean).join(" ") || fallback;
}

/** A code that the server or a library set on an error, when it has the form of a code. */
export function errorCode(error: unknown): string | undefined {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" && /^[A-Za-z0-9_]{1,40}$/.test(code) ? code : undefined;
}
