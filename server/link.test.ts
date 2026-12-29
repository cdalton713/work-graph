import { randomUUID } from "node:crypto";
import type { AddressInfo } from "node:net";
import { serve } from "@hono/node-server";
import { afterEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import type { Envelope } from "../src/lib/link.ts";
import { createSite } from "../src/lib/site.ts";
import { serverSite } from "./site.ts";
import { linkRefusal, type Rules } from "./access.ts";
import { createApp, type AppOptions } from "./app.ts";
import { memoryLinkState } from "./linkstate.ts";
import { memoryLinkBus, type LinkBus } from "./linkbus.ts";
import { redisLinkBus } from "./linkbus-redis.ts";
import { redisLinkState } from "./linkstate-redis.ts";
import { connectRedis, LinkRoomBusy } from "./redis.ts";
import { startLocalRedis, startTestRedis, localRedis, testRedis } from "./testing/redis.ts";
import { AGENTS_MAX, DEAD_MS, GONE_MS, LinkHub, PING_MS, QUEUE_MAX, RESTART_CODE, SHUTDOWN_MS, type Peer, stopOnSignals, type Timers } from "./link.ts";

const A = { workspace: "work", id: "p1" }, B = { workspace: "work", id: "p2" };

/** A peer that records what the hub sends, its pings, and a terminate. */
function peer() {
  const sent: Envelope[] = [];
  const closed: { code?: number; reason?: string }[] = [];
  const p: Peer & { sent: Envelope[]; closed: typeof closed; of: (type: string) => Envelope[]; pings: number; terminated: boolean } = {
    send: (text) => sent.push(JSON.parse(text)), close: (code, reason) => closed.push({ code, reason }),
    ping: () => { p.pings++; }, terminate: () => { p.terminated = true; },
    sent, closed, of: (type) => sent.filter((m) => m.type === type), pings: 0, terminated: false,
  };
  return p;
}
/** A clock and timers that move only when the test says so. */
function fakeTime(earlyMs = 0) {
  const clock = { at: Date.parse("2026-11-20T00:00:00Z") };
  const jobs: { fn: () => void; at: number; every: number | null; off: boolean }[] = [];
  const add = (fn: () => void, ms: number, every: boolean) => {
    const job = { fn, at: clock.at + ms, every: every ? ms : null, off: false };
    jobs.push(job);
    return () => { job.off = true; };
  };
  const timers: Timers = { every: (fn, ms) => add(fn, ms, true), after: (fn, ms) => add(fn, ms, false) };
  /** Move the clock by `ms` and run each timer that falls due, in time order. */
  const advance = (ms: number) => {
    const end = clock.at + ms;
    for (;;) {
      const due = jobs.filter((j) => !j.off && j.at <= end).sort((a, b) => a.at - b.at)[0];
      if (!due) break;
      clock.at = due.at - earlyMs;
      if (due.every) due.at += due.every; else due.off = true;
      due.fn();
    }
    clock.at = end;
  };
  return { clock, now: () => new Date(clock.at), timers, advance, running: () => jobs.filter((j) => !j.off).length };
}
const msg = (type: string, payload: unknown = {}) => JSON.stringify({ v: 1, type, id: "x", project: A, at: "", payload });
const hello = (session: string) => msg("hello", { plan: "/plans/a", session, host: "mac", wg: "1" });

describe("LinkHub", () => {
  it("routes answers to the accounts with a matching ask, or to every account if none match", async () => {
    const hub = new LinkHub();
    const room = { ...A, tenant: "owner" };
    const ada = peer(), grace = peer();
    const owner = await hub.joinCoordinator(ada, room);
    const member = await hub.joinCoordinator(grace, room, { account: "member", name: "Grace", workspace: "shared:member-row" });
    try {
      await owner.receive(hello("same-session"));
      await member.receive(hello("same-session"));
      await owner.receive(msg("asks", { asks: [{ id: "a", issue: "WG-1" }, { id: "b", issue: "WG-2" }] }));
      await member.receive(msg("asks", { asks: [{ id: "c", issue: "WG-1" }] }));
      for (const issue of ["WG-1", "WG-2", "WG-3"]) {
        await hub.publish(room, "answer", { issue, key: null, body: "Answer" });
      }
      const issues = (client: ReturnType<typeof peer>) => client.of("answer").map(({ payload }) => (payload as { issue: string }).issue);
      expect(issues(ada)).toEqual(["WG-1", "WG-2", "WG-3"]);
      expect(issues(grace)).toEqual(["WG-1", "WG-3"]);
    } finally {
      hub.stop();
    }
  });

  it("drops an account and closes its sockets without closing the owner", async () => {
    const shared = memoryLinkState(), bus = memoryLinkBus();
    const ownerHub = new LinkHub(undefined, undefined, undefined, null, shared, bus);
    const memberHub = new LinkHub(undefined, undefined, undefined, null, shared, bus);
    const ref = { ...A, tenant: "owner" };
    const member = { account: "member", name: "Grace", workspace: "shared:member-row", ownerName: "Ada" };
    const ada = peer(), grace = peer(), page = peer();
    try {
      const owner = await ownerHub.joinCoordinator(ada, ref);
      const coordinator = await memberHub.joinCoordinator(grace, ref, member);
      await memberHub.joinPage(page, ref, false, ref.tenant, member);
      await owner.receive(hello("ada"));
      await coordinator.receive(hello("grace"));
      await coordinator.receive(msg("asks", { asks: [{ id: "q", issue: "WG-1" }] }));
      expect(await ownerHub.asks(ref)).toMatchObject([{ issue: "WG-1", accountName: "Grace" }]);
      await ownerHub.recheckMembers("owner", async () => null);
      expect(ada.closed).toEqual([]);
      expect(grace.closed).toContainEqual({ code: RESTART_CODE, reason: "server restart" });
      expect(page.closed).toContainEqual({ code: RESTART_CODE, reason: "server restart" });
      expect(await ownerHub.asks(ref)).toEqual([]);
      expect(await shared.read(ref)).not.toHaveProperty("accounts");
    } finally {
      ownerHub.stop();
      memberHub.stop();
    }
  });

  it.each(["memory", ...(testRedis ? ["Redis"] : [])])("keeps shared room audiences and queues apart on %s", async (mode) => {
    const server = mode === "Redis" ? await startTestRedis() : null;
    const prefix = `test:${randomUUID()}:`;
    const redis = server ? connectRedis(server.url, prefix) : null;
    const state = redis ? redisLinkState(redis, prefix) : memoryLinkState();
    const bus = redis ? redisLinkBus(redis, prefix) : memoryLinkBus();
    const ownerHub = new LinkHub(undefined, undefined, undefined, null, state, bus);
    const memberHub = new LinkHub(undefined, undefined, undefined, null, redis ? redisLinkState(redis, prefix) : state, bus);
    const ref = { ...A, tenant: "owner-account-id" };
    const member = { account: "member-account-id", name: "Grace", workspace: "shared:collaborator", ownerName: "Ada" };
    const view = { account: "viewer-account-id", name: "Viewer", workspace: "shared:viewer" };
    const ada = peer(), grace = peer(), ownerPage = peer(), memberPage = peer(), viewerPage = peer();
    const last = (client: ReturnType<typeof peer>, type: string) => client.of(type).at(-1)?.payload;
    try {
      const owner = await ownerHub.joinCoordinator(ada, ref);
      let collaborator = await memberHub.joinCoordinator(grace, ref, member);
      await ownerHub.joinPage(ownerPage, ref);
      await memberHub.joinPage(memberPage, ref, false, ref.tenant, member);
      await memberHub.joinViewer(viewerPage, ref, () => true, false, ref.tenant, view);
      for (const [hub, account, id] of [[memberHub, undefined, "owner"], [ownerHub, member, "member"]] as const) {
        const short = await hub.joinCoordinator(peer(), ref, account);
        await short.receive(msg("agents", { agents: [{ id }] }));
        await short.closed();
      }
      await owner.receive(hello("session"));
      await collaborator.receive(hello("session"));
      for (const [connection, id, at] of [[owner, "owner", "2026-11-20T00:00:00Z"], [collaborator, "member", "2026-11-21T00:00:00Z"]] as const) {
        await connection.receive(msg("asks", { asks: [{ id }] }));
        await connection.receive(msg("progress", { nodes: [{ key: "same", state: id, at }, { key: id, state: id, at }] }));
      }
      await vi.waitFor(() => {
        expect(last(ownerPage, "presence")).toMatchObject({ coordinators: expect.arrayContaining([
          expect.objectContaining({ accountName: "Ada" }), expect.objectContaining({ accountName: "Grace" }),
        ]) });
        for (const page of [ownerPage, memberPage]) {
          expect(last(page, "asks")).toMatchObject({ asks: [{ id: "owner", accountName: "Ada" }, { accountName: "Grace" }] });
          expect(last(page, "progress")).toMatchObject({ nodes: [{ key: "same", state: "member" }, { key: "owner" }, { key: "member" }] });
        }
        expect(ownerPage.of("agents")).toHaveLength(1);
        expect(memberPage.of("agents")).toHaveLength(1);
        expect(last(ownerPage, "agents")).toMatchObject({ agents: [{ id: "owner" }] });
        expect(last(memberPage, "agents")).toMatchObject({ agents: [{ id: "member" }] });
        expect(viewerPage.of("asks")).toEqual([]);
        expect(viewerPage.of("agents")).toEqual([]);
      });
      const question = (await ownerHub.asks(ref)).find((ask) => ask.accountName === "Grace")!;
      await ownerHub.enqueue(ref, "reply", { ask: question.id, key: null, issue: null, body: "Reply" }, question.id);
      await vi.waitFor(() => expect(last(grace, "reply")).toMatchObject({ ask: "member" }));
      const pause = await ownerHub.publish(ref, "command", { name: "pause", key: null, issue: null });
      await ownerHub.publish(ref, "changed", { by: "page", what: "issue", issues: [] });
      await vi.waitFor(() => {
        expect(ada.of("command")).toHaveLength(1);
        expect(grace.of("command")).toHaveLength(1);
        expect(ada.of("reply")).toHaveLength(0);
        expect(grace.of("reply")).toHaveLength(1);
        expect(ada.of("changed")).toHaveLength(1);
        expect(grace.of("changed")).toHaveLength(1);
      });
      await owner.receive(msg("ack", { ids: [pause.id] }));
      expect(await ownerHub.waiting(ref)).toBe(0);
      expect(await memberHub.waiting(ref, member.account)).toBe(2);
      await vi.waitFor(() => {
        expect(last(ownerPage, "presence")).toMatchObject({ queued: 1 });
        expect(last(memberPage, "presence")).toMatchObject({ queued: 3 });
      });
      await collaborator.receive(msg("wrote", { issues: ["WG-1"] }));
      await vi.waitFor(() => expect(ada.of("changed")).toHaveLength(2));
      expect(grace.of("changed")).toHaveLength(1);
      expect(await memberHub.waiting(ref, member.account)).toBe(2);
      await collaborator.closed();
      const dispatch = await ownerHub.enqueue(ref, "command", { name: "dispatch", key: "task", issue: "WG-1" }, undefined, undefined, member);
      expect(dispatch.waiting).toBe(true);
      const reconnected = peer();
      collaborator = await memberHub.joinCoordinator(reconnected, ref, member);
      await collaborator.receive(hello("session"));
      await vi.waitFor(() => expect(last(reconnected, "command")).toMatchObject({ name: "dispatch" }));
      expect(ada.of("command")).toHaveLength(1);
      for (const client of [ada, grace, ownerPage, memberPage, viewerPage, reconnected]) {
        expect(JSON.stringify(client.sent)).not.toMatch(/owner-account-id|member-account-id|viewer-account-id|accountId|tenant/);
      }
      await ownerHub.recheckMembers(ref.tenant, async (_ref, account) => account === view.account ? "viewer" : null);
      await vi.waitFor(() => {
        expect(reconnected.closed).toContainEqual({ code: RESTART_CODE, reason: "server restart" });
        expect(memberPage.closed).toContainEqual({ code: RESTART_CODE, reason: "server restart" });
      });
      expect(ada.closed).toEqual([]);
      expect(viewerPage.closed).toEqual([]);
      expect(await memberHub.waiting(ref, member.account)).toBe(0);
      expect(await state.read(ref)).not.toHaveProperty("accounts");
    } finally {
      ownerHub.stop();
      memberHub.stop();
      redis?.close();
      await server?.close();
    }
  });

  it("reserves room for the owner and bounds coordinator and command accounts together", async () => {
    const hub = new LinkHub();
    const ref = { ...A, tenant: "owner" };
    try {
      const member = (index: number) => ({ account: `member-${index}`, name: "Member", workspace: `shared:${index}` });
      for (let i = 1; i <= 8; i++) await (await hub.joinCoordinator(peer(), ref, member(i))).receive(hello(`session-${i}`));
      const owner = peer();
      await (await hub.joinCoordinator(owner, ref)).receive(hello("owner"));
      expect(owner.closed).toEqual([]);
      await expect(hub.enqueue(ref, "command", { name: "next", key: null, issue: null }, undefined, undefined, member(9))).rejects.toThrow(/eight/);
      const ninth = peer();
      await hub.joinCoordinator(ninth, ref, member(9));
      expect(ninth.closed).toMatchObject([{ code: 1008 }]);
      const another = peer();
      await (await hub.joinCoordinator(another, ref, member(1))).receive(hello("another"));
      expect(another.closed).toEqual([]);
      expect((await hub.presence(ref)).coordinators).toHaveLength(10);
    } finally {
      hub.stop();
    }
  });

  it("replays a collaborator agent update after its short connection closes and the room is pruned", async () => {
    const shared = memoryLinkState();
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers, null, shared);
    const ref = { ...A, tenant: "owner" };
    const member = { account: "member", name: "Grace", workspace: "shared:collaborator" };
    try {
      const short = await hub.joinCoordinator(peer(), ref, member);
      await short.receive(msg("agents", { agents: [{ id: "worker" }] }));
      await short.closed();
      await shared.prune(time.now().getTime() - 1000);
      const page = peer();
      await hub.joinPage(page, ref, false, ref.tenant, member);
      expect(page.of("agents").at(-1)?.payload).toMatchObject({ agents: [{ id: "worker" }] });
    } finally {
      hub.stop();
    }
  });

  it("prunes an idle member account and keeps accounts with a page or a queued command", async () => {
    const state = memoryLinkState();
    const hub = new LinkHub(undefined, undefined, undefined, null, state);
    const ref = { ...A, tenant: "owner" };
    const member = (name: string) => ({ account: name, name, workspace: "shared:" + name });
    try {
      for (const name of ["Idle", "Page"]) {
        const connection = await hub.joinCoordinator(peer(), ref, member(name));
        await connection.closed();
      }
      await hub.joinPage(peer(), ref, false, ref.tenant, member("Page"));
      await hub.enqueue(ref, "command", { name: "next", key: null, issue: null }, undefined, undefined, member("Queued"));
      await hub.beat();
      expect([...(await state.read(ref))!.accounts!.keys()]).toEqual(["Page", "Queued"]);
    } finally {
      hub.stop();
    }
  });

  it("routes each copy of an ask id back to the account that reported it", async () => {
    const hub = new LinkHub();
    const ref = { ...A, tenant: "owner" };
    try {
      const clients = [peer(), peer()];
      for (const [index, name] of ["Grace", "Hal"].entries()) {
        const connection = await hub.joinCoordinator(clients[index], ref, { account: name, name, workspace: "shared:" + name });
        await connection.receive(hello(name));
        await connection.receive(msg("asks", { asks: [{ id: "same", body: name + " asks" }] }));
      }
      for (const [index, name] of [[1, "Hal"], [0, "Grace"]] as const) {
        const ask = (await hub.asks(ref)).find((item) => item.accountName === name)!;
        expect(ask.id).not.toBe("same");
        expect(await hub.ask(ref, ask.id)).toMatchObject({ body: name + " asks" });
        const before = clients[1 - index].of("reply").length;
        await hub.enqueue(ref, "reply", { ask: ask.id, key: null, issue: null, body: "Reply" }, ask.id);
        expect(clients[index].of("reply").at(-1)?.payload).toMatchObject({ ask: "same" });
        expect(clients[1 - index].of("reply")).toHaveLength(before);
        expect(await hub.ask(ref, ask.id)).toBeNull();
      }
    } finally {
      hub.stop();
    }
  });

  it("runs socket delivery, heartbeat and timeout in the socket site", async () => {
    const time = fakeTime();
    const sites = new Map([["a", createSite("Ada", "work")], ["b", createSite("Grace", "work")]]);
    const hub = new LinkHub(time.now, undefined, time.timers, null, undefined, undefined, { tenantSite: (id) => sites.get(id) });
    const events: string[] = [];
    const observe = (kind: string) => { events.push(kind + ":" + serverSite().human); };
    const a = { ...A, tenant: "a" }, b = { ...A, tenant: "b" };
    hub.start();
    try {
      await hub.joinPage({ send: () => observe("send"), close: () => observe("close"), ping: () => observe("ping") }, a);
      const second = await hub.joinPage({ send: () => observe("send"), close: () => observe("close"), ping: () => observe("ping") }, b);
      expect(events).toEqual(["send:Ada", "send:Ada", "send:Ada", "send:Grace", "send:Grace", "send:Grace"]);
      events.length = 0;
      await hub.beat();
      expect(events).toEqual(["ping:Ada", "ping:Grace"]);
      events.length = 0;
      time.advance(DEAD_MS - 1);
      second.pong();
      time.advance(1);
      expect(events.filter((event) => event.startsWith("close"))).toEqual(["close:Ada"]);
      hub.restartSockets("b");
      expect(events.at(-1)).toBe("close:Grace");
      await expect(hub.joinCoordinator(peer(), { ...A, tenant: "" })).rejects.toThrow("invalid link tenant");
      await expect(hub.joinCoordinator(peer(), { ...A, tenant: "a\n" })).rejects.toThrow("invalid link tenant");
    } finally {
      hub.stop();
    }
  });

  it("checks the tenant on direct socket bus events", async () => {
    const bus = memoryLinkBus();
    const shared = memoryLinkState();
    const hub = new LinkHub(undefined, undefined, undefined, null, shared, bus);
    const client = peer();
    const ref = { ...A, tenant: "a" };
    const join = await hub.joinCoordinator(client, ref);
    await join.receive(hello("same"));
    const socket = (await shared.read(ref))!.coordinators.get("same")!.socket!;
    const message: Envelope = { v: 1, type: "command", id: "next", project: A, at: "", payload: {} };
    await bus.publish([{ kind: "sockets", tenant: "b", sockets: [socket], messages: [message] }, { kind: "replaced", tenant: "b", socket }]);
    expect(client.sent).toEqual([]);
    expect(client.closed).toEqual([]);
    await bus.publish([{ kind: "sockets", tenant: "a", sockets: [socket], messages: [message] }, { kind: "replaced", tenant: "a", socket }]);
    expect(client.sent).toEqual([message]);
    expect(client.closed).toHaveLength(1);
  });

  it("revokes a coordinator without grace or later messages after its room was dropped", async () => {
    const time = fakeTime();
    const shared = memoryLinkState();
    const hub = new LinkHub(time.now, undefined, time.timers, null, shared, undefined, { maxAgeMs: 60_000 });
    const client = peer();
    const ref = { ...A, tenant: "a" };
    const connection = await hub.joinCoordinator(client, ref);
    await connection.receive(hello("open"));
    hub.restartSockets(ref.tenant);
    expect(await hub.active()).toEqual([]);
    await shared.drop(ref);
    await connection.receive(msg("agents", { agents: [{ id: "late" }] }));
    expect(await shared.rooms()).toEqual([]);

    const late = await hub.joinCoordinator(peer(), ref);
    await shared.drop(ref);
    await late.closed();
    expect(await shared.rooms()).toEqual([]);
  });

  it("sends heartbeat grace expiry only to the room tenant", async () => {
    const time = fakeTime();
    const shared = memoryLinkState();
    const hub = new LinkHub(time.now, undefined, { ...time.timers, after: () => () => {} }, null, shared, undefined, { maxAgeMs: 60_000 });
    const ref = { ...A, tenant: "a" };
    const client = peer();
    await hub.joinPage(client, ref);
    const coordinator = await hub.joinCoordinator(peer(), ref);
    await coordinator.receive(hello("open"));
    await coordinator.closed();
    const foreign = peer();
    await hub.joinPage(foreign, { ...A, tenant: "b" });
    expect(client.of("presence").at(-1)?.payload).toMatchObject({ coordinators: [{ connected: true }] });
    time.advance(16_000);
    await hub.beat();
    expect(client.of("presence").at(-1)?.payload).toMatchObject({ coordinators: [{ connected: false }] });
    expect(foreign.of("presence")).toHaveLength(1);
  });

  it("recycles every short-lived page with real timers", async () => {
    const hub = new LinkHub(undefined, undefined, undefined, null, undefined, undefined, { maxAgeMs: 40 });
    const pages = Array.from({ length: 300 }, () => peer());
    const connections = await Promise.all(pages.map((page) => hub.joinPage(page, null)));
    await vi.waitFor(() => {
      expect(pages.filter((page) => page.closed[0]?.code === 4001)).toHaveLength(300);
    });
    await Promise.all(connections.map((connection) => connection.closed()));
  });

  it.each(["timer", "heartbeat"])("announces expired shared grace by %s", async (trigger) => {
    const time = fakeTime(1);
    const timers = trigger === "timer" ? time.timers : { ...time.timers, after: () => () => {} };
    const state = memoryLinkState(), bus = memoryLinkBus();
    const first = new LinkHub(time.now, undefined, timers, null, state, bus, { maxAgeMs: 60_000 });
    const other = new LinkHub(time.now, undefined, time.timers, null, state, bus);
    const page = peer();
    await other.joinPage(page, A);
    const session = await first.joinCoordinator(peer(), A);
    await session.receive(hello("s"));
    await session.closed();
    expect(await other.active()).toEqual([A]);
    time.advance(15_000);
    if (trigger === "heartbeat") await other.beat();
    await vi.waitFor(() => expect(page.of("presence").at(-1)?.payload).toMatchObject({ coordinators: [{ connected: false }] }));
  });

  it.each(["receive", "timer", "pong deadline", "restart"])("keeps an ack in flight at %s", async (trigger) => {
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers, null, undefined, undefined, { maxAgeMs: trigger === "pong deadline" ? 60_000 : 1000 });
    if (trigger === "pong deadline") hub.start();
    const client = peer();
    const session = await hub.joinCoordinator(client, A);
    await session.receive(hello("s"));
    const command = await hub.publish(A, "command", { name: "next", key: null, issue: null });
    if (trigger === "receive") time.clock.at += 1000;
    if (trigger === "timer") time.advance(1000);
    if (trigger === "pong deadline") time.advance(DEAD_MS);
    if (trigger === "restart") hub.restartSockets();
    await session.receive(msg("ack", { ids: [command.id] }));
    expect((await hub.presence(A)).queued).toBe(0);
    expect(client.terminated || client.closed.length === 1).toBe(true);
    await session.closed();
  });

  it.each(["timer", "receive", "delivery", "heartbeat"])("recycles an aged socket on %s", async (trigger) => {
    const time = fakeTime(trigger === "timer" ? 1 : 0);
    const hub = new LinkHub(time.now, undefined, time.timers, null, undefined, undefined, { maxAgeMs: 1000 });
    const client = peer();
    const connection = await hub.joinCoordinator(client, A);
    await connection.receive(hello("s"));
    time.advance(899);
    expect(client.closed).toEqual([]);
    if (trigger === "timer") time.advance(101);
    else {
      time.clock.at += 101;
      if (trigger === "receive") await connection.receive(msg("state"));
      if (trigger === "delivery") await hub.publish(A, "command", { name: "next", key: null, issue: null });
      if (trigger === "heartbeat") await hub.beat();
    }
    expect(client.closed).toEqual([{ code: 4001, reason: "reconnect" }]);
    expect(client.of("command")).toHaveLength(0);
  });

  it("keeps a socket without pongs when the deadline is off", async () => {
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers, null, undefined, undefined, { pongMs: 0 });
    hub.start();
    const client = peer();
    await hub.joinPage(client, A);
    time.advance(DEAD_MS + 1);
    expect(client.pings).toBeGreaterThan(0);
    expect(client.terminated).toBe(false);
  });

  it.each(["before send", "before ack", "after ack"])("keeps exactly the unacknowledged queue when the socket closes %s", async (point) => {
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers, null, undefined, undefined, { maxAgeMs: 1000 });
    const first = peer(), next = peer();
    const connection = await hub.joinCoordinator(first, A);
    await connection.receive(hello("s"));
    if (point === "before send") time.advance(1000);
    const command = await hub.publish(A, "command", { name: "next", key: null, issue: null });
    expect(first.of("command")).toEqual(point === "before send" ? [] : [command]);
    if (point === "after ack") await connection.receive(msg("ack", { ids: [command.id] }));
    if (point !== "before send") time.advance(1000);
    const replacement = await hub.joinCoordinator(next, A);
    await replacement.receive(hello("s"));
    expect(next.of("command")).toEqual(point === "after ack" ? [] : [command]);
    await replacement.receive(msg("ack", { ids: [command.id] }));
    expect((await hub.presence(A)).queued).toBe(0);
  });

  it("applies room updates in flight from a replaced coordinator", async () => {
    const hub = new LinkHub();
    const page = peer(), old = peer();
    await hub.joinPage(page, A);
    const first = await hub.joinCoordinator(old, A);
    await first.receive(hello("s"));
    const pending = await hub.publish(A, "command", { name: "next", key: null, issue: null });
    const replacement = await hub.joinCoordinator(peer(), A);
    await replacement.receive(hello("s"));
    expect(old.closed).toHaveLength(1);

    await first.receive(msg("ack", { ids: [pending.id] }));
    expect((await hub.presence(A)).queued).toBe(0);
    await first.receive(msg("asks", { asks: [{ id: "q", body: "Which branch?" }] }));
    expect(await hub.ask(A, "q")).toMatchObject({ body: "Which branch?" });
    await first.receive(msg("progress", { nodes: [{ key: "work" }] }));
    expect(page.of("progress").at(-1)?.payload).toMatchObject({ nodes: [{ key: "work" }] });
    await first.receive(msg("state", { mode: "working", head: "old head" }));
    expect((await hub.presence(A)).coordinators[0]).toMatchObject({ head: null, connected: true });
  });

  it("sends viewers only reduced presence and change notices for shared rooms", async () => {
    const hub = new LinkHub();
    const viewer = peer(), overview = peer(), owner = peer();
    const a = await hub.joinCoordinator(peer(), A);
    const b = await hub.joinCoordinator(peer(), B);
    await a.receive(hello("private-session"));
    await b.receive(hello("another-session"));
    await hub.joinPage(owner, A);
    const shared = (ref: typeof A) => ref.id === A.id;
    await hub.joinViewer(viewer, A, shared);
    await hub.joinViewer(overview, null, shared);
    await a.receive(msg("asks", { asks: [{ id: "q", body: "private question" }] }));
    await a.receive(msg("agents", { agents: [{ id: "a", said: "private reply" }] }));
    await a.receive(msg("progress", { nodes: [{ key: "a", evidence: "private evidence" }] }));
    await hub.publish(A, "changed", { by: "page", what: "issue", issues: ["WG-1"] });
    await hub.publish(B, "changed", { by: "page", what: "issue", issues: ["WG-2"] });
    await vi.waitFor(() => expect(overview.of("changed")).toHaveLength(1));
    for (const page of [viewer, overview]) {
      expect(page.sent.every(({ type, project }) => ["presence", "changed"].includes(type) && project.id === A.id)).toBe(true);
      expect(page.of("presence")[0].payload).toMatchObject({
        queued: 0, coordinators: [{ session: "0", host: "", plan: "", head: null, connected: true }],
      });
      expect(page.of("changed")[0].payload).toMatchObject({ issues: [] });
    }
    expect(owner.of("changed")[0].payload).toMatchObject({ issues: ["WG-1"] });
    expect(owner.of("progress")).toHaveLength(2);
  });

  it("keeps a message for a coordinator until one acknowledges it, and sends the queue on hello", async () => {
    const hub = new LinkHub();
    const sent = await hub.publish(A, "answer", { issue: "CD-1", key: "a", body: "yes" });
    const first = peer(), c1 = await hub.joinCoordinator(first, A);
    expect(first.sent).toEqual([]); // nothing before hello
    await c1.receive(hello("s1"));
    expect(first.of("answer").map((m) => m.id)).toEqual([sent.id]);
    await c1.closed();
    const second = peer(), c2 = await hub.joinCoordinator(second, A);
    await c2.receive(hello("s2"));
    expect(second.of("answer").map((m) => m.id)).toEqual([sent.id]); // not acknowledged yet
    await c2.receive(msg("ack", { ids: [sent.id] }));
    expect((await hub.presence(A)).queued).toBe(0);
  });

  it("takes wrote before hello: it clears the cache and tells only the pages of the project", async () => {
    const cleared: string[] = [];
    const hub = new LinkHub(undefined, (ref) => cleared.push(ref.id));
    const waiting = peer(), pageA = peer(), pageB = peer(), short = peer();
    await (await hub.joinCoordinator(waiting, A)).receive(hello("next"));
    await hub.joinPage(pageA, A);
    await hub.joinPage(pageB, B);
    await (await hub.joinCoordinator(short, A)).receive(msg("wrote", { issues: ["CD-1", 7] }));
    expect(short.closed).toEqual([]);
    expect(cleared).toEqual(["p1"]);
    expect(pageA.of("changed").map((m) => m.payload)).toEqual([{ by: "coordinator", what: "issue", issues: ["CD-1"] }]);
    expect(pageB.of("changed")).toEqual([]);
    expect(waiting.of("changed")).toEqual([]); // wg made the change itself
    expect(await hub.presence(A)).toMatchObject({ queued: 0 });
    expect((await hub.presence(A)).coordinators.map((c) => c.session)).toEqual(["next"]); // the short connection is no coordinator
  });

  it("sends each message only to the coordinators and pages of its own project", async () => {
    const hub = new LinkHub();
    const a = peer(), b = peer(), pageA = peer(), overview = peer();
    await (await hub.joinCoordinator(a, A)).receive(hello("a"));
    await (await hub.joinCoordinator(b, B)).receive(hello("b"));
    await hub.joinPage(pageA, A);
    await hub.joinPage(overview, null);
    await hub.publish(B, "changed", { by: "page", what: "status", issues: ["CD-9"] });
    expect(a.of("changed")).toEqual([]);
    expect(b.of("changed")).toHaveLength(1);
    expect(pageA.of("changed")).toEqual([]);
    // The overview gets the presence of every project, and no changes.
    expect(overview.of("presence").some((m) => m.project.id === "p2")).toBe(true);
    expect(overview.of("changed")).toEqual([]);
    expect((await hub.active()).map((r) => r.id).sort()).toEqual(["p1", "p2"]);
  });

  it("sends the asks of every project to the overview, at once and when they change", async () => {
    const hub = new LinkHub();
    const c = await hub.joinCoordinator(peer(), A);
    await c.receive(hello("a"));
    await c.receive(msg("asks", { asks: [{ id: "q1", issue: "CD-1", from: "w", body: "Which table?", at: "" }, { id: "e1", issue: "CD-2", from: "w", body: "Stopped", at: "", kind: "escalation" }, { id: "x1", from: "w", body: "", at: "", kind: "other" }] }));
    const overview = peer();
    await hub.joinPage(overview, null);
    expect(overview.of("asks").at(-1)).toMatchObject({ project: A, payload: { asks: [{ id: "q1", issue: "CD-1" }, { id: "e1", kind: "escalation" }, { id: "x1" }] } });
    expect((overview.of("asks").at(-1)!.payload as { asks: Record<string, unknown>[] }).asks.map((a) => a.kind)).toEqual([undefined, "escalation", undefined]);
    await hub.answered(A, "q1");
    expect((overview.of("asks").at(-1)!.payload as { asks: { id: string }[] }).asks.map((x) => x.id)).toEqual(["e1", "x1"]);
  });

  it("takes agents before hello: the pages of the project and the overview get the cleaned rows, also a page that opens later", async () => {
    const { now, timers, advance } = fakeTime();
    const hub = new LinkHub(now, undefined, timers);
    hub.start();
    const pageA = peer(), pageB = peer(), overview = peer(), short = peer();
    await hub.joinPage(pageA, A);
    await hub.joinPage(pageB, B);
    await hub.joinPage(overview, null);
    const row = { id: "s1", role: "coordinator", key: null, issue: null, agent: "claude", state: "blocked", title: "Run", said: "x".repeat(900), at: "2026-11-20T00:00:00Z" };
    await (await hub.joinCoordinator(short, A)).receive(msg("agents", { agents: [row, { ...row, id: "", said: "no id" }, { ...row, id: "s2", role: "root", key: "a", issue: "CD-1" }, 7] }));
    expect(short.closed).toEqual([]);
    const got = pageA.of("agents").at(-1)!.payload as { at: string; agents: Record<string, unknown>[] };
    expect(got.at).toBe("2026-11-20T00:00:00.000Z");
    expect(got.agents.map((a) => [a.id, a.role, a.issue, (a.said as string).length])).toEqual([["s1", "coordinator", null, 500], ["s2", "worker", "CD-1", 500]]);
    expect(overview.of("agents").at(-1)).toMatchObject({ project: A, payload: got });
    expect(pageB.of("agents")).toEqual([]);
    expect((await hub.presence(A)).coordinators).toEqual([]); // wg agents is no coordinator
    const late = peer(), lateOverview = peer();
    await hub.joinPage(late, A);
    await hub.joinPage(lateOverview, null);
    expect(late.of("agents")).toHaveLength(1);
    expect(lateOverview.of("agents")).toHaveLength(1);
    await (await hub.joinCoordinator(peer(), A)).receive(msg("agents", { agents: Array.from({ length: AGENTS_MAX + 9 }, (_, n) => ({ ...row, id: `s${n}` })) }));
    expect((pageA.of("agents").at(-1)!.payload as { agents: unknown[] }).agents).toHaveLength(AGENTS_MAX);
    // After a day with no report, the hub forgets the rows.
    advance(GONE_MS + PING_MS);
    const next = peer();
    await hub.joinPage(next, A);
    expect(next.of("agents")).toEqual([]);
    hub.stop();
  });

  it("fences delayed snapshots and replies across a hosted sender handover", async () => {
    const { now, timers, clock } = fakeTime();
    const hub = new LinkHub(now, undefined, timers);
    const page = peer(), orca = peer(), herdr = peer();
    await hub.joinPage(page, A);
    const old = await hub.joinCoordinator(orca, A);
    const next = await hub.joinCoordinator(herdr, A);
    const last = (client: ReturnType<typeof peer>, type: string) => client.of(type).at(-1)?.payload;
    const legacy = { agents: [{ id: "old", state: "done" }], replies: true, sender: "orca" };
    const id = "herdr:machine:session:reviewer";
    const hosted = { agent_host: "herdr", takeover: true, ownerEpoch: 0, agents: [
      { id, agent_host: "herdr", state: "idle", ready: true },
      { id: "herdr:machine:session:blocked", agent_host: "herdr", state: "blocked", ready: false },
    ] };
    try {
      await old.receive(msg("agents", legacy));
      const pending = await hub.queueAgentReply(A, "old", "Previous owner");
      await next.receive(msg("agents", hosted));
      expect(last(herdr, "agents-receipt")).toMatchObject({ ownerEpoch: 1, reply: null });
      expect(await hub.queueAgentReply(A, id, "Disabled")).toMatchObject({ status: 409 });

      const active = { ...hosted, ownerEpoch: 1, replies: true, sender: "herdr" };
      await next.receive(msg("agents", active));
      const current = await hub.queueAgentReply(A, id, "Current owner");
      expect(current).toMatchObject({ status: 202 });
      expect(await hub.queueAgentReply(A, "herdr:machine:session:blocked", "Blocked")).toEqual({
        status: 409, error: "answer this agent in herdr",
      });
      await old.receive(msg("agents", legacy));
      expect(last(orca, "agent-reply")).toBeNull();
      expect(last(page, "agents")).toMatchObject({ agents: hosted.agents });
      await next.receive(msg("agents", active));
      expect(last(herdr, "agents-receipt")).toMatchObject({ ownerEpoch: 1, reply: { id: "id" in current ? current.id : null, agent: id } });

      await next.receive(msg("agents", { agent_host: "herdr", ownerEpoch: 1, release: true, agents: [] }));
      await old.receive(msg("agents", legacy));
      await next.receive(msg("agents", active));
      expect(last(page, "agents")).toMatchObject({ agents: legacy.agents });
      expect(last(orca, "agent-reply")).toBeNull();
      clock.at += 120_000;
      await old.receive(msg("agents", legacy));
      expect(page.of("agent-reply-result")).toContainEqual(expect.objectContaining({
        payload: expect.objectContaining({ ...("id" in pending && { id: pending.id }), agent: "old", status: "unconfirmed" }),
      }));
    } finally {
      hub.stop();
    }
  });

  it("refuses a message before hello, and anything that is not wg-link/1", async () => {
    const hub = new LinkHub();
    const p = peer(), c = await hub.joinCoordinator(p, A);
    await c.receive(msg("state", { mode: "waiting" }));
    await c.receive("{");
    await c.receive(JSON.stringify({ v: 2, type: "hello" }));
    expect(p.closed.map((x) => x.reason)).toEqual(["send hello first", "message is not JSON", "not a wg-link/1 message"]);
  });

  it("shows presence: mode, head, and a coordinator that went away", async () => {
    let now = new Date("2026-11-20T10:00:00Z");
    const hub = new LinkHub(() => now);
    const page = peer();
    await hub.joinPage(page, A);
    const p = peer(), c = await hub.joinCoordinator(p, A);
    await c.receive(hello("s1"));
    await c.receive(msg("state", { mode: "waiting", head: "phase 1: 2 tasks", lines: [{ level: "wait", text: "human a" }] }));
    expect(page.of("presence").at(-1)!.payload).toMatchObject({ coordinators: [{ session: "s1", connected: true, mode: "waiting", head: "phase 1: 2 tasks" }] });
    now = new Date("2026-11-20T10:05:00Z");
    await c.closed();
    expect((await hub.presence(A)).coordinators).toEqual([expect.objectContaining({ connected: false, lastSeen: "2026-11-20T10:05:00.000Z" })]);
    now = new Date("2026-11-22T10:05:00Z");
    expect((await hub.presence(A)).coordinators).toEqual([]);
  });

  it("gives a reconnect of the same session the place of its old connection", async () => {
    const hub = new LinkHub();
    const old = peer(), fresh = peer();
    await (await hub.joinCoordinator(old, A)).receive(hello("s1"));
    await (await hub.joinCoordinator(fresh, A)).receive(hello("s1"));
    expect(old.closed).toHaveLength(1);
    expect((await hub.presence(A)).coordinators).toHaveLength(1);
  });

  it("passes asks and progress to the pages, and a new page gets them at once", async () => {
    const hub = new LinkHub();
    const c = await hub.joinCoordinator(peer(), A);
    await c.receive(hello("s1"));
    await c.receive(msg("asks", { asks: [{ id: "m1", key: "a", issue: "CD-1", from: "worker", body: "Which API?", at: "t" }] }));
    await c.receive(msg("progress", { nodes: [{ key: "a", issue: "CD-1", job: "dispatch", state: "running" }] }));
    const page = peer();
    await hub.joinPage(page, A);
    expect(page.of("asks")[0].payload).toEqual({ asks: [{ id: "m1", key: "a", issue: "CD-1", from: "worker", body: "Which API?", at: "t" }] });
    expect(page.of("progress")[0].payload).toEqual({ nodes: [{ key: "a", issue: "CD-1", job: "dispatch", state: "running", ci: null, evidence: null, at: null }] });
  });

  it("drops the oldest changed message first when the queue is full", async () => {
    const hub = new LinkHub();
    const answer = await hub.publish(A, "answer", { issue: "CD-1", key: null, body: "keep me" });
    for (let i = 0; i < QUEUE_MAX + 5; i++) await hub.publish(A, "changed", { by: "linear", what: "issue", issues: [`CD-${i}`] });
    const p = peer();
    await (await hub.joinCoordinator(p, A)).receive(hello("s"));
    expect(p.sent.filter((m) => m.type !== "presence")).toHaveLength(QUEUE_MAX);
    expect(p.of("answer").map((m) => m.id)).toEqual([answer.id]);
  });
});

