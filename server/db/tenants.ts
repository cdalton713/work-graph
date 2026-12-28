import { dbPushStore } from "./push.ts";
import { randomUUID } from "node:crypto";
import { LINK_PREFIX, type RedisLink } from "../redis.ts";
import type { SharedWorkspace, Tenant, Tenants } from "../tenants.ts";
import { LinearSignInRequired, refreshLinearToken, type LinearAuth, type OAuthCredential } from "../linearauth.ts";
import { LinearReconnectRequired } from "../linear.ts";
import { createAccounts } from "./accounts.ts";
import { noCache, redisCache, type Cache, type CacheScope } from "./cache.ts";
import { credentialCrypto, type CredentialCrypto } from "./crypto.ts";
import { migrate, NEWEST_SCHEMA, SCHEMA_VERSION } from "./migrations.ts";
import { databasePlace, postgresSql, type Sql } from "./sql.ts";

const CACHE_MS = 10_000;
const CACHE_LIMIT = 256;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface DatabaseTenantOptions {
  linearAuth?: LinearAuth;
  now?: () => number;
  redis?: RedisLink;
  /** Use the same prefix as the Redis client. */
  prefix?: string;
  /** Absent: no answers in Redis (cache.ts). */
  cacheScope?: CacheScope;
  /** How long a read waits for Redis before it asks Postgres. Default: 500 ms. Tests make it longer. */
  answerMs?: number;
  /** A host that starts many instances: skip the schema check when another instance made it today. */
  shareSchemaCheck?: boolean;
}

/**
 * The schema check, unless an instance found a version that this release accepts in the last day. Redis keeps the version
 * of the database, not of the release. Two instances at the same time can leave an earlier version there: a release that
 * needs a later one then only checks again.
 */
export async function migrateOnce(sql: Sql, cache: Cache) {
  const known = Number(await cache.get("schema"));
  if (Number.isInteger(known) && known >= SCHEMA_VERSION && known <= NEWEST_SCHEMA) return;
  await cache.set("schema", String(await migrate(sql)));
}

const openCache = ({ redis, prefix = LINK_PREFIX, cacheScope, now, answerMs }: DatabaseTenantOptions) =>
  redis && cacheScope ? redisCache(redis, prefix, cacheScope, now, answerMs) : noCache;

export async function cacheScopeOf(url: string, env: NodeJS.ProcessEnv): Promise<CacheScope> {
  const { id, startupOptions } = await databasePlace(url);
  const name = env.WG_DB_CACHE?.trim();
  if (name && startupOptions) console.warn("WG_DB_CACHE is off: the database connection has startup options (options in DATABASE_URL, or PGOPTIONS)");
  return { database: id, environment: env.WG_HOSTED?.trim().toLowerCase() ?? "", name: startupOptions ? undefined : name };
}

export async function openTenants(url: string, env: NodeJS.ProcessEnv, settings: DatabaseTenantOptions = {}) {
  const crypto = credentialCrypto(env);
  const options: DatabaseTenantOptions = { ...settings, cacheScope: await cacheScopeOf(url, env) };
  const sql = await postgresSql(url);
  try {
    if (options.shareSchemaCheck) await migrateOnce(sql, openCache(options));
    else await migrate(sql);
    const directory = dbTenants(sql, crypto, options);
    return {
      ...directory,
      async close() {
        directory.close();
        await sql.close();
      },
    };
  } catch (error) {
    await sql.close();
    throw error;
  }
}

