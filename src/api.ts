import {invoke} from "@tauri-apps/api/core";
import type {
    AppConfig,
    BatchStartResult,
    BatchPackageResult,
    DaemonHello,
    DaemonProcessInfo,
    ImportReport,
    JdkInfo,
    JvmDiagResult,
    JvmDiagTool,
    MavenInfo,
    PackageResult,
    PhaseTiming,
    PortOwner,
    Project,
    ScannedModule,
    Service,
    ServiceRuntime,
} from "./types";

// ============================ Project ============================

export const listProjects = () => invoke<Project[]>("list_projects");
export const listServices = () => invoke<Service[]>("list_services");
export const scanProject = (path: string) =>
  invoke<ScannedModule[]>("scan_project", { path });
export const addProject = (path: string, selectedModules: ScannedModule[]) =>
  invoke<Project>("add_project", { path, selectedModules });
export const rescanProject = (projectId: string) =>
  invoke<ScannedModule[]>("rescan_project", { projectId });
export const deleteProject = (projectId: string) =>
  invoke<void>("delete_project", { projectId });

// ============================ Service ============================

export const addService = (pomPath: string, name?: string) =>
  invoke<Service>("add_service", { pomPath, name: name ?? null });
/**
 * 可空字符串参数协议：
 * - `undefined` → JSON `null`：不修改该字段（后端 Option 外层为 None）
 * - `null`      → 空字符串：清空该字段（后端转 NULL）
 * - `string`    → 原样更新
 *
 * Tauri/JSON 无法表达 `Some(None)`，因此「清空」统一用空串表达。
 */
const nullableStrArg = (v: string | null | undefined): string | null => {
  if (v === undefined) return null;
  return v ?? "";
};

export const updateService = (
  id: string,
  name?: string,
  autoRestart?: boolean,
  mavenOpts?: string | null,
  profiles?: string | null,
  devMode?: boolean,
  mainClass?: string | null,
  overrideProperties?: string | null,
  envVars?: string | null,
) =>
  invoke<void>("update_service", {
    id,
    name: name ?? null,
    autoRestart: autoRestart ?? null,
    mavenOpts: nullableStrArg(mavenOpts),
    profiles: nullableStrArg(profiles),
    devMode: devMode ?? null,
    mainClass: nullableStrArg(mainClass),
    overrideProperties: nullableStrArg(overrideProperties),
    envVars: nullableStrArg(envVars),
  });

/// 更新项目级 JDK / Maven / Maven 配置文件 / 环境变量配置
export const updateProjectEnv = (
  projectId: string,
  javaHome?: string | null,
  mavenHome?: string | null,
  mavenSettings?: string | null,
  envVars?: string | null,
) =>
  invoke<void>("update_project_env", {
    projectId,
    javaHome: nullableStrArg(javaHome),
    mavenHome: nullableStrArg(mavenHome),
    mavenSettings: nullableStrArg(mavenSettings),
    envVars: nullableStrArg(envVars),
  });
export const deleteService = (id: string) =>
  invoke<void>("delete_service", { id });
export const toggleAutoRestart = (id: string, enabled: boolean) =>
  invoke<void>("toggle_auto_restart", { id, enabled });

// ============================ Process ============================

export const startService = (id: string) => invoke<void>("start_service", { id });
export const stopService = (id: string) => invoke<void>("stop_service", { id });
export const restartService = (id: string) =>
  invoke<void>("restart_service", { id });
export const compileAndStart = (id: string) =>
  invoke<void>("compile_and_start", { id });
export const recompileAndStart = (id: string) =>
  invoke<void>("recompile_and_start", { id });
export const cleanService = (id: string) =>
  invoke<void>("clean_service", { id });
export const stopAll = () => invoke<void>("stop_all");

/// 打包单个服务（mvn clean package -DskipTests），生成可执行 jar
export const packageService = (id: string) =>
  invoke<PackageResult>("package_service", { id });

/// 批量打包项目下所有已添加的服务（逐个打包）
export const packageProjectServices = (ids: string[]) =>
  invoke<BatchPackageResult>("package_project_services", { ids });

// 带依赖启动
export const startServiceWithDependencies = (id: string) =>
  invoke<void>("start_service_with_dependencies", { id });

// 批量启动（一键启动项目下所有服务）
export const startServicesBatch = (ids: string[]) =>
  invoke<BatchStartResult>("start_services_batch", { ids });

// 服务依赖编排
export const getServiceDependencies = (id: string) =>
  invoke<string[]>("get_service_dependencies", { id });

export const setServiceDependencies = (id: string, dependsOnIds: string[]) =>
  invoke<void>("set_service_dependencies", { id, dependsOnIds });
export const getRuntime = (id: string) =>
  invoke<ServiceRuntime>("get_runtime", { id });
