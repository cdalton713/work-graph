import { describe, expect, it } from "vitest";
import { buildGraph, reduceEdges } from "./graph";
import { EDGE_TAP_REACH, NODE_H, NODE_W, arrow, boxTally, layout, roundedPath, routeAt } from "./layout";
import type { GraphData, Issue, Milestone } from "./types";

const card = (lane: string) => ({ id: "c", body: `**work-graph node card** \`k\`\n\n\`\`\`json\n${JSON.stringify({ wg: 1, lane })}\n\`\`\`` });
const CANCELED = { id: "x", name: "Canceled", type: "canceled" as const, color: "" };
function issue(id: string, milestoneId: string | null, sortOrder: number, lane?: string, state: Issue["state"] = { id: "s", name: "Todo", type: "unstarted", color: "" }): Issue {
  return {
    id, identifier: id, title: id, description: "", priority: 0, url: "", sortOrder, updatedAt: "", teamId: "t", teamKey: "CD",
    state, assignee: null, labels: [], milestoneId,
    blocks: [], blockedBy: [], card: lane ? card(lane) : null, external: false, pullRequests: [],
  };
}
const milestones: Milestone[] = [{ id: "p1", name: "Phase 1", sortOrder: 1, description: null }, { id: "p2", name: "Phase 2", sortOrder: 2, description: null }];

function graphOf(issues: Issue[], pairs: string[][]) {
  const byId = new Map(issues.map((i) => [i.id, i]));
  for (const [from, to] of pairs) byId.get(from)!.blocks.push({ id: to, identifier: to, title: to, url: "", teamKey: "CD", state: byId.get(to)!.state, inProject: true });
  const data: GraphData = { project: { id: "p", name: "P", url: "" }, milestones, issues, teams: {}, labels: [], viewerId: "", status: null };
  return buildGraph(data);
}

// Two lanes in phase 1 that join at a merge point, then a chain in phase 2, and one node with no phase.
function sample() {
  return graphOf([
    issue("a1", "p1", 1, "a"), issue("a2", "p1", 2, "a"), issue("b1", "p1", 3, "b"), issue("b2", "p1", 4, "b"),
    issue("mp", "p1", 5), issue("ship", "p1", 6), issue("x", "p2", 7), issue("y", "p2", 8), issue("free", null, 0),
  ], [["a1", "a2"], ["b1", "b2"], ["a1", "mp"], ["a2", "mp"], ["b1", "mp"], ["b2", "mp"], ["mp", "ship"], ["ship", "x"], ["x", "y"], ["ship", "y"]]);
}
const overlaps = (a: { x: number; y: number }, b: { x: number; y: number }) => Math.abs(a.x - b.x) < NODE_W && Math.abs(a.y - b.y) < NODE_H;

