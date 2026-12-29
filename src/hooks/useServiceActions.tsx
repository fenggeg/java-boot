import {useCallback, useState} from "react";
import {App} from "antd";
import * as api from "../api";
import {useStore} from "../store";
import type {Service} from "../types";
import {
  canRestartStatus,
  canStartStatus,
  canStopStatus,
  isBusyStatus,
  isTransientStatus,
} from "../types";
import {FolderOpen} from "../components/Icons";

/**
 * 服务操作统一逻辑层：按钮、右键菜单、快捷键共用同一套
 * busy 守卫 / 错误归一化 / 结果反馈，避免多处复制产生行为漂移。
 */
export type ServiceActionKind =
  | "start"
  | "stop"
  | "restart"
  | "compile"
  | "recompile"
  | "clean"
  | "package"
  | "autoRestart";

export function useServiceActions(service: Service) {
  const runtime = useStore((s) => s.runtimes[service.id]);
  const refreshServices = useStore((s) => s.refreshServices);
  const removeService = useStore((s) => s.removeService);
  const {message, modal} = App.useApp();

  // 同一时刻只允许一个操作在途；stop 独立守卫（编译/启动中必须可中止）
  const [busyAction, setBusyAction] = useState<ServiceActionKind | null>(null);
  const busy = busyAction !== null;

  const status = runtime?.status ?? "stopped";
  const showStart = canStartStatus(status);
  const showStop = canStopStatus(status);
  const showRestart = canRestartStatus(status);
  const actionsDisabled = busy || isTransientStatus(status);
  const stopDisabled = busyAction === "stop" || status === "stopping";

  const guard = useCallback(
    (kind: ServiceActionKind, fn: () => Promise<void>) => async () => {
      if (busy) return;
      setBusyAction(kind);
      try {
        await fn();
      } finally {
        setBusyAction(null);
      }
    },
    [busy]
  );

  const start = guard("start", async () => {
    try {
      // 统一走带依赖编排的启动流程，后端按实际依赖决定是否编排
      await api.startServiceWithDependencies(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`启动失败: ${api.toErrMsg(e)}`);
    }
  });

  // 停止不受 busy 限制：编译/启动中的流程必须能被强行中止
  const stop = useCallback(async () => {
    if (busyAction === "stop") return;
    setBusyAction("stop");
    try {
      await api.stopService(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`停止失败: ${api.toErrMsg(e)}`);
    } finally {
      setBusyAction(null);
    }
  }, [busyAction, service.id, message]);

  const restart = guard("restart", async () => {
    try {
      await api.restartService(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`重启失败: ${api.toErrMsg(e)}`);
    }
  });

  const compile = guard("compile", async () => {
    try {
      await api.compileAndStart(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`编译失败: ${api.toErrMsg(e)}`);
    }
  });

  const recompile = guard("recompile", async () => {
    try {
      await api.recompileAndStart(service.id);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`重新编译失败: ${api.toErrMsg(e)}`);
    }
  });

  const clean = guard("clean", async () => {
    try {
      await api.cleanService(service.id);
      message.success(`${service.name}: 清理完成`);
    } catch (e) {
      if (!api.isCancelledError(e)) message.error(`清理失败: ${api.toErrMsg(e)}`);
    }
  });

  const pkg = guard("package", async () => {
    try {
      const result = await api.packageService(service.id);
      if (result.jar_path) {
        const jarPath = result.jar_path;
        const sizeMb = (result.jar_size / 1024 / 1024).toFixed(1);
        modal.success({
          title: `${service.name}: 打包完成`,
          content: (
            <div style={{wordBreak: "break-all", fontSize: 13}}>
              <div style={{marginBottom: 8}}>
                产物：<code>{jarPath}</code>
              </div>
              <div style={{color: "var(--text-3)", marginBottom: 4}}>
                大小：{sizeMb} MB
              </div>
            </div>
          ),
          okText: "打开目录",
          cancelText: "复制路径",
          okButtonProps: {icon: <FolderOpen size={14} />},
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
    }
  });

  const openTarget = useCallback(() => {
    const targetDir = `${service.working_dir.replace(/\\/g, "/")}/target`;
    api.revealPathInFileManager(targetDir).catch((e) =>
      message.error(`打开失败: ${api.toErrMsg(e)}`)
    );
  }, [service.working_dir, message]);

  const remove = useCallback(async () => {
    try {
      await api.deleteService(service.id);
      removeService(service.id);
      message.success("已删除服务");
    } catch (e) {
      message.error(`删除失败: ${api.toErrMsg(e)}`);
    }
  }, [service.id, removeService, message]);

  const confirmDelete = useCallback(() => {
    modal.confirm({
      title: "确认删除该服务？",
      content: "删除后不可恢复，若服务正在运行将先停止。",
      okText: "删除",
      cancelText: "取消",
      okButtonProps: {danger: true},
      onOk: remove,
    });
  }, [modal, remove]);

  const toggleAutoRestart = useCallback(
    async (enabled: boolean) => {
      if (busyAction === "autoRestart") return;
      setBusyAction("autoRestart");
      try {
        await api.toggleAutoRestart(service.id, enabled);
        await refreshServices();
      } catch (e) {
        message.error(`操作失败: ${api.toErrMsg(e)}`);
      } finally {
        setBusyAction(null);
      }
    },
    [busyAction, service.id, refreshServices, message]
  );

  return {
    runtime,
    status,
    busy,
    busyAction,
    showStart,
    showStop,
    showRestart,
    actionsDisabled,
    stopDisabled,
    isBusy: isBusyStatus(status),
    start,
    stop,
    restart,
    compile,
    recompile,
    clean,
    pkg,
    openTarget,
    confirmDelete,
    toggleAutoRestart,
  };
}