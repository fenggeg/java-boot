import {useCallback, useEffect, useMemo, useState} from "react";
import type {UnlistenFn} from "@tauri-apps/api/event";
import {getCurrentWindow} from "@tauri-apps/api/window";
import {App, Badge, Button, Popconfirm, Tooltip} from "antd";
import {Copy, Logo, Minus, Moon, Network, Settings, Square, Stop, Sun, Update, Warning, X} from "./Icons";
import {useStore} from "../store";
import * as api from "../api";
import {STATUS_META, isBusyStatus} from "../types";
import {useThemeStore} from "../theme";
import {checkForUpdate} from "../update";
import UpdateModal from "./UpdateModal";
import PortToolsModal from "./PortToolsModal";

interface Props {
  onOpenSettings: () => void;
}

export default function TopBar({ onOpenSettings }: Props) {
  const services = useStore((s) => s.services);
  const runtimes = useStore((s) => s.runtimes);
  const refreshServices = useStore((s) => s.refreshServices);
  const selectService = useStore((s) => s.selectService);
  const { message } = App.useApp();
  const themeMode = useThemeStore((s) => s.mode);
  const toggleTheme = useThemeStore((s) => s.toggle);
  const [hoverTheme, setHoverTheme] = useState(false);
  // 检查更新弹窗
  const [updateOpen, setUpdateOpen] = useState(false);
  // 端口工具弹窗
  const [portsOpen, setPortsOpen] = useState(false);
  // 自动检测到的新版本（小红点）
  const [hasUpdate, setHasUpdate] = useState(false);

  // ---- 自动检查更新：启动 3 秒后首查，之后每 4 小时复查；失败静默忽略 ----
  const silentCheck = useCallback(async () => {
    try {
      const r = await checkForUpdate();
      setHasUpdate(r.available);
    } catch {
      /* 网络异常静默忽略，不打扰用户 */
    }
  }, []);

  useEffect(() => {
    const t = window.setTimeout(() => void silentCheck(), 3000);
    const iv = window.setInterval(() => void silentCheck(), 4 * 60 * 60 * 1000);
    return () => {
      window.clearTimeout(t);
      window.clearInterval(iv);
    };
  }, [silentCheck]);

  // 自定义窗口控制：最小化 / 最大化还原 / 关闭
  const appWindow = useMemo(() => getCurrentWindow(), []);
  const [isMaximized, setIsMaximized] = useState(false);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let disposed = false;
    appWindow.isMaximized().then((v) => {
      if (!disposed) setIsMaximized(v);
    }).catch(() => {});
    appWindow.onResized(async () => {
      try {
        const v = await appWindow.isMaximized();
        if (!disposed) setIsMaximized(v);
      } catch {
        /* ignore */
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    }).catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [appWindow]);

  const total = services.length;
  const { running, errorCount, busyCount, firstErrorId } = useMemo(() => {
    let r = 0;
    let e = 0;
    let b = 0;
    let firstErr: string | null = null;
    for (const s of services) {
      const st = runtimes[s.id]?.status;
      if (st === "running") r++;
      else if (st === "error") {
        e++;
        if (!firstErr) firstErr = s.id;
      }
      if (st && isBusyStatus(st)) b++;
    }
    return { running: r, errorCount: e, busyCount: b, firstErrorId: firstErr };
  }, [services, runtimes]);

  // ---- P3：daemon 常驻守护监控（连接状态 + 托管进程实时指标） ----
  const daemonConnected = useStore((s) => s.daemonConnected);
  const daemonProcs = useStore((s) => s.daemonProcesses);
  const daemonSummary = useMemo(() => {
    const procs = daemonProcs.filter((p) => p.status === "running");
    let mem = 0;
    let hasMem = false;
    for (const p of procs) {
      if (p.memory_mb != null) {
        mem += p.memory_mb;
        hasMem = true;
      }
    }
    return { count: procs.length, total: daemonProcs.length, mem, hasMem };
  }, [daemonProcs]);

  const handleStopAll = async () => {
    try {
      await api.stopAll();
      message.success("已停止所有运行中的服务");
      await refreshServices();
    } catch (e) {
      message.error(`停止失败: ${api.toErrMsg(e)}`);
    }
  };

  return (
    <div className="topbar" data-tauri-drag-region>
      <div className="topbar-brand" data-tauri-drag-region>
        <Logo size={22} />
        <span className="topbar-brand-name">JavaBoot</span>
      </div>
      <div className="topbar-stats" data-tauri-drag-region>
        <span className="stat-item">
          <span
            className={`stat-dot ${running > 0 ? "live" : ""}`}
            style={{ background: STATUS_META.running.dot, color: STATUS_META.running.dot }}
          />
          <span className="stat-label">运行</span>
          <span className="stat-val">{running}</span>
          <span className="stat-label">/ {total}</span>
        </span>
        {errorCount > 0 && (
          <Tooltip title="点击定位第一个异常服务">
            <span
              className="stat-item clickable"
              role="button"
              tabIndex={0}
              onClick={() => firstErrorId && selectService(firstErrorId)}
              onKeyDown={(e) => {
                if ((e.key === "Enter" || e.key === " ") && firstErrorId) {
                  e.preventDefault();
                  selectService(firstErrorId);
                }
              }}
            >
              <span
                className="stat-dot live"
                style={{ background: STATUS_META.error.dot, color: STATUS_META.error.dot }}
              />
              <span className="stat-label">异常</span>
              <span className="stat-val" style={{ color: "var(--red)" }}>{errorCount}</span>
            </span>
          </Tooltip>
        )}

        {/* P3：daemon 常驻守护监控 */}
        <Tooltip
          title={
            daemonConnected
              ? `守护进程在线 · 托管 ${daemonSummary.count}/${daemonSummary.total} 运行\n合计内存 ${daemonSummary.mem.toFixed(0)} MB`
              : "守护进程离线（UI 崩溃时其仍独立存活）"
          }
        >
          <span className="stat-item" style={{ cursor: "default" }}>
            <span
              className="stat-dot"
              style={{
                background: daemonConnected ? "var(--green)" : "var(--text-4)",
                color: daemonConnected ? "var(--green)" : "var(--text-4)",
                transition: "background .2s",
              }}
            />
            <span className="stat-label">守护</span>
            <span className="stat-val">{daemonConnected ? daemonSummary.count : "—"}</span>
            {daemonConnected && daemonSummary.hasMem && (
              <span className="stat-label">· {daemonSummary.mem.toFixed(0)}MB</span>
            )}
          </span>
        </Tooltip>
      </div>

      <div className="topbar-actions">
        {/* 常驻停止全部：启动/编译中的服务也算活跃，避免按钮忽隐忽现造成布局抖动 */}
        <Popconfirm
          title="停止所有活跃服务？"
          description={`将强制结束 ${busyCount} 个运行/启动中的服务`}
          icon={<Warning size={14} style={{ color: "var(--red)" }} />}
          onConfirm={handleStopAll}
          okText="停止全部"
          cancelText="取消"
          okButtonProps={{ danger: true, size: "small" }}
          cancelButtonProps={{ size: "small" }}
          placement="bottomRight"
          disabled={busyCount === 0}
        >
          <Button danger icon={<Stop size={14} />} disabled={busyCount === 0}>
            停止全部
          </Button>
        </Popconfirm>

        <Tooltip title={themeMode === "light" ? "切换到暗色模式" : "切换到亮色模式"}>
          <button
            className="icon-btn"
            onClick={toggleTheme}
            onMouseEnter={() => setHoverTheme(true)}
            onMouseLeave={() => setHoverTheme(false)}
            aria-label="切换主题"
          >
            {themeMode === "light" ? (
              <Moon size={15} style={{ color: hoverTheme ? "var(--blue)" : undefined }} />
            ) : (
              <Sun size={15} style={{ color: hoverTheme ? "var(--blue)" : undefined }} />
            )}
          </button>
        </Tooltip>

        <Tooltip title="端口工具（查看监听端口占用 / 结束占用进程）">
          <button
            className="icon-btn"
            onClick={() => setPortsOpen(true)}
            aria-label="端口工具"
          >
            <Network size={15} />
          </button>
        </Tooltip>

        <Tooltip title={hasUpdate ? "发现新版本，点击查看" : "检查更新"}>
          <Badge dot={hasUpdate} size="small" offset={[-2, 4]}>
            <button
              className="icon-btn"
              onClick={() => setUpdateOpen(true)}
              aria-label="检查更新"
            >
              <Update size={15} />
            </button>
          </Badge>
        </Tooltip>

        <Tooltip title="设置">
          <button className="icon-btn" onClick={onOpenSettings} aria-label="设置">
            <Settings size={15} />
          </button>
        </Tooltip>

        {/* 窗口控制（自定义标题栏，与顶栏融为一体） */}
        <div className="window-controls">
          <button
            className="win-btn"
            onClick={() => appWindow.minimize()}
            aria-label="最小化"
          >
            <Minus size={14} />
          </button>
          <button
            className="win-btn"
            onClick={() => appWindow.toggleMaximize()}
            aria-label={isMaximized ? "还原" : "最大化"}
          >
            {isMaximized ? <Copy size={12} /> : <Square size={12} />}
          </button>
          <button
            className="win-btn close"
            onClick={() => appWindow.close()}
            aria-label="关闭"
          >
            <X size={14} />
          </button>
        </div>
      </div>

      {/* 关闭弹窗后静默复查一次，同步小红点状态（已更新/新版本上线） */}
      <UpdateModal
        open={updateOpen}
        onClose={() => {
          setUpdateOpen(false);
          void silentCheck();
        }}
      />

      {/* 端口工具：查看全部监听端口占用、一键结束占用进程 */}
      <PortToolsModal open={portsOpen} onClose={() => setPortsOpen(false)} />
    </div>
  );
}
