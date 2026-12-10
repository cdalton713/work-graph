import { EventEmitter } from "node:events";
import type { PoolClient } from "pg";
import { describe, expect, it, vi } from "vitest";
import { DatabaseError, poolSql, type Pool } from "./sql.ts";

type Answer = (text: string, client: FakeClient) => Promise<{ rows: unknown[] }>;
class FakeClient extends EventEmitter {
  queries: string[] = [];
  release = vi.fn();
  answer: Answer;
  constructor(answer: Answer) {
    super();
    this.answer = answer;
  }
  query(text: string) {
    this.queries.push(text);
    return this.answer(text, this);
  }
}

const rows = async () => ({ rows: [{ ok: 1 }] });
function pool(...connects: (FakeClient | Error)[]) {
  const connect = vi.fn(async () => {
    const next = connects.shift();
    if (!next || next instanceof Error) throw next ?? new Error("no client");
    return next as unknown as PoolClient;
  });
  return { connect, end: vi.fn(async () => {}) } satisfies Pool;
}
const timeout = () => new Error("Connection terminated due to connection timeout");

describe("connections", () => {
  it("tries a failed connection once more, as a paused database wakes", async () => {
    const client = new FakeClient(rows);
    const fake = pool(timeout(), client);
    await expect(poolSql(fake).query("SELECT 1")).resolves.toEqual([{ ok: 1 }]);
    expect(fake.connect).toHaveBeenCalledTimes(2);
    expect(client.release).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("reports the second failure with a safe code", async () => {
    const fake = pool(timeout(), Object.assign(new Error("connect ECONNREFUSED 10.0.0.1:5432"), { code: "ECONNREFUSED" }));
    const failure = await poolSql(fake).transaction(async () => 1).catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DatabaseError);
    expect(failure).toMatchObject({ message: "Database connection failed", code: "ECONNREFUSED" });
    expect(fake.connect).toHaveBeenCalledTimes(2);
  });

  it("does not wait twice for a full pool", async () => {
    const fake = pool(new Error("timeout exceeded when trying to connect"));
    await expect(poolSql(fake).query("SELECT 1")).rejects.toMatchObject({ code: "pool_timeout" });
    expect(fake.connect).toHaveBeenCalledOnce();
  });
});

describe("a connection that breaks while the client is out of the pool", () => {
  it("fails the transaction, keeps the process running and closes the client", async () => {
    let client!: FakeClient;
    client = new FakeClient(async (text) => {
      if (text === "BEGIN") {
        // The pooler drops the server connection between two queries: `pg` emits `error` on the client.
        queueMicrotask(() => client.emit("error", new Error("server conn crashed?")));
        return rows();
      }
      throw Object.assign(new Error("Client has encountered a connection error and is not queryable"), {});
    });
    const sql = poolSql(pool(client));
    const failure = await sql.transaction(async ({ query }) => {
      await new Promise((go) => setTimeout(go));
      return query("SELECT secret FROM plans WHERE id = $1", ["private"]);
    }).catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DatabaseError);
    expect(failure).toMatchObject({ message: "Database query failed" });
    expect(client.queries).toEqual(["BEGIN", "SELECT secret FROM plans WHERE id = $1"]);
    expect(client.release).toHaveBeenCalledExactlyOnceWith(true);
    expect(client.listenerCount("error")).toBe(0);
  });

  it("closes a client whose rollback failed", async () => {
    const client = new FakeClient(async (text) => {
      if (text === "BEGIN") return rows();
      throw Object.assign(new Error("private"), { code: text === "ROLLBACK" ? "08006" : "22P02" });
    });
    const failure = await poolSql(pool(client)).transaction(({ query }) => query("SELECT 1")).catch((error: unknown) => error);
    expect(failure).toMatchObject({ message: "Database query failed", code: "22P02" });
    expect(String((failure as Error).message)).not.toContain("private");
    expect(client.release).toHaveBeenCalledExactlyOnceWith(true);
  });
});
