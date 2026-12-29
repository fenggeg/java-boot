// 前端类型定义 — 与 Rust 端 models 对应

export interface Project {
  id: string;
  name: string;
  root_path: string;
  java_home: string | null;
  maven_home: string | null;
  /** 项目级自定义 Maven 配置文件（settings.xml），通过 `mvn -s` 传入；null 用 Maven 默认配置 */
  maven_settings: string | null;
  /** 项目级环境变量 JSON：`[{"key":"FOO","value":"bar"}]`，注入到该项目下所有服务子进程 */
  env_vars: string | null;
  created_at: string;
}

export interface Service {
  id: string;
  name: string;
  pom_path: string;
  working_dir: string;
  project_id: string | null;
  auto_restart: boolean;
  maven_opts: string | null;
  profiles: string | null;
  /** 主类全限定名（首次启动成功后由后端自动写入） */
  main_class: string | null;
  /** 开发快速启动模式（JVM 优化、关 devtools 重启等） */
  dev_mode: boolean;
  /** 配置覆盖属性 JSON：`[{"key":"...","value":"..."}]`，启动时转 -Dkey=value */
  override_properties: string | null;
  /** 服务级环境变量 JSON：`[{"key":"FOO","value":"bar"}]`，同名 key 覆盖项目级 env_vars */
  env_vars: string | null;
  created_at: string;
}

/** 覆盖属性条目（前端编辑用，存库时序列化为 JSON 字符串） */
export interface OverrideProperty {
  key: string;
  value: string;
}

/** 服务依赖关系（service_id 依赖 depends_on 先启动） */
export interface ServiceDependency {
  service_id: string;
  depends_on: string;
}

/** 批量启动结果 */
export interface BatchStartResult {
  succeeded: string[];
  failed: [string, string][];
  skipped: string[];
}

/** 单个服务打包结果 */
export interface PackageResult {
  /** 产物 jar 绝对路径（找不到则为 null，如 packaging=pom 的聚合模块） */
  jar_path: string | null;
  /** jar 文件大小（字节） */
  jar_size: number;
}

/** 批量打包结果 */
export interface BatchPackageResult {
  /** 每个成功打包的服务 → jar 路径（可能为 null） */
  succeeded: [string, string | null][];
  /** 失败的服务 → 错误消息 */
  failed: [string, string][];
}

export type ServiceStatus =
  | "stopped"
  | "starting"
  | "running"
  | "recompiling"
  | "error"
  | "stopping";

/** 过程中状态：启动/编译/停止未完成。注意：停止操作本身仍需可用（可中止编译/启动） */
export function isTransientStatus(status: ServiceStatus): boolean {
  return (
    status === "starting" ||
    status === "recompiling" ||
    status === "stopping"
  );
}

/** 「在跑」语义：进程/编排流程占用中（含 starting/recompiling/stopping） */
export function isBusyStatus(status: ServiceStatus): boolean {
  return status === "running" || isTransientStatus(status);
}

/** 可启动：仅 stopped / error */
export function canStartStatus(status: ServiceStatus): boolean {
  return status === "stopped" || status === "error";
}

/** 可停止：已起来或正在起来（不含 stopping） */
export function canStopStatus(status: ServiceStatus): boolean {
  return (
    status === "running" ||
    status === "starting" ||
    status === "recompiling"
  );
}

/** 可重启：已稳定运行，或上次失败 */
export function canRestartStatus(status: ServiceStatus): boolean {
  return status === "running" || status === "error";
}

export interface ServiceRuntime {
  service_id: string;
  status: ServiceStatus;
  pid: number | null;
  /** PID 下所有 LISTENING 端口（含 JMX/RMI/H2 等噪声），用于冲突检测 */
  ports: number[];
  /** 从 Spring Boot 启动日志解析的 HTTP 服务端口，前端展示优先用此字段 */
  service_ports: number[];
  started_at: string | null;
  port_conflict: boolean;
  conflict_with: string[];
  cpu_usage: number | null;
  memory_mb: number | null;
}

