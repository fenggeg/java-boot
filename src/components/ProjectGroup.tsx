import {memo, useState} from "react";
import {App, Dropdown, Tooltip} from "antd";
import {
    CaretDown,
    CaretRight,
    FolderOpen,
    Layers,
    More,
    Network,
    Package,
    Refresh,
    Settings,
    Stop,
    Trash,
} from "./Icons";
import {useStore} from "../store";
import * as api from "../api";
import ServiceCard from "./ServiceCard";
import ContextMenu, {type ContextMenuState} from "./ContextMenu";
import type {Project, Service} from "../types";
import {canStartStatus, isBusyStatus, isTransientStatus} from "../types";

/**
 * 项目分组：从 ServiceList 拆出的项目组渲染 + 项目级操作
 * （一键启动 / 批量打包 / 重新扫描 / 环境配置 / 拓扑图 / 删除）
 */

// 提取到模块顶层：避免每次渲染时创建新组件类型导致重挂载（丢失内部状态）
// memo 化：切换选中态时只有 active 变化的卡片重渲染，其余跳过
export const ServiceRow = memo(function ServiceRow({
  service,
  onConfig,
}: {
  service: Service;
  onConfig: (service: Service) => void;
}) {
  const selectedServiceId = useStore((s) => s.selectedServiceId);
  return (
    <ServiceCard
      service={service}
      active={selectedServiceId === service.id}
      onConfig={onConfig}
    />
  );
});

interface Props {
  project: Project;
  collapsed: boolean;
  onToggleCollapse: () => void;
  onConfigService: (service: Service) => void;
  onRescan: (project: Project) => void;
  onConfigEnv: (project: Project) => void;
  onGraph: (project: Project) => void;
  /** 分组彩色标识序号（0 起，6 色循环） */
  hueIndex: number;
}

