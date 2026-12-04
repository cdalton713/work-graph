import type { ELK, ElkExtendedEdge, ElkNode } from "elkjs/lib/elk-api.js";
import { type GEdge, type GNode, isCanceled } from "./graph";
import type { Milestone } from "./types";

export const NODE_W = 264;
export const NODE_H = 72;
export const EDGE_TAP_REACH = 12;
/** The id of the box of canceled nodes, beside the graph. */
export const CANCELED_BOX = "canceled";

export type Point = { x: number; y: number };
export interface Box { id: string; kind: "phase" | "lane"; label: string; note: string; x: number; y: number; width: number; height: number }
export interface Layout { positions: Map<string, Point>; boxes: Box[]; routes: Map<string, Point[]>; boxed: Set<string> }

interface LayoutEngine {
  elk: ELK;
  failure?: AbortController;
}

let engine: Promise<LayoutEngine> | undefined;
const LAYOUT_TIMEOUT_MS = 30_000;

function layoutEngine(): Promise<LayoutEngine> {
  return engine ??= (async () => {
    if (import.meta.env?.SSR ?? typeof window === "undefined") {
      const { default: BundledELK } = await import("elkjs/lib/elk.bundled.js");
      return { elk: new BundledELK() };
    }
    const [{ default: WorkerELK }, { default: workerUrl }] = await Promise.all([
      import("elkjs/lib/elk-api.js"),
      import("elkjs/lib/elk-worker.min.js?url&no-inline"),
    ]);
    const failure = new AbortController();
    const worker = new Worker(workerUrl);
    worker.onerror = () => failure.abort(new Error("The layout worker failed."));
    return { elk: new WorkerELK({ workerFactory: () => worker }), failure };
  })();
}

async function calculate(root: ElkNode) {
  const pendingEngine = layoutEngine();
  let current: LayoutEngine | undefined;
  try {
    current = await pendingEngine;
    const { elk, failure } = current;
    if (!failure) return await elk.layout(root);

    const { signal } = failure;
    signal.throwIfAborted();
    let onFailure: () => void = () => {};
    const failed = new Promise<never>((_, reject) => {
      onFailure = () => reject(signal.reason);
      signal.addEventListener("abort", onFailure, { once: true });
    });
    const timeout = setTimeout(() => failure.abort(new Error("The layout worker timed out.")), LAYOUT_TIMEOUT_MS);
    try {
      return await Promise.race([elk.layout(root), failed]);
    } finally {
      clearTimeout(timeout);
      signal.removeEventListener("abort", onFailure);
    }
  } catch (error) {
    if (engine === pendingEngine) {
      engine = undefined;
      current?.failure?.abort(error);
      if (current?.failure) current.elk.terminateWorker();
    }
    throw error;
  }
}

const PHASE_PAD = "[top=44,left=24,bottom=24,right=24]";
const LANE_PAD = "[top=30,left=14,bottom=14,right=14]";
const NODE_GAP = 28, GRID_COLUMNS = 4;

/**
 * A block of `count` nodes with `across` nodes in each row: its size, and the place of node `i` in it.
 * With `byColumn`, `across` nodes go down each column instead.
 */
function grid(count: number, across: number, gap: number, byColumn = false) {
  const lines = Math.ceil(count / across), along = Math.min(count, across);
  const [columns, rows] = byColumn ? [lines, along] : [along, lines];
  const at = (i: number): Point => {
    const [column, row] = byColumn ? [Math.floor(i / across), i % across] : [i % across, Math.floor(i / across)];
    return { x: column * (NODE_W + gap), y: row * (NODE_H + gap) };
  };
  return { width: columns * NODE_W + (columns - 1) * gap, height: rows * NODE_H + (rows - 1) * gap, at };
}

/**
 * One layered layout for the whole graph. The work flows from top to bottom with no wrap, so each
 * edge points down. (Left to right makes a long chain one thin strip that is too small to read.) ELK routes each edge at right angles around the nodes; the result
 * holds those routes, and the canvas draws them as they are.
 * A phase is a box. A lane with two or more nodes is a box inside its phase.
 * The nodes of a phase or a lane that have no edge wrap into a grid, so a large phase does not become
 * one long row. A canceled node is out of the flow: ELK never sees it, and it goes in a box of its own
 * beside the graph after the live layout is done, so it cannot move a live node.
 */
