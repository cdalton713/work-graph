import { afterEach, describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { scrubEvent } from "./sentry";

it("drops URL queries, credential headers, breadcrumb bodies and exception text", () => {
  stubPage();
  const secret = "private-plan-text";
  const event = scrubEvent({
    type: undefined, event_id: "id", request: {
      url: "/?token=" + secret, headers: { authorization: secret, cookie: secret }, data: secret,
    },
    debug_meta: { images: [{ type: "sourcemap", debug_id: "12345678-1234-1234-1234-123456789abc",
      code_file: "/assets/index-Qx4abc12.js?key=" + secret }] },
    breadcrumbs: [{ category: "fetch", data: { url: "/api?key=" + secret, body: secret } }],
    extra: { plan: secret }, message: secret,
    exception: { values: [{ type: "TypeError", value: secret, stacktrace: {
      frames: [{ filename: "/assets/index-Qx4abc12.js?key=" + secret, lineno: 4, colno: 2, vars: { secret } }],
    } }] },
  });
  expect(JSON.stringify(event)).not.toContain(secret);
  expect(event.debug_meta?.images?.[0].code_file).toBe("/assets/index-Qx4abc12.js");
  expect(event.exception?.values?.[0]).toMatchObject({
    type: "TypeError", stacktrace: { frames: [{ filename: "/assets/index-Qx4abc12.js", lineno: 4, colno: 2 }] },
  });
});

const origin = "https://wg.test";
const asset = `${origin}/assets/index-Qx4abc12.js`;
/** The page's address, and the build's list of its scripts in index.html. */
const stubPage = (scripts = ["/assets/index-Qx4abc12.js", "/src/main.tsx"]) => {
  vi.stubGlobal("location", new URL(`${origin}/?project=private-plan-text`));
  const list = { textContent: JSON.stringify(scripts) };
  vi.stubGlobal("document", { getElementById: (id: string) => id === "wg-scripts" ? list : null,
    addEventListener: () => {}, removeEventListener: () => {} });
  // The browser also loaded other files from the origin: an image of a Markdown card with a private path.
  vi.stubGlobal("performance", { now: () => Date.now(), timeOrigin: 0, getEntriesByType: () => [{ name: asset }, { name: `${origin}/files/private-plan-text.js`, initiatorType: "img" }] });
};

describe("uncaught errors through the real SDK", () => {
  /** The real SDK with the page's options; the transport keeps each event that would go to Sentry. */
  async function sdk() {
    stubPage();
    const sentry = await import("@sentry/react");
    const { sentryOptions } = await import("./sentry");
    const sent: { exception?: { values?: { type?: string; value?: string; stacktrace?: { frames?: { filename?: string }[] } }[] } }[] = [];
    sentry.init({ ...sentryOptions({ dsn: "https://key@sentry.test/1", environment: "test", release: "build" }),
      transport: (options) => sentry.createTransport(options, async (request) => {
        const body = typeof request.body === "string" ? request.body : new TextDecoder().decode(request.body);
        sent.push(JSON.parse(body.split("\n")[2]));
        return { statusCode: 200 };
      }) });
    const onerror = globalThis.onerror as OnErrorEventHandlerNonNull;
    const raise = async (message: string, error?: Error) => {
      onerror(message, "", 0, 0, error);
      await sentry.flush(1000);
    };
    // The SDK keeps its `onerror` hook for the process; a later client gets the same hook.
    return { sent, raise, close: () => sentry.close() };
  }
  const thrown = (message: string, ...files: string[]) => Object.assign(new TypeError(message), {
    stack: [`TypeError: ${message}`, ...files.map((file, i) => `    at f${i} (${file}:4:2)`)].join("\n"),
  });

  it("keeps errors of the page, also ones that Sentry's stock filter drops, and unknown ones", async () => {
    const { sent, raise, close } = await sdk();
    try {
      await raise("x", thrown("undefined is not an object (evaluating 'a.B')", asset));
      await raise("x", Object.assign(new Error("private-plan-text"), { stack: undefined }));
      await raise("Something the page did not expect");
      // An Error of a script with the text of the browser's noise is not the browser's noise.
      await raise("x", Object.assign(new Error("Script error."), { stack: undefined }));
      // A frame with a private path of a file that the page loaded, but the build did not list, is unnamed.
      await raise("x", thrown("e is not a function", `${origin}/files/private-plan-text.js`));
      expect(sent.map(({ exception }) => exception?.values?.[0].value)).toEqual([
        "undefined is not an object (evaluating '…')", "Page error", "Page error", "Page error", "… is not a function",
      ]);
      expect(sent[4].exception?.values?.[0].stacktrace?.frames?.[0].filename).toBe("<source>");
      expect(sent[0].exception?.values?.[0].stacktrace?.frames?.[0].filename).toBe("/assets/index-Qx4abc12.js");
      expect(JSON.stringify(sent)).not.toContain("private-plan-text");
    } finally {
      await close();
    }
  });

  it("drops the browser's noise and errors of extensions and other origins", async () => {
    const { sent, raise, close } = await sdk();
    try {
      await raise("Script error.");
      await raise("ResizeObserver loop completed with undelivered notifications.");
      await raise("x", thrown("e is not a function", "chrome-extension://abcdef/content.js"));
      // A script of another origin, even with a name like a build asset of the page.
      await raise("x", thrown("e is not a function", "https://other.test/assets/index-Qx4abc12.js"));
      expect(sent).toEqual([]);
    } finally {
      await close();
    }
  });
});

it("knows the page's own scripts by the build's list and the page's origin", () => {
  stubPage();
  return import("./sentry").then(({ pagePath }) => {
    expect(pagePath(asset)).toBe("/assets/index-Qx4abc12.js");
    expect(pagePath("/assets/index-Qx4abc12.js")).toBe("/assets/index-Qx4abc12.js");
    // The Vite dev entry, when the page loaded it.
    expect(pagePath(`${origin}/src/main.tsx`)).toBe("/src/main.tsx");
    expect(pagePath("https://other.test/assets/index-Qx4abc12.js")).toBeUndefined();
    // A name with the form of a build asset on the page's origin that the build did not list.
    expect(pagePath(`${origin}/assets/PrivatePlanText-Qx4abc12.js`)).toBeUndefined();
    // A file that the page loaded from its origin, but not a script of the build (an image of a Markdown card).
    expect(pagePath(`${origin}/files/private-plan-text.js`)).toBeUndefined();
  });
});

describe("what the filter keeps", () => {
  const onerror = { type: "auto.browser.global_handlers.onerror", handled: false };
  const rejection = { type: "auto.browser.global_handlers.onunhandledrejection", handled: false };
  const boundary = { type: "auto.function.react.error_boundary", handled: true };
  const event = (mechanism: { type: string; handled: boolean }, value: string, ...files: string[]) => ({ type: undefined, exception: { values: [{
    type: "Error", value, mechanism, stacktrace: { frames: files.map((filename) => ({ filename, lineno: 4, colno: 2 })) } }] } });
  const foreignFile = "chrome-extension://abcdef/content.js";

  it("keeps an error with a frame of the page, also with a message of the browser's noise", async () => {
    stubPage();
    const { beforeSend } = await import("./sentry");
    expect(beforeSend(event(onerror, "ResizeObserver loop completed with undelivered notifications.", asset))).not.toBeNull();
    expect(beforeSend(event(onerror, "x", foreignFile, asset))).not.toBeNull();
  });

  it("keeps each unhandled rejection and each boundary report, also with only foreign frames", async () => {
    stubPage();
    const { beforeSend } = await import("./sentry");
    expect(beforeSend(event(rejection, "x", foreignFile))).not.toBeNull();
    expect(beforeSend(event(boundary, "x", "https://other.test/a.js"))).not.toBeNull();
    expect(beforeSend(event(rejection, "Script error."))).not.toBeNull();
  });

  it("drops an uncaught error with only foreign frames, or the browser's noise without a page frame", async () => {
    stubPage();
    const { beforeSend } = await import("./sentry");
    expect(beforeSend(event(onerror, "x", foreignFile))).toBeNull();
    // The SDK's hint of the browser's noise has no error object.
    expect(beforeSend(event(onerror, "Script error.", `${origin}/?project=private-plan-text`), {})).toBeNull();
    expect(beforeSend(event(onerror, "Script error.", `${origin}/?project=private-plan-text`), { originalException: new Error("Script error.") })).not.toBeNull();
  });

  it("names no source map file that the build did not list", async () => {
    stubPage();
    const { scrubEvent: scrub } = await import("./sentry");
    const images = (file: string) => scrub({ type: undefined, debug_meta: { images: [{ type: "sourcemap",
      debug_id: "12345678-1234-1234-1234-123456789abc", code_file: file }] } }).debug_meta?.images ?? [];
    expect(images(asset)).toHaveLength(1);
    expect(images(`${origin}/assets/PrivatePlanText-Qx4abc12.js`)).toEqual([]);
    expect(images(`${origin}/files/private-plan-text.js`)).toEqual([]);
  });
});

it("sends no code, class name or text that a script set", () => {
  stubPage();
  const values = scrubEvent({ type: undefined, exception: { values: [
    { type: "SyntaxError", value: `Unexpected token 'p', "private-plan-text" is not valid JSON` },
    { type: "PrivatePlanError", value: "private-plan-text" },
    { type: "TypeError", value: "privatePlanText is not a function" },
  ] } }).exception?.values;
  expect(JSON.stringify(values)).not.toMatch(/private/i);
  expect(values?.map(({ type, value }) => [type, value])).toEqual([
    ["SyntaxError", `Unexpected token …, "…" is not valid JSON`], ["Error", "Page error"], ["TypeError", "… is not a function"],
  ]);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
  vi.doUnmock("@sentry/react");
  vi.doUnmock("react-dom/client");
});

it("preserves diagnostic exception types and fixed capture mechanisms", () => {
  const mechanism = { type: "auto.browser.global_handlers.onerror", handled: false, data: { secret: "private" } };
  const values = scrubEvent({ type: undefined, exception: { values: [
    { type: "ChunkLoadError", mechanism }, { type: "DOMException" },
    { type: "Private plan", mechanism: { ...mechanism, type: "private" } },
  ] } }).exception?.values;
  expect(values?.map(value => value.type)).toEqual(["ChunkLoadError", "DOMException", "Error"]);
  expect(values?.[0].mechanism).toEqual({ type: mechanism.type, handled: false });
  expect(JSON.stringify(values)).not.toContain("private");
});

function mockPage(path: string) {
  const render = vi.fn();
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render }) }));
  vi.stubGlobal("document", { getElementById: () => ({}) });
  vi.stubGlobal("location", { pathname: path, search: "" });
  vi.stubGlobal("history", { replaceState: vi.fn() });
  return render;
}

