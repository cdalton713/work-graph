import { randomUUID } from "node:crypto";
import type { Sql } from "./sql.ts";

/** A live view of an admin (server/admin.ts): the signed-in session `session` of `admin` reads `target`. */
export interface ViewGrant { id: string; admin: string; target: string; session: string; expiresAt: Date }

const fields = `id, admin_tenant_id AS admin, target_tenant_id AS target, session_id AS session, expires_at AS "expiresAt"`;

/** The view grants. A session has at most one live grant; a start replaces it, and a stop or a sign-out revokes it. */
export function createViewGrants(sql: Sql) {
  return {
    /** The live grant of a session, or null. */
    async live(session: string): Promise<ViewGrant | null> {
      const [row] = await sql.query<ViewGrant & Record<string, unknown>>(`SELECT ${fields} FROM view_grants
        WHERE session_id = $1 AND revoked_at IS NULL AND expires_at > now()`, [session]);
      return row ?? null;
    },

    /** Revokes the live grant of the session and makes a new one. */
    start(admin: string, target: string, session: string, expiresAt: Date): Promise<ViewGrant> {
      return sql.transaction(async ({ query }) => {
        await query("UPDATE view_grants SET revoked_at = now() WHERE session_id = $1 AND revoked_at IS NULL", [session]);
        const [row] = await query<ViewGrant & Record<string, unknown>>(`INSERT INTO view_grants
          (id, admin_tenant_id, target_tenant_id, session_id, expires_at) VALUES ($1, $2, $3, $4, $5)
          RETURNING ${fields}`, [randomUUID(), admin, target, session, expiresAt]);
        return row;
      });
    },

    /** Revokes the live grant of the session. True when there was one. */
    async stop(session: string): Promise<boolean> {
      const rows = await sql.query(`UPDATE view_grants SET revoked_at = now()
        WHERE session_id = $1 AND revoked_at IS NULL RETURNING id`, [session]);
      return rows.length > 0;
    },
  };
}
