import { describe, expect, it, vi } from "vitest";
import { resolve } from "node:path";
import { scrubEvent, startSentry } from "./sentry.ts";

/** The folder of this server's source, as the stack of this test shows it. */
const root = resolve(import.meta.dirname, "..");

it("omits request credentials, bodies and copies in SDK context and exception text", () => {
  const secret = "private-test-value";
  const event = scrubEvent({
    type: undefined, event_id: "id",
    request: {
      headers: { Authorization: secret, Cookie: secret, "Set-Cookie": secret },
      url: "/api?token=" + secret, query_string: "key=" + secret, data: secret,
    },
    breadcrumbs: [{ message: secret }], extra: { plan: secret },
    exception: { values: [{ type: "TypeError", value: secret, stacktrace: {
      frames: [{ filename: `${root}/server/app.ts`, lineno: 23, vars: { key: secret } }],
    } }] },
  });
  expect(JSON.stringify(event)).not.toContain(secret);
  expect(event.exception?.values?.[0]).toMatchObject({
    type: "TypeError", stacktrace: { frames: [{ filename: "app.ts", lineno: 23 }] },
  });
});

it("sends the event with an unreadable stack file redacted, through the real SDK, and no event of the SDK's own", async () => {
  const sdk = await vi.importActual<typeof import("@sentry/node")>("@sentry/node");
  const { sentryOptions } = await import("./sentry.ts");
  const sent: string[] = [];
  sdk.init({ ...sentryOptions({ WG_SENTRY_DSN: "https://key@sentry.test/1", WG_VERSION: "build" }),
    transport: (options) => sdk.createTransport(options, async (request) => {
      sent.push(typeof request.body === "string" ? request.body : new TextDecoder().decode(request.body));
      return { statusCode: 200 };
    }) });
  try {
    const error = new Error("x");
    // A malformed `file:` address: `fileURLToPath` throws on it.
    error.stack = `Error: x\n    at SyntheticPrivateFunction (file:/tmp/SyntheticPrivateFilename%ZZ.ts:1:1)\n    at f (${root}/server/app.ts:2:3)`;
    sdk.captureException(error, { tags: { route: "/api/link", method: "GET" } });
    await sdk.flush(2000);
    expect(sent).toHaveLength(1);
    expect(sent[0]).not.toMatch(/SyntheticPrivate|\/Users\/|\/home\//);
    const event = JSON.parse(sent[0].split("\n")[2]);
    expect(event.tags).toMatchObject({ route: "/api/link", method: "GET" });
    expect(event.exception.values[0].stacktrace.frames.map((f: { filename: string }) => f.filename)).toEqual(["app.ts", "<source>"]);
  } finally {
    await sdk.close();
  }
});

it("starts the SDK only with a DSN and sends the startup event once", async () => {
  const sdk = { init: vi.fn(), captureMessage: vi.fn(), captureException: vi.fn(), flush: vi.fn() };
  const load = vi.fn(() => sdk);
  vi.doMock("@sentry/node", load);
  const previous = process.listeners("unhandledRejection");
  try {
    const env = { WG_SENTRY_TEST_EVENT: "1", WG_VERSION: "build" };
    await startSentry(env);
    expect(load).not.toHaveBeenCalled();
    const enabled = { ...env, WG_SENTRY_DSN: "server" };
    await startSentry(enabled);
    await startSentry(enabled);
    expect(sdk.init).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      dsn: "server", environment: "production", release: "build", sendDefaultPii: false, beforeSend: scrubEvent,
      registerEsmLoaderHooks: false,
    }));
    expect(sdk.captureMessage).toHaveBeenCalledExactlyOnceWith("work-graph sentry test", "info");
    expect(sdk.flush).toHaveBeenCalledOnce();
    const handler = process.listeners("unhandledRejection").find(listener => !previous.includes(listener));
    const rejection = new Error("private");
    expect(handler).toBeDefined();
    const stderr = vi.spyOn(console, "error").mockImplementation(() => {});
    const exit = vi.spyOn(process, "exit").mockImplementation(() => { throw new Error("process exit"); });
    sdk.flush.mockClear();
    await expect(handler!(rejection, Promise.resolve())).rejects.toThrow("process exit");
    expect(sdk.flush).toHaveBeenCalledExactlyOnceWith(2000);
    expect(stderr).toHaveBeenCalledExactlyOnceWith(rejection);
    expect(exit).toHaveBeenCalledExactlyOnceWith(1);
    expect(sdk.captureException).toHaveBeenCalledExactlyOnceWith(rejection);
  } finally {
    for (const listener of process.listeners("unhandledRejection")) {
      if (!previous.includes(listener)) process.off("unhandledRejection", listener);
    }
    vi.restoreAllMocks();
    vi.doUnmock("@sentry/node");
  }
});