describe("layout", () => {
  it("places every node with no overlap and each blocker above the node it blocks", async () => {
    const graph = sample();
    const edges = reduceEdges(graph);
    const result = await layout(graph.nodes, edges, milestones);
    const placed = [...result.positions];
    expect(placed).toHaveLength(graph.nodes.length);
    for (const [i, [, a]] of placed.entries()) for (const [, b] of placed.slice(i + 1)) expect(overlaps(a, b)).toBe(false);
    for (const e of edges) expect(result.positions.get(e.from)!.y + NODE_H).toBeLessThanOrEqual(result.positions.get(e.to)!.y);
  });
  it("keeps the nodes of a phase and of a lane inside their boxes", async () => {
    const graph = sample();
    const result = await layout(graph.nodes, reduceEdges(graph), milestones);
    const inside = (id: string, boxId: string) => {
      const p = result.positions.get(id)!, b = result.boxes.find((x) => x.id === boxId)!;
      return p.x >= b.x && p.y >= b.y && p.x + NODE_W <= b.x + b.width && p.y + NODE_H <= b.y + b.height;
    };
    expect(result.boxes.map((b) => b.id).sort()).toEqual(["lane:p1:a", "lane:p1:b", "loose", "phase:p1", "phase:p2"]);
    expect(inside("free", "loose")).toBe(true);
    expect(["a1", "a2", "mp", "ship"].every((id) => inside(id, "phase:p1"))).toBe(true);
    expect(inside("a1", "lane:p1:a") && inside("a2", "lane:p1:a") && inside("b2", "lane:p1:b")).toBe(true);
    expect(inside("x", "phase:p2") && !inside("free", "phase:p1") && !inside("mp", "lane:p1:a")).toBe(true);
    expect([...result.boxed].sort()).toEqual(["a1", "a2", "b1", "b2"]);
  });
  it("routes each edge at right angles from its blocker to its target, also across phases", async () => {
    const graph = sample();
    const edges = reduceEdges(graph);
    const result = await layout(graph.nodes, edges, milestones);
    for (const e of edges) {
      const route = result.routes.get(e.id)!, from = result.positions.get(e.from)!, to = result.positions.get(e.to)!;
      const first = route[0], last = route[route.length - 1];
      expect(Math.abs(first.y - (from.y + NODE_H))).toBeLessThan(1);
      expect(first.x).toBeGreaterThanOrEqual(from.x);
      expect(first.x).toBeLessThanOrEqual(from.x + NODE_W);
      expect(Math.abs(last.y - to.y)).toBeLessThan(1);
      expect(last.x).toBeGreaterThanOrEqual(to.x);
      expect(last.x).toBeLessThanOrEqual(to.x + NODE_W);
      for (let i = 1; i < route.length; i++) expect(Math.min(Math.abs(route[i].x - route[i - 1].x), Math.abs(route[i].y - route[i - 1].y))).toBeLessThan(0.5);
    }
  });
});

// One phase: a chain s1 > s2 > s3 and many nodes with no edge. c1 and c2 are canceled, and c1 still blocks s3.
function large(loose = 14) {
  const issues = [
    issue("s1", "p1", 1), issue("s2", "p1", 2), issue("s3", "p1", 3),
    issue("c1", "p1", 4, undefined, CANCELED), issue("c2", "p1", 5, undefined, { ...CANCELED, type: "duplicate" }),
    ...Array.from({ length: loose }, (_, i) => issue(`n${i}`, "p1", 10 + i)),
  ];
  return graphOf(issues, [["s1", "s2"], ["s2", "s3"], ["c1", "s3"]]);
}

const inside = (result: Awaited<ReturnType<typeof layout>>, id: string, boxId: string) => {
  const p = result.positions.get(id)!, b = result.boxes.find((x) => x.id === boxId)!;
  return p.x >= b.x && p.y >= b.y && p.x + NODE_W <= b.x + b.width && p.y + NODE_H <= b.y + b.height;
};
const noOverlap = (result: Awaited<ReturnType<typeof layout>>) => {
  const placed = [...result.positions.values()];
  return placed.every((a, i) => placed.slice(i + 1).every((b) => !overlaps(a, b)));
};
const liveIds = (graph: ReturnType<typeof large>) => graph.nodes.filter((n) => !["c1", "c2"].includes(n.id)).map((n) => n.id);