it("renders the join page while its config request is pending", async () => {
  const render = mockPage("/join/invite");
  vi.stubGlobal("fetch", () => new Promise(() => {}));
  await import("../main");
  expect(render).toHaveBeenCalledOnce();
  // StrictMode, then the frame that adds the banner of a view, then the join page.
  expect(render.mock.calls[0][0].props.children.props.children.props.path).toBe("/join/invite");
});

it("renders the main page once while the SDK loads and if initialization fails", async () => {
  const render = mockPage("/");
  vi.stubGlobal("fetch", async () => ({ ok: true, json: async () => ({ sentry: { dsn: "browser" } }) }));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  const init = vi.fn(() => { throw new Error("SDK unavailable"); });
  vi.doMock("@sentry/react", async () => {
    await pending;
    return { init, globalHandlersIntegration: vi.fn() };
  });
  await import("../main");
  try {
    await vi.waitFor(() => expect(render).toHaveBeenCalledOnce());
  } finally {
    finish();
    await vi.dynamicImportSettled();
  }
  expect(init).toHaveBeenCalledOnce();
  expect(render).toHaveBeenCalledOnce();
});

it("serves the browser test flag only when enabled", async () => {
  const { createApp } = await import("../../server/app");
  const telemetryEnv: NodeJS.ProcessEnv = { WG_SENTRY_BROWSER_DSN: "browser" };
  const app = createApp({ port: 4747, tailnet: null }, { team: "", dist: "dist", telemetryEnv });
  const config = async () => (await app.request("/api/config", { headers: { host: "127.0.0.1:4747" } })).json();
  expect((await config()).sentry).not.toHaveProperty("test");
  telemetryEnv.WG_SENTRY_TEST_EVENT = "1";
  expect((await config()).sentry.test).toBe(true);
});

