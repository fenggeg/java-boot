import {useEffect, useMemo, useState} from "react";
import {Empty, Modal, Tooltip} from "antd";
import {Network} from "./Icons";
import {useStore} from "../store";
import * as api from "../api";
import type {Project} from "../types";
import {STATUS_META, type ServiceStatus} from "../types";

interface Props {
  open: boolean;
  project: Project | null;
  onClose: () => void;
}

interface GraphNode {
  id: string;
  name: string;
  x: number;
  y: number;
  depth: number;
  status: ServiceStatus;
}

interface GraphEdge {
  from: string; // 依赖（先启动）
  to: string;   // 依赖者（后启动）
}

const NODE_W = 148;
const NODE_H = 34;
const GAP_X = 24;
const GAP_Y = 72;

/** 依赖拓扑图：项目内服务按启动层级排布，箭头从「先启动」指向「后启动」 */
export default function DependencyGraphModal({ open, project, onClose }: Props) {
  const services = useStore((s) => s.services);
  const runtimes = useStore((s) => s.runtimes);
  const [deps, setDeps] = useState<Record<string, string[]>>({});

  // 打开时拉取项目内每个服务的依赖列表
  useEffect(() => {
    if (!open || !project) return;
    let alive = true;
    const group = services.filter((s) => s.project_id === project.id);
    void (async () => {
      const next: Record<string, string[]> = {};
      await Promise.all(
        group.map(async (s) => {
          try {
            next[s.id] = await api.getServiceDependencies(s.id);
          } catch {
            next[s.id] = [];
          }
        }),
      );
      if (alive) setDeps(next);
    })();
    return () => {
      alive = false;
    };
  }, [open, project, services]);

  /** 分层布局：无依赖 → 第 0 层；depth = 1 + max(依赖层)（环回退 0 防死循环） */
  const graph = useMemo(() => {
    if (!project) return { nodes: [] as GraphNode[], edges: [] as GraphEdge[], width: 0, height: 0 };
    const inProject = services.filter((s) => s.project_id === project.id);
    if (inProject.length === 0) return { nodes: [], edges: [], width: 0, height: 0 };

    const byId = new Map(services.map((s) => [s.id, s]));
    // 依赖闭包内的外部服务也入图（箭头指向真实依赖）
    const nodeIds = new Set(inProject.map((s) => s.id));
    const edges: GraphEdge[] = [];
    for (const s of inProject) {
      for (const dep of deps[s.id] ?? []) {
        if (dep === s.id) continue;
        if (byId.has(dep)) {
          nodeIds.add(dep);
          edges.push({ from: dep, to: s.id });
        }
      }
    }

    // 深度计算（带环保护）
    const depthCache = new Map<string, number>();
    const computing = new Set<string>();
    const depthOf = (id: string): number => {
      if (depthCache.has(id)) return depthCache.get(id)!;
      if (computing.has(id)) return 0; // 环回退
      computing.add(id);
      const ds = (deps[id] ?? []).filter((d) => nodeIds.has(d) && d !== id);
      const d = ds.length === 0 ? 0 : 1 + Math.max(...ds.map(depthOf));
      computing.delete(id);
      depthCache.set(id, d);
      return d;
    };
    for (const id of nodeIds) depthOf(id);

    // 按层分组
    const rows = new Map<number, string[]>();
    for (const id of nodeIds) {
      const d = depthCache.get(id) ?? 0;
      const arr = rows.get(d) ?? [];
      arr.push(id);
      rows.set(d, arr);
    }

    const nodes: GraphNode[] = [];
    let maxRow = 0;
    for (const [d, ids] of rows) {
      maxRow = Math.max(maxRow, ids.length);
      ids.forEach((id, i) => {
        const s = byId.get(id)!;
        nodes.push({
          id,
          name: s.name,
          depth: d,
          x: i * (NODE_W + GAP_X),
          y: d * (NODE_H + GAP_Y),
          status: (runtimes[id]?.status ?? "stopped") as ServiceStatus,
        });
      });
    }
    const pos = new Map(nodes.map((n) => [n.id, n]));
    const width = maxRow * (NODE_W + GAP_X);
    const height = (Math.max(...[...rows.keys()]) + 1) * (NODE_H + GAP_Y);
    return { nodes, edges, pos, width, height };
  }, [project, services, deps, runtimes]);

  const nodeById = useMemo(
    () => new Map(graph.nodes.map((n) => [n.id, n])),
    [graph.nodes],
  );

  return (
    <Modal
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Network size={15} style={{ color: "var(--blue)" }} />
          依赖拓扑 — {project?.name ?? ""}
        </span>
      }
      open={open}
      onCancel={onClose}
      width={720}
      footer={null}
      destroyOnClose
    >
      {graph.nodes.length === 0 ? (
        <Empty
          image={Empty.PRESENTED_IMAGE_SIMPLE}
          description="项目下暂无服务"
          style={{ padding: 40 }}
        />
      ) : (
        <>
          <div
            style={{
              fontSize: 12,
              color: "var(--text-3)",
              marginBottom: 8,
            }}
          >
            箭头方向即启动顺序（上游先启动）；共 {graph.nodes.length} 个服务、
            {graph.edges.length} 条依赖
          </div>
          <div style={{ overflow: "auto", maxHeight: 480 }}>
            <svg
              width={Math.max(graph.width, 400)}
              height={graph.height + 16}
              style={{ display: "block", minWidth: "100%" }}
            >
              <defs>
                <marker
                  id="dep-arrow"
                  markerWidth="8"
                  markerHeight="8"
                  refX="7"
                  refY="3"
                  orient="auto"
                >
                  <path d="M0,0 L7,3 L0,6 Z" fill="var(--text-4, #999)" />
                </marker>
              </defs>
              {/* 依赖连线：从依赖节点底部 → 依赖者顶部 */}
              {graph.edges.map((e, i) => {
                const from = nodeById.get(e.from);
                const to = nodeById.get(e.to);
                if (!from || !to) return null;
                const x1 = from.x + NODE_W / 2;
                const y1 = from.y + NODE_H;
                const x2 = to.x + NODE_W / 2;
                const y2 = to.y;
                const mid = (y1 + y2) / 2;
                return (
                  <path
                    key={i}
                    d={`M${x1},${y1} C${x1},${mid} ${x2},${mid} ${x2},${y2}`}
                    stroke="var(--text-4, #999)"
                    strokeWidth={1.2}
                    fill="none"
                    markerEnd="url(#dep-arrow)"
                    opacity={0.7}
                  />
                );
              })}
              {/* 服务节点 */}
              {graph.nodes.map((n) => {
                const meta = STATUS_META[n.status];
                return (
                  <Tooltip
                    key={n.id}
                    title={`${n.name} · ${meta.label}`}
                  >
                    <g>
                      <rect
                        x={n.x}
                        y={n.y + 8}
                        width={NODE_W}
                        height={NODE_H}
                        rx={8}
                        fill="var(--bg-2, rgba(127,127,127,.06))"
                        stroke={meta.dot}
                        strokeWidth={1.2}
                      />
                      <circle
                        cx={n.x + 14}
                        cy={n.y + 8 + NODE_H / 2}
                        r={4}
                        fill={meta.dot}
                      />
                      <text
                        x={n.x + 26}
                        y={n.y + 8 + NODE_H / 2 + 4}
                        fontSize={12}
                        fill="var(--text-1, #333)"
                        style={{
                          userSelect: "none",
                          pointerEvents: "none",
                        }}
                      >
                        {n.name.length > 14
                          ? `${n.name.slice(0, 13)}…`
                          : n.name}
                      </text>
                    </g>
                  </Tooltip>
                );
              })}
            </svg>
          </div>
        </>
      )}
    </Modal>
  );
}
