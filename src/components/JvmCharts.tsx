import {useMemo, useState} from "react";
import {Input} from "antd";
import type {JvmDiagTool} from "../types";
import {
  formatBytes,
  formatCount,
  parseHisto,
  parseSysProps,
  parseThreadDump,
  parseVmFlags,
  type HistoSummary,
  type SysProp,
  type ThreadDumpSummary,
  type VmFlagsSummary,
} from "../utils/jvmParse";
import {Search, Warning} from "./Icons";

/** 图表色板：走主题 token，深浅色同源 */
const HUES = [
  "var(--hue-1)",
  "var(--hue-2)",
  "var(--hue-3)",
  "var(--hue-4)",
  "var(--hue-5)",
  "var(--hue-6)",
];

const THREAD_STATE_COLOR: Record<string, string> = {
  RUNNABLE: "var(--green)",
  BLOCKED: "var(--red)",
  WAITING: "var(--orange)",
  TIMED_WAITING: "var(--cyan)",
  NEW: "var(--purple)",
  TERMINATED: "var(--text-4)",
};

const THREAD_STATE_LABEL: Record<string, string> = {
  RUNNABLE: "可运行",
  BLOCKED: "阻塞",
  WAITING: "等待",
  TIMED_WAITING: "限时等待",
  NEW: "新建",
  TERMINATED: "终止",
};

// ============================ 基元 ============================

function StatCards({items}: {items: {label: string; value: string; color?: string}[]}) {
  return (
    <div className="jvm-stat-cards">
      {items.map((it) => (
        <div className="jvm-stat-card" key={it.label}>
          <div className="label">{it.label}</div>
          <div className="value" style={{color: it.color ?? "var(--text)"}}>
            {it.value}
          </div>
        </div>
      ))}
    </div>
  );
}