export default function ProjectGroup({
  project,
  collapsed,
  onToggleCollapse,
  onConfigService,
  onRescan,
  onConfigEnv,
  onGraph,
  hueIndex,
}: Props) {
  const services = useStore((s) => s.services);
  const runtimes = useStore((s) => s.runtimes);
  const removeProject = useStore((s) => s.removeProject);
  const refreshServices = useStore((s) => s.refreshServices);
  const { message, modal } = App.useApp();
  const [ctxMenu, setCtxMenu] = useState<ContextMenuState | null>(null);

  const groupServices = services.filter((s) => s.project_id === project.id);
  const runningCount = groupServices.filter((s) =>
    isBusyStatus(runtimes[s.id]?.status ?? "stopped")
  ).length;
  // 互斥检查：项目下是否有服务在启动/编译/拉取
  const isBusy = groupServices.some((s) =>
    isTransientStatus(runtimes[s.id]?.status ?? "stopped")
  );

  const handleStartAll = async () => {
    const stopped = groupServices.filter((s) => {
      const st = runtimes[s.id]?.status ?? "stopped";
      return canStartStatus(st);
    });
    if (stopped.length === 0) {
      message.info("项目下所有服务已在运行中");
      return;
    }
    const msgKey = `startAll:${project.id}`;
    message.loading({content: `正在启动 ${stopped.length} 个服务…`, key: msgKey, duration: 0});
    try {
      const ids = stopped.map((s) => s.id);
      const result = await api.startServicesBatch(ids);
      const okCount = result.succeeded.length;
      const failCount = result.failed.length;
      const skipCount = result.skipped.length;
      if (failCount === 0) {
        message.success({content: `已启动 ${okCount} 个服务${skipCount > 0 ? `（跳过 ${skipCount} 个已在运行的）` : ""}`, key: msgKey, duration: 3});
      } else {
        const failNames = result.failed
          .map(([id, _]) => services.find((s) => s.id === id)?.name ?? id)
          .join("、");
        message.warning({
          content: `启动完成: ${okCount} 成功, ${failCount} 失败（${failNames}）${skipCount > 0 ? `, ${skipCount} 跳过` : ""}`,
          key: msgKey,
          duration: 5,
        });
      }
      await refreshServices();
    } catch (e) {
      message.error({content: `启动失败: ${api.toErrMsg(e)}`, key: msgKey, duration: 4});
    }
  };

  /// 停止本项目下所有活跃服务（运行/启动/编译/停止中）
  const handleStopProject = async () => {
    const busy = groupServices.filter((s) =>
      isBusyStatus(runtimes[s.id]?.status ?? "stopped")
    );
    if (busy.length === 0) {
      message.info("项目下没有运行中的服务");
      return;
    }
    const msgKey = `stopProject:${project.id}`;
    message.loading({content: `正在停止 ${busy.length} 个服务…`, key: msgKey, duration: 0});
    const results = await Promise.allSettled(busy.map((s) => api.stopService(s.id)));
    const failed = results.filter((r) => r.status === "rejected").length;
    if (failed === 0) {
      message.success({content: `已停止 ${busy.length} 个服务`, key: msgKey, duration: 3});
    } else {
      message.warning({content: `停止完成: ${busy.length - failed} 成功, ${failed} 失败`, key: msgKey, duration: 4});
    }
    await refreshServices();
  };

  const handleDeleteProject = async () => {
    try {
      await api.deleteProject(project.id);
      removeProject(project.id);
      message.success(`已删除项目 ${project.name}`);
    } catch (e) {
      message.error(`删除失败: ${api.toErrMsg(e)}`);
    }
  };

  /// 批量打包项目下所有已添加的服务（逐个 mvn clean package）
  const handlePackageAll = async () => {
    if (groupServices.length === 0) {
      message.info("项目下暂无已添加的服务");
      return;
    }
    const ids = groupServices.map((s) => s.id);
    const msgKey = `pkgAll:${project.id}`;
    message.loading({
      content: `正在串行打包 ${ids.length} 个服务（可能需要几分钟）…`,
      key: msgKey,
      duration: 0,
    });
    try {
      const result = await api.packageProjectServices(ids);
      const okCount = result.succeeded.length;
      const failCount = result.failed.length;
      if (failCount === 0) {
        message.destroy(msgKey);
        // 全部成功：弹窗展示每个服务的 jar 路径
        const jarList = result.succeeded
          .map(([sid, jarPath]) => {
            const name = services.find((s) => s.id === sid)?.name ?? sid;
            if (jarPath) {
              return (
                <div key={sid} style={{ marginBottom: 6 }}>
                  <span style={{ fontWeight: 500 }}>{name}：</span>
                  <code style={{ fontSize: 12, wordBreak: "break-all" }}>{jarPath}</code>
                </div>
              );
            }
            return (
              <div key={sid} style={{ marginBottom: 6, color: "var(--text-3)" }}>
                <span style={{ fontWeight: 500 }}>{name}：</span>未找到 jar 产物
              </div>
            );
          });
        modal.success({
          title: `批量打包完成（${okCount} 个服务）`,
          width: 560,
          content: <div style={{ maxHeight: 400, overflow: "auto" }}>{jarList}</div>,
          okText: "关闭",
        });
      } else {
        const failNames = result.failed
          .map(([id, _]) => services.find((s) => s.id === id)?.name ?? id)
          .join("、");
        message.warning({
          content: `打包完成: ${okCount} 成功, ${failCount} 失败（${failNames}）`,
          key: msgKey,
          duration: 5,
        });
      }
      await refreshServices();
    } catch (e) {
      message.error({content: `打包失败: ${api.toErrMsg(e)}`, key: msgKey, duration: 4});
    }
  };

  // 项目级 More 下拉菜单（收纳低频操作）；右键菜单复用同一套
  const moreMenuItems = [
    {
      key: "startAll",
      label: "全部启动",
      icon: <Layers size={13} />,
      disabled: isBusy,
      onClick: () => handleStartAll(),
    },
    {
      key: "stopProject",
      label: "停止本项目",
      icon: <Stop size={12} />,
      disabled: runningCount === 0,
      onClick: () => handleStopProject(),
    },
    { type: "divider" as const },
    {
      key: "rescan",
      label: "重新扫描项目",
      icon: <Refresh size={13} />,
      onClick: () => onRescan(project),
    },
    {
      key: "config",
      label: "项目环境配置",
      icon: <Settings size={13} />,
      onClick: () => onConfigEnv(project),
    },
    {
      key: "package",
      label: (
        <Tooltip
          title="逐个打包项目下所有已添加服务（mvn clean package -DskipTests），生成可执行 jar"
          placement="right"
        >
          <span>打包全部服务</span>
        </Tooltip>
      ),
      icon: <Package size={13} />,
      disabled: isBusy,
      onClick: () => handlePackageAll(),
    },
    {
      key: "topology",
      label: "依赖拓扑图",
      icon: <Network size={13} />,
      onClick: () => onGraph(project),
    },
    { type: "divider" as const },
    {
      key: "delete",
      label: "删除项目",
      danger: true,
      icon: <Trash size={13} />,
      onClick: () => {
        modal.confirm({
          title: `删除项目 "${project.name}"？`,
          content: "将停止并删除该项目下所有服务。",
          okText: "删除",
          cancelText: "取消",
          okButtonProps: { danger: true },
          onOk: () => handleDeleteProject(),
        });
      },
    },
  ];

  return (
    <div
      className="project-group"
      style={{"--group-hue": `var(--hue-${(hueIndex % 6) + 1})`} as React.CSSProperties}
    >
      <div
        className="project-group-header"
        onClick={onToggleCollapse}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          setCtxMenu({x: e.clientX, y: e.clientY});
        }}
      >
        <span className="caret">
          {collapsed ? <CaretRight size={10} /> : <CaretDown size={10} />}
        </span>
        <span className="group-icon">
          <FolderOpen size={14} />
        </span>
        <span className="group-name">{project.name}</span>
        <span className="project-group-count">
          {runningCount}/{groupServices.length}
        </span>
        <div
          className="project-group-actions"
          onClick={(e) => e.stopPropagation()}
        >
          {/* 高频：一键启动 */}
          <Tooltip title={isBusy ? "有服务正在启动/编译中，请稍候" : "一键启动项目下所有服务"}>
            <button
              className="icon-btn sm accent"
              disabled={isBusy}
              onClick={() => handleStartAll()}
              aria-label="全部启动"
            >
              <Layers size={13} />
            </button>
          </Tooltip>
          {/* 低频操作收纳到 More 下拉 */}
          <Dropdown menu={{ items: moreMenuItems }} trigger={["click"]} placement="bottomRight">
            <button className="icon-btn sm" aria-label="更多操作">
              <More size={14} />
            </button>
          </Dropdown>
        </div>
      </div>
      {!collapsed &&
        groupServices.map((s) => (
          <ServiceRow key={s.id} service={s} onConfig={onConfigService} />
        ))}
      {!collapsed && groupServices.length === 0 && (
        <div className="ungrouped-empty">
          暂无服务，点击「更多」→「重新扫描项目」发现模块
        </div>
      )}
      {ctxMenu && (
        <ContextMenu menu={ctxMenu} items={moreMenuItems} onClose={() => setCtxMenu(null)} />
      )}
    </div>
  );
}
