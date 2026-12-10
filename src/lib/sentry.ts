import { captureMessage, captureReactException, globalHandlersIntegration, init } from "@sentry/react";
import type { ErrorInfo } from "react";
import type { BrowserOptions, ErrorEvent, EventHint, StackFrame } from "@sentry/react";
import { engineMessage } from "./errorReport";

export interface BrowserSentryConfig {
  dsn: string;
  environment: string;
  release: string;
  test?: boolean;
}

const testMessage = "work-graph sentry test";
const boundaryMechanism = "auto.function.react.error_boundary";
const onerrorMechanism = "auto.browser.global_handlers.onerror";
const captureMechanisms = new Set([
  boundaryMechanism, "onerror", "onunhandledrejection",
  onerrorMechanism, "auto.browser.global_handlers.onunhandledrejection",
]);
/** Error types that a report names: a fixed list, so a name that a script set holds no data. */
const knownTypes = new Set(["Error", "TypeError", "RangeError", "ReferenceError", "SyntaxError", "URIError", "EvalError",
  "AggregateError", "DOMException", "ChunkLoadError"]);

/**
 * The path of a script of this page: a build asset of the page's own origin, or in development (Vite) a module of
 * the dev server. Any other address is undefined.
 */
export function pagePath(url: string | undefined, dev = import.meta.env.DEV): string | undefined {
  if (!url) return undefined;
  let parsed: URL;
  try {
    parsed = new URL(url, location.href);
  } catch {
    return undefined;
  }
  if (parsed.origin !== location.origin) return undefined;
  const path = parsed.pathname;
  if (/^\/assets\/[a-zA-Z][\w.-]*-[\w-]{8}\.js$/.test(path)) return path;
  return dev && /^\/(?:src|node_modules|@vite|@react-refresh)\b[\w./@-]*$/.test(path) ? path : undefined;
}

// Page URLs, breadcrumbs, exception messages and source context can contain private data.
export function scrubEvent(event: ErrorEvent): ErrorEvent {
  const values = event.exception?.values?.map(({ type, value, stacktrace, mechanism }) => {
    const name = type && knownTypes.has(type) ? type : "Error";
    return {
      type: name,
      value: engineMessage(name, value) ?? "Page error",
      ...(mechanism && { mechanism: {
        type: captureMechanisms.has(mechanism.type) ? mechanism.type : "generic",
        ...(typeof mechanism.handled === "boolean" && { handled: mechanism.handled }),
      } }),
      stacktrace: { frames: stacktrace?.frames?.map(({ filename, lineno, colno }) => ({
        filename: pagePath(filename) ?? "<source>",
        lineno, colno,
      })) },
    };
  });
  const images = event.debug_meta?.images?.flatMap(image => {
    const file = pagePath(image.code_file);
    if (image.type !== "sourcemap" || !file || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(image.debug_id)) return [];
    return [{ type: image.type, debug_id: image.debug_id, code_file: file }];
  });
  return {
    ...(images?.length ? { debug_meta: { images } } : {}),
    type: undefined, event_id: event.event_id, timestamp: event.timestamp, level: event.level,
    platform: "javascript", environment: event.environment, release: event.release,
    ...(values ? { exception: { values } } : { message: event.message === testMessage ? testMessage : "Page error" }),
  };
}

/** Messages of uncaught errors that browsers make, not the page: a script of another origin, and a layout loop. */
const browserNoise = [
  /^(?:Uncaught )?Script error\.?$/,
  /^(?:Uncaught )?(?:Error: )?ResizeObserver loop (?:completed with undelivered notifications|limit exceeded)\.?$/,
];
const foreignSchemes = /^(?:chrome|moz|safari|safari-web|ms-browser)-extension:/;

/** A frame of a script that is clearly not the page's: an extension, or an address of another origin. */
function foreign({ filename }: StackFrame): boolean {
  if (!filename) return false;
  if (foreignSchemes.test(filename)) return true;
  try {
    const { protocol, origin } = new URL(filename);
    return (protocol === "http:" || protocol === "https:") && origin !== location.origin;
  } catch {
    return false;
  }
}

/**
 * An error that is not the page's: the browser's known noise for an uncaught error, or an error whose every frame is
 * in an extension or on another origin. Anything else stays, also an error with no stack.
 */
export function notFromPage(event: ErrorEvent): boolean {
  const values = event.exception?.values ?? [];
  return values.length > 0 && values.every(({ value, mechanism, stacktrace }) => {
    if (mechanism?.type === onerrorMechanism && typeof value === "string" && browserNoise.some((noise) => noise.test(value))) return true;
    const frames = stacktrace?.frames ?? [];
    return frames.length > 0 && frames.every(foreign);
  });
}

export const beforeSend = (event: ErrorEvent, _hint?: EventHint) => notFromPage(event) ? null : scrubEvent(event);

/**
 * The SDK options. No default integration: Sentry's stock event filter drops some errors of the page too (Safari's
 * `undefined is not an object (evaluating …)`), so `beforeSend` drops only what is not the page's.
 */
export const sentryOptions = ({ dsn, environment, release }: BrowserSentryConfig): BrowserOptions => ({
  dsn, environment, release, sendDefaultPii: false, sendClientReports: false,
  defaultIntegrations: false, integrations: [globalHandlersIntegration()],
  beforeSend,
  transportOptions: { fetchOptions: { credentials: "omit", referrerPolicy: "no-referrer" } },
});

export function startSentry(config: BrowserSentryConfig) {
  init(sentryOptions(config));
  const { test } = config;
  if (test === true) captureMessage(testMessage, "info");
  return (error: unknown, info: ErrorInfo) => captureReactException(error, info, {
    mechanism: { type: boundaryMechanism, handled: true },
  });
}
