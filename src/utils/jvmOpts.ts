/**
 * maven_opts 可视化参数：解析 / 合成纯逻辑
 *
 * 从 ServiceConfigModal 提取，便于独立复用与测试。
 */

// ── JVM 内存预设 ─────────────────────────────────────────────
export interface MemPreset {
  label: string;
  xms: number;
  xmx: number;
  desc: string;
}

export const MEM_PRESETS: MemPreset[] = [
  { label: "轻量", xms: 128, xmx: 256, desc: "轻量服务 / 工具类" },
  { label: "标准", xms: 256, xmx: 512, desc: "默认推荐 · 单体应用" },
  { label: "较大", xms: 512, xmx: 1024, desc: "中等流量 / 多模块" },
  { label: "大型", xms: 1024, xmx: 2048, desc: "高负载 / 微服务聚合" },
];
export const DEFAULT_PRESET_IDX = 1;

// ── 可视化参数 token 定义 ────────────────────────────────────
// 这些参数会被智能提取/合成，剩余的无法识别的进入"高级参数"框
export interface PortConfig { enabled: boolean; port: number | null }
export interface DebugConfig { enabled: boolean; port: number | null; suspend: boolean }

// 端口正则：--server.port=8080 或 -Dserver.port=8080
const PORT_RE = /(?:^|\s)(?:--server\.port=|-Dserver\.port=)(\d{2,5})(?=\s|$)/;
// debug 正则：-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005
const DEBUG_RE = /-agentlib:jdwp=[^\s]+address=(?:\*:)?(\d+)/;
const DEBUG_SUSPEND_RE = /suspend=y/;

// ── 解析 / 合成 ──────────────────────────────────────────────

export interface ParsedOpts {
  xms: number | null;
  xmx: number | null;
  port: PortConfig;
  debug: DebugConfig;
  rest: string;
}

/** 从 maven_opts 字符串中分离所有可视化参数与剩余参数 */
export function parseAll(raw: string | null | undefined): ParsedOpts {
  const opts = (raw ?? "").trim();
  if (!opts) {
    return {
      xms: null,
      xmx: null,
      port: { enabled: false, port: null },
      debug: { enabled: false, port: 5005, suspend: false },
      rest: "",
    };
  }

  // 提取端口
  let port: PortConfig = { enabled: false, port: null };
  const portMatch = opts.match(PORT_RE);
  if (portMatch) {
    port = { enabled: true, port: parseInt(portMatch[1]!) };
  }

  // 提取 debug
  let debug: DebugConfig = { enabled: false, port: 5005, suspend: false };
  const debugMatch = opts.match(DEBUG_RE);
  if (debugMatch) {
    debug = {
      enabled: true,
      port: parseInt(debugMatch[1]!),
      suspend: DEBUG_SUSPEND_RE.test(opts),
    };
  }

  // 提取 Xms/Xmx
  let xms: number | null = null;
  let xmx: number | null = null;
  const restTokens: string[] = [];

  for (const tok of opts.split(/\s+/)) {
    if (!tok) continue;
    const m = tok.match(/^-Xms(\d+)([kmgKMG]?)$/);
    const x = tok.match(/^-Xmx(\d+)([kmgKMG]?)$/);
    if (m) { xms = toMb(parseInt(m[1]!), m[2]!); continue; }
    if (x) { xmx = toMb(parseInt(x[1]!), x[2]!); continue; }
    // 端口 / debug token 不进 rest
    if (PORT_RE.test(tok) || tok.startsWith("-agentlib:jdwp")) continue;
    restTokens.push(tok);
  }

  return { xms, xmx, port, debug, rest: restTokens.join(" ") };
}

function toMb(n: number, unit: string): number {
  switch (unit.toLowerCase()) {
    case "k": return Math.round(n / 1024);
    case "g": return n * 1024;
    default: return n;
  }
}

function mbToArg(mb: number, kind: "ms" | "mx"): string {
  return `-${kind === "ms" ? "Xms" : "Xmx"}${mb}m`;
}

export function matchPreset(xms: number | null, xmx: number | null): number {
  for (let i = 0; i < MEM_PRESETS.length; i++) {
    const preset = MEM_PRESETS[i]!;
    if (preset.xms === xms && preset.xmx === xmx) return i;
  }
  return -1;
}

/** 根据各可视化配置合成最终 maven_opts */
export function buildMavenOpts(
  xms: number | null,
  xmx: number | null,
  port: PortConfig,
  debug: DebugConfig,
  rest: string,
): string {
  const parts: string[] = [];
  // JVM 参数区（-X / -D）
  if (xms && xms > 0) parts.push(mbToArg(xms, "ms"));
  if (xmx && xmx > 0) parts.push(mbToArg(xmx, "mx"));
  if (port.enabled && port.port) {
    parts.push(`-Dserver.port=${port.port}`);
  }
  if (debug.enabled && debug.port) {
    parts.push(
      `-agentlib:jdwp=transport=dt_socket,server=y,suspend=${debug.suspend ? "y" : "n"},address=*:${debug.port}`,
    );
  }
  // 应用参数区（-- 开头，放 classpath 之后）
  const restTrim = rest.trim();
  if (restTrim) parts.push(restTrim);
  return parts.join(" ");
}