it.each([
  [`${root}/server/db/tenants.ts`, "tenants.ts"],
  [`${root}/api/index.js`, "index.js"],
  [`file://${root}/server/app.ts`, "app.ts"],
  [`${root}/server/../private/index.js`, "<source>"],
  [`${root}/src/index.js`, "<source>"],
  [`${root}/server/data.json`, "<source>"],
  [`${root}/server/app.js?token=private`, "<source>"],
  // A file name with the form of a server file, but not one of the server's files.
  [`${root}/server/PrivatePlanText.ts`, "<source>"],
  // A dependency's own `server/` folder, also with a name of a server file.
  [`${root}/node_modules/lib/server/PrivatePlanText.ts`, "<source>"],
  [`${root}/node_modules/lib/server/app.ts`, "<source>"],
  // A path that ends like a server file, but outside the server's source folder.
  ["/elsewhere/server/app.ts", "<source>"],
  // A name with the form of a Node module that is not on the list of Node's modules.
  ["node:internal/privateplantext", "<source>"],
])("names a stack file only when it is a source file of the server: %s", (filename, expected) => {
  const event = scrubEvent({ type: undefined, exception: { values: [{ stacktrace: { frames: [{ filename, function: "PrivatePlanText" }] } }] } });
  const frame = event.exception?.values?.[0].stacktrace?.frames?.[0];
  expect(frame?.filename).toBe(expected);
  if (expected === "<source>") expect(frame).not.toHaveProperty("function");
  if (expected === "<source>") expect(JSON.stringify(event)).not.toMatch(/privateplantext/i);
});

it("names a module of Node from its list, with no function name", () => {
  const event = scrubEvent({ type: undefined, exception: { values: [{ stacktrace: { frames: [
    { filename: "node:internal/process/task_queues", function: "PrivatePlanText", lineno: 104 }] } }] } });
  expect(event.exception?.values?.[0].stacktrace?.frames).toEqual([{ filename: "node:internal/process/task_queues", lineno: 104 }]);
});

it("lists each source file of the server, so that a report names only these", async () => {
  const { readdirSync } = await import("node:fs");
  const { SOURCE_FILES } = await import("./source-files.ts");
  const files = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? (entry.name === "testing" ? [] : files(`${dir}/${entry.name}`))
      : /\.ts$/.test(entry.name) && !/\.test\.ts$/.test(entry.name) ? [`${dir}/${entry.name}`] : []);
  expect([...SOURCE_FILES].sort()).toEqual([...files("server"), ...files("api")].sort());
});

