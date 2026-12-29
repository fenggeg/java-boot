import {useEffect, useMemo, useRef, useState} from "react";
import {useStore} from "../store";
import {STATUS_META} from "../types";
import {Search} from "./Icons";

interface Props {
  open: boolean;
  onClose: () => void;
}

/**
 * Ctrl+K 快速切换器：模糊搜索服务（名称 / 项目名），
 * ↑↓ 选择、Enter 打开日志 Tab、Esc 关闭。多服务场景的键盘直达入口。
 */
export default function QuickSwitcher({open, onClose}: Props) {
  const services = useStore((s) => s.services);
  const projects = useStore((s) => s.projects);
  const runtimes = useStore((s) => s.runtimes);
  const selectService = useStore((s) => s.selectService);
  const [query, setQuery] = useState("");
  const [selectedIdx, setSelectedIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const projectName = useMemo(() => {
    const m = new Map(projects.map((p) => [p.id, p.name]));
    return (id: string | null) => (id ? m.get(id) ?? "" : "未分组");
  }, [projects]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const list = q
      ? services.filter(
          (s) =>
            s.name.toLowerCase().includes(q) ||
            projectName(s.project_id).toLowerCase().includes(q)
        )
      : services;
    // 前缀命中优先，其余保持列表顺序
    if (!q) return list;
    return [...list].sort((a, b) => {
      const ap = a.name.toLowerCase().startsWith(q) ? 0 : 1;
      const bp = b.name.toLowerCase().startsWith(q) ? 0 : 1;
      return ap - bp;
    });
  }, [services, query, projectName]);

  // 打开时重置并聚焦
  useEffect(() => {
    if (open) {
      setQuery("");
      setSelectedIdx(0);
      // 等待入场动画挂载后聚焦
      const t = window.setTimeout(() => inputRef.current?.focus(), 30);
      return () => window.clearTimeout(t);
    }
  }, [open]);

  useEffect(() => {
    setSelectedIdx(0);
  }, [query]);

  // 选中项保持可见
  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(
      `[data-idx="${selectedIdx}"]`
    );
    el?.scrollIntoView({block: "nearest"});
  }, [selectedIdx]);

  if (!open) return null;

  const choose = (id: string) => {
    selectService(id);
    onClose();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIdx((i) => (filtered.length ? (i + 1) % filtered.length : 0));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIdx((i) =>
        filtered.length ? (i - 1 + filtered.length) % filtered.length : 0
      );
    } else if (e.key === "Enter") {
      e.preventDefault();
      const target = filtered[selectedIdx];
      if (target) choose(target.id);
    } else if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    }
  };

  return (
    <div
      className="quick-switcher-mask"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="quick-switcher" role="dialog" aria-label="快速切换服务">
        <div className="quick-switcher-input">
          <Search size={15} />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKeyDown}
            placeholder="搜索服务名或项目名…"
            aria-label="搜索服务"
          />
          <span className="kbd">Esc</span>
        </div>
        <div className="quick-switcher-list" ref={listRef}>
          {filtered.length === 0 ? (
            <div className="quick-switcher-empty">没有匹配的服务</div>
          ) : (
            filtered.map((s, i) => {
              const meta = STATUS_META[runtimes[s.id]?.status ?? "stopped"];
              return (
                <div
                  key={s.id}
                  data-idx={i}
                  className={`quick-switcher-item ${i === selectedIdx ? "selected" : ""}`}
                  onMouseEnter={() => setSelectedIdx(i)}
                  onClick={() => choose(s.id)}
                >
                  <span
                    className={`status-node ${meta.live ? "live" : ""}`}
                    style={{background: meta.dot, color: meta.dot}}
                  />
                  <span className="quick-switcher-item-name">{s.name}</span>
                  <span className="quick-switcher-item-project">
                    {projectName(s.project_id)}
                  </span>
                </div>
              );
            })
          )}
        </div>
        <div className="quick-switcher-footer">
          <span>
            <span className="kbd">↑</span> <span className="kbd">↓</span> 选择
          </span>
          <span>
            <span className="kbd">Enter</span> 打开日志
          </span>
          <span>
            <span className="kbd">Ctrl</span>+<span className="kbd">K</span> 随时唤起
          </span>
        </div>
      </div>
    </div>
  );
}