export async function layout(nodes: GNode[], allEdges: GEdge[], milestones: Milestone[]): Promise<Layout> {
  const ordered = [...nodes].sort((a, b) => a.issue.sortOrder - b.issue.sortOrder);
  const live = ordered.filter((n) => !isCanceled(n));
  const liveIds = new Set(live.map((n) => n.id));
  const edges = allEdges.filter((e) => liveIds.has(e.from) && liveIds.has(e.to));
  const laneSize = new Map<string, number>();
  const laneId = (n: GNode) => `lane:${n.phaseId}:${n.lane}`;
  for (const n of live) if (n.phaseId && n.lane) laneSize.set(laneId(n), (laneSize.get(laneId(n)) ?? 0) + 1);

  const phases = new Map<string, ElkNode>(milestones.map((m) => [m.id, { id: `phase:${m.id}`, children: [], layoutOptions: { "elk.padding": PHASE_PAD } }]));
  const lanes = new Map<string, ElkNode>();
  const root: ElkNode = {
    id: "root",
    layoutOptions: {
      "elk.algorithm": "layered", "elk.direction": "DOWN",
      "elk.hierarchyHandling": "INCLUDE_CHILDREN", "elk.edgeRouting": "ORTHOGONAL",
      "elk.layered.spacing.nodeNodeBetweenLayers": "52", "elk.spacing.nodeNode": `${NODE_GAP}`,
      "elk.spacing.edgeNode": "26", "elk.spacing.edgeEdge": "18",
      "elk.layered.spacing.edgeNodeBetweenLayers": "20", "elk.layered.spacing.edgeEdgeBetweenLayers": "16",
      "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX", "elk.layered.layering.strategy": "LONGEST_PATH_SOURCE", "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
      "elk.layered.mergeEdges": "false", "elk.spacing.componentComponent": "40",
    },
    children: [],
    edges: edges.map((e): ElkExtendedEdge => ({ id: e.id, sources: [e.from], targets: [e.to] })),
  };
  const boxed = new Set<string>();
  // A node with no phase and no edge has no place in the flow. ELK would put it anywhere, so these
  // go in their own box beside the graph.
  const linked = new Set(edges.flatMap((e) => [e.from, e.to]));
  const loose = live.filter((n) => !(n.phaseId && phases.has(n.phaseId)) && !linked.has(n.id));
  const placed = new Set(loose);
  // The nodes with no edge in each phase or lane, by the ELK id of their grid.
  const grids = new Map<string, { box: ElkNode; members: string[] }>();
  for (const n of live.filter((n) => !placed.has(n))) {
    const phase = n.phaseId ? phases.get(n.phaseId) : undefined;
    let box = phase ?? root;
    if (phase && n.lane && laneSize.get(laneId(n))! >= 2) {
      if (!lanes.has(laneId(n))) {
        lanes.set(laneId(n), { id: laneId(n), children: [], layoutOptions: { "elk.padding": LANE_PAD } });
        phase.children!.push(lanes.get(laneId(n))!);
      }
      box = lanes.get(laneId(n))!;
      boxed.add(n.id);
    }
    if (linked.has(n.id)) box.children!.push({ id: n.id, width: NODE_W, height: NODE_H });
    else {
      const id = `grid:${box.id}`;
      if (!grids.has(id)) grids.set(id, { box, members: [] });
      grids.get(id)!.members.push(n.id);
    }
  }
  for (const [id, { box, members }] of grids) {
    // Only plain data goes to ELK: the layout worker cannot copy a function.
    const { width, height } = grid(members.length, GRID_COLUMNS, NODE_GAP);
    box.children!.push({ id, width, height });
  }
  for (const m of milestones) if (phases.get(m.id)!.children!.length) root.children!.push(phases.get(m.id)!);

  const done = await calculate(root);
  const positions = new Map<string, Point>();
  const boxes: Box[] = [];
  const origin = new Map<string, Point>([["root", { x: 0, y: 0 }]]);
  const names = new Map(milestones.map((m) => [`phase:${m.id}`, m]));
  const found: ElkExtendedEdge[] = [];
  const walk = (node: ElkNode, at: Point) => {
    found.push(...(node.edges ?? []));
    for (const child of node.children ?? []) {
      const here = { x: at.x + (child.x ?? 0), y: at.y + (child.y ?? 0) };
      if (!child.children) {
        const members = grids.get(child.id)?.members ?? [child.id];
        const { at } = grid(members.length, GRID_COLUMNS, NODE_GAP);
        members.forEach((id, i) => positions.set(id, { x: here.x + at(i).x, y: here.y + at(i).y }));
        continue;
      }
      origin.set(child.id, here);
      const phase = names.get(child.id);
      boxes.push({
        id: child.id, kind: phase ? "phase" : "lane", label: phase ? phase.name : child.id.split(":").slice(2).join(":"),
        note: phase?.description ?? "", ...here, width: child.width ?? 0, height: child.height ?? 0,
      });
      walk(child, here);
    }
  };
  walk(done, { x: 0, y: 0 });
  // The two side boxes take their place from the live layout: the free nodes on the left, the
  // canceled nodes (in phase order) on the right.
  const phaseOrder = new Map(milestones.map((m, i) => [m.id, i]));
  const canceled = ordered.filter(isCanceled).sort((a, b) => (phaseOrder.get(a.phaseId ?? "") ?? -1) - (phaseOrder.get(b.phaseId ?? "") ?? -1));
  const side = (id: string, label: string, members: GNode[], x: (width: number) => number) => {
    if (!members.length) return;
    const PAD = 20, TOP = 40, block = grid(members.length, 8, 16, true);
    const width = block.width + PAD * 2, height = TOP + block.height + PAD, left = x(width);
    members.forEach((n, i) => positions.set(n.id, { x: left + PAD + block.at(i).x, y: TOP + block.at(i).y }));
    boxes.push({ id, kind: "phase", label, note: "", x: left, y: 0, width, height });
  };
  side("loose", "No phase, no links", loose, (width) => (positions.size ? -width - 56 : 0));
  side(CANCELED_BOX, "Canceled", canceled, () => positions.size
    ? Math.max(...boxes.map((b) => b.x + b.width), ...[...positions.values()].map((p) => p.x + NODE_W)) + 56 : 0);

  // ELK gives the points of an edge relative to the edge's container.
  const routes = new Map<string, Point[]>();
  for (const edge of found) {
    const base = origin.get((edge as ElkExtendedEdge & { container?: string }).container ?? "root") ?? { x: 0, y: 0 };
    const points = (edge.sections ?? []).flatMap((s) => [s.startPoint, ...(s.bendPoints ?? []), s.endPoint]);
    if (points.length >= 2) routes.set(edge.id, points.map((p) => ({ x: p.x + base.x, y: p.y + base.y })));
  }
  return { positions, boxes, routes, boxed };
}

