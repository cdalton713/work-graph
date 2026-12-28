import { type AgentReply, type AgentReplyResult, type Agents, type Ask, type CoordinatorState, type Envelope, type Hello, type Progress, type ProjectRef } from "../src/lib/link.ts";
import { ASKS_MAX, type LinkState as SavedState, type Store } from "./store.ts";

/** The longest queue of a project. The oldest changed notice goes first. */
export const QUEUE_MAX = 100;

/** Server-only address. An absent tenant is the config installation. */
export interface RoomRef extends ProjectRef { tenant?: string }

export function checkLinkTenant(tenant?: string) {
  if (tenant !== undefined && (!tenant || /\p{Cc}/u.test(tenant))) throw new Error("invalid link tenant");
}

export function roomKey({ workspace, id, tenant }: RoomRef): string {
  return JSON.stringify(tenant === undefined ? [workspace, id] : [workspace, id, tenant]);
}

export interface Coordinator {
  socket: string | null;
  hello: Hello;
  state: CoordinatorState | null;
  since: string;
  lastSeen: string;
  lost?: boolean;
  reconnectUntil?: number;
}

const REPLY_TTL_MS = 120_000;
export interface QueuedAgentReply extends Omit<AgentReply, "body"> {
  body?: string;
  sender: string;
  expiresAt: number;
  ownerEpoch?: number;
  socket?: string;
  result?: AgentReplyResult;
}

export function expireAgentReplies(account: RoomAccount, now: number): AgentReplyResult[] {
  const expired: AgentReplyResult[] = [];
  for (const reply of account.agentReplies ?? []) {
    if (reply.result || reply.expiresAt > now) continue;
    const { id, agent, socket } = reply;
    delete reply.body;
    delete reply.socket;
    reply.result = (reply.ownerEpoch ?? 0) !== (account.ownerEpoch ?? 0) || agent.startsWith("herdr:")
      ? { id, agent, status: "unconfirmed", reason: "The agent watcher did not confirm the reply within two minutes" }
      : { id, agent, status: "refused", reason: socket
        ? "Orca mail delivery was not confirmed" : "No agent watcher took the reply within two minutes" };
    expired.push(reply.result);
  }
  return expired;
}

type AgentReplyExpiration = { account?: string; result: AgentReplyResult };

export function expireRoomAgentReplies(room: LinkRoom, now: number): AgentReplyExpiration[] {
  const expirations: AgentReplyExpiration[] = [];
  for (const [id, account] of roomAccounts(room)) {
    for (const result of expireAgentReplies(account, now)) expirations.push({ account: id, result });
    if (account.agentReplies) {
      account.agentReplies = account.agentReplies.filter((reply) => !reply.result || reply.expiresAt > now - 86_400_000);
      if (!account.agentReplies.length) delete account.agentReplies;
    }
  }
  return expirations;
}

export const replyDeadline = (now: number) => now + REPLY_TTL_MS;

export interface RoomAccount {
  queue: Envelope[];
  asks: Ask[];
  coordinators: Map<string, Coordinator>;
  progress: Progress[];
  agents: Agents | null;
  agentSender?: string;
  agentHost?: "herdr";
  agentHostAt?: number;
  agentReleased?: boolean;
  ownerEpoch?: number;
  agentReplies?: QueuedAgentReply[];
  /** The `nextOrder` number of the connection that sent `agents`. */
  agentsOrder?: number;
}

/** Accept one snapshot for the current owner, or fence the previous owner on handover. A late snapshot does not replace a newer one. */
export function acceptAgentSnapshot(account: RoomAccount, frame: Record<string, unknown>, now: number, order: number): boolean {
  if (order < (account.agentsOrder ?? 0)) return false;
  if (!acceptAgentOwner(account, frame, now)) return false;
  account.agentsOrder = order;
  return true;
}

function acceptAgentOwner(account: RoomAccount, frame: Record<string, unknown>, now: number): boolean {
  const epoch = account.ownerEpoch ?? 0;
  if (frame.agent_host === "herdr") {
    if (frame.ownerEpoch !== epoch) return false;
    if (frame.release === true) {
      if (account.agentHost !== "herdr" || account.agentReleased) return false;
      account.agentReleased = true;
      account.ownerEpoch = epoch + 1;
      return true;
    }
    if (account.agentHost !== "herdr" || account.agentReleased) {
      if (frame.takeover !== true) return false;
      account.agentHost = "herdr";
      account.ownerEpoch = epoch + 1;
      delete account.agentReleased;
    }
    account.agentHostAt = now;
    return true;
  }
  if (frame.agent_host !== undefined) return false;
  if (account.agentHost === "herdr") {
    if (!account.agentReleased && now - (account.agentHostAt ?? now) < REPLY_TTL_MS) return false;
    delete account.agentHost;
    delete account.agentHostAt;
    delete account.agentReleased;
    account.ownerEpoch = epoch + 1;
  }
  return true;
}