export const getAllRuntimes = () =>
  invoke<ServiceRuntime[]>("get_all_runtimes");
export const refreshPortConflicts = () => invoke<void>("refresh_port_conflicts");

// ============================ Daemon（P3 监控闭环） ============================

/** daemon 是否已连接（Tauri 命令层拉取） */
export const getDaemonConnected = () =>
  invoke<boolean>("daemon_connected");
/** daemon 握手信息（版本协商 / 摘要） */
export const getDaemonHello = () =>
  invoke<DaemonHello | null>("daemon_hello");
/** 对账：拉取 daemon 托管进程实时事实（含 CPU/内存指标） */
export const reconcileDaemon = () =>
  invoke<DaemonProcessInfo[]>("daemon_reconcile");

// ============================ Util（文件系统） ============================

/// 在系统文件管理器中定位显示指定绝对路径（打包产物 / target 目录）
export const revealPathInFileManager = (path: string) =>
  invoke<void>("reveal_path_in_file_manager", { path });

// ============================ Config ============================

export const getConfig = () => invoke<AppConfig>("get_config");
export const saveConfig = (config: AppConfig) =>
  invoke<void>("save_config", { config });

// ============================ 运行数据（软件自身数据目录） ============================

export interface RunDataResult {
  path: string;
  fileCount: number;
  totalBytes: number;
}

/** 查询软件自身运行期数据占用的总大小（日志镜像 / spec 快照） */
export const getRunDataUsage = () =>
  invoke<RunDataResult>("get_run_data_usage");
/** 一键清除软件自身运行期数据，返回清除后的剩余占用 */
export const clearRunData = () =>
  invoke<RunDataResult>("clear_run_data");

// ============================ Util ============================

export const openInBrowser = (port: number) =>
  invoke<void>("open_in_browser", { port });

export const detectJdks = () => invoke<JdkInfo[]>("detect_jdks");
export const detectMavens = () => invoke<MavenInfo[]>("detect_mavens");

// ============================ 端口工具 ============================

/** 列出所有 LISTENING 端口及其占用进程 */
export const listListeningPorts = () =>
  invoke<PortOwner[]>("list_listening_ports");

/** 结束占用端口的进程（含子进程树） */
export const killProcessByPid = (pid: number) =>
  invoke<void>("kill_process_by_pid", { pid });

// ============================ 诊断包 ============================

/** 生成诊断 JSON 字符串（可直接展示） */
export const collectDiagnostics = () =>
  invoke<string>("collect_diagnostics");

/** 将诊断 JSON 写入指定路径 */
export const exportDiagnostics = (path: string) =>
  invoke<string>("export_diagnostics", { path });

// ============================ JVM 诊断 ============================

/** 对运行中的服务执行 JVM 诊断工具（jstack/jmap/jcmd/jinfo） */
export const runJvmDiagnostic = (serviceId: string, tool: JvmDiagTool) =>
  invoke<JvmDiagResult>("run_jvm_diagnostic", { serviceId, tool });

// ============================ 配置导入/导出 ============================

/** 导出全部配置（项目+服务+依赖，敏感值脱敏）到 JSON 文件 */
export const exportConfig = (path: string) =>
  invoke<string>("export_config", { path });

/** 从 JSON 文件导入配置（merge 按 项目根+服务名 匹配更新 / replace 清空重建） */
export const importConfig = (path: string, mode: "merge" | "replace") =>
  invoke<ImportReport>("import_config", { path, mode });

// ============================ 开机自启 ============================

/** 读取开机自启状态（HKCU Run 注册表） */
export const getAutostart = () => invoke<boolean>("get_autostart");

/** 设置/取消开机自启 */
export const setAutostart = (enabled: boolean) =>
  invoke<void>("set_autostart", { enabled });

// ============================ 启动瀑布 ============================

/** 查询服务最近一次启动的阶段耗时瀑布 */
export const getStartupWaterfall = (id: string) =>
  invoke<PhaseTiming[]>("get_startup_waterfall", { id });

// ============================ Error ============================

/**
 * 归一化错误信息：统一 TauriError / Error / string 的格式化输出
 */
export function toErrMsg(e: unknown): string {
  if (e === null || e === undefined) return "未知错误";
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  // Tauri 的 invoke 错误对象通常含 message 或直接是字符串
  if (typeof e === "object" && "message" in e) {
    return String((e as { message: unknown }).message);
  }
  return String(e);
}

/** 后端主动取消的操作（用户点了停止）不算错误，避免弹出误导性的失败提示 */
export function isCancelledError(e: unknown): boolean {
  if (typeof e === "object" && e !== null && "kind" in e) {
    if ((e as { kind?: unknown }).kind === "cancelled") return true;
  }
  return toErrMsg(e).includes("操作已取消");
}
