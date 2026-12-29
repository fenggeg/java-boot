/**
 * JVM 诊断输出解析：把 jstack / jmap / jcmd / jinfo 的原始文本
 * 解析为结构化数据，供图表视图渲染。解析失败返回 null，UI 回退原始输出。
 */
import type {JvmDiagTool} from "../types";

// ============================ 线程转储 ============================

export interface ThreadDumpSummary {
  total: number;
  daemon: number;
  states: {state: string; count: number}[];
  deadlock: boolean;
}

const THREAD_STATE_RE = /java\.lang\.Thread\.State:\s*([A-Z_]+)/g;

export function parseThreadDump(output: string): ThreadDumpSummary | null {
  if (!output.trim()) return null;
  const states = new Map<string, number>();
  let m: RegExpExecArray | null;
  THREAD_STATE_RE.lastIndex = 0;
  while ((m = THREAD_STATE_RE.exec(output)) !== null) {
    const s = m[1]!;
    states.set(s, (states.get(s) ?? 0) + 1);
  }
  // 线程头行：以双引号开头的线程名（jstack 格式）
  const headers = output.split("\n").filter((l) => l.startsWith('"'));
  const total = headers.length || [...states.values()].reduce((a, b) => a + b, 0);
  if (total === 0) return null;
  const daemon = headers.filter((l) => /\bdaemon\b/.test(l)).length;
  const deadlock = /Found one Java-level deadlock/i.test(output);
  const order = ["RUNNABLE", "BLOCKED", "WAITING", "TIMED_WAITING", "NEW", "TERMINATED"];
  const sorted = [...states.entries()].sort(
    (a, b) => order.indexOf(a[0]) - order.indexOf(b[0])
  );
  return {
    total,
    daemon,
    states: sorted.map(([state, count]) => ({state, count})),
    deadlock,
  };
}

// ============================ 堆直方图 ============================

export interface HistoEntry {
  name: string;
  instances: number;
  bytes: number;
}

export interface HistoSummary {
  totalInstances: number;
  totalBytes: number;
  classCount: number;
  top: HistoEntry[];
}

const HISTO_LINE_RE = /^\s*\d+:\s+(\d+)\s+(\d+)\s+(\S+)/;
const HISTO_TOTAL_RE = /^Total\s+(\d+)\s+(\d+)/;

/** JVM 内部类型名 → 可读名（[B / [[I / [Ljava.lang.String; 等） */
export function decodeClassName(raw: string): string {
  const primitiveNames: Record<string, string> = {
    B: "byte",
    C: "char",
    I: "int",
    J: "long",
    S: "short",
    Z: "boolean",
    D: "double",
    F: "float",
  };
  const primArray = raw.match(/^(\[+)([BCIJSZDF])$/);
  if (primArray) {
    return `${primitiveNames[primArray[2]!]}${"[]".repeat(primArray[1]!.length)}`;
  }
  const objArray = raw.match(/^\[+L(.+);$/);
  if (objArray) {
    const dims = raw.length - raw.replace(/^\[+/, "").length;
    return `${objArray[1]}${"[]".repeat(dims)}`;
  }
  return raw;
}

export function parseHisto(output: string): HistoSummary | null {
  const entries: HistoEntry[] = [];
  let totalInstances = 0;
  let totalBytes = 0;
  for (const line of output.split("\n")) {
    const total = HISTO_TOTAL_RE.exec(line.trim());
    if (total) {
      totalInstances = Number(total[1]);
      totalBytes = Number(total[2]);
      continue;
    }
    const m = HISTO_LINE_RE.exec(line);
    if (m) {
      entries.push({
        name: decodeClassName(m[3]!),
        instances: Number(m[1]),
        bytes: Number(m[2]),
      });
    }
  }
  if (entries.length === 0) return null;
  entries.sort((a, b) => b.bytes - a.bytes);
  if (!totalBytes) totalBytes = entries.reduce((a, e) => a + e.bytes, 0);
  if (!totalInstances) totalInstances = entries.reduce((a, e) => a + e.instances, 0);
  return {
    totalInstances,
    totalBytes,
    classCount: entries.length,
    top: entries.slice(0, 12),
  };
}

// ============================ VM.flags ============================

export interface VmFlag {
  name: string;
  value: string;
  kind: "bool" | "number" | "string";
}

export interface VmFlagsSummary {
  flags: VmFlag[];
  /** 字节数（解析不到为 null） */
  initialHeap: number | null;
  maxHeap: number | null;
  maxMetaspace: number | null;
  codeCache: number | null;
}

export function parseVmFlags(output: string): VmFlagsSummary | null {
  const flags: VmFlag[] = [];
  for (const token of output.split(/\s+/)) {
    if (!token.startsWith("-XX:")) continue;
    const body = token.slice(4);
    const eq = body.indexOf("=");
    if (eq >= 0) {
      const name = body.slice(0, eq);
      const value = body.slice(eq + 1);
      const kind = /^-?\d+$/.test(value) ? "number" : "string";
      flags.push({name, value, kind});
    } else if (body.startsWith("+") || body.startsWith("-")) {
      flags.push({
        name: body.slice(1),
        value: body.startsWith("+") ? "true" : "false",
        kind: "bool",
      });
    }
  }
  if (flags.length === 0) return null;
  const num = (name: string): number | null => {
    const f = flags.find((x) => x.name === name && x.kind === "number");
    return f ? Number(f.value) : null;
  };
  return {
    flags,
    initialHeap: num("InitialHeapSize"),
    maxHeap: num("MaxHeapSize"),
    maxMetaspace: num("MaxMetaspaceSize"),
    codeCache: num("ReservedCodeCacheSize"),
  };
}

// ============================ 系统属性 ============================

export interface SysProp {
  key: string;
  value: string;
}

export function parseSysProps(output: string): SysProp[] | null {
  const props: SysProp[] = [];
  for (const line of output.split("\n")) {
    const t = line.trim();
    if (!t || t.endsWith(":") || /^\d+:$/.test(t)) continue;
    const eq = t.indexOf(" = ");
    if (eq <= 0) continue;
    const key = t.slice(0, eq).trim();
    // 属性 key 不含空格（jinfo 输出格式）
    if (/\s/.test(key)) continue;
    props.push({key, value: t.slice(eq + 3).trim()});
  }
  return props.length ? props : null;
}

// ============================ 展示辅助 ============================

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

export function formatCount(n: number): string {
  if (n < 10000) return String(n);
  if (n < 1000000) return `${(n / 1000).toFixed(1)}k`;
  return `${(n / 1000000).toFixed(1)}M`;
}

/** 该工具输出是否可解析为图表（供诊断弹窗决定视图切换默认值） */
export function hasChartView(tool: JvmDiagTool, output: string): boolean {
  switch (tool) {
    case "thread_dump":
      return parseThreadDump(output) !== null;
    case "jmap_histo":
    case "jcmd_gc":
      return parseHisto(output) !== null;
    case "jcmd_vm":
      return parseVmFlags(output) !== null;
    case "jinfo_sysprops":
      return parseSysProps(output) !== null;
    default:
      return false;
  }
}