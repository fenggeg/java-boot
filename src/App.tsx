import {useCallback, useEffect, useMemo, useState} from "react";
import {App as AntApp, Alert, Button, Tabs} from "antd";
import {listen, type UnlistenFn,} from "@tauri-apps/api/event";
import {useShallow} from "zustand/react/shallow";
import {useStore} from "./store";
import type {LogLine, Service, ServiceRuntime} from "./types";
import {STATUS_META} from "./types";
import TopBar from "./components/TopBar";
import ServiceList from "./components/ServiceList";
import LogViewer from "./components/LogViewer";
import AddProjectModal from "./components/AddProjectModal";
import AddServiceModal from "./components/AddServiceModal";
import ServiceConfigModal from "./components/ServiceConfigModal";
import SettingsDrawer from "./components/SettingsDrawer";
import QuickSwitcher from "./components/QuickSwitcher";
import ContextMenu, {type ContextMenuState} from "./components/ContextMenu";
import {HeroLogo, Terminal} from "./components/Icons";

type ContextMenuAction =
  | "close"
  | "closeOthers"
  | "closeAll"
  | "copyName";

export default function App() {
  const init = useStore((s) => s.init);
  const refreshServices = useStore((s) => s.refreshServices);
  const setRuntime = useStore((s) => s.setRuntime);
  const appendLog = useStore((s) => s.appendLog);
  const services = useStore((s) => s.services);
  const runtimes = useStore((s) => s.runtimes);
  const selectedServiceId = useStore((s) => s.selectedServiceId);
  const selectService = useStore((s) => s.selectService);
  const closeTab = useStore((s) => s.closeTab);
  const openedTabs = useStore((s) => s.openedTabs);
  const initError = useStore((s) => s.initError);
  // ---- P3 daemon 监控闭环 ----
  const setDaemonConnected = useStore((s) => s.setDaemonConnected);
  const setDaemonProcesses = useStore((s) => s.setDaemonProcesses);
  const updateDaemonMetrics = useStore((s) => s.updateDaemonMetrics);
  const refreshDaemon = useStore((s) => s.refreshDaemon);

  // 精确订阅 hasUnread：只在未读状态变化时触发重渲染，日志行变化不触发。
  // 避免任意服务一条日志导致所有 Tab 标签重算。
  // useShallow 对返回对象做浅比较，防止选择器每次返回新对象引发无限重渲染（React #185）。
  const unreadMap = useStore(
    useShallow((s) => {
      const m: Record<string, boolean> = {};
      for (const id of s.openedTabs) {
        m[id] = s.logs[id]?.hasUnread ?? false;
      }
      return m;
    })
  );

  const [addProjectOpen, setAddProjectOpen] = useState(false);
  const [addServiceOpen, setAddServiceOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [configService, setConfigService] = useState<Service | null>(null);
  // 侧边栏折叠状态（持久化到 localStorage）
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    return localStorage.getItem("javaboot:sidebarCollapsed") === "1";
  });
  // Tab 右键菜单上下文
  const [contextMenu, setContextMenu] = useState<ContextMenuState & {serviceId: string} | null>(null);
  // Ctrl+K 快速切换器
  const [quickOpen, setQuickOpen] = useState(false);
  const { message } = AntApp.useApp();

  // 初始化 + 事件监听
  useEffect(() => {
    init();

    let unlistenStatus: UnlistenFn | undefined;
    let unlistenLog: UnlistenFn | undefined;
    // 防止 listen resolve 前 cleanup 已执行导致监听泄漏
    const disposedRef = { current: false };

    (async () => {
      unlistenStatus = await listen<ServiceRuntime>(
        "service://status",
        (e) => {
          setRuntime(e.payload);
        }
      );
      if (disposedRef.current) {
        unlistenStatus();
        unlistenStatus = undefined;
        return;
      }
      unlistenLog = await listen<LogLine>("service://log", (e) => {
        appendLog(e.payload);
      });
      if (disposedRef.current) {
        unlistenLog();
        unlistenLog = undefined;
        return;
      }
    })();

    // ---- P3 daemon 事件订阅：连接状态 / 实时监控指标 ----
    const unlisteners: UnlistenFn[] = [];
    let disposed2 = false;
    (async () => {
      const on = <T,>(name: string, fn: (payload: T) => void) => {
        listen<T>(name, (e) => {
          if (!disposed2) fn(e.payload);
        }).then((u) => {
          if (disposed2) u();
          else unlisteners.push(u);
        });
      };
      on("daemon-connected", () =>
        setDaemonConnected(true),
      );
      on("daemon-disconnected", () => {
        setDaemonConnected(false);
        setDaemonProcesses([]);
      });
      on("daemon-proc-metrics", (m: { run_id: number; cpu_usage: number | null; memory_mb: number | null }) =>
        updateDaemonMetrics(m.run_id, m.cpu_usage, m.memory_mb),
      );
      // 首次拉一次对账，让 daemon 进程列表与连接状态就绪
      void refreshDaemon();
    })();

    return () => {
      disposedRef.current = true;
      disposed2 = true;
      for (const u of unlisteners) u();
      unlistenStatus?.();
      unlistenLog?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ---- P3：周期对账 daemon 进程列表（加入/退出），指标由 proc-metrics 事件实时更新 ----
  useEffect(() => {
    const timer = setInterval(() => {
      void refreshDaemon();
    }, 4000);
    return () => clearInterval(timer);
  }, [refreshDaemon]);

  // ---- 全局快捷键：Ctrl+K 快速切换 / Ctrl+W 关 Tab / Ctrl+Tab 切 Tab ----
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const ctrl = e.ctrlKey || e.metaKey;
      if (!ctrl || e.altKey) return;
      const k = e.key.toLowerCase();
      if (k === "k") {
        e.preventDefault();
        e.stopPropagation();
        setQuickOpen((v) => !v);
      } else if (k === "w") {
        e.preventDefault();
        e.stopPropagation();
        const id = useStore.getState().selectedServiceId;
        if (id) closeTab(id);
      } else if (e.key === "Tab") {
        e.preventDefault();
        e.stopPropagation();
        const {openedTabs, selectedServiceId, selectService} = useStore.getState();
        if (openedTabs.length > 1) {
          const idx = Math.max(0, openedTabs.indexOf(selectedServiceId ?? ""));
          const next = e.shiftKey
            ? (idx - 1 + openedTabs.length) % openedTabs.length
            : (idx + 1) % openedTabs.length;
          selectService(openedTabs[next]!);
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [closeTab]);

  const handleAdded = useCallback(async () => {
    await refreshServices();
  }, [refreshServices]);

  const toggleSidebar = useCallback(() => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      localStorage.setItem("javaboot:sidebarCollapsed", next ? "1" : "0");
      return next;
    });
  }, []);

  // Tab 右键菜单处理
  const handleContextMenu = useCallback((e: React.MouseEvent, serviceId: string) => {
    e.preventDefault();
    e.stopPropagation();
    setContextMenu({ serviceId, x: e.clientX, y: e.clientY });
  }, []);

  const closeContextMenu = useCallback(() => setContextMenu(null), []);

  const handleContextAction = useCallback((action: ContextMenuAction, serviceId: string) => {
    switch (action) {
      case "close":
        closeTab(serviceId);
        break;
      case "closeOthers": {
        const others = openedTabs.filter((id) => id !== serviceId);
        others.forEach((id) => closeTab(id));
        break;
      }
      case "closeAll":
        openedTabs.forEach((id) => closeTab(id));
        break;
      case "copyName": {
        const svc = services.find((s) => s.id === serviceId);
        if (svc) {
          navigator.clipboard.writeText(svc.name).then(() => {
            message.success(`已复制: ${svc.name}`);
          }).catch(() => {});
        }
        break;
      }
    }
    closeContextMenu();
  }, [closeTab, openedTabs, services, message, closeContextMenu]);

  // 只渲染"已打开"的 tab（IDE-like），保持打开顺序
  const tabItems = useMemo(() => {
    const serviceMap = new Map(services.map((s) => [s.id, s]));
    const allTabs = openedTabs
      .map((id) => serviceMap.get(id))
      .filter((s): s is Service => !!s);

    return allTabs.map((s) => {
      const rt = runtimes[s.id];
      const status = rt?.status ?? "stopped";
      const meta = STATUS_META[status];
      const hasUnread = unreadMap[s.id] ?? false;
      return {
        key: s.id,
        closable: true,
        label: (
          <span
            style={{ display: "flex", alignItems: "center", gap: 8 }}
            onContextMenu={(e) => handleContextMenu(e, s.id)}
            onMouseDown={(e) => {
              // 中键关闭 Tab（IDE 惯例）
              if (e.button === 1) {
                e.preventDefault();
                e.stopPropagation();
                closeTab(s.id);
              }
            }}
          >
            <span
              className={`status-node ${meta.live ? "live" : ""}`}
              style={{ background: meta.dot, color: meta.dot }}
            />
            {s.name}
            {hasUnread && <span className="unread-badge" />}
          </span>
        ),
      };
    });
  }, [services, openedTabs, runtimes, unreadMap, handleContextMenu, closeTab]);

  return (
    <div className="app-layout">
      {initError && (
        <Alert
          type="error"
          showIcon
          banner
          message="初始化失败"
          description={initError}
          action={
            <Button size="small" onClick={() => init()}>
              重试
            </Button>
          }
        />
      )}
      <TopBar onOpenSettings={() => setSettingsOpen(true)} />

      <div className="main-body">
        <ServiceList
          onAddProject={() => setAddProjectOpen(true)}
          onAddService={() => setAddServiceOpen(true)}
          onConfigService={setConfigService}
          collapsed={sidebarCollapsed}
          onToggleCollapse={toggleSidebar}
        />

        <div className="log-panel">
          {services.length === 0 ? (
            <div className="hero-empty">
              <div className="hero-mark">
                <HeroLogo size={88} />
              </div>
              <div className="hero-title">JavaBoot Launcher</div>
              <div className="hero-sub">
                轻量本地 Spring Boot 服务编排：一键识别、启动、盯日志
              </div>
              <div className="hero-cta">
                <Button type="primary" size="large" onClick={() => setAddProjectOpen(true)}>
                  添加项目
                </Button>
              </div>
            </div>
          ) : openedTabs.length === 0 ? (
            <div className="hero-empty">
              <div className="hero-mark subtle">
                <Terminal size={56} />
              </div>
              <div className="hero-sub">
                从左侧服务列表选择一个服务查看实时日志，或按{" "}
                <span className="kbd">Ctrl</span>+<span className="kbd">K</span> 快速跳转
              </div>
            </div>
          ) : (
            <>
              <div className="log-tabs">
                <Tabs
                  size="small"
                  type="editable-card"
                  hideAdd
                  activeKey={selectedServiceId ?? undefined}
                  onChange={(key) => selectService(key)}
                  onEdit={(key, action) => {
                    if (action === "remove" && typeof key === "string") {
                      closeTab(key);
                    }
                  }}
                  items={tabItems}
                  tabBarStyle={{ margin: 0, padding: "4px 8px 0" }}
                />
              </div>
              <LogViewer serviceId={selectedServiceId} />
            </>
          )}
        </div>
      </div>

      {/* Tab 右键菜单（统一 ContextMenu 组件） */}
      {contextMenu && (
        <ContextMenu
          menu={contextMenu}
          onClose={closeContextMenu}
          items={[
            { key: "close", label: "关闭", onClick: () => handleContextAction("close", contextMenu.serviceId) },
            { key: "closeOthers", label: "关闭其他", disabled: openedTabs.length <= 1, onClick: () => handleContextAction("closeOthers", contextMenu.serviceId) },
            { key: "closeAll", label: "关闭全部", onClick: () => handleContextAction("closeAll", contextMenu.serviceId) },
            { type: "divider" as const },
            { key: "copyName", label: "复制服务名", onClick: () => handleContextAction("copyName", contextMenu.serviceId) },
          ]}
        />
      )}

      {/* Ctrl+K 快速切换器 */}
      <QuickSwitcher open={quickOpen} onClose={() => setQuickOpen(false)} />

      <AddProjectModal
        open={addProjectOpen}
        onClose={() => setAddProjectOpen(false)}
        onAdded={handleAdded}
      />
      <AddServiceModal
        open={addServiceOpen}
        onClose={() => setAddServiceOpen(false)}
        onAdded={handleAdded}
      />
      <ServiceConfigModal
        service={configService}
        onClose={() => setConfigService(null)}
        onSaved={handleAdded}
      />
      <SettingsDrawer
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
      />
    </div>
  );
}
