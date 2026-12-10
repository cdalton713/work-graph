import type { Pool as PgPool, PoolClient, PoolConfig } from "pg";
import { reportCode } from "../../src/lib/errorReport.ts";

/**
 * One connect try. A request waits for at most two tries before its 503: the native coordinator gives the whole
 * link handshake 3 s (`cli/src/page/link.rs`), so both tries and the queries after them must fit well inside it.
 */
export const CONNECT_TRY_MS = 750;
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

// Postgres SQLSTATE classes (the first two characters) and socket error codes, each with the code that a report sends.
const sqlStateClasses: Record<string, string> = {
  "08": "connection_exception", "22": "data_exception", "23": "integrity_constraint_violation",
  "25": "invalid_transaction_state", "28": "invalid_authorization", "40": "transaction_rollback",
  "42": "syntax_error_or_access_rule_violation", "53": "insufficient_resources", "54": "program_limit_exceeded",
  "55": "object_not_in_prerequisite_state", "57": "operator_intervention", "58": "system_error", "XX": "internal_error",
};
const socketCodes = new Set(["ECONNRESET", "ECONNREFUSED", "ETIMEDOUT", "ENOTFOUND", "EAI_AGAIN", "EPIPE", "EHOSTUNREACH", "ENETUNREACH"]);
/** Codes of a database that did not answer or dropped the connection: a passing outage, not a fault of the request. */
const unavailableCodes = new Set(["connect_timeout", "connection_terminated", "server_conn_crashed", "connection_exception",
  "operator_intervention", "insufficient_resources", ...[...socketCodes].map((code) => code.toLowerCase())]);

function databaseCode(error: unknown): string | undefined {
  const code = (error as { code?: unknown } | null)?.code;
  if (typeof code === "string" && socketCodes.has(code)) return code.toLowerCase();
  if (typeof code === "string" && /^[0-9A-Z]{5}$/.test(code)) return sqlStateClasses[code.slice(0, 2)] ?? "sqlstate_other";
  const message = error instanceof Error ? error.message : "";
  if (/connection timeout/i.test(message)) return "connect_timeout";
  if (/timeout exceeded when trying to connect/i.test(message)) return "pool_timeout";
  if (/Connection terminated/i.test(message)) return "connection_terminated";
  if (/server conn crashed/i.test(message)) return "server_conn_crashed";
  return undefined;
}

/**
 * A failed database call. The message is fixed text, so it never holds a query or its values. `code` comes from a
 * fixed map (`databaseCode`): safe to report.
 */
export class DatabaseError extends Error {
  readonly code?: string;
  constructor(message: string, cause: unknown) {
    super(message, { cause });
    this.name = "DatabaseError";
    this.code = databaseCode(cause);
  }
  get [reportCode]() { return this.code; }
  /** The database did not answer, or it dropped the connection: the client can try again soon. */
  get unavailable() { return this.message === CONNECTION_FAILED || unavailableCodes.has(this.code ?? ""); }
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
export type Pool = Pick<PgPool, "connect" | "end" | "on">;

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
 * The connection error of each client out of the pool. A connection can break while the client is out of the pool,
 * between two queries: `pg` then emits `error` on the client, and without a listener that error stops the process.
 * The pool removes its own listener before `connect()` resolves, so the listener goes on at `acquire`, in the same
 * step. The error stays, because the next query fails only with "not queryable".
 */
function watchCheckouts(pool: Pool) {
  const lost = new WeakMap<PoolClient, { error?: Error; listener: (error: Error) => void }>();
  pool.on("acquire", (client) => {
    const entry: { error?: Error; listener: (error: Error) => void } = { listener: (error) => { entry.error ??= error; } };
    client.on("error", entry.listener);
    lost.set(client, entry);
  });
  pool.on("release", (_error, client) => {
    const entry = lost.get(client);
    if (entry) client.off("error", entry.listener);
    lost.delete(client);
  });
  return (client: PoolClient) => lost.get(client)?.error;
}

export function poolSql(pool: Pool): Database {
  const lostError = watchCheckouts(pool);
  /** Runs `use` with a client of its own. A broken client is closed, not given back to the pool. */
  const withClient = async <T>(use: (query: Query, broken: () => boolean, discard: () => void) => Promise<T>): Promise<T> => {
    const client = await checkout(pool);
    let discard = false;
    const query = safeQuery(async (text, params) => {
      try {
        return await client.query(text, params);
      } catch (error) {
        // The connection's own error names the cause; "not queryable" names only its effect.
        throw lostError(client) ?? error;
      }
    });
    try {
      return await use(query, () => lostError(client) !== undefined, () => { discard = true; });
    } finally {
      client.release(discard || lostError(client) !== undefined);
    }
  };
  return {
    query: (text, params) => withClient((query) => query(text, params)),
    transaction: (run) => withClient(async (query, broken, discard) => {
      try {
        await query("BEGIN");
        const result = await run({ query });
        await query("COMMIT");
        return result;
      } catch (error) {
        // A broken connection has no transaction left to roll back. A failed rollback leaves one open.
        if (!broken()) await query("ROLLBACK").catch(discard);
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
      connectionTimeoutMillis: CONNECT_TRY_MS,
      statement_timeout: STATEMENT_TIMEOUT_MS,
      idle_in_transaction_session_timeout: IDLE_TRANSACTION_TIMEOUT_MS,
    });
    pool.on("error", () => console.error("An idle database connection failed"));
    return poolSql(pool);
  } catch {
    throw new Error("Database setup failed");
  }
}