export function dbTenants(sql: Sql, crypto: CredentialCrypto, options: DatabaseTenantOptions = {}) {
  const { redis, prefix = LINK_PREFIX, linearAuth, now = () => Date.now() } = options;
  const cache = new Map<string, { expires: number; stamp?: string; tenant: Promise<Tenant | null> }>();
  const shared = openCache(options);
  const memberships = new Map<string, {
    expires: number;
    owners?: Set<string>;
    rows: ReturnType<ReturnType<typeof import("./shares.ts").createShares>["memberships"]>;
  }>();
  const listeners = new Set<(id: string, membersOnly?: boolean) => void>();
  const source = randomUUID();
  const refreshing = new Map<string, Promise<OAuthCredential>>();

  function invalidate(id: string, membersOnly?: boolean) {
    if (!membersOnly) cache.delete(id);
    for (const [account, entry] of memberships) {
      if (account === id || !entry.owners || entry.owners.has(id)) memberships.delete(account);
    }
    for (const listener of listeners) {
      try { if (membersOnly) listener(id, true); else listener(id); } catch { console.error("Tenant change notice could not be delivered"); }
    }
  }

  const stop = redis?.onMessage((text) => {
    try {
      // The link bus uses arrays on this channel. Account notices use a single object.
      const event = JSON.parse(text) as { kind?: unknown; source?: unknown; tenant?: unknown; membersOnly?: unknown } | null;
      if (event?.kind === "account-changed" && event.source !== source &&
          typeof event.tenant === "string" && uuid.test(event.tenant)) invalidate(event.tenant.toLowerCase(), event.membersOnly === true);
    } catch {
      // Ignore malformed notices.
    }
  });

  const accounts = createAccounts(sql, crypto, async (tenant, membersOnly) => {
    invalidate(tenant.toLowerCase(), membersOnly);
    if (redis) {
      const message = JSON.stringify({ kind: "account-changed", source, tenant, ...(membersOnly && { membersOnly }) });
      await redis.run((client) => client.publish(prefix + "events", message));
    }
  }, shared);

  function oauthKey(auth: LinearAuth, tenant: string, id: string, initial: OAuthCredential, attached: boolean) {
    const key = refreshedKey(auth, tenant, id, initial);
    // A lost attached workspace needs a new connection in Settings, not a new sign-in to the page.
    return attached ? (rejected?: string) => key(rejected).catch((error: unknown) => {
      throw error instanceof LinearSignInRequired ? new LinearReconnectRequired() : error;
    }) : key;
  }

  function refreshedKey(auth: LinearAuth, tenant: string, id: string, initial: OAuthCredential) {
    let current = initial;
    return async (rejected?: string) => {
      if (current.key !== rejected && current.expiresAt.getTime() - now() >= 300_000) return current.key;
      let pending = refreshing.get(id);
      if (pending) {
        current = await pending;
        if (current.key !== rejected) return current.key;
        pending = refreshing.get(id);
      }
      if (!pending) {
        pending = accounts.refreshCredential(tenant, id, rejected, now, (token) => refreshLinearToken(auth, token, now))
          .finally(() => refreshing.delete(id));
        refreshing.set(id, pending);
      }
      current = await pending;
      return current.key;
    };
  }

  function remember(key: string, tenant: Promise<Tenant | null>, stamp?: string) {
    cache.delete(key);
    if (cache.size >= CACHE_LIMIT) cache.delete(cache.keys().next().value!);
    cache.set(key, { expires: now() + CACHE_MS, stamp, tenant });
    return tenant;
  }

  async function byId(id: string): Promise<Tenant | null> {
    if (!uuid.test(id)) return null;
    const key = id.toLowerCase();
    const keyFor = linearAuth ? (id: string, initial: OAuthCredential, attached: boolean) => oauthKey(linearAuth, key, id, initial, attached) : undefined;
    if (shared.usable) {
      // Redis says on each call if the account changed. Keep the decrypted account while it did not.
      const { value, stamp } = await accounts.readTenantRows(key, !!linearAuth);
      const kept = cache.get(key);
      if (stamp && kept?.stamp === stamp) return kept.tenant;
      const tenant = Promise.resolve(accounts.buildTenant(value, keyFor));
      return stamp ? remember(key, tenant, stamp) : tenant;
    }
    const cached = cache.get(key);
    if (cached && cached.expires > now()) return cached.tenant;
    const tenant = accounts.resolveTenant(key, keyFor).catch((error: unknown) => {
      if (cache.get(key)?.tenant === tenant) cache.delete(key);
      throw error;
    });
    return remember(key, tenant);
  }

  /** Without Redis: the memberships of the last ten seconds. */
  function recentMemberships(account: string) {
    const time = now();
    const cached = memberships.get(account);
    if (cached && cached.expires > time) return cached.rows;
    memberships.delete(account);
    if (memberships.size >= CACHE_LIMIT) memberships.delete(memberships.keys().next().value!);
    const rows = accounts.shares.memberships(account).then((found) => {
      const current = memberships.get(account);
      if (current?.rows === rows) current.owners = new Set(found.map(({ ownerId }) => ownerId));
      return found;
    }).catch((error) => {
      if (memberships.get(account)?.rows === rows) memberships.delete(account);
      throw error;
    });
    memberships.set(account, { expires: time + CACHE_MS, rows });
    return rows;
  }

  return {
    pushStore: dbPushStore(sql, crypto),
    accounts,
    accountStore: () => accounts,
    signIn: accounts.signIn,
    attach: accounts.attachOAuth,
    async fromSession(session) {
      const tenant = session ? await byId(session.accountId ?? session.id) : null;
      return tenant ? { tenant, role: "owner" } : null;
    },
    async fromToken(authorization) {
      const token = /^Bearer ([A-Za-z0-9_-]{43})$/i.exec(authorization ?? "")?.[1];
      const id = token ? await accounts.useToken(token) : null;
      return id ? byId(id) : null;
    },
    byId,
    async sharedWorkspaces(account) {
      if (!uuid.test(account)) return [];
      const rows = await (shared.usable ? accounts.shares.memberships(account) : recentMemberships(account));
      const resolved = await Promise.all(rows.map(async (row): Promise<SharedWorkspace | null> => {
        const owner = await byId(row.ownerId);
        const workspace = owner?.workspaces.find((entry) => entry.connectionId === row.connectionId);
        if (!owner || !workspace || workspace.needsKey || workspace.attached) return null;
        return { id: "shared:" + row.id, name: row.name, projectId: row.projectId, role: row.role, owner, workspace };
      }));
      return resolved.filter((entry): entry is SharedWorkspace => entry !== null);
    },
    onChange(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    close() {
      stop?.();
      cache.clear();
      memberships.clear();
      listeners.clear();
    },
  } satisfies Tenants & { accounts: typeof accounts; pushStore: ReturnType<typeof dbPushStore>; close(): void };
}
