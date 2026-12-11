import { PGlite } from "@electric-sql/pglite";
import { safeQuery, type Database, type Query } from "../db/sql.ts";

let template: Promise<PGlite> | undefined;

/**
 * Boot the one empty PGlite of this module (one per test file). A boot takes about 0.4 s, and much longer on a busy
 * machine, so a test hook calls this first: each database is then a clone (about 0.08 s).
 */
export function pgliteTemplate(): Promise<PGlite> {
  template ??= PGlite.create();
  return template;
}

export async function pgliteSql(): Promise<Database> {
  const db = await (await pgliteTemplate()).clone();
  function query(client: Pick<PGlite, "query">): Query {
    return safeQuery((text, params) => client.query(text, params));
  }
  return {
    query: query(db),
    transaction: (run) => db.transaction((tx) => run({ query: query(tx) })),
    close: () => db.close(),
  };
}
