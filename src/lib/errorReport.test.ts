import { expect, it } from "vitest";
import { engineMessage, errorClass, errorCode, reportCode, reportValue } from "./errorReport";

const secret = "PrivateProject";

it.each([
  ["TypeError", `Cannot read properties of undefined (reading '${secret}')`, "Cannot read properties of undefined (reading '…')"],
  ["TypeError", `${secret}.map is not a function`, "… is not a function"],
  ["TypeError", `${secret} is not a function`, "… is not a function"],
  ["ReferenceError", `${secret} is not defined`, "… is not defined"],
  ["TypeError", `undefined is not an object (evaluating '${secret}.x')`, "undefined is not an object (evaluating '…')"],
  ["TypeError", `can't access property "${secret}", ${secret} is undefined`, "can't access property …, … is undefined"],
  ["SyntaxError", `Unexpected token '<', "<!doctype ${secret}"... is not valid JSON`, `Unexpected token …, "…" is not valid JSON`],
  ["SyntaxError", `Unexpected non-whitespace character after JSON at position 12 ${secret}`, "Unexpected non-whitespace character after JSON at position …"],
  ["TypeError", `Failed to fetch dynamically imported module: https://example.test/assets/${secret}-Qx4abc12.js`, "Failed to fetch dynamically imported module"],
  ["TypeError", "Failed to fetch", "Failed to fetch"],
])("sends the fixed template of a known %s message", (type, message, expected) => {
  expect(engineMessage(type, message)).toBe(expected);
});

it.each([
  ["TypeError", `${secret} is not valid`],
  ["TypeError", `Failed to fetch ${secret}`],
  ["Error", "Failed to fetch"],
  ["TypeError", `${secret} is not a function\nsecond line`],
  ["TypeError", undefined],
])("drops the %s message %s", (type, message) => {
  expect(engineMessage(type, message)).toBeUndefined();
});

it("names a class by its constructor and only from the known list", () => {
  class LinearError extends Error {}
  const known = new Set(["LinearError", "TypeError"]);
  expect(errorClass(new LinearError("x"), known)).toBe("LinearError");
  // A name that a script set is not the class.
  expect(errorClass(Object.assign(new TypeError("x"), { name: secret }), known)).toBe("TypeError");
  expect(errorClass(Object.assign(new Error("x"), { name: "LinearError" }), known)).toBeUndefined();
  class PrivateProjectError extends Error {}
  expect(errorClass(new PrivateProjectError("x"), known)).toBeUndefined();
});

it("sends only a code that an error class of this code set, never a code property", () => {
  expect(errorCode(Object.assign(new Error("x"), { code: "TOKEN123abc" }))).toBeUndefined();
  expect(errorCode({ code: "PRIVATE_LINEAR_CODE" })).toBeUndefined();
  expect(errorCode({ reason: { code: secret } })).toBeUndefined();
  const mapped = { [reportCode]: "connect_timeout" };
  expect(errorCode(mapped)).toBe("connect_timeout");
  expect(reportValue(undefined, mapped, "Server error")).toBe("(code connect_timeout)");
  expect(reportValue(undefined, { code: secret }, "Server error")).toBe("Server error");
});