function Donut({
  data,
  centerLabel,
  centerValue,
}: {
  data: {label: string; value: number; color: string}[];
  centerLabel: string;
  centerValue: string;
}) {
  const size = 132;
  const stroke = 17;
  const r = (size - stroke) / 2;
  const circ = 2 * Math.PI * r;
  const total = data.reduce((a, d) => a + d.value, 0) || 1;
  let offset = 0;
  return (
    <div className="jvm-donut-wrap">
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} role="img" aria-label={centerLabel}>
        <circle
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke="var(--surface-2)"
          strokeWidth={stroke}
        />
        {data.map((d) => {
          const len = (d.value / total) * circ;
          const el = (
            <circle
              key={d.label}
              cx={size / 2}
              cy={size / 2}
              r={r}
              fill="none"
              stroke={d.color}
              strokeWidth={stroke}
              strokeDasharray={`${Math.max(len - 1.5, 0)} ${circ - Math.max(len - 1.5, 0)}`}
              strokeDashoffset={-offset}
              strokeLinecap="butt"
              transform={`rotate(-90 ${size / 2} ${size / 2})`}
              style={{transition: "stroke-dasharray 0.4s var(--ease)"}}
            />
          );
          offset += len;
          return el;
        })}
        <text
          x="50%"
          y="47%"
          textAnchor="middle"
          fill="var(--text)"
          fontSize="20"
          fontWeight="700"
          fontFamily="var(--font-sans)"
        >
          {centerValue}
        </text>
        <text
          x="50%"
          y="62%"
          textAnchor="middle"
          fill="var(--text-3)"
          fontSize="10"
          fontFamily="var(--font-sans)"
        >
          {centerLabel}
        </text>
      </svg>
      <div className="jvm-legend">
        {data.map((d) => (
          <div className="jvm-legend-item" key={d.label}>
            <span className="jvm-legend-swatch" style={{background: d.color}} />
            {d.label}
            <span className="count">{d.value}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function HBars({
  data,
}: {
  data: {name: string; title?: string; value: number; display: string; color: string}[];
}) {
  const max = Math.max(...data.map((d) => d.value), 1);
  return (
    <div>
      {data.map((d, i) => (
        <div className="jvm-hbar-row" key={`${d.name}-${i}`}>
          <span className="jvm-hbar-name" title={d.title ?? d.name}>
            {d.name}
          </span>
          <div className="jvm-hbar-track">
            <div
              className="jvm-hbar-fill"
              style={{
                width: `${Math.max((d.value / max) * 100, 1.5)}%`,
                background: d.color,
                animationDelay: `${i * 35}ms`,
              }}
            />
          </div>
          <span className="jvm-hbar-val">{d.display}</span>
        </div>
      ))}
    </div>
  );
}

// ============================ 各工具视图 ============================

function ThreadView({s}: {s: ThreadDumpSummary}) {
  const blocked = s.states.find((x) => x.state === "BLOCKED")?.count ?? 0;
  return (
    <div className="jvm-charts">
      {s.deadlock && (
        <div className="jvm-deadlock-alert">
          <Warning size={14} /> 检测到 Java 级死锁，请查看原始输出中的死锁段落
        </div>
      )}
      <StatCards
        items={[
          {label: "线程总数", value: String(s.total)},
          {label: "守护线程", value: String(s.daemon), color: "var(--cyan)"},
          {
            label: "阻塞线程",
            value: String(blocked),
            color: blocked > 0 ? "var(--red)" : "var(--green)",
          },
          {
            label: "死锁",
            value: s.deadlock ? "有" : "无",
            color: s.deadlock ? "var(--red)" : "var(--green)",
          },
        ]}
      />
      <div className="jvm-section-title">线程状态分布</div>
      <Donut
        data={s.states.map((x) => ({
          label: THREAD_STATE_LABEL[x.state] ?? x.state,
          value: x.count,
          color: THREAD_STATE_COLOR[x.state] ?? "var(--text-4)",
        }))}
        centerLabel="线程"
        centerValue={String(s.total)}
      />
    </div>
  );
}

function shortClass(name: string): string {
  // 数组类型保留原样；普通类取最后一段，包名放 title
  if (name.includes("[]")) return name;
  const idx = name.lastIndexOf(".");
  return idx >= 0 ? name.slice(idx + 1) : name;
}

function HistoView({s}: {s: HistoSummary}) {
  return (
    <div className="jvm-charts">
      <StatCards
        items={[
          {label: "类数量", value: formatCount(s.classCount)},
          {label: "实例总数", value: formatCount(s.totalInstances), color: "var(--cyan)"},
          {label: "堆占用合计", value: formatBytes(s.totalBytes), color: "var(--purple)"},
        ]}
      />
      <div className="jvm-section-title">内存占用 Top {s.top.length}（按字节）</div>
      <HBars
        data={s.top.map((e, i) => ({
          name: shortClass(e.name),
          title: `${e.name} · ${e.instances} 实例`,
          value: e.bytes,
          display: formatBytes(e.bytes),
          color: HUES[i % HUES.length]!,
        }))}
      />
    </div>
  );
}

function VmFlagsView({s}: {s: VmFlagsSummary}) {
  const memBars = [
    {label: "初始堆 -Xms", v: s.initialHeap},
    {label: "最大堆 -Xmx", v: s.maxHeap},
    {label: "元空间上限", v: s.maxMetaspace},
    {label: "代码缓存", v: s.codeCache},
  ].filter((x): x is {label: string; v: number} => x.v != null && x.v > 0);
  return (
    <div className="jvm-charts">
      {memBars.length > 0 && (
        <>
          <div className="jvm-section-title">内存配置</div>
          <HBars
            data={memBars.map((x, i) => ({
              name: x.label,
              value: x.v,
              display: formatBytes(x.v),
              color: HUES[i % HUES.length]!,
            }))}
          />
        </>
      )}
      <div className="jvm-section-title">生效 Flags（{s.flags.length}）</div>
      <div style={{maxHeight: 260, overflowY: "auto"}}>
        <table className="jvm-props-table">
          <tbody>
            {s.flags.map((f) => (
              <tr key={f.name}>
                <td className="key">{f.name}</td>
                <td className="val">
                  {f.kind === "bool" ? (
                    <span
                      style={{
                        color: f.value === "true" ? "var(--green)" : "var(--text-4)",
                        fontWeight: 600,
                      }}
                    >
                      {f.value === "true" ? "开启" : "关闭"}
                    </span>
                  ) : f.kind === "number" && /Size|Heap|Cache/.test(f.name) ? (
                    `${f.value}（${formatBytes(Number(f.value))}）`
                  ) : (
                    f.value
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function SysPropsView({props}: {props: SysProp[]}) {
  const [q, setQ] = useState("");
  const filtered = useMemo(() => {
    const t = q.trim().toLowerCase();
    if (!t) return props;
    return props.filter(
      (p) => p.key.toLowerCase().includes(t) || p.value.toLowerCase().includes(t)
    );
  }, [props, q]);
  return (
    <div className="jvm-charts">
      <Input
        size="small"
        allowClear
        prefix={<Search size={13} style={{color: "var(--text-3)"}} />}
        placeholder="过滤属性（如 java.version / os.）"
        value={q}
        onChange={(e) => setQ(e.target.value)}
        style={{width: 280}}
      />
      <div style={{maxHeight: 320, overflowY: "auto"}}>
        <table className="jvm-props-table">
          <tbody>
            {filtered.map((p) => (
              <tr key={p.key}>
                <td className="key">{p.key}</td>
                <td className="val">{p.value}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {filtered.length === 0 && (
          <div className="quick-switcher-empty">没有匹配的属性</div>
        )}
      </div>
    </div>
  );
}

// ============================ 入口 ============================

/**
 * 按诊断工具解析原始输出并渲染图表视图。
 * 解析失败返回 null，调用方回退到原始输出视图。
 */
export default function JvmDiagCharts({tool, output}: {tool: JvmDiagTool; output: string}) {
  const parsed = useMemo(() => {
    switch (tool) {
      case "thread_dump":
        return parseThreadDump(output);
      case "jmap_histo":
      case "jcmd_gc":
        return parseHisto(output);
      case "jcmd_vm":
        return parseVmFlags(output);
      case "jinfo_sysprops":
        return parseSysProps(output);
      default:
        return null;
    }
  }, [tool, output]);

  if (!parsed) return null;
  switch (tool) {
    case "thread_dump":
      return <ThreadView s={parsed as ThreadDumpSummary} />;
    case "jmap_histo":
    case "jcmd_gc":
      return <HistoView s={parsed as HistoSummary} />;
    case "jcmd_vm":
      return <VmFlagsView s={parsed as VmFlagsSummary} />;
    case "jinfo_sysprops":
      return <SysPropsView props={parsed as SysProp[]} />;
    default:
      return null;
  }
}