describe("LinkHub heartbeat, prune, and shutdown", () => {
  afterEach(() => vi.restoreAllMocks());
  const started = () => {
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers);
    hub.start();
    return { time, hub };
  };

  it("terminates a socket DEAD_MS after it opened with no pong, also one that joins just after a ping", async () => {
    const { time, hub } = started();
    time.advance(PING_MS + 1);
    const late = peer(), page = peer();
    await (await hub.joinCoordinator(late, A)).receive(hello("late"));
    await hub.joinPage(page, A);
    time.advance(DEAD_MS - 1);
    expect([late.terminated, page.terminated]).toEqual([false, false]);
    expect(await hub.active()).toHaveLength(1);
    time.advance(1);
    expect([late.terminated, page.terminated]).toEqual([true, true]);
    expect((await hub.presence(A)).coordinators.map((c) => [c.session, c.connected])).toEqual([["late", false]]);
    // The Linear check stops for a project with no live coordinator.
    expect(await hub.active()).toEqual([]);
  });

  it("marks a coordinator that the deadline terminated as lost, also in working mode, and a normal close as not lost", async () => {
    const { time, hub } = started();
    const silent = peer(), done = peer();
    const s = await hub.joinCoordinator(silent, A), d = await hub.joinCoordinator(done, A);
    await s.receive(hello("silent"));
    await s.receive(msg("state", { mode: "working", head: "", lines: [] }));
    await d.receive(hello("done"));
    await d.receive(msg("state", { mode: "working", head: "", lines: [] }));
    await d.closed(); // wg next ended its wait and closed the socket
    time.advance(DEAD_MS);
    expect(silent.terminated).toBe(true);
    const lost = Object.fromEntries((await hub.presence(A)).coordinators.map((c) => [c.session, [c.connected, c.mode, c.lost]]));
    expect(lost).toEqual({ silent: [false, "working", true], done: [false, "working", false] });
    // A new hello of the same session is not lost.
    await (await hub.joinCoordinator(peer(), A)).receive(hello("silent"));
    expect((await hub.presence(A)).coordinators.find((c) => c.session === "silent")?.lost).toBe(false);
  });

  it("sets the deadline again at each pong, and counts no message as a pong", async () => {
    const { time, hub } = started();
    const live = peer(), talker = peer();
    const a = await hub.joinCoordinator(live, A), b = await hub.joinCoordinator(talker, A);
    await a.receive(hello("live"));
    await b.receive(hello("talker"));
    for (let t = 0; t < 4 * DEAD_MS; t += 10_000) {
      if (!talker.terminated) await b.receive(msg("state", { mode: "working", head: "", lines: [] }));
      if (t % PING_MS === 0) a.pong();
      time.advance(10_000);
      if (t + 10_000 < DEAD_MS) expect(talker.terminated).toBe(false);
    }
    expect(talker.terminated).toBe(true);
    expect(live.terminated).toBe(false);
    expect(live.pings).toBe(4 * DEAD_MS / PING_MS);
    expect((await hub.presence(A)).coordinators.map((c) => [c.session, c.connected])).toEqual([["live", true], ["talker", false]]);
    await b.closed(); // the transport reports the close later: nothing changes again
    expect(await hub.active()).toHaveLength(1);
  });

  it("keeps no pong deadline while the heartbeat is stopped: not after a late pong, not for a new socket", async () => {
    const { time, hub } = started();
    const old = peer(), c = await hub.joinCoordinator(old, A);
    await c.receive(hello("old"));
    hub.stop();
    expect(time.running()).toBe(0);
    c.pong(); // a pong that arrives after the stop
    const late = peer();
    await hub.joinPage(late, A); // a socket that opens after the stop
    expect(time.running()).toBe(0);
    time.advance(5 * DEAD_MS);
    expect([old.terminated, late.terminated, old.pings, late.pings]).toEqual([false, false, 0, 0]);
    expect(await hub.active()).toHaveLength(1);
  });

  it("at a restart of the heartbeat gives each open socket a new deadline, so a silent socket does not survive", async () => {
    const { time, hub } = started();
    const silent = peer(), answering = peer();
    await (await hub.joinCoordinator(silent, A)).receive(hello("silent"));
    const a = await hub.joinCoordinator(answering, B);
    await a.receive(hello("answering"));
    time.advance(DEAD_MS - 1);
    hub.stop();
    time.advance(10 * DEAD_MS);
    hub.start();
    expect(time.running()).toBe(3); // the heartbeat and one deadline for each socket
    time.advance(PING_MS);
    a.pong();
    time.advance(DEAD_MS - PING_MS - 1);
    expect(silent.terminated).toBe(false);
    time.advance(1);
    expect(silent.terminated).toBe(true); // DEAD_MS after the restart
    expect(answering.terminated).toBe(false);
    expect((await hub.active()).map((r) => r.id)).toEqual(["p2"]);
    hub.start(); // a second start changes nothing
    expect(time.running()).toBe(2);
  });

  it("pings no peer that cannot ping, and never terminates it", async () => {
    const { time, hub } = started();
    const plain: Peer = { send: () => {}, close: vi.fn() };
    await (await hub.joinCoordinator(plain, B)).receive(hello("p"));
    time.advance(5 * DEAD_MS);
    expect(plain.close).not.toHaveBeenCalled();
    expect(await hub.active()).toHaveLength(1);
  });

  it("binds one session to a socket: a dead socket that sent two hellos leaves no session connected", async () => {
    const { time, hub } = started();
    const p = peer(), c = await hub.joinCoordinator(p, A);
    await c.receive(hello("first"));
    await c.receive(hello("second"));
    expect((await hub.presence(A)).coordinators.map((x) => [x.session, x.connected])).toEqual([["second", true], ["first", false]]);
    time.advance(DEAD_MS);
    expect(p.terminated).toBe(true);
    expect((await hub.presence(A)).coordinators.every((x) => !x.connected)).toBe(true);
    expect(await hub.active()).toEqual([]);
    time.advance(GONE_MS + PING_MS);
    expect((await hub.presence(A)).coordinators).toEqual([]);
  });

  it("ignores a message of an unknown type with one log line, and keeps the connection", async () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    const hub = new LinkHub();
    const p = peer(), c = await hub.joinCoordinator(p, A);
    await c.receive(hello("s1\nlink: forged\u2028line"));
    await c.receive(msg("notice\r\nlink: forged\u2029x", { text: "from a newer wg" }));
    expect(p.closed).toEqual([]);
    expect(log).toHaveBeenCalledTimes(1);
    const line = String(log.mock.calls[0][0]);
    expect(line).toMatch(/^link: ignored a message of unknown type "notice/);
    expect(line).not.toMatch(/[\r\n\u2028\u2029]/);
    await c.receive(msg("state", { mode: "waiting", head: "h", lines: [] }));
    expect((await hub.presence(A)).coordinators[0]).toMatchObject({ connected: true, mode: "waiting" });
  });

  it("ignores a first message of an unknown type, before hello, and keeps the connection", async () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    const hub = new LinkHub();
    const p = peer(), c = await hub.joinCoordinator(p, A);
    await c.receive(msg("notice", { text: "from a newer wg" }));
    expect(p.closed).toEqual([]);
    expect(log).toHaveBeenCalledTimes(1);
    expect(String(log.mock.calls[0][0])).toBe('link: ignored a message of unknown type "notice" from "(no hello yet)"');
    await c.receive(msg("state", { mode: "working", head: "", lines: [] })); // a known type still needs hello
    expect(p.closed.map((x) => x.reason)).toEqual(["send hello first"]);
  });

  it("removes a coordinator gone for GONE_MS, and a room with no page, coordinator, queue, ask, or socket", async () => {
    const { time, hub } = started();
    const P3 = { workspace: "work", id: "p3" }, P4 = { workspace: "work", id: "p4" };
    const c = await hub.joinCoordinator(peer(), A);
    await c.receive(hello("old"));
    await c.closed();
    const queued = await hub.joinCoordinator(peer(), B);
    await queued.receive(hello("b"));
    await queued.closed();
    await hub.publish(B, "answer", { issue: "CD-1", key: null, body: "wait for a coordinator" });
    const asking = await hub.joinCoordinator(peer(), P4);
    await asking.receive(hello("d"));
    await asking.receive(msg("asks", { asks: [{ id: "q1", issue: "CD-4", from: "w", body: "Which?", at: "" }] }));
    await asking.closed();
    // A socket with no hello yet, of a transport with no ping: the heartbeat leaves it open.
    const waiting = await hub.joinCoordinator({ send: () => {}, close: () => {} }, P3);
    time.advance(GONE_MS + PING_MS);
    expect((await hub.presence(A)).coordinators).toEqual([]);
    expect((await hub.presence(P4)).coordinators).toEqual([]);
    const overview = peer();
    await hub.joinPage(overview, null);
    // Room A held nothing more; B holds a queue, p4 an ask, p3 an open socket.
    expect(overview.of("presence").map((m) => m.project.id).sort()).toEqual(["p2", "p3", "p4"]);
    expect(await hub.ask(P4, "q1")).toMatchObject({ issue: "CD-4" });
    await waiting.receive(hello("late"));
    expect((await hub.active()).map((r) => r.id)).toEqual(["p3"]);
  });

  it("at shutdown closes each socket with 1012, closes a socket that joins later too, and resolves at the last close", async () => {
    const { time, hub } = started();
    const coordinator = peer(), page = peer(), late = peer();
    const c = await hub.joinCoordinator(coordinator, A);
    await c.receive(hello("s"));
    const p = await hub.joinPage(page, A);
    let done = false;
    const stopped = hub.shutdown().then(() => { done = true; });
    expect(hub.closing).toBe(true);
    expect(hub.shutdown()).toBe(hub.shutdown()); // one shutdown
    expect(coordinator.closed).toEqual([{ code: RESTART_CODE, reason: "server restart" }]);
    expect(page.closed).toEqual([{ code: RESTART_CODE, reason: "server restart" }]);
    const l = await hub.joinPage(late, null); // the transport admitted it before it heard of the shutdown
    expect(late.closed).toEqual([{ code: RESTART_CODE, reason: "server restart" }]);
    await c.closed();
    await p.closed();
    await Promise.resolve();
    expect(done).toBe(false); // the late socket is still open
    await l.closed();
    await stopped;
    expect(time.running()).toBe(0); // no heartbeat, no deadline, no wait timer
  });

  it("waits for all in-flight release writes before flushing at shutdown", async () => {
    const memory = memoryLinkState();
    const gates: (() => void)[] = [];
    let closing = false;
    const hub = new LinkHub(undefined, undefined, fakeTime().timers, null, {
      ...memory,
      async edit(ref, change) {
        if (closing) await new Promise<void>((resolve) => gates.push(resolve));
        return memory.edit(ref, change);
      },
    });
    const first = await hub.joinPage(peer(), A);
    const second = await hub.joinPage(peer(), A);
    closing = true;
    let stopped = false;
    const shutdown = hub.shutdown().then(() => { stopped = true; });
    const a = first.closed();
    const b = second.closed();
    gates[0]();
    await a;
    await Promise.resolve();
    expect(stopped).toBe(false);
    gates[1]();
    await Promise.all([b, shutdown]);
    expect(stopped).toBe(true);
  });

  it("removes a socket when its initial snapshot cannot be delivered", async () => {
    const memory = memoryLinkState();
    const bus = memoryLinkBus();
    const hub = new LinkHub(undefined, undefined, fakeTime().timers, null, memory, {
      ...bus,
      async publish() { throw new Error("bus unavailable"); },
    });
    await expect(hub.joinPage(peer(), A)).rejects.toThrow("bus unavailable");
    expect((await memory.read(A))?.sockets.size).toBe(0);
    expect(await hub.shutdown()).toBe(true);
  });

  it("at shutdown resolves after SHUTDOWN_MS when a socket does not close", async () => {
    const time = fakeTime();
    const hub = new LinkHub(time.now, undefined, time.timers);
    await (await hub.joinCoordinator(peer(), A)).receive(hello("stuck"));
    let done = false;
    const stopped = hub.shutdown().then(() => { done = true; });
    time.advance(SHUTDOWN_MS - 1);
    await Promise.resolve();
    expect(done).toBe(false);
    time.advance(1);
    await stopped;
    expect(await new LinkHub().shutdown()).toBe(true); // no socket: at once; no store: nothing to write
  });

  it("on a signal runs shutdown once, then exits with 0", async () => {
    const handlers = new Map<string, () => void>();
    const exit = vi.fn();
    let finish = () => {};
    const shutdown = vi.fn(() => new Promise<void>((ok) => { finish = ok; }));
    stopOnSignals(shutdown, (signal, fn) => handlers.set(signal, fn), exit);
    expect([...handlers.keys()].sort()).toEqual(["SIGHUP", "SIGINT", "SIGTERM"]);
    handlers.get("SIGTERM")!();
    handlers.get("SIGINT")!();
    expect(shutdown).toHaveBeenCalledTimes(1);
    expect(exit).not.toHaveBeenCalled(); // not before the sockets closed
    finish();
    await vi.waitFor(() => expect(exit).toHaveBeenCalledWith(0));
    expect(exit).toHaveBeenCalledTimes(1);
  });
});

