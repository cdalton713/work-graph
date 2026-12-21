import { randomUUID } from "node:crypto";
import { heldTransaction, noCache, type Cache } from "./cache.ts";
import type { Sql } from "./sql.ts";

/** A live view of an admin (server/admin.ts): the signed-in session `session` of `admin` reads `target`. */
export interface ViewGrant { id: string; admin: string; target: string; session: string; expiresAt: Date }

const fields = `id, admin_tenant_id AS admin, target_tenant_id AS target, session_id AS session, expires_at AS "expiresAt"`;

/** The view grants. A session has at most one live grant; a start replaces it, and a stop or a sign-out revokes it. */
export function createViewGrants(sql: Sql, cache: Cache = noCache) {
  const subject = (session: string) => "view:" + session;
  return {
    /** The live grant of a session, or null. */
    async live(session: string): Promise<ViewGrant | null> {
      // Each heartbeat of an admin's page asks. Only "no view" is stored: a view can expire or end at any time.
      return (await cache.read(subject(session), [subject(session)], async () => {
        const [row] = await sql.query<ViewGrant & Record<string, unknown>>(`SELECT ${fields} FROM view_grants
          WHERE session_id = $1 AND revoked_at IS NULL AND expires_at > now()`, [session]);
        return { value: row ?? null, keep: !row };
      })).value;
    },

    /**
     * Changes the view of a session in one serialized step: a lock on the session, then a check of its live grant,
     * then the change. `expected` gets the ID of the live grant (null: none) and says whether the page that asked
     * shows that state. When it does not, nothing changes and the answer is "changed". `next` null ends the view;
     * otherwise a new grant replaces the live one.
     */
    transition(session: string, expected: (live: string | null) => boolean | Promise<boolean>,
      next: { admin: string; target: string; expiresAt: Date } | null): Promise<ViewGrant | null | "changed"> {
      return heldTransaction(sql, cache, async ({ query }) => {
        // One lock for each session, also when it has no grant row yet: two changes of one session never interleave.
        await query("SELECT pg_advisory_xact_lock(1970310517, hashtext($1))", [session]);
        const [live] = await query<{ id: string }>(`SELECT id FROM view_grants
          WHERE session_id = $1 AND revoked_at IS NULL AND expires_at > now()`, [session]);
        if (!await expected(live?.id ?? null)) return "changed" as const;
        await query("UPDATE view_grants SET revoked_at = now() WHERE session_id = $1 AND revoked_at IS NULL", [session]);
        if (!next) return null;
        const [row] = await query<ViewGrant & Record<string, unknown>>(`INSERT INTO view_grants
          (id, admin_tenant_id, target_tenant_id, session_id, expires_at) VALUES ($1, $2, $3, $4, $5)
          RETURNING ${fields}`, [randomUUID(), next.admin, next.target, session, next.expiresAt]);
        return row;
      }, (result) => result === "changed" ? [] : [subject(session)]);
    },

    /** Revokes the live grant of the session (sign-out). True when there was one. */
    async stop(session: string): Promise<boolean> {
      const rows = await sql.query(`UPDATE view_grants SET revoked_at = now()
        WHERE session_id = $1 AND revoked_at IS NULL RETURNING id`, [session]);
      return rows.length > 0;
    },
  };
}