describe("diagnostic fields of a server error", () => {
  const secret = "PrivatePlanText";
  const frames = [
    { filename: "node:internal/process/task_queues", function: "process.processTicksAndRejections", lineno: 104, colno: 5 },
    { filename: `${root}/server/db/sql.ts`, function: "Object.transaction", lineno: 45, colno: 24, vars: { secret } },
    { filename: `${root}/server/db/sql.ts`, function: `${secret} (eval)?`, lineno: 45, colno: 65 },
    // A dependency, or code that names a function from data: its name has the form of code, but no file of this code.
    { filename: `${root}/node_modules/lib/index.js`, function: `Object.${secret}`, lineno: 1, colno: 1 },
  ];
  const report = (error: unknown, tags: Record<string, string> = {}, type = "Error") => scrubEvent({
    type: undefined, tags: { route: "/api/link", method: "GET", user: secret, ...tags },
    exception: { values: [{ type, value: error instanceof Error ? error.message : String(error), stacktrace: { frames } }] },
  }, { originalException: error });

  it("keeps the class, the fixed message, a mapped code, the route and the stack of this code", async () => {
    const { DatabaseError } = await import("./db/sql.ts");
    const database = report(new DatabaseError("Database connection failed",
      Object.assign(new Error(`connect ETIMEDOUT ${secret}`), { code: "ETIMEDOUT" })));
    expect(JSON.stringify(database)).not.toContain(secret);
    expect(database.tags).toEqual({ route: "/api/link", method: "GET", code: "etimedout" });
    expect(database.exception?.values?.[0]).toEqual({
      type: "DatabaseError", value: "Database connection failed (code etimedout)", stacktrace: { frames: [
        { filename: "node:internal/process/task_queues", lineno: 104, colno: 5 },
        { filename: "sql.ts", function: "Object.transaction", lineno: 45, colno: 24 },
        { filename: "sql.ts", lineno: 45, colno: 65 },
        { filename: "<source>", lineno: 1, colno: 1 },
      ] },
    });
  });

  it("sends no private value that has the form of an allowed field", async () => {
    const { LinearError } = await import("./linear.ts");
    const { DatabaseError } = await import("./db/sql.ts");
    const cases: [unknown, Record<string, string>?, string?][] = [
      // An engine message whose free part is data.
      [new TypeError(`${secret} is not a function`)],
      // A code property with the form of a code.
      [Object.assign(new Error("x"), { code: "TOKEN123abc" + secret })],
      [Object.assign(new DatabaseError("Database query failed", new Error("x")), { message: `Database ${secret}` })],
      // An uppercase code from Linear that is not one of Linear's codes.
      [new LinearError(`Linear: ${secret}`, 502, undefined)],
      // A name that a script set, and a type from the SDK.
      [Object.assign(new Error("x"), { name: secret }), {}, secret],
      // Route and method tags that this code did not set.
      [new Error("x"), { route: secret + " x", method: secret }],
      // A thrown object that is not an Error.
      [{ code: secret, message: secret }],
    ];
    for (const [error, tags, type] of cases) {
      const event = report(error, tags, type);
      expect(JSON.stringify(event)).not.toContain(secret);
    }
    const linear = await import("./linear.ts");
    expect(new linear.LinearError("Linear", 502, "INPUT_ERROR")).toMatchObject({ code: "INPUT_ERROR" });
  });

  it("keeps the fixed template of an engine message", () => {
    const engine = report(new TypeError(`Cannot read properties of undefined (reading '${secret}')`));
    expect(engine.exception?.values?.[0]).toMatchObject({ type: "TypeError", value: "Cannot read properties of undefined (reading '…')" });
    expect(report(new Error(secret)).exception?.values?.[0].value).toBe("Server error");
  });
});

it("captures server errors once and skips expected client errors", async () => {
  const captureException = vi.fn();
  vi.doMock("./sentry.ts", async (original) => ({ ...await original<typeof import("./sentry.ts")>(), sentry: { captureException } }));
  try {
    const { createApp } = await import("./app.ts");
    const { LinearError } = await import("./linear.ts");
    const { DatabaseError } = await import("./db/sql.ts");
    const failure = new Error("service failure");
    const offline = new DatabaseError("Database connection failed", Object.assign(new Error("timeout"), { code: "ETIMEDOUT" }));
    const ready = vi.fn().mockRejectedValueOnce(failure).mockRejectedValueOnce(offline).mockRejectedValueOnce(new LinearError("missing", 404));
    const page = createApp({ port: 4747, tailnet: null, hosted: null }, {
      dist: ".", team: "", serviceReady: ready, watchMs: 0,
    });
    // The startup check is a middleware: the report names the route that would answer, not the middleware (`/*`).
    expect((await page.request("/api/projects/p1/graph")).status).toBe(500);
    expect(captureException).toHaveBeenCalledExactlyOnceWith(failure, { tags: { route: "/api/projects/:id/graph", method: "GET" } });
    // A database that does not answer is a passing outage: the client tries again.
    const unavailable = await page.request("/api/config");
    expect(unavailable.status).toBe(503);
    expect(unavailable.headers.get("Retry-After")).toBe("1");
    expect(captureException).toHaveBeenLastCalledWith(offline, expect.anything());
    expect((await page.request("/api/config")).status).toBe(404);
    expect(captureException).toHaveBeenCalledTimes(2);
  } finally {
    vi.doUnmock("./sentry.ts");
    vi.resetModules();
  }
});