export interface MemberAccount extends RoomAccount {
  name: string;
}

export interface LinkRoom extends RoomAccount {
  ref: RoomRef;
  sequence?: number;
  sockets: Map<string, "coordinator" | "page">;
  accounts?: Map<string, MemberAccount>;
  memberSockets?: Map<string, { account: string; viewer: boolean }>;
  ownerName?: string;
}

export function roomAccounts(room: LinkRoom): [string | undefined, RoomAccount][] {
  return [[undefined, room], ...(room.accounts ?? [])];
}

export function roomAccount(room: LinkRoom, account?: string): RoomAccount | undefined {
  return account === undefined ? room : room.accounts?.get(account);
}

export function addRoomAccount(room: LinkRoom, account: string, name: string): MemberAccount | null {
  const existing = room.accounts?.get(account);
  if (existing) { existing.name = name; return existing; }
  if ((room.accounts?.size ?? 0) >= 8) return null;
  const member = { name, queue: [], asks: [], coordinators: new Map(), progress: [], agents: null };
  (room.accounts ??= new Map()).set(account, member);
  return member;
}

export function appendMessage(account: RoomAccount, message: Envelope, answeredAsk?: string) {
  if (account.queue.some(({ id }) => id === message.id)) return;
  account.queue.push(message);
  if (answeredAsk !== undefined) account.asks = account.asks.filter((ask) => ask.id !== answeredAsk);
  if (account.queue.length > QUEUE_MAX) {
    const firstChanged = account.queue.findIndex((item) => item.type === "changed");
    account.queue.splice(firstChanged < 0 ? 0 : firstChanged, 1);
  }
}

export type PrunedRoom = LinkRoom & { agentReplyExpirations?: AgentReplyExpiration[] };

export interface LinkRoomState {
  read(ref: RoomRef): Promise<LinkRoom | null>;
  /** Each room, or only the rooms of one tenant (`{ tenant: undefined }` is the config installation). */
  rooms(of?: { tenant?: string }): Promise<LinkRoom[]>;
  drop(ref: RoomRef): Promise<void>;
  /**
   * Atomically edit a room, creating it if needed. The callback can be retried and must have no external effects.
   * An edit does not schedule a save of the queue or asks. Use the methods below to change those fields.
   */
  edit<T>(ref: RoomRef, change: (room: LinkRoom) => T): Promise<T>;
  editExisting<T>(ref: RoomRef, change: (room: LinkRoom) => T): Promise<T | null>;
  append(ref: RoomRef, message: Envelope, answeredAsk?: string): Promise<LinkRoom>;
  ack(ref: RoomRef, ids: string[]): Promise<LinkRoom>;
  setAsks(ref: RoomRef, asks: Ask[]): Promise<LinkRoom>;
  removeAsk(ref: RoomRef, id: string): Promise<LinkRoom | null>;
  prune(cutoff: number, now?: number): Promise<void | PrunedRoom[]>;
  endSession(id: string, expiresAt: number, now: number): Promise<void>;
  sessionEnded(id: string, now: number): Promise<boolean>;
  flush(): Promise<boolean>;
  /** A number that is higher than each earlier one of all instances. It orders work without comparing their clocks. */
  nextOrder(): Promise<number>;
  renew?(sockets: { ref: RoomRef; socket: string; page?: boolean }[], at: string): Promise<Set<string>>;
  openPage?(ref: RoomRef, socket: string): Promise<LinkRoom>;
  closePage?(ref: RoomRef, socket: string): Promise<void>;
  recoverWrites?(): Promise<void>;
  sessionExpiry?(id: string): Promise<number | null>;
  refresh?(ref: RoomRef, socket: string, at: string): Promise<boolean>;
}

export const emptyRoom = (ref: RoomRef): LinkRoom => ({
  ref, queue: [], asks: [], coordinators: new Map(), sockets: new Map(), progress: [], agents: null,
});