describe("layout of a large phase", () => {
  it("wraps the nodes with no edge into rows that fit the phase box", async () => {
    const graph = large();
    const result = await layout(graph.nodes, graph.edges, milestones);
    const box = result.boxes.find((b) => b.id === "phase:p1")!;
    expect([...result.positions]).toHaveLength(graph.nodes.length);
    expect(noOverlap(result)).toBe(true);
    for (const id of liveIds(graph)) expect(inside(result, id, "phase:p1")).toBe(true);
    const rows = new Set(graph.nodes.filter((n) => n.id.startsWith("n")).map((n) => result.positions.get(n.id)!.y));
    expect(rows.size).toBeGreaterThan(1);
    expect(box.width).toBeLessThan(6 * NODE_W);
  });
  it("keeps the chain in dependency order", async () => {
    const graph = large();
    const result = await layout(graph.nodes, graph.edges, milestones);
    const y = (id: string) => result.positions.get(id)!.y;
    expect(y("s1") + NODE_H).toBeLessThanOrEqual(y("s2"));
    expect(y("s2") + NODE_H).toBeLessThanOrEqual(y("s3"));
    expect(result.routes.has("s1>s2")).toBe(true);
    expect(result.routes.has("s2>s3")).toBe(true);
  });
  it("puts canceled and duplicate nodes in their own box right of the graph, with no edge", async () => {
    const graph = large();
    const result = await layout(graph.nodes, graph.edges, milestones);
    const phase = result.boxes.find((b) => b.id === "phase:p1")!;
    expect(inside(result, "c1", "canceled") && inside(result, "c2", "canceled")).toBe(true);
    expect(result.boxes.find((b) => b.id === "canceled")!.x).toBeGreaterThanOrEqual(phase.x + phase.width);
    expect(result.routes.has("c1>s3")).toBe(false);
  });
  it("places the live nodes the same with or without canceled nodes", async () => {
    const graph = large();
    const live = graph.nodes.filter((n) => liveIds(graph).includes(n.id));
    const [all, only] = await Promise.all([layout(graph.nodes, graph.edges, milestones), layout(live, graph.edges, milestones)]);
    for (const n of live) expect(all.positions.get(n.id)).toEqual(only.positions.get(n.id));
    expect(all.boxes.find((b) => b.id === "phase:p1")).toEqual(only.boxes.find((b) => b.id === "phase:p1"));
  });
  it("lays out a canceled node in a phase between linked phases", async () => {
    const phases: Milestone[] = ["up", "mixed", "later", "ship"].map((id, i) => ({ id, name: id, sortOrder: i, description: null }));
    const graph = graphOf([
      issue("a", "up", 1), issue("b", "mixed", 2), issue("c", "mixed", 3), issue("x", "mixed", 4, undefined, CANCELED),
      issue("d", "later", 5), issue("e", "ship", 6),
    ], [["a", "e"], ["b", "d"], ["c", "e"]]);
    const result = await layout(graph.nodes, graph.edges, phases);
    expect(result.positions.size).toBe(6);
    expect(noOverlap(result)).toBe(true);
    expect(inside(result, "x", "canceled")).toBe(true);
  });
});

describe("layout of a lane", () => {
  it("wraps the nodes of a lane that have no edge, and keeps the lane box", async () => {
    const graph = graphOf(Array.from({ length: 20 }, (_, i) => issue(`l${i}`, "p1", i, "wide")), []);
    const result = await layout(graph.nodes, graph.edges, milestones);
    const lane = result.boxes.find((b) => b.id === "lane:p1:wide")!;
    expect(lane.label).toBe("wide");
    expect(lane.width).toBeLessThan(6 * NODE_W);
    expect(noOverlap(result)).toBe(true);
    for (const n of graph.nodes) expect(inside(result, n.id, "lane:p1:wide")).toBe(true);
    expect(result.boxed.size).toBe(20);
    expect(boxTally(graph.nodes, result).get("lane:p1:wide")).toEqual({ done: 0, total: 20 });
  });
  it("keeps a chain in order beside the nodes with no edge in the same lane", async () => {
    const graph = graphOf([
      issue("k1", "p1", 1, "mix"), issue("k2", "p1", 2, "mix"),
      ...Array.from({ length: 9 }, (_, i) => issue(`m${i}`, "p1", 10 + i, "mix")),
    ], [["k1", "k2"]]);
    const result = await layout(graph.nodes, graph.edges, milestones);
    expect(result.positions.get("k1")!.y + NODE_H).toBeLessThanOrEqual(result.positions.get("k2")!.y);
    expect(result.routes.has("k1>k2")).toBe(true);
    expect(noOverlap(result)).toBe(true);
    for (const n of graph.nodes) expect(inside(result, n.id, "lane:p1:mix")).toBe(true);
    expect(new Set(Array.from({ length: 9 }, (_, i) => result.positions.get(`m${i}`)!.y)).size).toBeGreaterThan(1);
  });
});

