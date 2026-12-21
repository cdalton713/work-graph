import { createHash } from "node:crypto";
import type { Pool as PgPool, PoolClient, PoolConfig } from "pg";
import { reportCode } from "../../src/lib/errorReport.ts";

/**
 * The time to open a connection. A paused hosted database wakes in about 1 s. A request makes one try: the native
 * coordinator gives the link handshake 10 s (`cli/src/page/link.rs`), so a 503 after this time leaves it room for
 * its own try after `Retry-After`.
 */
export const CONNECT_TIMEOUT_MS = 3_000;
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

// SQLSTATEs that a report sends as they are: the outage and failure codes that a diagnosis needs to tell apart.
const sqlStates = new Set([
  "08000", "08001", "08003", "08004", "08006", "08P01", "57P01", "57P02", "57P03", "57014", "53000", "53100", "53200",
  "53300", "53400", "40001", "40P01", "23502", "23503", "23505", "23514", "22P02", "25P02", "28000", "28P01", "3D000",
  "42501", "42P01", "42703", "42883", "55P03", "XX000",
]);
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
  "operator_intervention", "insufficient_resources", "57P01", "57P02", "57P03", "53300",
  ...[...socketCodes].map((code) => code.toLowerCase())]);
const unavailable = (code: string) => unavailableCodes.has(code) || code.startsWith("08");

function databaseCode(error: unknown): string | undefined {
  const code = (error as { code?: unknown } | null)?.code;
  if (typeof code === "string" && socketCodes.has(code)) return code.toLowerCase();
  if (typeof code === "string" && sqlStates.has(code)) return code;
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
  get unavailable() { return this.message === CONNECTION_FAILED || unavailable(this.code ?? ""); }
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

/** One try: a caller with a deadline gets the 503 in time, and the client tries again after `Retry-After`. */
async function checkout(pool: Pool): Promise<PoolClient> {
  try {
    return await pool.connect();
  } catch (error) {
    throw new DatabaseError(CONNECTION_FAILED, error);
  }
}

/**
 * Did a query error end the connection? Postgres ends it after a FATAL or PANIC error (`57P01` when an administrator
 * stops the server), and a socket error ends it too. An error without a SQLSTATE is the driver's: the connection is
 * then not trusted either.
 */
function endsConnection(error: unknown): boolean {
  const { severity, code } = (error ?? {}) as { severity?: unknown; code?: unknown };
  if (severity === "FATAL" || severity === "PANIC") return true;
  return typeof code !== "string" || !/^[0-9A-Z]{5}$/.test(code) || code.startsWith("08") || /^57P0[1-3]$/.test(code);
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
    let discard = false, ended = false;
    // A query runs once: after it was sent, a failure is the caller's to handle, never a reason to send it again.
    const query = safeQuery(async (text, params) => {
      try {
        return await client.query(text, params);
      } catch (error) {
        if (endsConnection(error)) ended = true;
        // The server's error (with its SQLSTATE) is the cause. A driver error such as "not queryable" names only an
        // effect: the connection's own error, when there was one, names the cause.
        const sqlState = typeof (error as { code?: unknown })?.code === "string" && /^[0-9A-Z]{5}$/.test((error as { code: string }).code);
        throw sqlState ? error : lostError(client) ?? error;
      }
    });
    const broken = () => ended || lostError(client) !== undefined;
    try {
      return await use(query, broken, () => { discard = true; });
    } finally {
      // A client whose connection ended is destroyed, not given back to the pool.
      client.release(discard || broken());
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

/** Options that choose where the tables are: a schema, or the endpoint behind a shared host. */
const placeOption = /(?:^|\s|-|-c)(search[_-]path|endpoint)=(\S+)/g;

/** Names a database, without credentials, from the place that `pg` connects to. It opens no connection. */
export async function databaseId(url: string): Promise<string> {
  try {
    const { Client } = await import("pg");
    const client = new Client({ connectionString: url });
    const { options } = (client as unknown as { connectionParameters: { options?: string } }).connectionParameters;
    const place = [...(options ?? "").matchAll(placeOption)].map(([, name, value]) => [name.replace("-", "_"), value]).sort();
    return createHash("sha256").update(JSON.stringify([client.host.toLowerCase(), client.port, client.database, place])).digest("hex").slice(0, 16);
  } catch {
    throw new Error("Database setup failed");
  }
}

export async function postgresSql(url: string, options: Pick<PoolConfig, "options"> = {}): Promise<Database> {
  try {
    const { Pool } = await import("pg");
    const pool = new Pool({
      connectionString: url, ...options,
      connectionTimeoutMillis: CONNECT_TIMEOUT_MS,
      statement_timeout: STATEMENT_TIMEOUT_MS,
      idle_in_transaction_session_timeout: IDLE_TRANSACTION_TIMEOUT_MS,
    });
    pool.on("error", () => console.error("An idle database connection failed"));
    return poolSql(pool);
  } catch {
    throw new Error("Database setup failed");
  }
}
