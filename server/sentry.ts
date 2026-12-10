// The Node SDK loads only when the server entry point has a DSN.
import { posix } from "node:path";
import type { ErrorEvent, EventHint } from "@sentry/node";
import { engineMessage, errorClass, errorCode } from "../src/lib/errorReport.ts";

const testMessage = "work-graph sentry test";
/** Errors whose message is fixed text in this code. */
const fixedMessages = new Set(["DatabaseError", "RedisUnavailable", "RedisCommandFailed", "LinkRoomFull"]);

function frameName(filename?: string): string {
  if (!filename || /[?#]/.test(filename)) return "<source>";
  if (/^node:[a-z_/]+$/.test(filename)) return filename;
  const path = posix.normalize(filename.replaceAll("\\", "/"));
  return /(?:^|\/)(?:server|api)\/(?:[^/]+\/)*([^/]+\.(?:ts|js))$/.exec(path)?.[1] ?? "<source>";
}

/** A function name of a frame is code; anything else in its place is dropped. */
const functionName = (name?: string) => name && /^[\w$.<> ]{1,80}$/.test(name) ? name : undefined;

/** The safe text of an exception: a fixed message of this code, a code, or an engine message without its quoted parts. */
function safeValue(type: string, error: unknown): string {
  const code = errorCode(error);
  const message = error instanceof Error ? error.message : undefined;
  const text = fixedMessages.has(type) ? message : engineMessage(type, message);
  return [text, code && `(code ${code})`].filter(Boolean).join(" ") || "Server error";
}

const tagValue = (value: unknown) => typeof value === "string" && /^[\w/:.*-]{1,100}$/.test(value) ? value : undefined;

// Keep only diagnostic fields. Messages, source lines and request context can all contain plan text.
export function scrubEvent(event: ErrorEvent, hint: EventHint = {}): ErrorEvent {
  const original = hint.originalException;
  const values = event.exception?.values?.map(({ type, stacktrace }, index, all) => {
    // The last value is the thrown error itself; earlier values are its causes, which have no original here.
    const thrown = index === all.length - 1 ? original : undefined;
    const name = errorClass(thrown) ?? (type && /^[A-Z][A-Za-z]{0,40}$/.test(type) ? type : "Error");
    return {
      type: name,
      value: thrown === undefined ? "Server error" : safeValue(name, thrown),
      stacktrace: { frames: stacktrace?.frames?.map(({ filename, function: fn, lineno, colno }) => ({
        filename: frameName(filename),
        ...(functionName(fn) && { function: functionName(fn) }),
        lineno, colno,
      })) },
    };
  });
  const tags = Object.fromEntries(["route", "method", "operation"].flatMap((key) => {
    const value = tagValue(event.tags?.[key]);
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
