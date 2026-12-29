import {useCallback, useEffect, useMemo, useRef, useState} from "react";
import {Button, Dropdown, Empty, Tooltip} from "antd";
import {
    CaretDown,
    CaretRight,
    ChevronLeft,
    Filter,
    FolderOpen,
    Plus,
} from "./Icons";
import {useStore} from "../store";
import ProjectConfigModal from "./ProjectConfigModal";
import AddProjectModal from "./AddProjectModal";
import DependencyGraphModal from "./DependencyGraphModal";
import ProjectGroup, {ServiceRow} from "./ProjectGroup";
import type {Project, Service} from "../types";
import {STATUS_META, isBusyStatus} from "../types";

interface Props {
  onAddProject: () => void;
  onAddService: () => void;
  onConfigService: (service: Service) => void;
  collapsed: boolean;
  onToggleCollapse: () => void;
}

export default function ServiceList({ onAddProject, onAddService, onConfigService, collapsed: sidebarCollapsed, onToggleCollapse: onToggleSidebar }: Props) {
  const projects = useStore((s) => s.projects);
  const services = useStore((s) => s.services);
  const runtimes = useStore((s) => s.runtimes);
  const refreshServices = useStore((s) => s.refreshServices);
  const selectService = useStore((s) => s.selectService);
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>(() => {
    try {
      const saved = localStorage.getItem("jb_collapsed_groups");
      return saved ? JSON.parse(saved) : {};
    } catch {
      return {};
    }
  });
  const [configProject, setConfigProject] = useState<Project | null>(null);
  const [rescanProject, setRescanProject] = useState<Project | null>(null);
  const [graphProject, setGraphProject] = useState<Project | null>(null);

  // 仅显示有活跃服务（运行/启动/停止中）的项目（持久化到 localStorage）
  const [runningOnly, setRunningOnly] = useState<boolean>(() => {
    return localStorage.getItem("javaboot:runningOnly") === "1";
  });

  const toggleRunningOnly = useCallback(() => {
    setRunningOnly((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("javaboot:runningOnly", next ? "1" : "0");
      } catch {
        /* ignore */
      }
      return next;
    });
  }, []);

  // 提取运行中服务 ID 集合：visibleProjects / visibleUngrouped 只需依赖此集合而非整个 runtimes
  const runningServiceIds = useMemo(() => {
    const ids = new Set<string>();
    for (const [id, rt] of Object.entries(runtimes)) {
      if (isBusyStatus(rt.status)) {
        ids.add(id);
      }
    }
    return ids;
  }, [runtimes]);

  // 过滤后的项目列表：开启开关时只保留存在运行中服务的项目
  const visibleProjects = useMemo(() => {
    if (!runningOnly) return projects;
    return projects.filter((p) =>
      services.some((s) => s.project_id === p.id && runningServiceIds.has(s.id))
    );
  }, [runningOnly, projects, services, runningServiceIds]);

  const ungroupedServices = services.filter((s) => !s.project_id);
  const visibleUngrouped = useMemo(() => {
    if (!runningOnly) return ungroupedServices;
    return ungroupedServices.filter((s) => runningServiceIds.has(s.id));
  }, [runningOnly, ungroupedServices, runningServiceIds]);

  // 侧边栏可拖拽宽度（持久化到 localStorage，交互与文件树分隔条一致）
  const [width, setWidth] = useState<number>(() => {
    const saved = localStorage.getItem("javaboot:sidebarWidth");
    return saved ? parseInt(saved, 10) || 380 : 380;
  });
  const [dragging, setDragging] = useState(false);
  const draggingRef = useRef(false);
  const sidebarRef = useRef<HTMLDivElement>(null);

  const startDrag = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    draggingRef.current = true;
    setDragging(true);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
  }, []);

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      if (!draggingRef.current || !sidebarRef.current) return;
      const rect = sidebarRef.current.getBoundingClientRect();
      const next = Math.max(280, Math.min(640, e.clientX - rect.left));
      setWidth(next);
    };
    const onUp = () => {
      if (!draggingRef.current) return;
      draggingRef.current = false;
      setDragging(false);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      setWidth((w) => {
        localStorage.setItem("javaboot:sidebarWidth", String(w));
        return w;
      });
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, []);

  const toggleCollapse = useCallback((id: string) => {
    setCollapsed((prev) => {
      const next = { ...prev, [id]: !prev[id] };
      try {
        localStorage.setItem("jb_collapsed_groups", JSON.stringify(next));
      } catch {
        /* ignore quota / serialization errors */
      }
      return next;
    });
  }, []);

  // 顶部「添加」下拉菜单
  const addMenuItems = [
    { key: "project", label: "添加项目", icon: <Plus size={13} />, onClick: onAddProject },
    { key: "service", label: "添加服务", icon: <Plus size={13} />, onClick: onAddService },
  ];

  if (sidebarCollapsed) {
    // 折叠窄条：展开按钮 + 活跃服务状态点（点击展开并直达该服务日志）
    const activeServices = services.filter((s) =>
      isBusyStatus(runtimes[s.id]?.status ?? "stopped")
    );
    return (
      <div className="sidebar sidebar-collapsed">
        <Tooltip title="展开侧边栏" placement="right">
          <button
            className="icon-btn sidebar-expand-btn"
            onClick={onToggleSidebar}
            aria-label="展开侧边栏"
          >
            <ChevronLeft size={16} style={{ transform: "rotate(180deg)" }} />
          </button>
        </Tooltip>
        {activeServices.length > 0 && (
          <div className="collapsed-dots">
            {activeServices.slice(0, 24).map((s) => {
              const meta = STATUS_META[runtimes[s.id]?.status ?? "stopped"];
              return (
                <Tooltip key={s.id} title={`${s.name} · ${meta.label}`} placement="right">
                  <button
                    className="collapsed-dot-btn"
                    aria-label={`${s.name}，${meta.label}，点击展开并查看日志`}
                    onClick={() => {
                      onToggleSidebar();
                      selectService(s.id);
                    }}
                  >
                    <span
                      className={`status-node ${meta.live ? "live" : ""}`}
                      style={{ background: meta.dot, color: meta.dot }}
                    />
                  </button>
                </Tooltip>
              );
            })}
          </div>
        )}
      </div>
    );
  }

  return (
    <div
      ref={sidebarRef}
      className={`sidebar ${dragging ? "sidebar-dragging" : ""}`}
      style={{ width }}
    >
      <div className="sidebar-header">
        <Dropdown menu={{ items: addMenuItems }} trigger={["click"]}>
          <Button
            type="primary"
            size="small"
            icon={<Plus size={12} />}
            style={{ flex: 1 }}
          >
            添加
          </Button>
        </Dropdown>
        <Tooltip
          title={runningOnly ? "当前：仅显示活跃项目（运行/启动/停止中）" : "当前：显示全部项目"}
        >
          <button
            className={`icon-btn sm ${runningOnly ? "accent" : ""}`}
            onClick={toggleRunningOnly}
            aria-label="筛选活跃项目"
            aria-pressed={runningOnly}
          >
            <Filter size={14} />
          </button>
        </Tooltip>
        <Tooltip title="收起侧边栏">
          <button
            className="icon-btn sm"
            onClick={onToggleSidebar}
            aria-label="收起侧边栏"
          >
            <ChevronLeft size={14} />
          </button>
        </Tooltip>
      </div>

      <div className="sidebar-list">
        {services.length === 0 && projects.length === 0 ? (
          <Empty
            image={Empty.PRESENTED_IMAGE_SIMPLE}
            description="暂无服务，点击上方添加"
            style={{ marginTop: 60 }}
          />
        ) : runningOnly && visibleProjects.length === 0 && visibleUngrouped.length === 0 ? (
          <Empty
            image={Empty.PRESENTED_IMAGE_SIMPLE}
            description="没有活跃服务的项目"
            style={{ marginTop: 60 }}
          />
        ) : (
          <>
            {visibleProjects.map((p, i) => (
              <ProjectGroup
                key={p.id}
                project={p}
                hueIndex={i}
                collapsed={!!collapsed[p.id]}
                onToggleCollapse={() => toggleCollapse(p.id)}
                onConfigService={onConfigService}
                onRescan={setRescanProject}
                onConfigEnv={setConfigProject}
                onGraph={setGraphProject}
              />
            ))}

            {visibleUngrouped.length > 0 && (
              <div className="project-group">
                <div
                  className="project-group-header"
                  onClick={() => toggleCollapse("__ungrouped__")}
                >
                  <span className="caret">
                    {collapsed["__ungrouped__"] ? (
                      <CaretRight size={10} />
                    ) : (
                      <CaretDown size={10} />
                    )}
                  </span>
                  <span className="group-icon" style={{ color: "var(--text-3)" }}>
                    <FolderOpen size={14} />
                  </span>
                  <span className="group-name">未分组</span>
                  <span className="project-group-count">
                    {visibleUngrouped.length}
                  </span>
                </div>
                {!collapsed["__ungrouped__"] &&
                  visibleUngrouped.map((s) => (
                    <ServiceRow key={s.id} service={s} onConfig={onConfigService} />
                  ))}
              </div>
            )}
          </>
        )}
      </div>

      {/* 可拖拽分隔条：调整侧边栏宽度 */}
      <div className="sidebar-resizer" onMouseDown={startDrag} />

      <ProjectConfigModal
        project={configProject}
        onClose={() => setConfigProject(null)}
        onSaved={refreshServices}
      />
      <AddProjectModal
        open={!!rescanProject}
        project={rescanProject}
        onClose={() => setRescanProject(null)}
        onAdded={refreshServices}
      />
      <DependencyGraphModal
        open={!!graphProject}
        project={graphProject}
        onClose={() => setGraphProject(null)}
      />
    </div>
  );
}