/** daemon 托管进程事实（proc.list / daemon_proc_metrics，P3 监控闭环）。
 *  以 daemon run_id 为键，与旧 launcher 的 service_id 独立。 */
export interface DaemonProcessInfo {
  run_id: number;
  module_name: string;
  pid: number | null;
  status: string;
  started_at: number | null;
  /** 就绪判定服务端口 */
  service_ports: number[];
  cpu_usage: number | null;
  memory_mb: number | null;
}

/** daemon 连接/握手信息（供 UI 展示连接状态与集群摘要） */
export interface DaemonHello {
  daemon_version: string;
  protocol_version: number;
  has_running: boolean;
  has_pending_recovery: boolean;
}

export interface AppConfig {
  port_refresh_interval_secs: number;
  stop_on_compile_fail: boolean;
  auto_restart_debounce_secs: number;
  log_buffer_lines: number;
  stop_all_on_exit: boolean;
  /** dev_mode 下注入 -Dspring.main.lazy-initialization=true 加速启动 */
  dev_lazy_init: boolean;
  /** 关闭窗口时最小化到托盘而不是退出 */
  close_to_tray: boolean;
}

// ============================ 端口工具 ============================

/** LISTENING 端口占用（含占用进程名） */
export interface PortOwner {
  port: number;
  pid: number;
  processName: string;
}

// ============================ 启动瀑布 ============================

/** 启动瀑布单阶段耗时（env/strategy/build/classpath/main_class/spawn/ready） */
export interface PhaseTiming {
  phase: string;
  startMs: number;
  durMs: number;
}

/** 瀑布阶段中文名（未知阶段原样显示） */
export const PHASE_LABEL: Record<string, string> = {
  env: "环境解析",
  strategy: "构建策略",
  build: "编译",
  classpath: "类路径",
  main_class: "主类探测",
  spawn: "进程启动",
  ready: "就绪等待",
};

// ============================ JVM 诊断 ============================

export type JvmDiagTool =
  | "thread_dump"
  | "jmap_histo"
  | "jcmd_gc"
  | "jcmd_vm"
  | "jinfo_sysprops";

export interface JvmDiagResult {
  tool: string;
  output: string;
  pid: number;
  toolExe: string;
}

// ============================ 配置导入/导出 ============================

/** 配置导入结果统计 */
export interface ImportReport {
  projectsCreated: number;
  servicesCreated: number;
  servicesUpdated: number;
  servicesSkipped: number;
}

export interface ScannedModule {
  artifact_id: string;
  pom_path: string;
  relative_path: string;
  packaging: string;
  is_service: boolean;
  already_added: boolean;
  /** 扫描期识别到的 @SpringBootApplication 主类全限定名 */
  main_class?: string | null;
  /** 声明/继承的 Java 版本需求（归一化主版本，如 "8"/"17"），用于添加时自动匹配 JDK */
  java_version?: string | null;
  children: ScannedModule[];
}

export interface LogLine {
  service_id: string;
  source: string; // [app] [mvn]
  line: string;
  ts: string;
}

export interface JdkInfo {
  path: string;
  version: string;
  vendor: string;
}

export interface MavenInfo {
  path: string;
  version: string;
}

/** dot 为 CSS 变量，随明暗主题切换；须经 style 属性应用（SVG presentation attribute 不支持 var()） */
export const STATUS_META: Record<
  ServiceStatus,
  { label: string; color: string; dot: string; live?: boolean }
> = {
  stopped: { label: "已停止", color: "default", dot: "var(--text-4)" },
  starting: { label: "启动中", color: "processing", dot: "var(--orange)", live: true },
  running: { label: "运行中", color: "success", dot: "var(--green)", live: true },
  recompiling: { label: "重新编译中", color: "processing", dot: "var(--orange)", live: true },
  error: { label: "异常", color: "error", dot: "var(--red)", live: true },
  stopping: { label: "停止中", color: "processing", dot: "var(--orange)", live: true },
};