export function memoryLinkState(store: Store | null = null): LinkRoomState {
  const rooms = new Map<string, LinkRoom>();
  const ended = new Map<string, number>();
  let order = 0;
  for (const { ref, queue, asks } of store?.load().rooms ?? []) {
    rooms.set(roomKey(ref), { ...emptyRoom(ref), queue: queue.slice(-QUEUE_MAX), asks: asks.slice(0, ASKS_MAX) });
  }
  const roomOf = (ref: RoomRef) => rooms.get(roomKey(ref));
  const write = (room: LinkRoom) => rooms.set(roomKey(room.ref), room);
  const saved = (): SavedState => ({ rooms: [...rooms.values()].map(({ ref, queue, asks }) => ({ ref, queue, asks })) });
  const save = () => store?.save(saved);

  return {
    async read(ref) {
      return structuredClone(roomOf(ref) ?? null);
    },
    async rooms(of) {
      return structuredClone([...rooms.values()].filter(({ ref }) => !of || ref.tenant === of.tenant));
    },
    async drop(ref) { if (rooms.delete(roomKey(ref))) save(); },
    async edit(ref, change) {
      const draft = structuredClone(roomOf(ref) ?? emptyRoom(ref));
      const result = change(draft);
      write(structuredClone(draft));
      return result;
    },
    async editExisting(ref, change) {
      const room = roomOf(ref);
      if (!room) return null;
      const draft = structuredClone(room);
      const result = change(draft);
      write(structuredClone(draft));
      return result;
    },
    async append(ref, message, answeredAsk) {
      const room = roomOf(ref) ?? emptyRoom(structuredClone(ref));
      if (room.queue.some(({ id }) => id === message.id)) return structuredClone(room);
      room.queue.push(structuredClone(message));
      if (answeredAsk !== undefined) room.asks = room.asks.filter((ask) => ask.id !== answeredAsk);
      if (room.queue.length > QUEUE_MAX) {
        const firstChanged = room.queue.findIndex((item) => item.type === "changed");
        room.queue.splice(firstChanged < 0 ? 0 : firstChanged, 1);
      }
      write(room);
      save();
      return structuredClone(room);
    },
    async ack(ref, ids) {
      const room = roomOf(ref) ?? emptyRoom(structuredClone(ref));
      const received = new Set(ids);
      const before = room.queue.length;
      room.queue = room.queue.filter((message) => !received.has(message.id));
      if (room.queue.length !== before) save();
      // Flush at once so a restart does not replay an acknowledged message.
      // A full queue can drop a message that the file still holds.
      store?.flush();
      return structuredClone(room);
    },
    async setAsks(ref, asks) {
      const room = roomOf(ref) ?? emptyRoom(structuredClone(ref));
      room.asks = structuredClone(asks.slice(0, ASKS_MAX));
      write(room);
      save();
      return structuredClone(room);
    },
    async removeAsk(ref, id) {
      const room = roomOf(ref);
      if (!room) return null;
      room.asks = room.asks.filter((ask) => ask.id !== id);
      save();
      return structuredClone(room);
    },
    async prune(cutoff, now) {
      const changed: PrunedRoom[] = [];
      for (const [key, room] of rooms) {
        if (!pruneRoom(room, cutoff)) rooms.delete(key);
        else if (now !== undefined) {
          const agentReplyExpirations = expireRoomAgentReplies(room, now);
          if (expireReconnectGrace(room, now) || agentReplyExpirations.length) {
            changed.push({ ...structuredClone(room), agentReplyExpirations });
          }
        }
      }
      return changed;
    },
    async endSession(id, expiresAt, now) {
      for (const [session, expiry] of ended) if (expiry <= now) ended.delete(session);
      if (expiresAt > now) ended.set(id, Math.max(expiresAt, ended.get(id) ?? 0));
    },
    async sessionEnded(id, now) {
      return (ended.get(id) ?? -Infinity) > now;
    },
    async flush() {
      return store?.flush() ?? true;
    },
    async nextOrder() { return ++order; },
  };
}

export function expireReconnectGrace(room: LinkRoom, now: number): boolean {
  let expired = false;
  for (const [, account] of roomAccounts(room)) for (const coordinator of account.coordinators.values()) {
    if (coordinator.reconnectUntil !== undefined && coordinator.reconnectUntil <= now) {
      delete coordinator.reconnectUntil;
      expired = true;
    }
  }
  return expired;
}

export function pruneRoom(room: LinkRoom, cutoff: number): boolean {
  let used = room.sockets.size > 0;
  const membersWithSockets = new Set([...room.memberSockets?.values() ?? []].map(({ account }) => account));
  for (const [id, account] of roomAccounts(room)) {
    for (const [session, coordinator] of account.coordinators) {
      if (!coordinator.socket && Date.parse(coordinator.lastSeen) < cutoff) account.coordinators.delete(session);
    }
    if (account.agents && Date.parse(account.agents.at) < cutoff) account.agents = null;
    if (id !== undefined && !membersWithSockets.has(id) && !account.coordinators.size && !account.queue.length && !account.agents && !account.agentReplies?.length) {
      room.accounts!.delete(id);
      continue;
    }
    used ||= !!(account.coordinators.size || account.queue.length || account.asks.length || account.agents || account.agentReplies?.length);
  }
  if (!room.accounts?.size) { delete room.accounts; delete room.ownerName; }
  return used;
}