/** The done and total count of each box, for its plate. A canceled node counts in neither, and its own box has no count. */
export function boxTally(nodes: GNode[], { positions, boxed }: Layout): Map<string, { done: number; total: number }> {
  const tally = new Map<string, { done: number; total: number }>();
  const count = (boxId: string, n: GNode) => {
    const t = tally.get(boxId) ?? { done: 0, total: 0 };
    tally.set(boxId, { done: t.done + (n.status === "Done" ? 1 : 0), total: t.total + 1 });
  };
  for (const n of nodes) {
    if (!positions.has(n.id) || isCanceled(n)) continue;
    if (n.phaseId) count(`phase:${n.phaseId}`, n);
    if (boxed.has(n.id)) count(`lane:${n.phaseId}:${n.lane}`, n);
  }
  return tally;
}

/** An SVG path through `points` with each corner rounded. */
export function roundedPath(points: Point[], radius = 7): string {
  if (points.length < 2) return "";
  let d = `M${points[0].x},${points[0].y}`;
  for (let i = 1; i < points.length - 1; i++) {
    const [a, b, c] = [points[i - 1], points[i], points[i + 1]];
    const inLen = Math.hypot(b.x - a.x, b.y - a.y), outLen = Math.hypot(c.x - b.x, c.y - b.y);
    const r = Math.min(radius, inLen / 2, outLen / 2);
    if (r < 1) {
      d += ` L${b.x},${b.y}`;
      continue;
    }
    const start = { x: b.x + ((a.x - b.x) / inLen) * r, y: b.y + ((a.y - b.y) / inLen) * r };
    const end = { x: b.x + ((c.x - b.x) / outLen) * r, y: b.y + ((c.y - b.y) / outLen) * r };
    d += ` L${start.x},${start.y} Q${b.x},${b.y} ${end.x},${end.y}`;
  }
  const last = points[points.length - 1];
  return `${d} L${last.x},${last.y}`;
}

/**
 * The id of the route nearest to `at`, when that route is within `reach` of it. The canvas uses
 * this for the edge under the pointer. The edges themselves take no pointer events, so a drag
 * that starts on an edge still moves the canvas.
 */
export function routeAt(routes: Map<string, Point[]>, at: Point, reach: number): string | null {
  let nearest: string | null = null, least = Infinity;
  for (const [id, points] of routes) {
    for (let i = 1; i < points.length; i++) {
      const a = points[i - 1], b = points[i];
      const dx = b.x - a.x, dy = b.y - a.y, span = dx * dx + dy * dy;
      const along = span ? Math.max(0, Math.min(1, ((at.x - a.x) * dx + (at.y - a.y) * dy) / span)) : 0;
      const gap = Math.hypot(at.x - (a.x + along * dx), at.y - (a.y + along * dy));
      if (gap < least) [nearest, least] = [id, gap];
    }
  }
  return least <= reach ? nearest : null;
}

/**
 * The route cut short at its end, and the arrowhead that fills the cut. The head points along the
 * last segment of the route. A last segment shorter than the head keeps its length.
 */
export function arrow(points: Point[], length = 8, width = 8): { shaft: Point[]; head: string } {
  if (points.length < 2) return { shaft: points, head: "" };
  const tip = points[points.length - 1], before = points[points.length - 2];
  const span = Math.hypot(tip.x - before.x, tip.y - before.y);
  if (span < 0.5) return { shaft: points, head: "" };
  const ux = (tip.x - before.x) / span, uy = (tip.y - before.y) / span;
  const base = { x: tip.x - ux * length, y: tip.y - uy * length };
  const half = width / 2;
  const head = `M${tip.x},${tip.y} L${base.x - uy * half},${base.y + ux * half} L${base.x + uy * half},${base.y - ux * half} Z`;
  return { shaft: span > length ? [...points.slice(0, -1), base] : points, head };
}
