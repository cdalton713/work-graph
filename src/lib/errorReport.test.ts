import { expect, it } from "vitest";
import { engineMessage, errorClass, errorCode } from "./errorReport";

it.each([
  ["TypeError", "Cannot read properties of undefined (reading 'Private project')", "Cannot read properties of undefined (reading '…')"],
  ["TypeError", "e.map is not a function", "e.map is not a function"],
  ["SyntaxError", `Unexpected token '<', "<!doctype "... is not valid JSON`, `Unexpected token '…', "…"... is not valid JSON`],
  ["TypeError", "Failed to fetch dynamically imported module: https://example.test/assets/a-Qx4abc12.js", "Failed to fetch dynamically imported module"],
  ["TypeError", "Failed to fetch", "Failed to fetch"],
])("keeps the known engine message of a %s", (type, message, expected) => {
  expect(engineMessage(type, message)).toBe(expected);
});

it.each([
  ["TypeError", "Private project is not valid"],
  ["TypeError", "Private plan text is not a function"],
  ["Error", "Failed to fetch"],
  ["TypeError", undefined],
])("drops the %s message %s", (type, message) => {
  expect(engineMessage(type, message)).toBeUndefined();
});

it("names a class and a code only when they have the form of code", () => {
  class LinearError extends Error {}
  expect(errorClass(new LinearError("x"))).toBe("LinearError");
  expect(errorClass(Object.assign(new Error("x"), { name: "private name" }))).toBeUndefined();
  expect(errorClass("text")).toBeUndefined();
  expect(errorCode({ code: "57P01" })).toBe("57P01");
  expect(errorCode({ code: "private code value" })).toBeUndefined();
});
