// Safe parts of an error for an error report (Sentry). The page and the server send no text from an error, apart
// from fixed templates of this file: a message, a name, or a code can hold plan text, names, and keys.

/** The errors that the JavaScript engine makes. */
const engineErrors = new Set(["TypeError", "RangeError", "ReferenceError", "SyntaxError", "URIError", "EvalError"]);

/**
 * Engine messages and the fixed template that a report sends for each. A template copies no part of the message
 * except a word from a fixed choice in the pattern (`undefined` or `null`, `a function`).
 */
const engineMessages: [RegExp, string][] = [
  [/^Cannot (read|set) properties of (undefined|null) \((reading|setting) '[^\n]*'\)$/, "Cannot $1 properties of $2 ($3 '…')"],
  [/^Cannot destructure property '[^\n]*' of '[^\n]*' as it is (undefined|null)\.$/, "Cannot destructure property '…' of '…' as it is $1."],
  [/^(undefined|null) is not an object \(evaluating '[^\n]*'\)$/, "$1 is not an object (evaluating '…')"],
  [/^[^\n]+ is not (a function|a constructor|defined|iterable|an object)$/, "… is not $1"],
  [/^can't access property [^\n]+, [^\n]+ is (undefined|null)$/, "can't access property …, … is $1"],
  [/^[^\n]+ is (undefined|null)$/, "… is $1"],
  [/^Cannot access '[^\n]*' before initialization$/, "Cannot access '…' before initialization"],
  [/^Assignment to constant variable\.$/, "Assignment to constant variable."],
  [/^Maximum call stack size exceeded\.?$/, "Maximum call stack size exceeded"],
  [/^Invalid (array length|time value|Date|string length)$/, "Invalid $1"],
  [/^Unexpected token [^\n]*, "[^\n]*"(?:\.\.\.)? is not valid JSON$/, "Unexpected token …, \"…\" is not valid JSON"],
  [/^Unexpected end of JSON input$/, "Unexpected end of JSON input"],
  [/^Unexpected non-whitespace character after JSON at position [^\n]*$/, "Unexpected non-whitespace character after JSON at position …"],
  [/^JSON\.parse: [^\n]* of the JSON data$/, "JSON.parse: … of the JSON data"],
  [/^(Failed to fetch|Load failed|NetworkError when attempting to fetch resource\.)$/, "$1"],
  [/^Failed to fetch dynamically imported module(?:: [^\n]*)?$/, "Failed to fetch dynamically imported module"],
  [/^Importing a module script failed\.$/, "Importing a module script failed."],
  [/^(The operation was aborted\.|signal is aborted without reason|The user aborted a request\.)$/, "$1"],
];

/** The fixed template of an engine error's message, or undefined for any other error or message. */
export function engineMessage(type: string | undefined, message: unknown): string | undefined {
  if (!type || !engineErrors.has(type) || typeof message !== "string") return undefined;
  const found = engineMessages.find(([pattern]) => pattern.test(message));
  return found && message.replace(found[0], found[1]);
}

/** The name of an error class, when it is one of `known`. The class, not the mutable `name`, decides. */
export function errorClass(error: unknown, known: ReadonlySet<string>): string | undefined {
  const name = error instanceof Error ? error.constructor?.name : undefined;
  return name && known.has(name) ? name : undefined;
}

/**
 * The code of an error for a report. Only an error class of this code sets it, from a fixed map, so no other
 * object can put text into a report with it.
 */
export const reportCode = Symbol("reportCode");
export type Reportable = { [reportCode]?: string };

export function errorCode(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !(reportCode in error)) return undefined;
  const code = (error as Reportable)[reportCode];
  return typeof code === "string" ? code : undefined;
}

/** The value of a reported exception: its safe text and the code of the error, or the fallback when it has neither. */
export function reportValue(text: string | undefined, error: unknown, fallback: string): string {
  const code = errorCode(error);
  return [text, code && `(code ${code})`].filter(Boolean).join(" ") || fallback;
}
