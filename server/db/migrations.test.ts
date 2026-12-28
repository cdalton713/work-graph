import { randomUUID } from "node:crypto";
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
    expect(await sql.query("SELECT version FROM schema_migrations ORDER BY version")).toEqual([{ version: 1 }, { version: 2 }, { version: 3 }, { version: 4 }, { version: 5 }, { version: 6 }, { version: 7 }, { version: 8 }, { version: 9 }, { version: 10 }, { version: 11 }, { version: 12 }, { version: 13 }, { version: 14 }, { version: 15 }, { version: 16 }]);
    for (const table of ["users", "tenants", "linear_connections", "coordinator_tokens", "project_plans", "push_devices", "push_settings"]) {
      expect(await sql.query(`SELECT * FROM ${table}`)).toEqual([]);
    }
  });

  test("drops the usage data switch of accounts with both values, and a second run changes nothing", async () => {
    const sql = await database();
    // The schema of the release before the drop: stop at the start of migration 16.
    let runs = 0;
    await expect(migrate({ query: sql.query, transaction: (run) => {
      if (++runs > 15) throw new Error("stop at version 15");
      return sql.transaction(run);
    } })).rejects.toThrow("stop at version 15");
    const accounts = [[randomUUID(), "Ada", true], [randomUUID(), "Grace", false]] as const;
    for (const [id, name, on] of accounts) {
      await sql.query("INSERT INTO users (id, linear_user_id, linear_org_id, email, name) VALUES ($1, $2, 'org', $3, $2)", [id, name, name + "@example.com"]);
      await sql.query("INSERT INTO tenants (id, owner_user_id, human, send_usage_data) VALUES ($1, $1, $2, $3)", [id, name, on]);
    }
    const read = () => sql.query<Record<string, unknown>>("SELECT * FROM tenants ORDER BY human");
    const before = await read();
    expect(before.map((row) => row.send_usage_data)).toEqual([true, false]);
    await migrate(sql);
    const after = await read();
    expect(after).toEqual(before.map(({ send_usage_data: _, ...row }) => row));
    const versions = () => sql.query("SELECT version, applied_at FROM schema_migrations ORDER BY version");
    const applied = await versions();
    expect(applied).toHaveLength(16);
    await migrate(sql);
    expect(await read()).toEqual(after);
    expect(await versions()).toEqual(applied);
  });

  test("refuses each version later than its own", async () => {
    const sql = await database();
    expect(await migrate(sql)).toBe(16);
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
    expect(timeouts).toHaveLength(17);
    for (const timeout of timeouts) expect(timeout).toEqual([{ statement_timeout: "0" }]);
    expect(await sql.query("SHOW statement_timeout")).toEqual(original);
  });
});