it("answers at once and sends the reports of a Vercel request in waitUntil", async () => {
  const pending = new Promise<boolean>(() => {});
  const flush = vi.fn(() => pending);
  const jobs: Promise<void>[] = [];
  const context = Symbol.for("@vercel/request-context");
  const global = globalThis as unknown as Record<symbol, unknown>;
  global[context] = { get: () => ({ waitUntil: (job: Promise<void>) => jobs.push(job) }) };
  vi.doMock("./sentry.ts", async (original) => ({ ...await original<typeof import("./sentry.ts")>(), sentry: { flush } }));
  try {
    const { createVercelApp } = await import("./vercel.ts");
    const { entry } = createVercelApp({
      WG_HOSTED: "localhost", WG_CONFIG_JSON: JSON.stringify({ workspaces: [{ id: "work", team: "WG" }] }),
    });
    if (!("fetch" in entry)) throw new Error("Expected the read-only fetch entry");
    // Sentry never answers here; the page still gets its answer.
    const response = await entry.fetch(new Request("https://localhost/api/config", { headers: { host: "localhost" } }));
    expect(response.status).toBe(200);
    expect(flush).toHaveBeenCalledExactlyOnceWith(2000);
    expect(jobs).toHaveLength(1);
  } finally {
    delete global[context];
    vi.doUnmock("./sentry.ts");
    vi.resetModules();
  }
});

it.each([
  ["release-tag", "123456789abcdef", "release-tag"],
  [undefined, "123456789abcdef", "1234567"],
  [undefined, undefined, "dev"],
])("uses release %s and Vercel commit %s consistently", async (version, commit, expected) => {
  vi.resetModules();
  vi.stubEnv("WG_VERSION", version);
  vi.stubEnv("VERCEL_GIT_COMMIT_SHA", commit);
  vi.stubEnv("SENTRY_AUTH_TOKEN", "build-token");
  vi.stubEnv("SENTRY_ORG", "test-org");
  vi.stubEnv("SENTRY_PROJECT_BROWSER", "browser");
  const upload = vi.fn(() => []);
  const init = vi.fn();
  vi.doMock("@sentry/vite-plugin", () => ({ sentryVitePlugin: upload }));
  vi.doMock("@sentry/node", () => ({ init, flush: vi.fn(async () => true) }));
  const previous = process.listeners("unhandledRejection");
  try {
    const { default: configureBuild } = await import("../vite.config.ts");
    configureBuild({ command: "build", mode: "production" });
    if (expected === "dev") expect(upload).not.toHaveBeenCalled();
    else expect(upload).toHaveBeenCalledWith(expect.objectContaining({ release: expect.objectContaining({ name: expected }) }));

    const env = {
      WG_VERSION: version, VERCEL_GIT_COMMIT_SHA: commit, WG_SENTRY_DSN: "server", WG_SENTRY_BROWSER_DSN: "browser",
      WG_HOSTED: "localhost", WG_CONFIG_JSON: JSON.stringify({ workspaces: [{ id: "work", team: "WG" }] }),
    };
    const { startSentry } = await import("./sentry.ts");
    await startSentry(env);
    expect(init).toHaveBeenCalledWith(expect.objectContaining({ release: expected }));
    const { createVercelApp } = await import("./vercel.ts");
    const { app } = createVercelApp(env);
    const response = await app.request("/api/config", { headers: { host: "localhost" } });
    expect(await response.json()).toMatchObject({ version: expected, sentry: { release: expected } });
  } finally {
    for (const listener of process.listeners("unhandledRejection")) {
      if (!previous.includes(listener)) process.off("unhandledRejection", listener);
    }
    vi.unstubAllEnvs();
    vi.doUnmock("@sentry/vite-plugin");
    vi.doUnmock("@sentry/node");
    vi.resetModules();
  }
});