describe("linkRefusal", () => {
  const rules: Rules = { port: 4747, tailnet: null, hosted: { host: "wg.example.com" } };
  const headers = (h: Record<string, string>) => (name: string) => h[name];
  it("takes a page only from its own origin, and a coordinator only with no origin", () => {
    expect(linkRefusal("page", headers({ host: "wg.example.com", origin: "https://wg.example.com" }), rules)).toBeNull();
    expect(linkRefusal("page", headers({ host: "wg.example.com", origin: "https://evil.example" }), rules)).toBe("bad origin");
    expect(linkRefusal("page", headers({ host: "wg.example.com" }), rules)).toBe("bad origin");
    expect(linkRefusal("coordinator", headers({ host: "wg.example.com" }), rules)).toBeNull();
    expect(linkRefusal("coordinator", headers({ host: "wg.example.com", origin: "https://wg.example.com" }), rules)).toBe("a coordinator sends no Origin");
    expect(linkRefusal("coordinator", headers({ host: "evil.example" }), rules)).toBe("bad host");
    expect(linkRefusal("admin", headers({ host: "wg.example.com" }), rules)).toBe("role must be page or coordinator");
  });
});

describe("/api/link over a real socket", () => {
  const closers: (() => void | Promise<void>)[] = [];
  afterEach(async () => {
    for (const close of closers.splice(0).reverse()) await close();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  });

  /** Linear with two projects; issue i1 (CD-1) is in p1. Each comment create is recorded. */
  /** `team`: the team key of the issue of p1 in its graph. */
  function fakeLinear(team = "CD") {
    const comments: string[] = [];
    const marks = { answered: [] as string[], paused: false };
    let updatedAt = "2026-11-20T00:00:00Z", card = "";
    const none = { nodes: [], pageInfo: { hasNextPage: false, endCursor: null } };
    vi.stubEnv("LINEAR_API_KEY", "k");
    vi.stubGlobal("fetch", vi.fn(async (_url: string, init: RequestInit) => {
      const { query, variables } = JSON.parse(init.body as string);
      let data: unknown;
      if (query.includes("projects(first:50")) data = { teams: { nodes: [{ projects: { nodes: [
        { id: "p1", name: "Effort A", url: "u", status: { name: "Started", type: "started" } },
        { id: "p2", name: "Effort B", url: "u", status: { name: "Started", type: "started" } },
      ], pageInfo: { hasNextPage: false, endCursor: null } } }] } };
      else if (query.includes("issueLabelCreate")) data = { issueLabelCreate: { issueLabel: { id: "answered-id" } } };
      else if (query.includes("issueLabels(first:10")) data = { issueLabels: { nodes: [] } };
      else if (query.includes("addedLabelIds")) { marks.answered.push(variables.id); data = { issueUpdate: { success: true } }; }
      else if (query.includes("teams(first:10)")) data = { project: { id: variables.id, teams: { nodes: [{ key: "CD" }] },
        labels: { nodes: marks.paused ? [{ id: "paused-id", name: "paused", parent: null }] : [] } }, teams: { nodes: [{ id: "team" }] } };
      else if (query.includes("projectLabels(first:250")) data = { projectLabels: { nodes: [] } };
      else if (query.includes("projectLabelCreate")) data = { projectLabelCreate: { projectLabel: { id: "paused-id" } } };
      else if (query.includes("projectAddLabel")) { marks.paused = true; data = { projectAddLabel: { success: true } }; }
      else if (query.includes("projectRemoveLabel")) { marks.paused = false; data = { projectRemoveLabel: { success: true } }; }
      else if (query.includes("commentCreate")) {
        comments.push(variables.i.body);
        data = { commentCreate: { success: true, comment: { id: "c1", body: variables.i.body, createdAt: "t", user: { name: "C", displayName: "C" }, botActor: null, parent: null } } };
      } else if (query.includes("issue(id:$id){ team{key}")) data = { issue: { team: { key: "CD" }, project: { id: "p1" }, description: "", labels: { nodes: [] }, comments: { nodes: [] } } };
      // The check of all projects at once: each project always changed, so each check loads the graph again.
      else if (query.includes("project:{id:{in:$ids}}")) data = { issues: { ...none, nodes: (variables.ids as string[]).map((id) => ({ updatedAt: "2999-01-01T00:00:00Z", project: { id } })) },
        comments: none, ...Object.fromEntries((variables.ids as string[]).map((_, at) => [`d${at}`, { documents: { nodes: [] } }])) };
      else if (query.includes("updatedAt:{gt:$t}")) data = { issues: { nodes: [{ id: "i1" }] }, comments: { nodes: [] }, project: { documents: { nodes: [] } } };
      else if (query.includes("viewer{")) data = { viewer: { id: "me" }, project: { id: variables.id, name: "Effort A", url: "u", projectMilestones: { nodes: [] } } };
      else if (query.includes("issues(first:25")) data = { project: { issues: { nodes: variables.id === "p1" ? [{
        id: "i1", identifier: `${team}-1`, title: "t", description: null, priority: 0, url: "u", sortOrder: 0, updatedAt,
        team: { id: "team", key: team }, state: { id: "s", name: "Needs Human", type: "started", color: "" }, assignee: null,
        labels: { nodes: [] }, projectMilestone: null,
        relations: { nodes: [], pageInfo: { hasNextPage: false, endCursor: null } },
        inverseRelations: { nodes: [], pageInfo: { hasNextPage: false, endCursor: null } },
        comments: { nodes: card ? [{ id: "card", body: card }] : [] }, attachments: { nodes: [] }, project: { id: "p1" },
      }] : [], pageInfo: { hasNextPage: false, endCursor: null } } } };
      else if (query.includes("members(first")) data = { teams: { nodes: [] } };
      else data = { issueLabels: { nodes: [], pageInfo: { hasNextPage: false } } };
      return { ok: true, json: async () => ({ data }) };
    }));
    return { comments, marks, touch: (at: string) => { updatedAt = at; }, writeCard: (body: string) => { card = body; } };
  }

  async function start(clock = { at: Date.now() }, linkTimers?: Timers, shared?: Pick<AppOptions, "linkState" | "linkBus" | "redisUrl" | "redisPrefix" | "redisTiming" | "linkMaxAgeMs" | "waitUntil">) {
    const rules: Rules = { port: 0, tailnet: null };
    const app = createApp(rules, { team: "CD", dist: "/nonexistent/", workspaces: [{ id: "work", name: "Work", team: "CD", key: process.env.LINEAR_API_KEY ?? "", teamLabels: true }], watchMs: 0, now: () => clock.at, linkTimers, ...shared });
    const server = serve({ fetch: app.fetch, port: 0, hostname: "127.0.0.1" });
    app.injectWebSocket(server as never);
    await new Promise<void>((ok) => server.once("listening", () => ok()));
    const port = (server.address() as AddressInfo).port;
    rules.port = port;
    closers.push(() => { app.link.stop(); server.close(); });
    return { app, port };
  }

  /** A coordinator socket. `next(type)` resolves with the next message of that type. */
  async function coordinator(port: number, project: string) {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=${encodeURIComponent(project)}`);
    const inbox: Envelope[] = [];
    const waiting: { type: string; ok: (m: Envelope) => void }[] = [];
    ws.on("message", (data) => {
      const m = JSON.parse(String(data)) as Envelope;
      const at = waiting.findIndex((w) => w.type === m.type);
      if (at >= 0) waiting.splice(at, 1)[0].ok(m); else inbox.push(m);
    });
    await new Promise((ok, fail) => { ws.once("open", ok); ws.once("error", fail); });
    closers.push(() => ws.close());
    ws.send(JSON.stringify({ v: 1, type: "hello", id: "h", project: { workspace: "work", id: "" }, at: "", payload: { plan: project, session: project, host: "test", wg: "1" } }));
    return {
      ws, inbox,
      next: (type: string) => new Promise<Envelope>((ok) => {
        const at = inbox.findIndex((m) => m.type === type);
        if (at >= 0) ok(inbox.splice(at, 1)[0]); else waiting.push({ type, ok });
      }),
    };
  }

  async function sharedLink(shared: Pick<AppOptions, "linkState" | "linkBus" | "redisUrl" | "redisPrefix">) {
    const linear = fakeLinear("WG");
    const clock = { at: Date.now() };
    const a = await start(clock, undefined, shared);
    const b = await start(clock, undefined, shared);
    const origin = `http://127.0.0.1:${b.port}`;
    const headers = { host: `127.0.0.1:${b.port}`, "x-workspace": "work", origin };
    if (shared.redisUrl) await vi.waitFor(async () => {
      for (const { app, port } of [a, b]) {
        const response = await app.request("/api/status", { headers: { host: `127.0.0.1:${port}` } });
        expect((await response.json()).redisReady).toBe(true);
      }
    });
    const page = new WebSocket(`ws://127.0.0.1:${b.port}/api/link?role=page&workspace=work&project=p1`, { headers: { origin } });
    const notices: Envelope[] = [];
    page.on("message", (data) => notices.push(JSON.parse(String(data))));
    await new Promise((ok, fail) => { page.once("open", ok); page.once("error", fail); });
    closers.push(() => page.close());
    const graph = async () => (await (await b.app.request("/api/projects/p1/graph", { headers })).json()).issues[0].updatedAt;
    expect(await graph()).toBe("2026-11-20T00:00:00Z");
    const wg = await coordinator(a.port, "p1");
    await vi.waitFor(() => expect(notices).toContainEqual(expect.objectContaining({
      type: "presence", payload: { queued: 0, coordinators: [expect.objectContaining({ session: "p1", connected: true })] },
    })));
    const response = await b.app.request("/api/projects/p1/commands", {
      method: "POST", headers: { ...headers, "content-type": "application/json" }, body: JSON.stringify({ name: "next" }),
    });
    expect(await response.json()).toEqual({ ok: true, queued: 1 });
    const command = await wg.next("command");
    expect(command.payload).toMatchObject({ name: "next" });
    await vi.waitFor(() => expect(notices.at(-1)).toMatchObject({ type: "presence", payload: { queued: 1 } }));
    const beforeAck = notices.length;
    wg.ws.send(msg("ack", { ids: [command.id] }));
    await vi.waitFor(() => expect(notices.slice(beforeAck)).toContainEqual(expect.objectContaining({
      type: "presence", payload: expect.objectContaining({ queued: 0 }),
    })));
    await vi.waitFor(async () => {
      const presence = await b.app.request("/api/projects/p1/presence", { headers });
      expect(await presence.json()).toMatchObject({ queued: 0, waiting: 0 });
    });
    linear.touch("2026-11-20T02:00:00Z");
    expect(await graph()).toBe("2026-11-20T00:00:00Z");
    wg.ws.send(msg("wrote", { issues: ["WG-1"] }));
    await vi.waitFor(() => expect(notices).toContainEqual(expect.objectContaining({
      type: "changed", payload: { by: "coordinator", what: "issue", issues: ["WG-1"] },
    })));
    expect(await graph()).toBe("2026-11-20T02:00:00Z");

    await Promise.all([a.app.link.check(), b.app.link.check()]);
    linear.touch("2026-11-20T03:00:00Z");
    clock.at += 11_000;
    await Promise.all([a.app.link.check(), b.app.link.check()]);
    const presence = await b.app.request("/api/projects/p1/presence", { headers });
    expect(await presence.json()).toMatchObject({ queued: 1, waiting: 0 });

    linear.touch("2026-11-20T04:00:00Z");
    const ownerOrigin = `http://127.0.0.1:${a.port}`;
    const result = await a.app.request("/api/issues/i1/comments", {
      method: "POST", body: JSON.stringify({ body: "Page write" }),
      headers: { host: `127.0.0.1:${a.port}`, origin: ownerOrigin, "content-type": "application/json", "x-workspace": "work", "x-project": "p1" },
    });
    expect(result.status).toBe(200);
    await vi.waitFor(() => expect(notices).toContainEqual(expect.objectContaining({
      type: "changed", payload: expect.objectContaining({ by: "page" }),
    })));
    expect(await graph()).toBe("2026-11-20T04:00:00Z");

    const signed = peer();
    signed.session = "signed-session";
    await b.app.link.hub.joinPage(signed, A);
    await a.app.link.hub.endSession(signed.session, clock.at + 10_000, clock.at);
    await vi.waitFor(() => expect(signed.closed).toEqual([{ code: 1008, reason: "session ended" }]));
    expect(await b.app.link.hub.sessionEnded(signed.session, clock.at)).toBe(true);
  }

  it("shares commands, presence, acknowledgments and graph changes through memory", () =>
    sharedLink({ linkState: memoryLinkState(), linkBus: memoryLinkBus() }));

  it("sends a real coordinator socket the recycle code when a message arrives after its deadline", async () => {
    fakeLinear("WG");
    const time = fakeTime();
    const { app, port } = await start(time.clock, time.timers, { linkMaxAgeMs: 60_000 });
    const { ws } = await coordinator(port, A.id);
    await vi.waitFor(async () => {
      expect((await app.link.hub.presence(A)).coordinators).toMatchObject([{ connected: true }]);
    });
    const closed = new Promise((resolve) => ws.once("close", (code, reason) => resolve([code, reason.toString()])));
    time.clock.at += 60_000;
    ws.send(msg("state"));
    expect(await closed).toEqual([4001, "reconnect"]);
    expect((await app.link.hub.presence(A)).coordinators).toMatchObject([{ connected: true, lastSeen: time.now().toISOString() }]);
  });

  it("sends a graph change to a page joining after a planned close", async () => {
    fakeLinear("WG");
    const { port } = await start();
    const origin = `http://127.0.0.1:${port}`;
    const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=page&workspace=work&project=p1&resume=1`, { headers: { origin } });
    const notices: Envelope[] = [];
    closers.push(() => ws.close());
    ws.on("message", (data) => notices.push(JSON.parse(String(data))));
    await vi.waitFor(() => expect(notices.map(({ type }) => type)).toEqual(["presence", "asks", "progress", "changed"]));
  });

  it("keeps the Linear check baseline when it checks during reconnect grace", async () => {
    const linear = fakeLinear("WG");
    const time = fakeTime();
    const { app } = await start(time.clock, time.timers, { linkMaxAgeMs: 60_000 });
    const hub = app.link.hub;
    const first = await hub.joinCoordinator(peer(), A);
    await first.receive(hello("s"));
    await app.link.check();
    await first.closed();
    await app.link.check();

    linear.touch("2026-11-20T03:00:00Z");
    time.clock.at += 11_000;
    const next = peer();
    await (await hub.joinCoordinator(next, A)).receive(hello("s"));
    await app.link.check();
    expect(next.of("changed")).toHaveLength(1);
  });

  async function reconnectAcrossHubs(shared: Partial<AppOptions>) {
    fakeLinear("WG");
    const time = fakeTime();
    const options = { ...shared, linkMaxAgeMs: 60_000 };
    const a = await start(time.clock, time.timers, options);
    const b = await start(time.clock, time.timers, options);
    const headers = { host: `127.0.0.1:${b.port}`, "x-workspace": "work" };
    const presence = async () => (await b.app.request("/api/projects/p1/presence", { headers })).json();
    if (shared.redisUrl) await vi.waitFor(async () => {
      for (const { app, port } of [a, b]) {
        const response = await app.request("/api/status", { headers: { host: `127.0.0.1:${port}` } });
        expect((await response.json()).redisReady).toBe(true);
      }
    });
    const page = peer();
    await b.app.link.hub.joinPage(page, A);
    const first = await a.app.link.hub.joinCoordinator(peer(), A);
    await first.receive(hello("s"));
    const since = time.now().toISOString();
    time.advance(1000);
    await first.closed();
    expect(await presence()).toMatchObject({ coordinators: [{ connected: true }] });
    time.advance(14_999);
    const next = await b.app.link.hub.joinCoordinator(peer(), A);
    await next.receive(hello("s"));
    time.advance(1);
    await b.app.link.hub.beat();
    expect(await presence()).toMatchObject({ coordinators: [{ connected: true, since }] });
    const closedAt = time.now().toISOString();
    await next.closed();
    if (shared.redisUrl) {
      time.clock.at += 15_000;
      await a.app.link.hub.beat();
    } else {
      time.advance(15_000);
    }
    expect(await presence()).toMatchObject({ coordinators: [{ connected: false, lastSeen: closedAt }] });
    await vi.waitFor(() => {
      const gone = page.of("presence").filter(({ payload }) =>
        (payload as { coordinators: { connected: boolean }[] }).coordinators.some(({ connected }) => !connected));
      expect(gone).toHaveLength(1);
      expect(gone[0].payload).toMatchObject({ coordinators: [{ lastSeen: closedAt }] });
    });
  }

  it("keeps reconnect grace across hubs in memory", () =>
    reconnectAcrossHubs({ linkState: memoryLinkState(), linkBus: memoryLinkBus() }));

  it.skipIf(!testRedis)("keeps reconnect grace across hubs in Redis", async () => {
    const redis = await startTestRedis();
    closers.push(redis.close);
    await reconnectAcrossHubs({ redisUrl: redis.url, redisPrefix: `test:${randomUUID()}:` });
  });

  it.skipIf(!testRedis)("shares commands, presence, acknowledgments and graph changes through Redis", async () => {
    const redis = await startTestRedis();
    closers.push(redis.close);
    await sharedLink({ redisUrl: redis.url, redisPrefix: `test:${randomUUID()}:` });
  });

  it.skipIf(!localRedis)("renews 100 sockets in one room without rewriting it", async () => {
    const server = await startLocalRedis();
    closers.push(server.close);
    const redis = connectRedis(server.url);
    closers.push(redis.close);
    const state = redisLinkState(redis);
    const hub = new LinkHub(undefined, undefined, undefined, null, state, redisLinkBus(redis));
    const page = peer();
    await Promise.all(Array.from({ length: 100 }, () => hub.joinPage(page, A)));
    const before = (await state.read(A))?.sequence;
    const commandCounts = async () => {
      const info = await redis.run((client) => client.info("commandstats"));
      return Object.fromEntries([...info.matchAll(/^cmdstat_(\w+):calls=(\d+)/gm)].map(([, name, count]) => [name, Number(count)]));
    };
    const first = await commandCounts();
    await hub.beat();
    const after = await commandCounts();
    expect(after.eval - first.eval).toBeLessThanOrEqual(1);
    expect(after.get - first.get).toBeLessThan(5);
    expect((await state.read(A))?.sequence).toBe(before);
    expect((await state.read(A))?.sockets.size).toBe(100);
    expect(await redis.run((client) => client.keys("wg:link:*:seen"))).toEqual([]);
  });

  it.skipIf(!testRedis)("replays the queue on a second hello on the same socket", async () => {
    const server = await startTestRedis();
    closers.push(server.close);
    const prefix = `test:${randomUUID()}:`;
    const redis = connectRedis(server.url, prefix);
    closers.push(redis.close);
    const hub = new LinkHub(undefined, undefined, undefined, null, redisLinkState(redis, prefix), redisLinkBus(redis, prefix));
    const queued = await hub.publish(A, "command", { name: "next", key: null, issue: null });
    const target = peer();
    const pair = await hub.joinCoordinator(target, A);
    await pair.receive(hello("one"));
    await vi.waitFor(() => expect(target.of("command")).toEqual([queued]));
    await pair.receive(hello("one"));
    await vi.waitFor(() => expect(target.of("command")).toEqual([queued, queued]));
  });

  it("limits peer activity to one lease renewal per heartbeat interval", async () => {
    const time = fakeTime();
    const renew = vi.fn(async (sockets: { socket: string }[]) => new Set(sockets.map(({ socket }) => socket)));
    const hub = new LinkHub(time.now, undefined, time.timers, null, { ...memoryLinkState(), renew });
    const page = await hub.joinPage(peer(), A);
    for (let i = 0; i < 100; i++) page.pong();
    expect(renew.mock.calls).toHaveLength(1);
    time.advance(PING_MS - 4);
    await hub.beat();
    expect(renew.mock.calls).toHaveLength(2);
    page.pong();
    expect(renew.mock.calls).toHaveLength(2);
    time.advance(PING_MS);
    page.pong();
    expect(renew.mock.calls).toHaveLength(3);
  });

  it("returns the saved Linear result when a follow-up notice fails", async () => {
    const linear = fakeLinear();
    const state = memoryLinkState();
    const { app, port } = await start(undefined, undefined, {
      linkState: { ...state, async append() { throw new Error("queue unavailable"); } },
    });
    const host = `127.0.0.1:${port}`;
    const log = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const response = await app.request("/api/projects/p1/commands", {
        method: "POST", body: JSON.stringify({ name: "pause" }),
        headers: { host, origin: `http://${host}`, "x-workspace": "work", "content-type": "application/json" },
      });
      expect(linear.marks.paused).toBe(true);
      expect(response.status).toBe(200);
      expect(log.mock.calls).toEqual([["Linear write saved, but the link notice was lost"]]);
    } finally { log.mockRestore(); }
  });

  it("prunes even when socket renewal fails", async () => {
    const memory = memoryLinkState();
    const prune = vi.fn(memory.prune);
    const hub = new LinkHub(undefined, undefined, undefined, null, {
      ...memory, prune, async renew() { throw new Error("renewal failed"); },
    });
    await hub.joinPage(peer(), A);
    await expect(hub.beat()).rejects.toThrow("renewal failed");
    expect(prune).toHaveBeenCalledOnce();
  });

  it.skipIf(!testRedis)("passes the Linear check to a live socket after the first hub misses shutdown", async () => {
    const server = await startTestRedis();
    closers.push(server.close);
    const prefix = `test:${randomUUID()}:`;
    const redis = connectRedis(server.url, prefix);
    closers.push(redis.close);
    const bus = redisLinkBus(redis, prefix);
    const firstTime = fakeTime();
    const first = new LinkHub(firstTime.now, undefined, firstTime.timers, null, redisLinkState(redis, prefix, 400), bus);
    const second = new LinkHub(firstTime.now, undefined, undefined, null, redisLinkState(redis, prefix), bus);
    const dead = peer();
    await (await first.joinCoordinator(dead, A)).receive(hello("first"));
    await (await second.joinCoordinator(peer(), A)).receive(hello("second"));
    expect(await first.active({ forCheck: true })).toEqual([A]);
    expect(await second.active({ forCheck: true })).toEqual([]);
    const shutdown = first.shutdown();
    firstTime.advance(SHUTDOWN_MS);
    expect(await shutdown).toBe(true);
    expect(dead.closed).toEqual([{ code: RESTART_CODE, reason: "server restart" }]);
    await vi.waitFor(async () => {
      expect(await second.active({ forCheck: true })).toEqual([A]);
      expect((await second.presence(A)).coordinators).toMatchObject([
        { session: "second", connected: true }, { session: "first", connected: false, lost: true },
      ]);
    });
  });

  it.skipIf(!testRedis)("keeps reconnect grace when a coordinator lease expires before transport close", async () => {
    const server = await startTestRedis();
    closers.push(server.close);
    const prefix = `test:${randomUUID()}:`;
    const redis = connectRedis(server.url, prefix);
    closers.push(redis.close);
    const bus = redisLinkBus(redis, prefix);
    const state = () => redisLinkState(redis, prefix, 250, 15_000);
    const first = new LinkHub(undefined, undefined, undefined, null, state(), bus, { maxAgeMs: 60_000 });
    const second = new LinkHub(undefined, undefined, undefined, null, state(), bus, { maxAgeMs: 60_000 });
    const conn = await first.joinCoordinator(peer(), A);
    await conn.receive(hello("s"));
    const [{ since }] = (await first.presence(A)).coordinators;
    await vi.waitFor(async () => expect(await first.active({ forCheck: true })).toEqual([]));
    expect(await first.active({ forCheck: true, includeGrace: true })).toEqual([A]);
    expect(await second.active()).toEqual([A]);
    expect((await second.presence(A)).coordinators).toMatchObject([{ session: "s", connected: true }]);
    await (await second.joinCoordinator(peer(), A)).receive(hello("s"));
    await conn.closed();
    expect(await second.active({ forCheck: true })).toEqual([A]);
    expect((await second.presence(A)).coordinators).toMatchObject([{ session: "s", connected: true, since }]);
  });

  it.skipIf(!testRedis)("delivers Redis commands in queue order and suppresses older room snapshots", async () => {
    const server = await startTestRedis();
    closers.push(server.close);
    const prefix = `test:${randomUUID()}:`;
    const redis = connectRedis(server.url, prefix);
    closers.push(redis.close);
    const bus = redisLinkBus(redis, prefix);
    const state = redisLinkState(redis, prefix);
    let release = () => {};
    let delayed = false;
    const delay: LinkBus = {
      ...bus,
      async publish(events) {
        if (!delayed) {
          delayed = true;
          await new Promise<void>((resolve) => { release = resolve; });
        }
        await bus.publish(events);
      },
    };
    const receiver = new LinkHub(undefined, undefined, undefined, null, state, bus);
    const first = new LinkHub(undefined, undefined, undefined, null, state, delay);
    const second = new LinkHub(undefined, undefined, undefined, null, state, bus);
    const wg = peer(), page = peer();
    await (await receiver.joinCoordinator(wg, A)).receive(hello("coordinator"));
    await receiver.joinPage(page, A);
    await vi.waitFor(() => expect(page.of("asks")).toHaveLength(1));
    page.sent.length = 0;

    const a = first.publish(A, "command", { name: "next", key: "first", issue: null });
    await vi.waitFor(() => expect(delayed).toBe(true));
    await second.publish(A, "command", { name: "next", key: "second", issue: null });
    await vi.waitFor(() => expect(page.of("presence").map(({ payload }) => payload)).toMatchObject([{ queued: 2 }]));
    release();
    await a;
    // Wait for an event after both publications, so late delivery cannot hide a failure.
    await second.publish(A, "command", { name: "next", key: "third", issue: null });
    await vi.waitFor(() => expect(wg.of("command")).toHaveLength(3));
    expect(wg.of("command").map((message) => message.payload)).toMatchObject([
      { key: "first" }, { key: "second" }, { key: "third" },
    ]);
    expect(page.of("presence").map((message) => message.payload)).toMatchObject([
      { queued: 2 }, { queued: 3 },
    ]);

    delayed = false;
    const late = peer();
    const joined = first.joinPage(late, A);
    await vi.waitFor(() => expect(delayed).toBe(true));
    await second.publish(A, "command", { name: "next", key: "fourth", issue: null });
    await vi.waitFor(() => expect(late.of("presence").map(({ payload }) => payload)).toMatchObject([{ queued: 4 }]));
    release();
    await joined;
    await vi.waitFor(() => expect(late.of("asks")).toHaveLength(1));
    expect(late.of("presence")).toHaveLength(1);

    const offline = new LinkHub(undefined, undefined, undefined, null, state, {
      ...bus, async publish() { throw new Error("dropped event"); },
    });
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      await offline.publish(A, "command", { name: "next", key: "fifth", issue: null });
      expect(wg.of("command")).toHaveLength(4);
      await receiver.beat();
      expect(wg.of("command").at(-1)?.payload).toMatchObject({ key: "fifth" });
    } finally {
      log.mockRestore();
    }
  });

  it("keeps the function awake until the write of the last close ends", async () => {
    fakeLinear("WG");
    const state = memoryLinkState();
    const jobs: { ended: boolean }[] = [];
    let closing = false, write = () => {};
    const { app, port } = await start(undefined, undefined, {
      waitUntil: (work) => { const job = { ended: false }; jobs.push(job); void work.then(() => { job.ended = true; }); },
      linkState: { ...state, async edit(ref, change) {
        if (closing) await new Promise<void>((resolve) => { write = resolve; });
        return state.edit(ref, change);
      } },
    });
    const { ws } = await coordinator(port, A.id);
    await vi.waitFor(async () => expect((await app.link.hub.presence(A)).coordinators).toMatchObject([{ connected: true }]));
    // The job is registered while the request is open: a job of the close event could come too late for the host.
    expect(jobs).toEqual([{ ended: false }]);
    closing = true;
    ws.close();
    await vi.waitFor(() => expect(app.link.hub.hasSockets).toBe(false));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(jobs).toEqual([{ ended: false }]);
    write();
    await vi.waitFor(() => expect(jobs).toEqual([{ ended: true }]));
    expect((await app.link.hub.presence(A)).coordinators).toMatchObject([{ connected: false }]);
  });

  it("closes a socket for a reconnect when the room does not take its message", async () => {
    fakeLinear("WG");
    const state = memoryLinkState();
    let busy = false;
    const { app, port } = await start(undefined, undefined, {
      linkState: { ...state, setAsks: async (...args) => { if (busy) throw new LinkRoomBusy(); return state.setAsks(...args); } },
    });
    const { ws } = await coordinator(port, A.id);
    await vi.waitFor(async () => expect((await app.link.hub.presence(A)).coordinators).toMatchObject([{ connected: true }]));
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      busy = true;
      const closed = new Promise((resolve) => ws.once("close", resolve));
      ws.send(msg("asks", { asks: [] }));
      expect(await closed).toBe(RESTART_CODE);
      expect(error).toHaveBeenCalledWith("link:", expect.any(LinkRoomBusy));
    } finally { error.mockRestore(); }
  });

  it("confirms agents only after the save, and only to a sender that asks for it", async () => {
    fakeLinear("WG");
    const state = memoryLinkState();
    let save: "now" | "later" | "never" = "now", release = () => {};
    const edit: typeof state.edit = async (ref, change) => {
      if (save === "never") throw new LinkRoomBusy();
      if (save === "later") await new Promise<void>((resolve) => { release = resolve; });
      return state.edit(ref, change);
    };
    const { port } = await start(undefined, undefined, { linkState: { ...state, edit,
      editExisting: async (ref, change) => { if (save === "never") throw new LinkRoomBusy(); return state.editExisting(ref, change); } } });
    const sender = async (query = "&receipts=1") => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=${A.id}${query}`);
      const inbox: string[] = [];
      const closed = new Promise((resolve) => ws.once("close", (code, reason) => { inbox.push(String(reason)); resolve(code); }));
      ws.on("message", (data) => inbox.push((JSON.parse(String(data)) as Envelope).type));
      let offer: unknown;
      ws.once("upgrade", (response) => { offer = response.headers["x-wg-receipts"]; });
      await new Promise((ok, fail) => { ws.once("open", ok); ws.once("error", fail); });
      expect(offer).toBe(query ? "1" : undefined);
      closers.push(() => ws.close());
      return { ws, inbox, closed };
    };
    const rows = async () => (await state.read(A))?.agents?.agents.map(({ id }) => id);
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const first = await sender();
      first.ws.send(msg("agents", { agents: [{ id: "one" }] }));
      await vi.waitFor(() => expect(first.inbox).toEqual(["receipts", "agents-saved"]));
      expect(await rows()).toEqual(["one"]);

      // The room is busy from the join on: the offer comes at once, and the receipt only after the save.
      save = "later";
      const slow = await sender();
      slow.ws.send(msg("agents", { agents: [{ id: "two" }] }));
      // `wg` knows an older server by this refusal without an offer before it. A refusal never comes before the save.
      slow.ws.send(msg("state", {}));
      await vi.waitFor(() => expect(slow.inbox).toEqual(["receipts"]));
      save = "now";
      release();
      expect(await slow.closed).toBe(1008);
      expect(slow.inbox).toEqual(["receipts", "agents-saved", "send hello first"]);
      expect(await rows()).toEqual(["two"]);

      const lost = await sender();
      await vi.waitFor(async () => expect((await state.read(A))?.sockets.size).toBe(2));
      save = "never";
      lost.ws.send(msg("agents", { agents: [] }));
      expect(await lost.closed).toBe(RESTART_CODE);
      expect(lost.inbox).toEqual(["receipts", "link unavailable"]);
      expect(await rows()).toEqual(["two"]);

      // wg 0.9.7 asks for no receipt. It reads the first message as the answer to its reply poll.
      save = "now";
      const old = await sender("");
      old.ws.send(msg("agents", { agents: [{ id: "three" }], replies: true, sender: "s" }));
      await vi.waitFor(() => expect(old.inbox).toEqual(["agent-reply"]));
      expect(await rows()).toEqual(["three"]);
    } finally { save = "now"; release(); error.mockRestore(); }
  });

  it("accepts a queued command when its delivery fails and the coordinator reads the queue again", async () => {
    const state = memoryLinkState();
    const bus = memoryLinkBus();
    let failure = false;
    const shared = {
      linkState: { ...state, async read(ref: typeof A) {
        if (failure) throw new Error("room read unavailable");
        return state.read(ref);
      } }, linkBus: {
        ...bus, async publish(events: Parameters<LinkBus["publish"]>[0]) {
          if (failure) throw new Error("bus unavailable");
          await bus.publish(events);
        },
      },
    };
    fakeLinear("WG");
    const { app, port } = await start(undefined, undefined, shared);
    const host = `127.0.0.1:${port}`;
    const headers = { host, origin: `http://${host}`, "x-workspace": "work", "content-type": "application/json" };
    failure = true;
    const response = await app.request("/api/projects/p1/commands", {
      method: "POST", headers, body: JSON.stringify({ name: "next" }),
    });
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ ok: true, queued: 1 });
    failure = false;
    const wg = await coordinator(port, "p1");
    expect((await wg.next("command")).payload).toMatchObject({ name: "next" });
  });

  it.skipIf(!localRedis)("closes sockets after Redis stops and delivers the queued command after recovery", async () => {
    fakeLinear("WG");
    const redis = await startLocalRedis();
    closers.push(redis.close);
    // Short Redis waits (3 s each by default) keep the outage steps inside the test time limit on a busy machine.
    const { app, port } = await start(undefined, undefined, { redisUrl: redis.url, redisTiming: { retryMaxMs: 100, readyWaitMs: 200 } });
    const host = `127.0.0.1:${port}`;
    const headers = { host, origin: `http://${host}`, "x-workspace": "work" };
    const status = async () => (await app.request("/api/status", { headers })).json();
    await vi.waitFor(async () => expect(await status()).toMatchObject({ linkStore: "redis", redisReady: true }));
    const wg = await coordinator(port, "p1");
    const request = await app.request("/api/projects/p1/commands", {
      method: "POST", headers: { ...headers, "content-type": "application/json" }, body: JSON.stringify({ name: "next" }),
    });
    expect(request.status).toBe(200);
    const command = await wg.next("command");
    const closed = new Promise<number>((resolve) => wg.ws.once("close", resolve));
    await redis.stop();
    expect(await closed).toBe(RESTART_CODE);
    expect(await status()).toMatchObject({ linkStore: "redis", redisReady: false });
    expect((await app.request("/api/projects/p1/graph", { headers })).status).toBe(200);
    expect((await app.request("/api/link?role=coordinator&workspace=work&project=p1", { headers: { host } })).status).toBe(503);
    await redis.start();
    await vi.waitFor(async () => expect(await status()).toMatchObject({ redisReady: true }), { timeout: 4_000 });
    const reconnected = await coordinator(port, "p1");
    expect(await reconnected.next("command")).toEqual(command);
  });

  it("tells only the coordinator of the project about a comment written in the page", async () => {
    const linear = fakeLinear();
    const { app, port } = await start();
    const a = await coordinator(port, "Effort A"); // by name
    const b = await coordinator(port, "p2"); // by id
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(2));
    const response = await app.request("/api/issues/i1/comments", {
      method: "POST", body: JSON.stringify({ body: "Use the v2 API." }),
      headers: { host: `127.0.0.1:${port}`, origin: `http://127.0.0.1:${port}`, "content-type": "application/json", "x-workspace": "work", "x-project": "p1" },
    });
    expect(response.status).toBe(200);
    expect(linear.comments).toEqual(["Use the v2 API."]);
    expect((await a.next("changed")).payload).toEqual({ by: "page", what: "comment", issues: ["CD-1"] });
    // CD-1 is Needs Human, so the comment is their answer.
    expect((await a.next("answer")).payload).toEqual({ issue: "CD-1", key: null, body: "Use the v2 API." });
    expect(linear.marks.answered).toEqual(["i1"]); // the record in Linear: wg next finds it after a restart
    await new Promise((ok) => setTimeout(ok, 50));
    expect(b.inbox.filter((m) => m.type === "changed")).toEqual([]);
  });

  it("records a reply to a worker question in Linear and passes it to the coordinator", async () => {
    const linear = fakeLinear();
    const { app, port } = await start();
    const a = await coordinator(port, "Effort A");
    a.ws.send(JSON.stringify({ v: 1, type: "asks", id: "x", project: {}, at: "", payload: { asks: [{ id: "msg_q", key: "a", issue: "CD-1", from: "ctx_1", body: "Which API?", at: "t" }] } }));
    await vi.waitFor(async () => expect(await app.link.hub.ask({ workspace: "work", id: "p1" }, "msg_q")).not.toBeNull());
    const headers = { host: `127.0.0.1:${port}`, origin: `http://127.0.0.1:${port}`, "content-type": "application/json", "x-workspace": "work" };
    const response = await app.request("/api/projects/p1/asks/msg_q/reply", { method: "POST", headers, body: JSON.stringify({ body: "Use v2." }) });
    expect(await response.json()).toEqual({ ok: true, recorded: true });
    expect(linear.comments).toEqual(["**Reply to a worker question** (from the page)\n\n> Which API?\n\nUse v2."]);
    expect((await a.next("reply")).payload).toEqual({ ask: "msg_q", issue: "CD-1", key: "a", body: "Use v2." });
    expect(await app.link.hub.ask({ workspace: "work", id: "p1" }, "msg_q")).toBeNull();
    const again = await app.request("/api/projects/p1/asks/msg_q/reply", { method: "POST", headers, body: JSON.stringify({ body: "Again" }) });
    expect(again.status).toBe(404);
  });

  it("passes commands to the coordinator; a dispatch is also a comment on its issue", async () => {
    const linear = fakeLinear();
    const { app, port } = await start();
    const a = await coordinator(port, "Effort A");
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(1));
    const headers = { host: `127.0.0.1:${port}`, origin: `http://127.0.0.1:${port}`, "content-type": "application/json", "x-workspace": "work" };
    const post = (body: unknown) => app.request("/api/projects/p1/commands", { method: "POST", headers, body: JSON.stringify(body) });
    expect((await post({ name: "dispatch", key: "a", issue: "CD-1" })).status).toBe(200);
    expect(linear.comments).toEqual(["**Dispatch requested** on the page. The coordinator dispatches it at its next `wg next`."]);
    expect((await a.next("command")).payload).toEqual({ name: "dispatch", key: "a", issue: "CD-1" });
    expect((await post({ name: "pause" })).status).toBe(200);
    expect((await a.next("command")).payload).toEqual({ name: "pause", key: null, issue: null });
    expect(linear.marks.paused).toBe(true); // the project label is the record
    expect(linear.comments).toHaveLength(1); // pause writes no comment
    expect((await post({ name: "resume" })).status).toBe(200);
    expect((await a.next("command")).payload).toEqual({ name: "resume", key: null, issue: null });
    expect(linear.marks.paused).toBe(false);
    expect((await post({ name: "delete-everything" })).status).toBe(400);
    expect((await post({ name: "dispatch", key: "a", issue: "CD-404" })).status).toBe(404);
  });

  it("stops calling Linear for a project whose coordinator sent no pong for 45 s", async () => {
    fakeLinear();
    const time = fakeTime();
    const { app, port } = await start(time.clock, time.timers);
    const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=p1`, { autoPong: false });
    const closed = new Promise<number>((ok) => ws.once("close", (code) => ok(code)));
    await new Promise((ok) => ws.once("open", ok));
    closers.push(() => ws.terminate());
    ws.send(JSON.stringify({ v: 1, type: "hello", id: "h", project: { workspace: "work", id: "" }, at: "", payload: { plan: "p", session: "sleeping", host: "test", wg: "1" } }));
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(1));
    const calls = () => (fetch as unknown as { mock: { calls: unknown[] } }).mock.calls.length;
    let before = calls();
    await app.link.check();
    expect(calls()).toBeGreaterThan(before); // a live coordinator: the server checks Linear
    time.advance(DEAD_MS);
    expect(await closed).toBe(1006);
    before = calls();
    await app.link.check();
    expect(calls()).toBe(before); // no live coordinator: no Linear request
  });

  it("loads no graph for a project whose last coordinator timed out while the check of all projects waited", async () => {
    fakeLinear();
    const time = fakeTime();
    const { app, port } = await start(time.clock, time.timers);
    const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=p1`, { autoPong: false });
    const closed = new Promise<number>((ok) => ws.once("close", (code) => ok(code)));
    await new Promise((ok) => ws.once("open", ok));
    closers.push(() => ws.terminate());
    ws.send(JSON.stringify({ v: 1, type: "hello", id: "h", project: { workspace: "work", id: "" }, at: "", payload: { plan: "p", session: "sleeping", host: "test", wg: "1" } }));
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(1));
    await app.link.check(); // the graph of p1 is now in the cache
    time.clock.at += 60_000; // past the time in which the cache answers from memory
    // The next check of all projects waits for Linear; the coordinator times out meanwhile.
    const inner = globalThis.fetch;
    const queries: string[] = [];
    let release = () => {}, asked = () => {};
    const gate = new Promise<void>((ok) => { release = ok; });
    const waiting = new Promise<void>((ok) => { asked = ok; });
    vi.stubGlobal("fetch", async (...args: Parameters<typeof fetch>) => {
      const { query } = JSON.parse((args[1] as RequestInit).body as string);
      queries.push(query);
      if (query.includes("project:{id:{in:$ids}}")) { asked(); await gate; }
      return inner(...args);
    });
    const checked = app.link.check();
    await waiting;
    time.advance(DEAD_MS);
    expect(await closed).toBe(1006);
    expect(await app.link.hub.active()).toEqual([]);
    release();
    await checked;
    expect(queries.filter((q) => q.includes("issues(first:25"))).toEqual([]); // no load of the graph
  });

  it("refuses with 503 an upgrade that waited for its project while the server began to stop", async () => {
    fakeLinear();
    const inner = globalThis.fetch;
    let release = () => {}, asked = () => {};
    const gate = new Promise<void>((ok) => { release = ok; });
    const lookup = new Promise<void>((ok) => { asked = ok; });
    vi.stubGlobal("fetch", async (...args: Parameters<typeof fetch>) => { asked(); await gate; return inner(...args); });
    const { app, port } = await start();
    const status = new Promise<number>((ok) => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=Effort%20A`);
      ws.on("unexpected-response", (_req, res) => ok(res.statusCode ?? 0));
      ws.on("open", () => { ws.close(); ok(101); });
    });
    await lookup; // the upgrade now waits for the project list
    const stopped = app.link.shutdown();
    release();
    expect(await status).toBe(503);
    await stopped;
  });

  it("finds a Linear edit that did not come through the page", async () => {
    const linear = fakeLinear();
    const clock = { at: Date.now() };
    const { app, port } = await start(clock);
    const a = await coordinator(port, "Effort A");
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(1));
    await app.link.check(); // the first look records the state
    await app.link.check(); // no change: nothing to tell
    expect(a.inbox.filter((m) => m.type === "changed")).toEqual([]);
    linear.touch("2026-11-20T01:00:00Z");
    clock.at += 11_000; // past the 10 s in which the graph cache answers from memory
    await app.link.check();
    expect((await a.next("changed")).payload).toEqual({ by: "linear", what: "issue", issues: ["CD-1"] });
  });

  it("finds a changed node card of the same length, with no change of the issue", async () => {
    const linear = fakeLinear("TM"); // a fictional team
    const clock = { at: Date.now() };
    const { app, port } = await start(clock);
    const a = await coordinator(port, "Effort A");
    await vi.waitFor(async () => expect(await app.link.hub.active()).toHaveLength(1));
    linear.writeCard("**work-graph node card** `a`\n\n```json\n{\"wg\":1}\n```");
    await app.link.check(); // the first look records the state
    linear.writeCard("**work-graph node card** `a`\n\n```json\n{\"wg\":2}\n```");
    clock.at += 11_000;
    await app.link.check();
    expect((await a.next("changed")).payload).toEqual({ by: "linear", what: "issue", issues: ["TM-1"] });
  });

  it("after wrote, the page hears of it and the next graph load skips the cache", async () => {
    const linear = fakeLinear();
    const { app, port } = await start();
    const headers = { host: `127.0.0.1:${port}`, "x-workspace": "work" };
    const graph = async () => (await (await app.request("/api/projects/p1/graph", { headers })).json()).issues[0].updatedAt;
    expect(await graph()).toBe("2026-11-20T00:00:00Z");
    const page = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=page&workspace=work&project=p1`, { headers: { origin: `http://127.0.0.1:${port}` } });
    const changed = new Promise<Envelope>((ok) => page.on("message", (d) => { const m = JSON.parse(String(d)); if (m.type === "changed") ok(m); }));
    await new Promise((ok) => page.once("open", ok));
    closers.push(() => page.close());
    linear.touch("2026-11-20T02:00:00Z");
    expect(await graph()).toBe("2026-11-20T00:00:00Z"); // the cache answers within 10 s
    const wg = new WebSocket(`ws://127.0.0.1:${port}/api/link?role=coordinator&workspace=work&project=p1`);
    await new Promise((ok) => wg.once("open", ok));
    closers.push(() => wg.close());
    wg.send(JSON.stringify({ v: 1, type: "wrote", id: "w", project: { workspace: "", id: "p1" }, at: "", payload: { issues: ["CD-1"] } }));
    expect((await changed).payload).toEqual({ by: "coordinator", what: "issue", issues: ["CD-1"] });
    expect(await graph()).toBe("2026-11-20T02:00:00Z");
  });

  it("reports the messages that wait for a coordinator, for wg wake", async () => {
    fakeLinear();
    const { app, port } = await start();
    const headers = { host: `127.0.0.1:${port}`, "x-workspace": "work" };
    const presence = async () => (await app.request("/api/projects/p1/presence", { headers })).json();
    expect(await presence()).toEqual({ coordinators: [], queued: 0, waiting: 0 });
    await app.link.hub.publish({ workspace: "work", id: "p1" }, "changed", { by: "page", what: "status", issues: ["CD-1"] });
    await app.link.hub.publish({ workspace: "work", id: "p1" }, "command", { name: "dispatch", key: "a", issue: "CD-1" });
    expect(await presence()).toEqual({ coordinators: [], queued: 2, waiting: 1 });
  });

  it("refuses a page socket from another origin, and an unknown project", async () => {
    fakeLinear();
    const { port } = await start();
    const refused = (url: string, headers: Record<string, string> = {}) => new Promise<number>((ok) => {
      const ws = new WebSocket(url, { headers });
      ws.on("unexpected-response", (_req, res) => ok(res.statusCode ?? 0));
      ws.on("open", () => { ws.close(); ok(101); });
    });
    expect(await refused(`ws://127.0.0.1:${port}/api/link?role=page`, { origin: "https://evil.example" })).toBe(403);
    expect(await refused(`ws://127.0.0.1:${port}/api/link?role=coordinator&project=Nope`)).toBe(404);
    expect(await refused(`ws://127.0.0.1:${port}/api/link?role=page`, { origin: `http://127.0.0.1:${port}` })).toBe(101);
  });
});
