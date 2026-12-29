import { afterEach, expect, test } from "vitest";
import { databaseSuites } from "../testing/sql.ts";
import { migrate } from "./migrations.ts";

databaseSuites((open) => {
  const databases: Awaited<ReturnType<typeof open>>[] = [];
  async function database() {
    const sql = await open();
    databases.push(sql);
    return sql;
  }

  afterEach(async () => {
    await Promise.all(databases.splice(0).map((sql) => sql.close()));
  });

  test("applies migrations once, including on concurrent starts", async () => {
    const sql = await database();
    await Promise.all([migrate(sql), migrate(sql)]);
    await migrate(sql);
    expect(await sql.query("SELECT version FROM schema_migrations ORDER BY version")).toEqual([{ version: 1 }, { version: 2 }, { version: 3 }, { version: 4 }, { version: 5 }, { version: 6 }, { version: 7 }, { version: 8 }, { version: 9 }, { version: 10 }, { version: 11 }, { version: 12 }, { version: 13 }, { version: 14 }, { version: 15 }]);
    for (const table of ["users", "tenants", "linear_connections", "coordinator_tokens", "project_plans", "push_devices", "push_settings"]) {
      expect(await sql.query(`SELECT * FROM ${table}`)).toEqual([]);
    }
  });

  test("accepts the schema of the next release without a change, and refuses each later one", async () => {
    const sql = await database();
    expect(await migrate(sql)).toBe(15);
    await sql.query("ALTER TABLE tenants DROP COLUMN send_usage_data");
    await sql.query("INSERT INTO schema_migrations (version) VALUES (16)");
    const versions = () => sql.query("SELECT version, applied_at FROM schema_migrations ORDER BY version");
    const before = await versions();
    expect(await migrate(sql)).toBe(16);
    expect(await versions()).toEqual(before);
    for (const version of [17, 999]) {
      await sql.query("INSERT INTO schema_migrations (version) VALUES ($1)", [version]);
      await expect(migrate(sql)).rejects.toThrow("Database schema is newer than this server");
      await sql.query("DELETE FROM schema_migrations WHERE version = $1", [version]);
    }
  });

  test("disables the statement timeout only during migrations", async () => {
    const sql = await database();
    const original = await sql.query("SHOW statement_timeout");
    const timeouts: unknown[] = [];
    await migrate({
      query: sql.query,
      transaction: (run) => sql.transaction(async ({ query }) => {
        await query("SET LOCAL statement_timeout = 1000");
        return run({ query: async (statement, params) => {
          if (statement.startsWith("SELECT pg_advisory_xact_lock")) {
            timeouts.push(await query("SHOW statement_timeout"));
          }
          return query(statement, params);
        } });
      }),
    });
    expect(timeouts).toHaveLength(16);
    for (const timeout of timeouts) expect(timeout).toEqual([{ statement_timeout: "0" }]);
    expect(await sql.query("SHOW statement_timeout")).toEqual(original);
  });
});
