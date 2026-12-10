import type { PoolClient, PoolConfig } from "pg";

const CONNECTION_TIMEOUT_MS = 5_000;
const STATEMENT_TIMEOUT_MS = 15_000;
const IDLE_TRANSACTION_TIMEOUT_MS = 15_000;

export type Query = <Row extends Record<string, unknown> = Record<string, unknown>>(
  text: string, params?: unknown[],
) => Promise<Row[]>;

export interface Sql {
  query: Query;
  transaction<T>(run: (tx: { query: Query }) => Promise<T>): Promise<T>;
}

export interface Database extends Sql {
  close(): Promise<void>;
}

/**
 * A failed database call. The message is fixed text, so it never holds a query or its values. `code` is the
 * SQLSTATE of Postgres, the system error code of the socket, or a pool timeout: safe to report.
 */
export class DatabaseError extends Error {
  readonly code?: string;
  constructor(message: string, cause: unknown) {
    super(message, { cause });
    this.name = "DatabaseError";
    this.code = databaseCode(cause);
  }
}

function databaseCode(error: unknown): string | undefined {
  const code = (error as { code?: unknown } | null)?.code;
  if (typeof code === "string" && /^(?:[0-9A-Z]{5}|E[A-Z0-9_]{1,30})$/.test(code)) return code;
  const message = error instanceof Error ? error.message : "";
  if (/connection timeout/i.test(message)) return "connect_timeout";
  if (/timeout exceeded when trying to connect/i.test(message)) return "pool_timeout";
  if (/Connection terminated/i.test(message)) return "connection_terminated";
  if (/server conn crashed/i.test(message)) return "server_conn_crashed";
  return undefined;
}

/** The message of a connect that failed: the database did not answer. */
export const CONNECTION_FAILED = "Database connection failed";

export function safeQuery(run: (text: string, params?: unknown[]) => Promise<{ rows: unknown[] }>): Query {
  return async <Row>(text: string, params?: unknown[]) => {
    try {
      return (await run(text, params)).rows as Row[];
    } catch (error) {
      const code = (error as { code?: unknown } | null)?.code;
      if (code === "23505") throw new DatabaseError("Database record already exists", error);
      throw new DatabaseError("Database query failed", error);
    }
  };
}

/** The part of a `pg` pool that the database uses. */
export interface Pool {
  connect(): Promise<PoolClient>;
  end(): Promise<void>;
}

/**
 * A new connection can fail once while the database wakes from a pause (the hosted database stops when it is idle).
 * A second try then reaches the awake database. A full pool fails at once: a second wait would only add load.
 */
async function checkout(pool: Pool): Promise<PoolClient> {
  for (let attempt = 1; ; attempt++) {
    try {
      return await pool.connect();
    } catch (error) {
      const failure = new DatabaseError(CONNECTION_FAILED, error);
      if (attempt >= 2 || failure.code === "pool_timeout") throw failure;
    }
  }
}

/**
 * Runs `use` with a client of its own. A connection can break while the client is out of the pool, between two
 * queries: `pg` then emits `error` on the client, and without a listener that error stops the process. A broken
 * client is closed, not given back to the pool.
 */
async function withClient<T>(pool: Pool, use: (client: PoolClient, connection: { broken: boolean }) => Promise<T>): Promise<T> {
  const client = await checkout(pool);
  const connection = { broken: false };
  const onError = () => { connection.broken = true; };
  client.on("error", onError);
  try {
    return await use(client, connection);
  } finally {
    client.off("error", onError);
    client.release(connection.broken);
  }
}

export function poolSql(pool: Pool): Database {
  return {
    query: (text, params) => withClient(pool, (client) => safeQuery((t, p) => client.query(t, p))(text, params)),
    transaction: (run) => withClient(pool, async (client, connection) => {
      const query = safeQuery((text, params) => client.query(text, params));
      try {
        await query("BEGIN");
        const result = await run({ query });
        await query("COMMIT");
        return result;
      } catch (error) {
        // A broken connection has no transaction left to roll back. A failed rollback leaves one open.
        if (!connection.broken) await query("ROLLBACK").catch(() => { connection.broken = true; });
        throw error;
      }
    }),
    close: () => pool.end(),
  };
}

export async function postgresSql(url: string, options: Pick<PoolConfig, "options"> = {}): Promise<Database> {
  try {
    const { Pool } = await import("pg");
    const pool = new Pool({
      connectionString: url, ...options,
      connectionTimeoutMillis: CONNECTION_TIMEOUT_MS,
      statement_timeout: STATEMENT_TIMEOUT_MS,
      idle_in_transaction_session_timeout: IDLE_TRANSACTION_TIMEOUT_MS,
    });
    pool.on("error", () => console.error("An idle database connection failed"));
    return poolSql(pool);
  } catch {
    throw new Error("Database setup failed");
  }
}
