import { heldTransaction, noCache, type Cache } from "./cache.ts";
import type { Query, Sql } from "./sql.ts";

export const claimJobs = ["dispatch", "review", "ci", "threads", "restack"] as const;
export type ClaimJob = typeof claimJobs[number];

export type ProjectRole = "owner" | "collaborator" | "viewer";
export type ClaimScope = {
  project: [tenant: string, connection: string, project: string];
  account: string;
  membership?: string;
};

type Claim = {
  node: string;
  job: ClaimJob;
  holder: string;
  claimedAt: Date;
  renewedAt: Date;
  leaseUntil: Date;
  stale: boolean;
};

const onProject = "c.tenant_id = $1 AND c.connection_id = $2 AND c.project_id = $3";
const columns = `c.node_key AS node, c.job, u.name AS holder, c.claimed_at AS "claimedAt",
  c.renewed_at AS "renewedAt", c.lease_until AS "leaseUntil", c.lease_until <= now() AS stale`;

type Operation = { kind: "list" } | { kind: "release"; node: string; force: boolean }
  | { kind: "post"; node: string; job: ClaimJob; lease: number; takeover: boolean }
  | { kind: "put"; node: string; lease: number };

// Member changes take the same lock. All project plan and claim writes see the
// latest membership and serialize on a row that exists before the first write.
export async function lockProjectActor(query: Query, scope: ClaimScope) {
  const { project, account, membership } = scope;
  const [owner] = await query<{ id: string }>(`
    SELECT t.owner_user_id AS id FROM tenants t JOIN linear_connections l ON l.tenant_id = t.id
    WHERE t.id = $1 AND l.id = $2 FOR NO KEY UPDATE OF t FOR KEY SHARE OF l`, project.slice(0, 2));
  if (!owner) return;
  const [actor] = await query<{ id: string; role: ProjectRole | null }>(`
    SELECT t.owner_user_id AS id, CASE WHEN t.id = $1 AND $5::uuid IS NULL THEN 'owner' ELSE m.role END AS role
    FROM tenants t JOIN users u ON u.id = t.owner_user_id
    LEFT JOIN project_members m ON m.user_id = u.id AND m.id = $5
      AND m.tenant_id = $1 AND m.connection_id = $2 AND m.project_id = $3
    WHERE t.id = $4 FOR KEY SHARE OF u`, [...project, account, membership ?? null]);
  return actor;
}

export function createClaims(sql: Sql, cache: Cache = noCache, now: () => number = Date.now) {
  const subject = ({ project }: ClaimScope) => "claims:" + JSON.stringify(project);
  const run = (scope: ClaimScope, operation: Operation) => heldTransaction(sql, cache, async ({ query }) => {
    const { project } = scope;
    const actor = await lockProjectActor(query, scope);
    if (!actor?.role) return { status: 404 } as const;
    const { id, role } = actor;
    if (operation.kind === "list") {
      const claims = await query<Claim & { mine: boolean }>(`SELECT ${columns}, c.holder_user_id = $4 AS mine
        FROM node_claims c JOIN users u ON u.id = c.holder_user_id WHERE ${onProject} ORDER BY c.node_key`, [...project, id]);
      return { status: 200, role, claims } as const;
    }
    if (role === "viewer") return { status: 403 } as const;
    const node = [...project, operation.node];
    if (operation.kind === "release") {
      const removed = await query(`DELETE FROM node_claims c WHERE ${onProject} AND c.node_key = $4
        AND (c.holder_user_id = $5 OR $6::boolean) RETURNING 1`, [...node, id, role === "owner" && operation.force]);
      if (removed.length) return { status: 204 } as const;
    } else {
      const [stored] = await query<{ nodes: { key: string; kind: string }[] }>(`
        SELECT plan->'nodes' AS nodes FROM project_plans
        WHERE tenant_id = $1 AND connection_id = $2 AND project_id = $3 ORDER BY version DESC LIMIT 1`, project);
      if (stored) {
        const target = stored.nodes.find(({ key }) => key === operation.node);
        if (!target) return { status: 404 } as const;
        if (role === "collaborator" && ["merge-point", "ship-point", "ops"].includes(target.kind)) {
          return { status: 403 } as const;
        }
      }
      const written = await query<Claim & { action: "claimed" | "renewed" | "taken_over"; jobChanged: boolean }>(`
        WITH prior AS (
          SELECT holder_user_id, job, lease_until FROM node_claims c WHERE ${onProject} AND node_key = $4
        ), written AS (
          INSERT INTO node_claims AS c (tenant_id, connection_id, project_id, node_key, holder_user_id, job, lease_until)
          SELECT $1, $2, $3, $4, $5, COALESCE($7, (SELECT job FROM prior)), now() + $6::int * interval '1 second'
          WHERE ($7::text IS NOT NULL OR EXISTS (SELECT 1 FROM prior WHERE holder_user_id = $5))
            AND (EXISTS (SELECT 1 FROM prior WHERE lease_until > now())
              OR (SELECT count(*) FROM node_claims c WHERE ${onProject} AND lease_until > now()) < 200)
          ON CONFLICT (tenant_id, connection_id, project_id, node_key) DO UPDATE SET
            holder_user_id = EXCLUDED.holder_user_id,
            job = EXCLUDED.job,
            claimed_at = CASE WHEN c.holder_user_id = EXCLUDED.holder_user_id THEN c.claimed_at ELSE now() END,
            renewed_at = now(), lease_until = EXCLUDED.lease_until
          WHERE c.holder_user_id = EXCLUDED.holder_user_id OR ($8::boolean AND c.lease_until <= now())
          RETURNING c.*
        )
        SELECT ${columns}, CASE
          WHEN NOT EXISTS (SELECT 1 FROM prior) THEN 'claimed'
          WHEN EXISTS (SELECT 1 FROM prior WHERE holder_user_id = $5) THEN 'renewed'
          ELSE 'taken_over' END AS action,
          EXISTS (SELECT 1 FROM prior WHERE prior.job <> c.job) AS "jobChanged"
        FROM written c JOIN users u ON u.id = c.holder_user_id`,
      [...node, id, operation.lease, operation.kind === "post" ? operation.job : null, operation.kind === "post" && operation.takeover]);
      if (written.length) {
        const [{ action, jobChanged, ...claim }] = written;
        return { status: 200, claim, action, jobChanged, role } as const;
      }
    }
    const [current] = await query<Claim & { mine: boolean }>(`SELECT ${columns}, c.holder_user_id = $5 AS mine
      FROM node_claims c JOIN users u ON u.id = c.holder_user_id WHERE ${onProject} AND c.node_key = $4`, [...node, id]);
    if (current && !current.mine) {
      const { mine: _, ...claim } = current;
      return { status: 409, claim, role } as const;
    }
    if (operation.kind !== "post" && !current) return { status: 404 } as const;
    return { status: 409 } as const;
  }, ({ status }) => operation.kind !== "list" && status < 300 ? [subject(scope)] : []);
  return async (scope: ClaimScope, operation: Operation): ReturnType<typeof run> => {
    const { project, account, membership } = scope;
    if (operation.kind !== "list") return run(scope, operation);
    const { value, stamp } = await cache.read("claims:" + JSON.stringify([project, account, membership]), [project[0], account, subject(scope)], async () => {
      const result = await run(scope, operation);
      return { value: result, keep: result.status === 200 };
    });
    // A lease can end while the list is stored.
    return stamp && "claims" in value && value.claims
      ? { ...value, claims: value.claims.map((claim) => ({ ...claim, stale: new Date(claim.leaseUntil).getTime() <= now() })) } : value;
  };
}