it.each([
  { path: "/", enabled: false, test: false },
  { path: "/", enabled: true, test: true },
  { path: "/join/invite", enabled: true, test: false },
])("loads monitoring on $path with enabled=$enabled and test=$test", async ({ path, enabled, test }) => {
  const render = mockPage(path);
  const init = vi.fn();
  const captureMessage = vi.fn();
  const captureReactException = vi.fn();
  const load = vi.fn(() => ({
    init, captureMessage, captureReactException, globalHandlersIntegration: () => ({ name: "GlobalHandlers" }),
  }));
  vi.doMock("@sentry/react", load);
  const config = { dsn: "browser", environment: "preview", release: "build", test };
  vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, json: async () => enabled ? { sentry: config } : {} })));
  await import("../main");
  await vi.waitFor(() => expect(render).toHaveBeenCalledOnce());
  await vi.dynamicImportSettled();
  expect(load).toHaveBeenCalledTimes(enabled ? 1 : 0);
  if (enabled) expect(init).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    dsn: "browser", environment: "preview", release: "build", sendDefaultPii: false,
    defaultIntegrations: false, integrations: [{ name: "GlobalHandlers" }], beforeSend: expect.any(Function),
  }));
  if (enabled && path === "/") {
    const error = new Error("render error");
    const info = { componentStack: "App" };
    render.mock.calls[0][0].props.children.props.onError(error, info);
    await vi.waitFor(() => expect(captureReactException).toHaveBeenCalledExactlyOnceWith(error, info, {
      mechanism: { type: "auto.function.react.error_boundary", handled: true },
    }));
  }
  if (test) expect(captureMessage).toHaveBeenCalledExactlyOnceWith("work-graph sentry test", "info");
  else expect(captureMessage).not.toHaveBeenCalled();
});