describe("boxTally", () => {
  it("counts the done nodes of each box and leaves canceled nodes out of the total", async () => {
    const graph = large(2);
    graph.nodes.find((n) => n.id === "s1")!.status = "Done";
    const result = await layout(graph.nodes, graph.edges, milestones);
    expect(boxTally(graph.nodes, result).get("phase:p1")).toEqual({ done: 1, total: 5 });
  });
});

describe("roundedPath", () => {
  it("draws a straight line for two points and a curve at a corner", () => {
    expect(roundedPath([{ x: 0, y: 0 }, { x: 0, y: 50 }])).toBe("M0,0 L0,50");
    expect(roundedPath([{ x: 0, y: 0 }, { x: 0, y: 50 }, { x: 40, y: 50 }], 10)).toBe("M0,0 L0,40 Q0,50 10,50 L40,50");
  });
  it("makes the curve smaller when a segment is short", () => {
    expect(roundedPath([{ x: 0, y: 0 }, { x: 0, y: 8 }, { x: 40, y: 8 }], 10)).toBe("M0,0 L0,4 Q0,8 4,8 L40,8");
  });
});

describe("arrow", () => {
  it("cuts the route at its end and fills the cut with a head that points down", () => {
    expect(arrow([{ x: 0, y: 0 }, { x: 0, y: 50 }], 8, 8)).toEqual({ shaft: [{ x: 0, y: 0 }, { x: 0, y: 42 }], head: "M0,50 L-4,42 L4,42 Z" });
  });
  it("points the head along the last segment of the route", () => {
    const { shaft, head } = arrow([{ x: 0, y: 0 }, { x: 0, y: 20 }, { x: 50, y: 20 }], 8, 8);
    expect(shaft).toEqual([{ x: 0, y: 0 }, { x: 0, y: 20 }, { x: 42, y: 20 }]);
    expect(head).toBe("M50,20 L42,24 L42,16 Z");
  });
  it("keeps a last segment that is shorter than the head", () => {
    const points = [{ x: 0, y: 0 }, { x: 0, y: 5 }];
    expect(arrow(points, 8, 8).shaft).toEqual(points);
    expect(arrow(points, 8, 8).head).toBe("M0,5 L-4,-3 L4,-3 Z");
  });
  it("draws no head for a route with no length", () => {
    expect(arrow([{ x: 3, y: 3 }]).head).toBe("");
    expect(arrow([{ x: 3, y: 3 }, { x: 3, y: 3 }]).head).toBe("");
  });
});

describe("routeAt", () => {
  // "a" goes down and then right. "b" goes down, 30 to the right of the first part of "a".
  const routes = new Map([
    ["a", [{ x: 0, y: 0 }, { x: 0, y: 100 }, { x: 80, y: 100 }]],
    ["b", [{ x: 30, y: 0 }, { x: 30, y: 60 }]],
  ]);
  it("gives the route that is within reach of the point, on each of its segments", () => {
    expect(routeAt(routes, { x: 4, y: 50 }, 6)).toBe("a");
    expect(routeAt(routes, { x: 60, y: 95 }, 6)).toBe("a");
    expect(routeAt(routes, { x: 27, y: 10 }, 6)).toBe("b");
  });
  it("gives the nearer route when two are within reach", () => {
    expect(routeAt(routes, { x: 12, y: 30 }, 20)).toBe("a");
    expect(routeAt(routes, { x: 18, y: 30 }, 20)).toBe("b");
  });
  it("includes taps 12 screen pixels from a route at double zoom", () => {
    const reach = EDGE_TAP_REACH / 2;
    expect(routeAt(routes, { x: 6, y: 50 }, reach)).toBe("a");
    expect(routeAt(routes, { x: 6.5, y: 50 }, reach)).toBeNull();
  });
  it("gives nothing when no route is within reach, also past the end of a route", () => {
    expect(routeAt(routes, { x: 15, y: 30 }, 6)).toBeNull();
    expect(routeAt(routes, { x: 30, y: 75 }, 6)).toBeNull();
    expect(routeAt(new Map(), { x: 0, y: 0 }, 6)).toBeNull();
  });
});
