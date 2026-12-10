// The Node SDK loads only when the server entry point has a DSN.
import { posix } from "node:path";
import type { ErrorEvent, EventHint } from "@sentry/node";
import { SOURCE_FILES } from "./source-files.ts";
import { engineMessage, errorClass, errorCode, reportValue } from "../src/lib/errorReport.ts";

const testMessage = "work-graph sentry test";
/** Messages that this code writes as fixed text. Any other message is dropped, or sent as an engine template. */
const fixedMessages = new Set(["Database connection failed", "Database query failed", "Database record already exists",
  "Redis link unavailable", "Redis command failed"]);
/** Error classes whose names a report sends: the engine's and this code's. */
const knownClasses = new Set(["Error", "TypeError", "RangeError", "ReferenceError", "SyntaxError", "URIError", "EvalError",
  "AggregateError", "DatabaseError", "LinearError", "LinearKeyRequired", "LinearReadLimited", "LinearReconnectRequired",
  "NeedsLinearAccess", "ViewUnavailable", "LinearAccessRefused", "LinearSignInRequired", "LinkRoomFull", "PrivateTeamFailed",
  "RedisCommandFailed", "RedisUnavailable", "InvalidSubject"]);

/** The source files of the server, also by the name of their compiled form (`.js`). */
const sourceFiles = new Set(SOURCE_FILES.flatMap((file) => [file, file.replace(/\.ts$/, ".js")]));

/**
 * The name of a stack file: a source file of the server (by the list of its files, not by the form of the path),
 * or a module of Node. A file of a dependency is `<source>`, also one in a dependency's own `server/` folder.
 */
function frameName(filename?: string): string {
  if (!filename || /[?#]/.test(filename)) return "<source>";
  if (/^node:[a-z_/]+$/.test(filename)) return filename;
  const path = posix.normalize(filename.replaceAll("\\", "/"));
  const parts = path.split("/");
  const at = parts.lastIndexOf("server") > parts.lastIndexOf("api") ? parts.lastIndexOf("server") : parts.lastIndexOf("api");
  if (at < 0 || parts.slice(0, at).includes("node_modules")) return "<source>";
  const file = parts.slice(at).join("/");
  return sourceFiles.has(file) ? posix.basename(file) : "<source>";
}

/**
 * A function name of a frame of this code (a file of `server/` or `api/`) or of Node itself. Names elsewhere, as
 * in a dependency or code that names a function from data, are dropped.
 */
const functionName = (file: string, name?: string) =>
  file !== "<source>" && name && /^[\w$.<> ]{1,80}$/.test(name) ? name : undefined;

/** The safe text of an exception: a fixed message of this code, an engine template, and its report code. */
function safeValue(type: string, error: unknown): string {
  const message = error instanceof Error ? error.message : undefined;
  return reportValue(message && fixedMessages.has(message) ? message : engineMessage(type, message), error, "Server error");
}

const methods = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]);
/** A tag that this code set: a route pattern of the app, or a known method. */
const tagValue = (key: string, value: unknown) => typeof value !== "string" ? undefined
  : key === "method" ? (methods.has(value) ? value : undefined) : /^[\w/:.*-]{1,100}$/.test(value) ? value : undefined;

// Keep only diagnostic fields. Messages, source lines and request context can all contain plan text.
export function scrubEvent(event: ErrorEvent, hint: EventHint = {}): ErrorEvent {
  const original = hint.originalException;
  const values = event.exception?.values?.map(({ type, stacktrace }, index, all) => {
    // The last value is the thrown error itself; earlier values are its causes, which have no original here.
    const thrown = index === all.length - 1 ? original : undefined;
    const name = errorClass(thrown, knownClasses) ?? (type && knownClasses.has(type) ? type : "Error");
    return {
      type: name,
      value: thrown === undefined ? "Server error" : safeValue(name, thrown),
      stacktrace: { frames: stacktrace?.frames?.map(({ filename, function: fn, lineno, colno }) => {
        const file = frameName(filename);
        const name = functionName(file, fn);
        return { filename: file, ...(name && { function: name }), lineno, colno };
      }) },
    };
  });
  const tags = Object.fromEntries(["route", "method"].flatMap((key) => {
    const value = tagValue(key, event.tags?.[key]);
    return value ? [[key, value]] : [];
  }));
  const code = errorCode(original);
  if (code) tags.code = code;
  return {
    type: undefined, event_id: event.event_id, timestamp: event.timestamp, level: event.level,
    platform: "node", environment: event.environment, release: event.release,
    ...(Object.keys(tags).length ? { tags } : {}),
    ...(values ? { exception: { values } } : { message: event.message === testMessage ? testMessage : "Server error" }),
  };
}

export function releaseVersion(env: NodeJS.ProcessEnv): string {
  return env.WG_VERSION || env.VERCEL_GIT_COMMIT_SHA?.slice(0, 7) || "dev";
}

export let sentry: typeof import("@sentry/node") | undefined;

export async function startSentry(env: NodeJS.ProcessEnv) {
  if (!env.WG_SENTRY_DSN || sentry) return;
  const sdk = await import("@sentry/node");
  sdk.init({
    dsn: env.WG_SENTRY_DSN, environment: env.WG_SENTRY_ENVIRONMENT || "production",
    release: releaseVersion(env), sendDefaultPii: false, beforeSend: scrubEvent,
    defaultIntegrations: false, skipOpenTelemetrySetup: true, registerEsmLoaderHooks: false, spotlight: false,
    sendClientReports: false,
  });
  sentry = sdk;
  process.on("unhandledRejection", async (reason) => {
    try {
      sdk.captureException(reason);
      await sdk.flush(2000);
    } finally {
      console.error(reason);
      process.exit(1);
    }
  });
  if (env.WG_SENTRY_TEST_EVENT === "1") {
    sdk.captureMessage(testMessage, "info");
    await sdk.flush(2000);
  }
}
