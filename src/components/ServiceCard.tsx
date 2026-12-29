import {memo, useEffect, useMemo, useRef, useState} from "react";
import {App, Dropdown, Popover, Switch, Tooltip} from "antd";
import {
  Activity,
  Broom,
  Check,
  Code,
  Copy,
  FolderOpen,
  More,
  Package,
  Play,
  Restart,
  Settings,
  Stop,
  Warning,
} from "./Icons";
import {useStore} from "../store";
import type {PhaseTiming, Service} from "../types";
import {STATUS_META, isTransientStatus} from "../types";
import * as api from "../api";
import JvmDiagModal from "./JvmDiagModal";
import ContextMenu, {type ContextMenuState} from "./ContextMenu";
import StartupWaterfall from "./StartupWaterfall";
import {useServiceActions} from "../hooks/useServiceActions";

interface Props {
  service: Service;
  active: boolean;
  onConfig: (service: Service) => void;
}

// 噪声端口（JMX/DevTools/H2 等）由后端在 runtime.ports / runtime.service_ports
// 返回前统一过滤，前端无需维护重复列表，避免前后端漂移。

function ServiceCardInner({service, active, onConfig}: Props) {
  const selectService = useStore((s) => s.selectService);
  const {message: actionsMessage} = App.useApp();
  const actions = useServiceActions(service);
  const {
    runtime,
    status,
    busyAction,
    showStart,
    showStop,
    showRestart,
    actionsDisabled,
    stopDisabled,
    isBusy,
  } = actions;
  const meta = STATUS_META[status];
  const transient = isTransientStatus(status);
  // 原始选择器返回 boolean：日志 50ms 批量刷新不再触发卡片重渲染
  const hasUnread = useStore((s) => !!s.logs[service.id]?.hasUnread);

  // ---- 启动瀑布：过程中 500ms 轮询，转 running 后定格一次 ----
  const [waterfall, setWaterfall] = useState<PhaseTiming[] | null>(null);
  useEffect(() => {
    if (status !== "starting" && status !== "recompiling" && status !== "running") {
      return;
    }
    let alive = true;
    const fetchWf = () => {
      api
        .getStartupWaterfall(service.id)
        .then((wf) => {
          if (alive) setWaterfall(wf);
        })
        .catch(() => {});
    };
    fetchWf();
    if (status === "starting" || status === "recompiling") {
      const iv = window.setInterval(fetchWf, 500);
      return () => {
        alive = false;
        window.clearInterval(iv);
      };
    }
    return () => {
      alive = false;
    };
  }, [status, service.id]);

  // 就绪总耗时 = 最后阶段（ready）的 startMs + durMs
  const startupMs = useMemo(() => {
    if (!waterfall?.length) return null;
    const last = waterfall[waterfall.length - 1]!;
    return last.startMs + last.durMs;
  }, [waterfall]);

  // ---- 实时计时：启动/编译/停止中每 100ms 跳动，不再停滞到启动完成 ----
  // 锚点取「本次过程态首次观察时刻」与 runtime.started_at 的较早者，
  // 保证 UI 中途挂载（如展开侧栏）也能显示接近真实的已耗时。
  const [elapsedMs, setElapsedMs] = useState(0);
  const anchorRef = useRef<number | null>(null);
  const startedAt = runtime?.started_at ?? null;
  useEffect(() => {
    if (!transient) {
      anchorRef.current = null;
      setElapsedMs(0);
      return;
    }
    if (anchorRef.current == null) {
      const spawnTs = startedAt ? Date.parse(startedAt) : NaN;
      anchorRef.current = Number.isFinite(spawnTs)
        ? Math.min(spawnTs, Date.now())
        : Date.now();
    }
    const tick = () => setElapsedMs(Date.now() - anchorRef.current!);
    tick();
    const iv = window.setInterval(tick, 100);
    return () => window.clearInterval(iv);
  }, [transient, startedAt]);

  // JVM 诊断弹窗（仅运行中可用）
  const [diagOpen, setDiagOpen] = useState(false);
  // 右键菜单
  const [ctxMenu, setCtxMenu] = useState<ContextMenuState | null>(null);

  const handleContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setCtxMenu({x: e.clientX, y: e.clientY});
  };

  // 键盘：Enter/Space 打开日志；↑↓ 在服务行间移动焦点
  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      selectService(service.id);
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const list = e.currentTarget.closest(".sidebar-list");
      if (!list) return;
      const cards = Array.from(list.querySelectorAll<HTMLElement>(".service-card"));
      const idx = cards.indexOf(e.currentTarget);
      const next = cards[idx + (e.key === "ArrowDown" ? 1 : -1)];
      next?.focus();
    }
  };

  const copyName = () => {
    navigator.clipboard
      .writeText(service.name)
      .then(() => actionsMessage.success(`已复制: ${service.name}`))
      .catch(() => {});
  };

  const menuItems = [
    {
      key: "start",
      label: "启动",
      icon: <Play size={13} />,
      disabled: !showStart || actionsDisabled,
      onClick: () => void actions.start(),
    },
    {
      key: "stop",
      label: status === "stopping" ? "停止中…" : "停止",
      icon: <Stop size={12} />,
      disabled: !showStop || stopDisabled,
      onClick: () => void actions.stop(),
    },
    {
      key: "restart",
      label: "重启",
      icon: <Restart size={13} />,
      disabled: !showRestart || actionsDisabled,
      onClick: () => void actions.restart(),
    },
    {type: "divider" as const},
    {
      key: "config",
      label: "服务配置",
      icon: <Settings size={13} />,
      onClick: () => onConfig(service),
    },
    {
      key: "autoRestart",
      label: (
        <span style={{display: "inline-flex", alignItems: "center", gap: 6}}>
          自动重启
          {service.auto_restart && <Check size={12} style={{color: "var(--green)"}} />}
        </span>
      ),
      icon: <Restart size={13} />,
      onClick: () => void actions.toggleAutoRestart(!service.auto_restart),
    },
    {
      key: "jvmdiag",
      label: "JVM 诊断",
      icon: <Activity size={13} />,
      disabled: status !== "running",
      onClick: () => setDiagOpen(true),
    },
    {type: "divider" as const},
    {
      key: "compile",
      label: "编译并启动",
      icon: <Code size={13} />,
      disabled: actionsDisabled,
      onClick: () => void actions.compile(),
    },
    {
      key: "recompile",
      label: (
        <Tooltip
          title="强制 mvn clean compile 后启动；编译失败则服务停止（与「编译并启动」不同，后者失败时保留旧进程）"
          placement="right"
        >
          <span>重新编译并启动</span>
        </Tooltip>
      ),
      icon: <Code size={13} />,
      disabled: actionsDisabled,
      onClick: () => void actions.recompile(),
    },
    {
      key: "clean",
      label: "清理编译产物",
      icon: <Broom size={13} />,
      disabled: isBusy,
      onClick: () => void actions.clean(),
    },
    {
      key: "package",
      label: (
        <Tooltip
          title="mvn clean package -DskipTests，生成可执行 jar 到 target/（不自动启动）"
          placement="right"
        >
          <span>打包</span>
        </Tooltip>
      ),
      icon: <Package size={13} />,
      disabled: actionsDisabled,
      onClick: () => void actions.pkg(),
    },
    {type: "divider" as const},
    {
      key: "copyName",
      label: "复制服务名",
      icon: <Copy size={13} />,
      onClick: copyName,
    },
    {
      key: "openTarget",
      label: "打开 target 目录",
      icon: <FolderOpen size={13} />,
      onClick: actions.openTarget,
    },
    {type: "divider" as const},
    {
      key: "delete",
      label: "删除服务",
      danger: true,
      onClick: actions.confirmDelete,
    },
  ];

  const handlePortClick = (port: number) => {
    api.openInBrowser(port).catch((e) => actionsMessage.error(`打开失败: ${api.toErrMsg(e)}`));
  };

  // 耗时展示：过程中实时跳动；完成后定格为就绪总耗时。点击展开彩色瀑布。
  const timingNode =
    transient && elapsedMs > 0 ? (
      <Popover
        content={<StartupWaterfall phases={waterfall ?? []} live />}
        trigger="click"
        placement="right"
      >
        <span className="meta-elapsed" onClick={(e) => e.stopPropagation()}>
          {(elapsedMs / 1000).toFixed(1)}s
        </span>
      </Popover>
    ) : status === "running" && startupMs != null && waterfall?.length ? (
      <Popover
        content={<StartupWaterfall phases={waterfall} />}
        trigger="click"
        placement="right"
      >
        <span className="meta-startup" onClick={(e) => e.stopPropagation()}>
          启动 {(startupMs / 1000).toFixed(1)}s
        </span>
      </Popover>
    ) : null;

  return (
    <div
      className={`service-card ${active ? "active" : ""} ${
        runtime?.port_conflict ? "conflict" : ""
      } ${transient ? "transient" : ""}`}
      onClick={() => selectService(service.id)}
      onContextMenu={handleContextMenu}
      onKeyDown={handleKeyDown}
      tabIndex={0}
      role="button"
      aria-label={`${service.name}，${meta.label}`}
    >
      {/* 状态点 */}
      <span
        className={`status-node ${meta.live ? "live" : ""}`}
        style={{background: meta.dot, color: meta.dot}}
      />

      {hasUnread && <span className="unread-badge" />}

      <div className="service-card-info">
        <span className="service-card-name">{service.name}</span>
        <div className="service-card-meta">
          <span className="meta-status" style={{color: meta.dot}}>
            {meta.label}
          </span>
          {runtime?.pid && <span className="meta-pid">pid:{runtime.pid}</span>}
          {timingNode}
          {runtime?.cpu_usage != null && status === "running" && (
            <span>cpu:{runtime.cpu_usage.toFixed(1)}%</span>
          )}
          {runtime?.memory_mb != null && status === "running" && (
            <span>
              {runtime.memory_mb < 1024
                ? `${runtime.memory_mb.toFixed(0)}m`
                : `${(runtime.memory_mb / 1024).toFixed(1)}g`}
            </span>
          )}
          {(() => {
            // 优先展示从启动日志解析出的 HTTP 服务端口；
            // 为空时回退到 runtime.ports（后端已过滤噪声端口）
            const ports =
              runtime?.service_ports && runtime.service_ports.length > 0
                ? runtime.service_ports
                : runtime?.ports ?? [];
            if (ports.length === 0) return null;
            return (
              <div className="service-card-ports">
                {ports.map((p) => (
                  <Tooltip key={p} title={`在浏览器中打开 :${p}`}>
                    <span
                      className={`port-tag ${runtime?.port_conflict ? "conflict" : ""}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        handlePortClick(p);
                      }}
                    >
                      :{p}
                    </span>
                  </Tooltip>
                ))}
              </div>
            );
          })()}
          {runtime?.port_conflict && (
            <Tooltip title={`端口冲突: ${runtime.conflict_with.join(", ")}`}>
              <span style={{display: "inline-flex", color: "var(--red)"}}>
                <Warning size={12} />
              </span>
            </Tooltip>
          )}
        </div>
      </div>

      <div className="service-card-actions" onClick={(e) => e.stopPropagation()}>
        <Tooltip
          title={
            service.auto_restart
              ? "关闭自动重启（仅对运行中服务：源码变更后编译并重启）"
              : "开启自动重启（仅对运行中服务：源码变更后编译并重启，不会拉起已停止服务）"
          }
        >
          <Switch
            size="small"
            checked={service.auto_restart}
            loading={busyAction === "autoRestart"}
            onChange={(v) => void actions.toggleAutoRestart(v)}
          />
        </Tooltip>
        {showStart && (
          <Tooltip title="启动">
            <button
              className="icon-btn sm"
              onClick={() => void actions.start()}
              disabled={actionsDisabled}
              aria-label="启动"
              style={{color: "var(--green)"}}
            >
              {busyAction === "start" ? <span className="jb-spinner" /> : <Play size={13} />}
            </button>
          </Tooltip>
        )}
        {showStop && (
          <Tooltip title={status === "stopping" ? "停止中…" : "停止"}>
            <button
              className="icon-btn sm danger"
              onClick={() => void actions.stop()}
              disabled={stopDisabled}
              aria-label="停止"
              style={{color: "var(--red)"}}
            >
              {busyAction === "stop" ? <span className="jb-spinner" /> : <Stop size={12} />}
            </button>
          </Tooltip>
        )}
        {showRestart && (
          <Tooltip title="重启">
            <button
              className="icon-btn sm"
              onClick={() => void actions.restart()}
              disabled={actionsDisabled}
              aria-label="重启"
              style={{color: "var(--blue)"}}
            >
              {busyAction === "restart" ? <span className="jb-spinner" /> : <Restart size={13} />}
            </button>
          </Tooltip>
        )}
        <Dropdown menu={{items: menuItems}} trigger={["click"]}>
          <button className="icon-btn sm" aria-label="更多">
            <More size={14} />
          </button>
        </Dropdown>
      </div>

      {ctxMenu && (
        <ContextMenu menu={ctxMenu} items={menuItems} onClose={() => setCtxMenu(null)} />
      )}

      <JvmDiagModal open={diagOpen} service={service} onClose={() => setDiagOpen(false)} />
    </div>
  );
}

export default memo(ServiceCardInner);