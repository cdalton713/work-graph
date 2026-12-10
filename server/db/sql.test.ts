import { EventEmitter } from "node:events";
import { Pool as PgPool } from "pg";
import { afterEach, describe, expect, it } from "vitest";
import { CONNECT_TRY_MS, DatabaseError, poolSql } from "./sql.ts";

type Answer = (text: string, client: FakeClient) => Promise<{ rows: unknown[] }>;
const ok: Answer = async () => ({ rows: [{ ok: 1 }] });

/** A `pg` client for the real `pg-pool`: it connects as the script says and answers each query with `answer`. */
class FakeClient extends EventEmitter {
  /** Each connect in turn: an error, null for success, or "hang" for a database that does not answer. */
  static connects: (Error | null | "hang")[] = [];
  static answer: Answer = ok;
  static made: FakeClient[] = [];
  queries: string[] = [];
  released: unknown[] = [];
  ended = false;
  _queryable = true;
  _ending = false;
  constructor() {
    super();
    FakeClient.made.push(this);
  }
  private pending?: (error?: Error) => void;
  connect(done: (error?: Error) => void) {
    const next = FakeClient.connects.shift() ?? null;
    if (next === "hang") this.pending = done;
    else setImmediate(() => done(next ?? undefined));
  }
  isConnected() { return false; }
  query(text: string) {
    this.queries.push(text);
    return FakeClient.answer(text, this);
  }
  end(done?: () => void) {
    // The pool ends a client whose connect took too long; the connect then fails.
    this.pending?.(new Error("Connection terminated"));
    this.pending = undefined;
    this.ended = true;
    this._queryable = false;
    done?.();
    return Promise.resolve();
  }
  ref() {}
  unref() {}
}

function fakePool() {
  const pool = new PgPool({ Client: FakeClient as never, idleTimeoutMillis: 0, connectionTimeoutMillis: CONNECT_TRY_MS });
  pool.on("release", (error, client) => { (client as unknown as FakeClient).released.push(error); });
  return pool;
}
const timeout = () => new Error("Connection terminated due to connection timeout");

afterEach(() => {
  FakeClient.connects = [];
  FakeClient.answer = ok;
  FakeClient.made = [];
});

describe("connections", () => {
  it("tries a failed connection once more, as a paused database wakes", async () => {
    FakeClient.connects = [timeout(), null];
    await expect(poolSql(fakePool()).query("SELECT 1")).resolves.toEqual([{ ok: 1 }]);
    expect(FakeClient.made).toHaveLength(2);
  });

  it("reports the second failure with a code from the fixed map", async () => {
    FakeClient.connects = [timeout(), Object.assign(new Error("connect ECONNREFUSED 10.0.0.1:5432"), { code: "ECONNREFUSED" })];
    const failure = await poolSql(fakePool()).transaction(async () => 1).catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DatabaseError);
    expect(failure).toMatchObject({ message: "Database connection failed", code: "econnrefused", unavailable: true });
  });

  it("gives up on a database that does not answer well inside the 3 s handshake of the native coordinator", async () => {
    FakeClient.connects = ["hang", "hang"];
    const start = performance.now();
    const failure = await poolSql(fakePool()).query("SELECT 1").catch((error: unknown) => error);
    const elapsed = performance.now() - start;
    expect(failure).toMatchObject({ message: "Database connection failed", code: "connect_timeout", unavailable: true });
    expect(FakeClient.made).toHaveLength(2);
    expect(elapsed).toBeGreaterThanOrEqual(2 * CONNECT_TRY_MS - 50);
    expect(elapsed).toBeLessThan(2_000);
  });

  it.each([
    [{ code: "57P01" }, "operator_intervention"],
    [{ code: "A1B2C" }, "sqlstate_other"],
    [{ code: "private-token-value" }, undefined],
    [{ code: "EPRIVATE" }, undefined],
  ])("maps the driver code %o to %s", (cause, code) => {
    expect(new DatabaseError("Database query failed", Object.assign(new Error("x"), cause)).code).toBe(code);
  });
});

describe("a connection that breaks while the client is out of the pool", () => {
  it("keeps the process running when the error comes in the same step as the checkout", async () => {
    const pool = fakePool();
    const sql = poolSql(pool);
    await sql.query("SELECT 1");
    const [client] = FakeClient.made;
    // The pooler drops the server connection just as the idle client leaves the pool: before any `await` of ours.
    pool.once("acquire", () => process.nextTick(() => client.emit("error", new Error("server conn crashed?"))));
    FakeClient.answer = async (_text, current) => {
      if (current.listenerCount("error") === 0) throw new Error("no listener");
      await new Promise((go) => setTimeout(go));
      throw new Error("Client has encountered a connection error and is not queryable");
    };
    const failure = await sql.query("SELECT 2").catch((error: unknown) => error);
    // The report names the cause, not the effect ("not queryable").
    expect(failure).toMatchObject({ message: "Database query failed", code: "server_conn_crashed" });
    expect((failure as Error).cause).toMatchObject({ message: "server conn crashed?" });
    expect(client.released.at(-1)).toBe(true);
  });

  it("fails the transaction, closes the client, and removes its listener", async () => {
    const pool = fakePool();
    FakeClient.answer = async (text, client) => {
      if (text === "BEGIN") {
        queueMicrotask(() => client.emit("error", new Error("server conn crashed?")));
        return ok(text, client);
      }
      throw new Error("Client has encountered a connection error and is not queryable");
    };
    const failure = await poolSql(pool).transaction(async ({ query }) => {
      await new Promise((go) => setTimeout(go));
      return query("SELECT secret FROM plans WHERE id = $1", ["private"]);
    }).catch((error: unknown) => error);
    const [client] = FakeClient.made;
    expect(failure).toMatchObject({ message: "Database query failed", code: "server_conn_crashed" });
    expect(client.queries).toEqual(["BEGIN", "SELECT secret FROM plans WHERE id = $1"]);
    expect(client.released).toEqual([true]);
    // Only the pool's own idle listener stays.
    expect(client.listenerCount("error")).toBe(1);
  });

  it("closes a client whose rollback failed", async () => {
    FakeClient.answer = async (text, client) => {
      if (text === "BEGIN") return ok(text, client);
      throw Object.assign(new Error("private"), { code: text === "ROLLBACK" ? "08006" : "22P02" });
    };
    const failure = await poolSql(fakePool()).transaction(({ query }) => query("SELECT 1")).catch((error: unknown) => error);
    expect(failure).toMatchObject({ message: "Database query failed", code: "data_exception" });
    expect(FakeClient.made[0].released).toEqual([true]);
  });
});
