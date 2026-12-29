import type {PhaseTiming} from "../types";
import {PHASE_LABEL} from "../types";

/** 阶段 → 彩色 token（多彩瀑布，深浅主题同源） */
const PHASE_COLOR: Record<string, string> = {
  env: "var(--hue-1)",
  strategy: "var(--hue-2)",
  build: "var(--hue-4)",
  classpath: "var(--hue-3)",
  main_class: "var(--hue-5)",
  spawn: "var(--hue-6)",
  ready: "var(--blue)",
};

interface Props {
  phases: PhaseTiming[];
  /** 启动仍在进行中：最后一条视为进行中阶段，条带呼吸动效 */
  live?: boolean;
}

/**
 * 启动阶段耗时瀑布：彩色横条按耗时占比排布，
 * 替代旧的纯文本 Tooltip，启动中与完成后均可读。
 */
export default function StartupWaterfall({phases, live}: Props) {
  if (!phases.length) {
    return (
      <div style={{fontSize: 12, color: "var(--text-3)", padding: "4px 0"}}>
        暂无阶段计时数据
      </div>
    );
  }
  const last = phases[phases.length - 1]!;
  const totalMs = last.startMs + last.durMs;
  const scale = Math.max(totalMs, 1);

  return (
    <div className="waterfall">
      {phases.map((p, i) => {
        const isRunning = live && i === phases.length - 1;
        const pct = Math.max((p.durMs / scale) * 100, 2);
        return (
          <div className="waterfall-row" key={p.phase}>
            <span className="waterfall-label">
              {PHASE_LABEL[p.phase] ?? p.phase}
            </span>
            <div className="waterfall-track">
              <div
                className={`waterfall-bar ${isRunning ? "running" : ""}`}
                style={{
                  width: `${pct}%`,
                  background: PHASE_COLOR[p.phase] ?? "var(--blue)",
                  color: PHASE_COLOR[p.phase] ?? "var(--blue)",
                }}
              />
            </div>
            <span className="waterfall-dur">
              {(p.durMs / 1000).toFixed(2)}s
            </span>
          </div>
        );
      })}
      <div className="waterfall-total">
        <span>{live ? "已耗时（进行中）" : "就绪总耗时"}</span>
        <span className="val">{(totalMs / 1000).toFixed(2)}s</span>
      </div>
    </div>
  );
}