import {memo, useEffect, useMemo, useState} from "react";
import {App, Dropdown, Switch, Tooltip} from "antd";
import {Activity, Broom, Code, FolderOpen, More, Package, Play, Restart, Settings, Stop, Warning,} from "./Icons";
import {useStore} from "../store";
import type {PhaseTiming, Service} from "../types";
import {PHASE_LABEL, STATUS_META, canRestartStatus, canStartStatus, canStopStatus, isBusyStatus, isTransientStatus} from "../types";
import * as api from "../api";
import JvmDiagModal from "./JvmDiagModal";

interface Props {
  service: Service;
  active: boolean;
  onConfig: (service: Service) => void;
}

// 噪声端口（JMX/DevTools/H2 等）由后端在 runtime.ports / runtime.service_ports
// 返回前统一过滤，前端无需维护重复列表，避免前后端漂移。

function ServiceCardInner({ service, active, onConfig }: Props) {
  const runtime = useStore((s) => s.runtimes[service.id]);
  const selectService = useStore((s) => s.selectService);
  const refreshServices = useStore((s) => s.refreshServices);
  const removeService = useStore((s) => s.removeService);
  const { message, modal } = App.useApp();

  const status = runtime?.status ?? "stopped";
  const meta = STATUS_META[status];
  const showStart = canStartStatus(status);
  const showStop = canStopStatus(status);
  const showRestart = canRestartStatus(status);
  const [busy, setBusy] = useState(false);
  // 停止单独管理：编译/启动过程中必须仍能点「停止」来中止流程，
  // busy 只禁用启动/重启/编译/打包等操作按钮。
  const [stopBusy, setStopBusy] = useState(false);
  const actionsDisabled = busy || isTransientStatus(status);
  const stopDisabled = stopBusy || status === "stopping";
  // 原始选择器返回 boolean：日志 50ms 批量刷新不再触发卡片重渲染
  const hasUnread = useStore((s) => !!s.logs[service.id]?.hasUnread);

  // ---- 启动瀑布：starting 期间 800ms 轮询，转 running 后定格一次 ----
  const [waterfall, setWaterfall] = useState<PhaseTiming[] | null>(null);
  useEffect(() => {
    if (
      status !== "starting" &&
      status !== "recompiling" &&
      status !== "running"
    ) {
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
      const iv = window.setInterval(fetchWf, 800);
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

  const waterfallTip = useMemo(() => {
    if (!waterfall?.length) return "";
    return waterfall
      .map(
        (p) =>
          `${PHASE_LABEL[p.phase] ?? p.phase}：${(p.durMs / 1000).toFixed(2)}s`,
      )
      .join("\n");
  }, [waterfall]);

  // JVM 诊断弹窗（仅运行中可用）
  const [diagOpen, setDiagOpen] = useState(false);

  const handleStart = async () => {
    if (busy) return;
    setBusy(true);
    try {
      // 统一走带依赖编排的启动流程：后端根据实际依赖决定是否编排，
      // 避免前端预判依赖（getServiceDependencies）与实际启动之间的 TOCTOU 竞态，
      // 同时省掉一次 IPC 往返。无依赖时等价于普通启动。
      await api.startServiceWithDependencies(service.id);
      // 启动是异步的，真实结果通过 service://status 事件通知
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`启动失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    // 不再受 busy 限制：编译/启动中的进程必须能被强行停止
    if (stopBusy) return;
    setStopBusy(true);
    try {
      await api.stopService(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`停止失败: ${api.toErrMsg(e)}`);
    } finally {
      setStopBusy(false);
    }
  };

  const handleRestart = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.restartService(service.id);
      // 重启是异步的，真实结果通过事件通知
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`重启失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleCompile = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.compileAndStart(service.id);
      // 编译并启动是异步的
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`编译失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleRecompile = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.recompileAndStart(service.id);
      // 重新编译并启动是异步的
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`重新编译失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleClean = async () => {
    try {
      await api.cleanService(service.id);
      message.success(`${service.name}: 清理完成`);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`清理失败: ${api.toErrMsg(e)}`);
    }
  };

  const handlePackage = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const result = await api.packageService(service.id);
      if (result.jar_path) {
        const jarPath = result.jar_path;
        const sizeMb = (result.jar_size / 1024 / 1024).toFixed(1);
        modal.success({
          title: `${service.name}: 打包完成`,
          content: (
            <div style={{ wordBreak: "break-all", fontSize: 13 }}>
              <div style={{ marginBottom: 8 }}>
                产物：<code>{jarPath}</code>
              </div>
              <div style={{ color: "var(--text-3)", marginBottom: 4 }}>
                大小：{sizeMb} MB
              </div>
            </div>
          ),
          okText: "打开目录",
          cancelText: "复制路径",
          okButtonProps: { icon: <FolderOpen size={14} /> },
          onOk: () => api.revealPathInFileManager(jarPath),
          onCancel: () => {
            navigator.clipboard.writeText(jarPath).then(() => {
              message.success("路径已复制");
            });
          },
        });
      } else {
        message.success(`${service.name}: 打包完成（未找到 jar 产物，可能是聚合模块）`);
      }
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`打包失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleOpenTarget = () => {
    // 拼接 working_dir/target 路径，用 revealPathInFileManager 打开
    // working_dir 是绝对路径，target 是固定子目录
    const targetDir = `${service.working_dir.replace(/\\/g, "/")}/target`;
    api.revealPathInFileManager(targetDir).catch((e) =>
      message.error(`打开失败: ${api.toErrMsg(e)}`),
    );
  };

  const handleDelete = async () => {
    try {
      await api.deleteService(service.id);
      removeService(service.id);
      message.success("已删除服务");
    } catch (e) {
      message.error(`删除失败: ${api.toErrMsg(e)}`);
    }
  };

  const handlePortClick = (port: number) => {
    api.openInBrowser(port).catch((e) => message.error(`打开失败: ${api.toErrMsg(e)}`));
  };

  const handleToggleAutoRestart = async (enabled: boolean) => {
    try {
      await api.toggleAutoRestart(service.id, enabled);
      await refreshServices();
    } catch (e) {
      message.error(`操作失败: ${api.toErrMsg(e)}`);
    }
  };

  const menuItems = [
    {
      key: "config",
      label: "服务配置",
      icon: <Settings size={13} />,
      onClick: () => onConfig(service),
    },
    {
      key: "jvmdiag",
      label: "JVM 诊断",
      icon: <Activity size={13} />,
      disabled: status !== "running",
      onClick: () => setDiagOpen(true),
    },
    {
      key: "compile",
      label: "编译并启动",
      icon: <Code size={13} />,
      onClick: handleCompile,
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
      onClick: handleRecompile,
    },
    {
      key: "clean",
      label: "清理编译产物",
      icon: <Broom size={13} />,
      disabled: isBusyStatus(status),
      onClick: handleClean,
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
      onClick: handlePackage,
    },
    {
      key: "openTarget",
      label: "打开 target 目录",
      icon: <FolderOpen size={13} />,
      onClick: handleOpenTarget,
    },
    { type: "divider" as const },
    {
      key: "delete",
      label: "删除服务",
      danger: true,
      onClick: () => {
        modal.confirm({
          title: "确认删除该服务？",
          content: "删除后不可恢复，若服务正在运行将先停止。",
          okText: "删除",
          cancelText: "取消",
          okButtonProps: { danger: true },
          onOk: handleDelete,
        });
      },
    },
  ];

  return (
    <div
      className={`service-card ${active ? "active" : ""} ${
        runtime?.port_conflict ? "conflict" : ""
      }`}
      onClick={() => selectService(service.id)}
    >
      {/* 状态点 */}
      <span
        className={`status-node ${meta.live ? "live" : ""}`}
        style={{ background: meta.dot, color: meta.dot }}
      />

      {hasUnread && <span className="unread-badge" />}

      <div className="service-card-info">
        <span className="service-card-name">{service.name}</span>
        <div className="service-card-meta">
          <span className="meta-status" style={{ color: meta.dot }}>
            {meta.label}
          </span>
          {runtime?.pid && <span className="meta-pid">pid:{runtime.pid}</span>}
          {(status === "running" || status === "starting" || status === "recompiling") &&
            startupMs != null &&
            waterfall &&
            waterfall.length > 0 && (
              <Tooltip
                title={
                  <div style={{ whiteSpace: "pre-line", fontSize: 12 }}>
                    {waterfallTip}
                  </div>
                }
              >
                <span className="meta-startup">
                  {status === "running"
                    ? `启动 ${(startupMs / 1000).toFixed(1)}s`
                    : `${(startupMs / 1000).toFixed(1)}s`}
                </span>
              </Tooltip>
            )}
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
            <Tooltip
              title={`端口冲突: ${runtime.conflict_with.join(", ")}`}
            >
              <span style={{ display: "inline-flex", color: "var(--red)" }}>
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
            onChange={handleToggleAutoRestart}
          />
        </Tooltip>
        {showStart && (
          <Tooltip title="启动">
            <button
              className="icon-btn sm"
              onClick={handleStart}
              disabled={actionsDisabled}
              aria-label="启动"
              style={{ color: "var(--green)" }}
            >
              <Play size={13} />
            </button>
          </Tooltip>
        )}
        {showStop && (
          <Tooltip title={status === "stopping" ? "停止中…" : "停止"}>
            <button
              className="icon-btn sm danger"
              onClick={handleStop}
              disabled={stopDisabled}
              aria-label="停止"
              style={{ color: "var(--red)" }}
            >
              <Stop size={12} />
            </button>
          </Tooltip>
        )}
        {showRestart && (
          <Tooltip title="重启">
            <button
              className="icon-btn sm"
              onClick={handleRestart}
              disabled={actionsDisabled}
              aria-label="重启"
              style={{ color: "var(--blue)" }}
            >
              <Restart size={13} />
            </button>
          </Tooltip>
        )}
        <Dropdown menu={{ items: menuItems }} trigger={["click"]}>
          <button className="icon-btn sm" aria-label="更多">
            <More size={14} />
          </button>
        </Dropdown>
      </div>

      <JvmDiagModal
        open={diagOpen}
        service={service}
        onClose={() => setDiagOpen(false)}
      />
    </div>
  );
}

export default memo(ServiceCardInner);