it("shows the fallback and reports a child render error", async () => {
  const { Window } = await import("happy-dom");
  const window = new Window();
  vi.stubGlobal("window", window);
  vi.stubGlobal("document", window.document);
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const { ErrorBoundary } = await import("../components/ErrorBoundary");
  const container = document.createElement("div");
  const root = createRoot(container, { onCaughtError: () => {} });
  const onError = vi.fn();
  const error = new Error("private text");
  function Broken(): never { throw error; }

  try {
    flushSync(() => root.render(createElement(ErrorBoundary, { onError, children: createElement(Broken) })));
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("The page could not load. Reload the page to try again.");
    expect(onError).toHaveBeenCalledExactlyOnceWith(error, expect.objectContaining({ componentStack: expect.any(String) }));
  } finally {
    root.unmount();
    await window.happyDOM.close();
  }
});

it("sends a bare page error, and does not throw, when an event cannot be scrubbed", async () => {
  stubPage();
  const { beforeSend } = await import("./sentry");
  const event = { type: undefined, event_id: "id", exception: { get values(): never { throw new URIError("private-plan-text"); } } };
  const sent = beforeSend(event as never, {});
  expect(sent).toMatchObject({ event_id: "id", message: "Page error" });
  expect(JSON.stringify(sent)).not.toContain("private");
});
