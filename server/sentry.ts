// The Node SDK loads only when the server entry point has a DSN.
import { posix } from "node:path";
import { fileURLToPath } from "node:url";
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
/** Node's own modules that a report names, with no function name. Any other `node:` name is `<source>`. */
const nodeFiles = new Set(["node:internal/process/task_queues", "node:internal/timers", "node:events", "node:net",
  "node:internal/streams/readable", "node:internal/stream_base_commons", "node:internal/async_hooks"]);

/** The absolute path of a stack file, or undefined when it cannot be read (a malformed `file:` address). */
function pathOf(file: string): string | undefined {
  try {
    return posix.normalize((file.startsWith("file:") ? fileURLToPath(file) : file).replaceAll("\\", "/"));
  } catch {
    return undefined;
  }
}

/**
 * The folders of this server's source, resolved at startup: the folder of this file when it runs, and the folder
 * that a stack shows for it (a build maps stack paths to its own folder, as Vercel's `/vercel/path0`).
 */
const sourceRoots = (() => {
  const roots = new Set<string>();
  const add = (file: string) => {
    const root = /^(\/.*)\/server\/sentry\.[jt]s$/.exec(pathOf(file) ?? "")?.[1];
    if (root) roots.add(root);
  };
  add(import.meta.url);
  for (const line of new Error().stack?.split("\n") ?? []) {
    const file = /\(?((?:file:\/\/)?\/[^()\s]+?):\d+:\d+\)?$/.exec(line.trim())?.[1];
    if (file) add(file);
  }
  return [...roots];
})();

/**
 * Is a stack file a source file of this server? Its absolute path must be in a source folder of this server, and its
 * path in that folder on the list of the server's files. A path of the same form elsewhere is not.
 */
function ownFile(filename: string): string | undefined {
  const path = pathOf(filename);
  if (!path) return undefined;
  for (const root of sourceRoots) {
    if (path.startsWith(root + "/") && sourceFiles.has(path.slice(root.length + 1))) return posix.basename(path);
  }
  return undefined;
}

type Frame = { filename?: string; function?: string; lineno?: number; colno?: number };

/** A stack frame with only names of this code. A frame that cannot be read is an unknown source. */
function frame(input: Frame) {
  try {
    return ownFrame(input);
  } catch {
    return { filename: "<source>" };
  }
}

/** A function name only in a source file of this server. */
function ownFrame({ filename, function: fn, lineno, colno }: Frame) {
  if (typeof filename !== "string" || !filename || /[?#]/.test(filename)) return { filename: "<source>", lineno, colno };
  if (nodeFiles.has(filename)) return { filename, lineno, colno };
  const own = filename.startsWith("node:") ? undefined : ownFile(filename);
  if (!own) return { filename: "<source>", lineno, colno };
  return { filename: own, ...(fn && /^[\w$.<> ]{1,80}$/.test(fn) && { function: fn }), lineno, colno };
}

/** The safe text of an exception: a fixed message of this code, an engine template, and its report code. */
function safeValue(type: string, error: unknown): string {
  const message = error instanceof Error ? error.message : undefined;
  return reportValue(message && fixedMessages.has(message) ? message : engineMessage(type, message), error, "Server error");
}

const methods = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]);
/** A tag that this code set: a route pattern of the app, or a known method. */
const tagValue = (key: string, value: unknown) => typeof value !== "string" ? undefined
  : key === "method" ? (methods.has(value) ? value : undefined) : /^[\w/:.*-]{1,100}$/.test(value) ? value : undefined;

/**
 * Keeps only diagnostic fields. Messages, source lines and request context can all contain plan text. It never
 * throws: the SDK would then drop the event and send an event of its own, past this filter, with local paths.
 */
export function scrubEvent(event: ErrorEvent, hint: EventHint = {}): ErrorEvent {
  try {
    return scrub(event, hint);
  } catch {
    return {
      type: undefined, event_id: event.event_id, timestamp: event.timestamp, level: event.level,
      platform: "node", environment: event.environment, release: event.release, message: "Server error",
    };
  }
}

function scrub(event: ErrorEvent, hint: EventHint): ErrorEvent {
  const original = hint.originalException;
  const values = event.exception?.values?.map(({ type, stacktrace }, index, all) => {
    // The last value is the thrown error itself; earlier values are its causes, which have no original here.
    const thrown = index === all.length - 1 ? original : undefined;
    const name = errorClass(thrown, knownClasses) ?? (type && knownClasses.has(type) ? type : "Error");
    return {
      type: name,
      value: thrown === undefined ? "Server error" : safeValue(name, thrown),
      stacktrace: { frames: stacktrace?.frames?.map(frame) },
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

/** The options of the Node SDK. */
export const sentryOptions = (env: NodeJS.ProcessEnv) => ({
  dsn: env.WG_SENTRY_DSN, environment: env.WG_SENTRY_ENVIRONMENT || "production",
  release: releaseVersion(env), sendDefaultPii: false, beforeSend: scrubEvent,
  defaultIntegrations: false as const, skipOpenTelemetrySetup: true, registerEsmLoaderHooks: false, spotlight: false,
  sendClientReports: false,
});

export async function startSentry(env: NodeJS.ProcessEnv) {
  if (!env.WG_SENTRY_DSN || sentry) return;
  const sdk = await import("@sentry/node");
  sdk.init(sentryOptions(env));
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
