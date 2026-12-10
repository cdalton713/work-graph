import { EventEmitter } from "node:events";
import { Pool as PgPool } from "pg";
import { afterEach, describe, expect, it } from "vitest";
import { createServer, type Server, type Socket } from "node:net";
import { DatabaseError, poolSql, postgresSql } from "./sql.ts";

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
  const pool = new PgPool({ Client: FakeClient as never, idleTimeoutMillis: 0, connectionTimeoutMillis: 200 });
  pool.on("release", (error, client) => { (client as unknown as FakeClient).released.push(error); });
  return pool;
}

afterEach(() => {
  FakeClient.connects = [];
  FakeClient.answer = ok;
  FakeClient.made = [];
});

describe("connections", () => {
  it("makes one connect try, so that a caller with a deadline gets its answer in time", async () => {
    FakeClient.connects = ["hang", null];
    const failure = await poolSql(fakePool()).query("SELECT 1").catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DatabaseError);
    expect(failure).toMatchObject({ message: "Database connection failed", code: "connect_timeout", unavailable: true });
    expect(FakeClient.made).toHaveLength(1);
  });

  it("reports a refused connection with a code from the fixed map", async () => {
    FakeClient.connects = [Object.assign(new Error("connect ECONNREFUSED 10.0.0.1:5432"), { code: "ECONNREFUSED" })];
    const failure = await poolSql(fakePool()).transaction(async () => 1).catch((error: unknown) => error);
    expect(failure).toMatchObject({ message: "Database connection failed", code: "econnrefused", unavailable: true });
  });

  it.each([
    // Outage codes stay apart: an administrator's shutdown, a cancelled statement, too many connections.
    [{ code: "57P01" }, "57P01"],
    [{ code: "57014" }, "57014"],
    [{ code: "53300" }, "53300"],
    [{ code: "08006" }, "08006"],
    [{ code: "57P04" }, "operator_intervention"],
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
    expect(failure).toMatchObject({ message: "Database query failed", code: "22P02" });
    expect(FakeClient.made[0].released).toEqual([true]);
  });
});

/**
 * A loopback Postgres that speaks just enough of the protocol: each connection signs in, answers a query with no
 * rows, and answers a query that names FATAL with a FATAL 57P01 error, then closes the socket a little later.
 */
async function loopbackPostgres() {
  const sockets: Socket[] = [];
  const message = (type: string, body: Buffer) => {
    const head = Buffer.alloc(5);
    head.write(type, 0);
    head.writeInt32BE(body.length + 4, 1);
    return Buffer.concat([head, body]);
  };
  const int32 = (value: number) => { const b = Buffer.alloc(4); b.writeInt32BE(value); return b; };
  const ready = message("Z", Buffer.from("I"));
  const server: Server = createServer((socket) => {
    sockets.push(socket);
    let started = false;
    let pending = Buffer.alloc(0);
    socket.on("data", (chunk) => {
      pending = Buffer.concat([pending, chunk]);
      for (;;) {
        if (!started) {
          if (pending.length < 4 || pending.length < pending.readInt32BE(0)) return;
          pending = pending.subarray(pending.readInt32BE(0));
          started = true;
          socket.write(Buffer.concat([message("R", int32(0)), ready]));
          continue;
        }
        if (pending.length < 5 || pending.length < 1 + pending.readInt32BE(1)) return;
        const type = String.fromCharCode(pending[0]);
        const text = pending.subarray(5, 1 + pending.readInt32BE(1)).toString();
        pending = pending.subarray(1 + pending.readInt32BE(1));
        if (type === "X") return void socket.end();
        if (type !== "Q") continue;
        if (text.includes("FATAL")) {
          const field = (key: string, value: string) => Buffer.from(`${key}${value}\0`);
          socket.write(message("E", Buffer.concat([field("S", "FATAL"), field("V", "FATAL"), field("C", "57P01"),
            field("M", "terminating connection due to administrator command"), Buffer.from([0])])));
          setTimeout(() => socket.destroy(), 50);
        } else {
          socket.write(Buffer.concat([message("C", Buffer.from("SELECT 0\0")), ready]));
        }
      }
    });
    socket.on("error", () => {});
  });
  server.listen(0, "127.0.0.1");
  await new Promise((ok) => server.once("listening", ok));
  const { port } = server.address() as { port: number };
  return { url: `postgres://user@127.0.0.1:${port}/db`, connections: () => sockets.length,
    close: () => { sockets.forEach((socket) => socket.destroy()); server.close(); } };
}

describe("a query error that ends the connection", () => {
  it("destroys the client at once, keeps the server's error, and does not send the query again", async () => {
    const postgres = await loopbackPostgres();
    const sql = await postgresSql(postgres.url);
    try {
      await sql.query("SELECT 1");
      expect(postgres.connections()).toBe(1);
      const failure = await sql.query("SELECT FATAL").catch((error: unknown) => error);
      expect(failure).toMatchObject({ message: "Database query failed", code: "57P01", unavailable: true });
      expect((failure as Error).cause).toMatchObject({ code: "57P01", severity: "FATAL" });
      // The next query opens a new connection; it does not get the dying one back from the pool.
      await expect(sql.query("SELECT 2")).resolves.toEqual([]);
      expect(postgres.connections()).toBe(2);
    } finally {
      await sql.close();
      postgres.close();
    }
  });
});
