//! 进程管理器（薄壳版）
//!
//! 关键子模块：
//! - [`super::log_pipe`]：日志推送 & 启动/失败检测
//! - [`super::env`]：环境解析 & 命令定位（含 PATH 探测缓存）
//! - [`super::build`]：主类探测 / classpath 缓存 / mtime 决策 / mvn 执行器
//!
//! # 锁顺序约定
//!
//! 本模块涉及三把锁，获取顺序必须严格遵循以下层级，**禁止反向加锁**以防死锁：
//! 1. `SYS`（全局 `sysinfo::System`）
//! 2. `handles`（`ProcessManager.handles`）
//! 3. `runtimes`（`ProcessManager.runtimes`）
//!
//! 典型路径：
//! - `restore_running_services`：SYS → runtimes（之后释放 SYS，再 handles → runtimes）
//! - `refresh_resource_usage`：runtimes（取快照）→ SYS → runtimes（写回）
//! - `start`：handles → runtimes（通过 set_status）
//!
//! 注意 `refresh_resource_usage` 中先短暂锁 runtimes 取快照再释放，然后锁 SYS，
//! 最后再锁 runtimes 写回——这是唯一允许的“runtimes 先于 SYS”场景，
//! 因为两次锁 runtimes 之间不持有 SYS，不构成反向加锁。
//!
//! # 文件拆分
//!
//! 本文件：结构体定义、核心状态管理（status/pid/metrics/ports）、全局单例与公共工具。
//! 启动流程见 `start`；构建/编译/打包见 `build_ops`；停止/重启/批量停止见 `stop`。
//! 子文件通过 `use super::*;` 复用本文件导入与私有项，方法分散在多个
//! `impl ProcessManager` 块中，锁顺序约定对所有子文件同样生效。

mod build_ops;
mod start;
mod stop;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use once_cell::sync::Lazy;
use parking_lot::Mutex as PMutex;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::db;
use crate::db::models::{Service, ServiceRuntime, ServiceStatus};
use crate::error::{AppError, AppResult};
use crate::util::NoWindow;

use super::build::{
    common_mvn_flags, decide_build_strategy, detect_main_class,
    run_mvn_offline_first, run_mvn_capture, strip_verbatim_prefix,
    BuildStrategy, ClasspathCache, CompilePidSlot,
};
use super::env::{
    detect_java_major_version, inject_env, preflight_check, resolve_env_config,
    resolve_java_home_ex, resolve_maven_cmd, EnvConfig,
};
use super::job::JobObject;
use super::log_pipe::{check_failed, check_started, emit_log_raw, extract_service_ports, LogSource};

/// Java classpath 路径分隔符：Windows 用 `;`，Unix 用 `:`
#[cfg(windows)]
const CP_SEP: &str = ";";
#[cfg(not(windows))]
const CP_SEP: &str = ":";

/// 进程管理超时常量（秒/毫秒）
/// stale placeholder 判定超时：超过此时间的 placeholder 视为残留
const STALE_PLACEHOLDER_SECS: u64 = 300;
/// stop 时等待 PID 退出超时
const STOP_WAIT_PID_SECS: u64 = 8;
/// kill 后等待进程退出超时
const KILL_WAIT_SECS: u64 = 10;
/// 依赖服务启动等待超时（秒）
const DEPENDENCY_START_TIMEOUT_SECS: u64 = 120;
/// P4：委托 daemon 停止的等待上限（秒）。daemon 最坏约 20s，这里多留余量避免误回退。
const STOP_DELEGATE_TIMEOUT_SECS: u64 = 25;
/// 轮询间隔
const POLL_INTERVAL_MS: u64 = 250;
const POLL_INTERVAL_FAST_MS: u64 = 200;
const POLL_INTERVAL_SLOW_MS: u64 = 500;

/// 按系统 ANSI 代码页编码 @argfile 内容。
///
/// java launcher 读取 @argfile 时使用系统默认编码（JDK 文档注明 "characters in
/// system default encoding"）。中文 Windows 的 ANSI 代码页是 936(GBK)，若直接写
/// UTF-8，classpath 中的中文路径会乱码。这里对 936 转 GBK，65001 保持 UTF-8，
/// 其余代码页回退 UTF-8（ASCII 兼容，非 ASCII 路径极罕见）。
fn encode_argfile(content: &str) -> Vec<u8> {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetACP() -> u32;
        }
        let cp = unsafe { GetACP() };
        if cp == 936 {
            let (gbk, _, had_errors) = encoding_rs::GBK.encode(content);
            if !had_errors {
                return gbk.into_owned();
            }
        }
    }
    content.as_bytes().to_vec()
}

/// 按空白切分命令行参数，支持单/双引号包裹的含空格参数（如 `-Dfoo="a b"`）。
///
/// maven_opts 是按 mvn 风格书写的一整串参数，`split_whitespace()` 会把引号内
/// 的空格拆开导致参数被腰斩，这里保留引号语义、剔除引号本身。
fn split_args(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    for c in s.chars() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 不参与端口冲突判定的"噪声"端口：JMX RMI(1099)、devtools(35729)、H2 控制台(9092)、
/// JMXMP(4848) 等由框架占用、不代表服务 HTTP 端口，参与判定会产生误报。
const NOISE_PORTS: &[u16] = &[1099, 35729, 9092, 4848];

// ================================================================
// ProcessHandle
// ================================================================

struct ProcessHandle {
    /// Java 进程 PID（spawn 之前为 0）
    pid: u32,
    /// Java 进程的 Job Object（spawn 之前为 None）
    job: Option<Arc<PMutex<JobObject>>>,
    /// 取消令牌：换成 AtomicBool，读写无锁
    kill_token: Arc<AtomicBool>,
    /// 编译期子进程 PID（用于 stop 中断编译）
    compile_pid: CompilePidSlot,
    /// handle 创建时间；用于识别“死 placeholder”（pid=0 且长时间未推进）
    created_at: std::time::Instant,
}

impl ProcessHandle {
    fn placeholder() -> Self {
        Self {
            pid: 0,
            job: None,
            kill_token: Arc::new(AtomicBool::new(false)),
            compile_pid: Arc::new(PMutex::new(None)),
            created_at: std::time::Instant::now(),
        }
    }
}

/// 按 PID 杀掉整个进程树（用于恢复后无 Job Object 的服务）
pub(crate) fn kill_process_tree_by_pid(pid: u32) {
    #[cfg(windows)]
    {
        let result = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags_no_window()
            .status();
        if let Err(e) = result {
            log::warn!("taskkill PID {} 失败: {}（可能进程已退出）", pid, e);
        }
    }
    #[cfg(not(windows))]
    {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
        if let Some(p) = sys.process(sysinfo::Pid::from_u32(pid)) {
            p.kill();
        }
        let _ = pid;
    }
}

// ================================================================
// ProcessManager
// ================================================================

pub struct ProcessManager {
    handles: PMutex<HashMap<String, ProcessHandle>>,
    runtimes: PMutex<HashMap<String, ServiceRuntime>>,
    /// 停止纪元：每次 stop / stop_all 递增。多服务编排（依赖链、批量启动）
    /// 在开始时快照此值，发现变化即中止，避免「点了停止，编排仍在继续启动」。
    stop_epoch: AtomicU64,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            handles: PMutex::new(HashMap::new()),
            runtimes: PMutex::new(HashMap::new()),
            stop_epoch: AtomicU64::new(0),
        }
    }

    /// 为「编译 / 清理 / 打包」等长时间操作取得取消令牌与 Maven PID 槽位。
    /// 复用同一个 placeholder handle，使 stop() 能通过 kill_token 中止整条流程，
    /// 而不仅仅是杀掉当前 Maven 子进程。
    fn operation_slot(&self, service_id: &str) -> (CompilePidSlot, Arc<AtomicBool>) {
        let mut handles = self.handles.lock();
        let handle = handles
            .entry(service_id.to_string())
            .or_insert_with(ProcessHandle::placeholder);
        (handle.compile_pid.clone(), handle.kill_token.clone())
    }

    /// 统一处理「用户中途停止」：清掉编译期 placeholder、恢复状态并推送日志。
    fn cancelled(&self, app: &AppHandle, service_id: &str, restore: ServiceStatus) -> AppError {
        {
            let mut handles = self.handles.lock();
            if let Some(h) = handles.get(service_id) {
                if h.pid == 0 {
                    handles.remove(service_id);
                }
            }
        }
        self.set_status(app, service_id, restore);
        Self::emit_log(app, service_id, LogSource::Mvn, "[javaboot] 操作已取消");
        AppError::Cancelled(service_id.to_string())
    }

    fn stop_requested(&self, epoch: u64) -> bool {
        self.stop_epoch.load(Ordering::SeqCst) != epoch
    }

    /// 清理旧版本遗留的 `<working_dir>/.javaboot` 目录。
    ///
    /// v0.18.5 起 daemon 的日志镜像与 spec 快照已统一写入软件自身数据目录
    /// （`<data>/javaboot-launcher/run/<哈希>/`），用户项目的 `.javaboot` 不再
    /// 写入；此处为历史版本残留做一次性清理，避免继续污染用户源码树。
    pub fn cleanup_legacy_javaboot_dirs(&self) {
        let services = match crate::db::list_services() {
            Ok(v) => v,
            Err(_) => return,
        };
        for s in services {
            let dir = std::path::Path::new(&s.working_dir).join(".javaboot");
            if dir.is_dir() {
                if std::fs::remove_dir_all(&dir).is_ok() {
                    log::info!("已清理遗留的 .javaboot 目录: {}", dir.display());
                }
            }
        }
    }

    pub fn get_runtime(&self, service_id: &str) -> ServiceRuntime {
        self.runtimes
            .lock()
            .get(service_id)
            .cloned()
            .unwrap_or_else(|| {
                let mut r = ServiceRuntime::default();
                r.service_id = service_id.to_string();
                r
            })
    }

    pub fn all_runtimes(&self) -> Vec<ServiceRuntime> {
        self.runtimes.lock().values().cloned().collect()
    }

    /// 应用启动时恢复：检查持久化的 PID 是否还活着
    ///
    /// 恢复的服务会尝试重新绑定 Job Object，确保 Launcher 崩溃后再次退出时
    /// 这些进程能随之清理。若 OpenProcess 失败（权限不足等），回退到无 Job 模式。
    ///
    /// 返回本次成功恢复的 service_id 列表。调用方（setup 恢复流程）应在 `rebind` /
    /// `adopt_local_processes` 之后，针对**仍为本地托管**的服务再提示「日志管道已断开」：
    /// daemon 托管的服务经 `rebind` 重建 run_id 映射后实时日志可续传，不应误报。
    pub fn restore_running_services(&self, app: &AppHandle) -> Vec<String> {
        let pids = match db::load_all_run_pids() {
            Ok(p) => p,
            Err(_) => return Vec::new(),
        };
        if pids.is_empty() {
            return Vec::new();
        }

        let pid_refs: Vec<sysinfo::Pid> =
            pids.iter().map(|(_, pid, _)| sysinfo::Pid::from_u32(*pid)).collect();

        // 阶段 1：在 SYS 锁内仅采集进程存活状态，不持有 runtimes 锁
        // 缩短 SYS 锁持锁时间，避免与 refresh_resource_usage 争用
        let live_pids: Vec<(String, u32, String)> = {
            let mut sys = SYS.lock();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&pid_refs), false);
            pids.iter()
                .filter(|(service_id, pid, _started_at)| {
                    let proc = sys.process(sysinfo::Pid::from_u32(*pid));
                    let is_java = proc.and_then(|p| p.name().to_str()).map_or(false, |n| {
                        n.eq_ignore_ascii_case("java.exe") || n.eq_ignore_ascii_case("javaw.exe")
                    });
                    if is_java {
                        log::info!("恢复服务 {} (PID {})", service_id, pid);
                        true
                    } else {
                        let _ = db::clear_run_pid(service_id);
                        if proc.is_some() {
                            log::warn!(
                                "服务 {} 的 PID {} 已被非 java 进程复用，清理",
                                service_id,
                                pid
                            );
                        } else {
                            log::info!("服务 {} 的进程已不存在，清理", service_id);
                        }
                        false
                    }
                })
                .cloned()
                .collect()
        };

        // 阶段 2：释放 SYS 锁后，仅持有 runtimes 锁写回
        {
            let mut rt = self.runtimes.lock();
            for (service_id, pid, started_at) in &live_pids {
                let entry = rt.entry(service_id.clone()).or_default();
                entry.service_id = service_id.clone();
                entry.status = ServiceStatus::Running;
                entry.pid = Some(*pid);
                entry.started_at = Some(started_at.clone());
                entry.ports = crate::port::ports_for_pid(*pid).unwrap_or_default()
                    .into_iter()
                    .filter(|p| !NOISE_PORTS.contains(p))
                    .collect();
            }
        }

        // 尝试为恢复的进程创建 Job Object 并绑定
        let mut handles = self.handles.lock();
        let mut restored_ids: Vec<String> = vec![];
        for (service_id, pid, _) in &pids {
            if self.runtimes.lock().get(service_id).map(|r| r.pid).flatten() != Some(*pid) {
                continue;
            }
            restored_ids.push(service_id.clone());
            let mut handle = ProcessHandle::placeholder();
            handle.pid = *pid;
            #[cfg(windows)]
            {
                match JobObject::new() {
                    Ok(job) => {
                        use windows::Win32::System::Threading::OpenProcess;
                        use windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS;
                        use windows::Win32::System::Threading::PROCESS_SET_QUOTA;
                        use windows::Win32::System::Threading::PROCESS_TERMINATE;
                        const SYNCHRONIZE: u32 = 0x00100000;
                        let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE
                            | PROCESS_ACCESS_RIGHTS(SYNCHRONIZE);
                        if let Ok(ph) = unsafe { OpenProcess(access, false, *pid) } {
                            let job_arc = Arc::new(PMutex::new(job));
                            let assign_ok = job_arc.lock().assign(ph);
                            unsafe {
                                let _ = windows::Win32::Foundation::CloseHandle(ph);
                            }
                            if let Err(e) = assign_ok {
                                log::warn!("恢复服务 {} 绑定 Job Object 失败: {}", service_id, e);
                            } else {
                                handle.job = Some(job_arc);
                                log::info!("恢复服务 {} 已绑定 Job Object", service_id);
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("恢复服务 {} 创建 Job Object 失败: {}", service_id, e);
                    }
                }
            }
            handles.insert(service_id.clone(), handle);
        }

        for rt in self.all_runtimes() {
            if let Err(e) = app.emit("service://status", rt) {
                log::warn!("emit service://status 失败: {}", e);
            }
        }

        // 返回本次恢复的 service_id。日志管道断开提示由调用方在 rebind/adopt 之后
        // 对「仍为本地托管」的服务统一推送，避免对 daemon 托管（可续传日志）误报。
        restored_ids
    }

    /// 刷新所有运行中服务的 CPU/内存占用
    ///
    /// 带脏检查：仅当 CPU 变化超过 0.5% 或内存变化超过 1MB 时才更新并 emit，
    /// 避免每轮定时刷新都向所有前端全量推送事件（服务多时事件风暴）。
    pub fn refresh_resource_usage(&self, app: &AppHandle) {
        // 仅采样**本地托管**的服务：daemon 托管的服务其 CPU/内存由 daemon 的
        // MonitorService 周期采样并经 proc.metrics 事件权威回填（set_metrics）。
        // 若这里也重复计算，会用本进程另采的值覆盖 daemon 的结果，造成双源抖动；
        // 且本进程首次采样（无基线）会被 clamp 到 100%，正是此前托管服务 CPU 虚高的诱因。
        let pids: Vec<(String, u32)> = {
            let rt = self.runtimes.lock();
            rt.values()
                .filter(|r| r.status == ServiceStatus::Running)
                .filter_map(|r| r.pid.map(|p| (r.service_id.clone(), p)))
                .filter(|(sid, _)| !super::delegate::is_managed(sid))
                .collect()
        };
        if pids.is_empty() {
            return;
        }
        let pid_refs: Vec<sysinfo::Pid> =
            pids.iter().map(|(_, p)| sysinfo::Pid::from_u32(*p)).collect();

        // 阶段 1：在 SYS 锁内仅采集 CPU/内存快照，不持有 runtimes 锁
        // 缩短 SYS 锁持锁时间，减少与其他调用方（wait_for_pid_exit、start）的争用
        let snapshots: Vec<(String, Option<f32>, Option<f64>)> = {
            let mut sys = SYS.lock();
            // 先刷新全局 CPU 基准：sysinfo 的进程 cpu_usage() 基于「进程 cpu 时间差分 /
            // 全局 cpu 时间差分」计算，若只刷新部分进程而不更新全局 CPU，全局时间差
            // 极小，占比会被放大到近 100%（本地托管进程持续满格的假象）。
            sys.refresh_cpu_usage();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&pid_refs), true);
            pids.iter()
                .map(|(sid, pid)| {
                    let proc = sys.process(sysinfo::Pid::from_u32(*pid));
                    // sysinfo 的 cpu_usage() 在采样窗口过短或首次采样时可能瞬时超过 100%，
                    // 这里 clamp 到 [0, 100] 保证前端展示不越界。
                    let cpu = proc.map(|p| p.cpu_usage().clamp(0.0, 100.0));
                    let mem = proc.map(|p| p.memory() as f64 / 1024.0 / 1024.0);
                    (sid.clone(), cpu, mem)
                })
                .collect()
        };

        // 阶段 2：释放 SYS 锁后，仅持有 runtimes 锁写回快照
        let mut changed = false;
        {
            let mut rt = self.runtimes.lock();
            for (service_id, cpu, mem) in &snapshots {
                if cpu.is_none() {
                    continue; // 进程已退出
                }
                let entry = rt.entry(service_id.clone()).or_default();
                entry.service_id = service_id.clone();
                let cpu_changed = match entry.cpu_usage {
                    Some(old) => (cpu.unwrap_or(0.0_f32) - old).abs() > 0.5_f32,
                    None => true,
                };
                let mem_changed = match entry.memory_mb {
                    Some(old) => (mem.unwrap_or(0.0) - old).abs() > 1.0,
                    None => true,
                };
                if cpu_changed || mem_changed {
                    entry.cpu_usage = *cpu;
                    entry.memory_mb = *mem;
                    changed = true;
                }
            }
        }
        if changed {
            // 【优化】只 emit 发生变化的服务快照，而非全量推送
            let changed_runtimes: Vec<ServiceRuntime> = {
                let rt = self.runtimes.lock();
                // 取出所有有 CPU/内存数据的服务（即有变化的服务）
                rt.values()
                    .filter(|r| r.cpu_usage.is_some() || r.memory_mb.is_some())
                    .cloned()
                    .collect()
            };
            for rt in changed_runtimes {
                if let Err(e) = app.emit("service://status", rt) {
                    log::warn!("emit service://status 失败: {}", e);
                }
            }
        }
    }

    /// 集中刷新监听端口（单次全表扫描，按 PID 归属分发）
    ///
    /// `ports` 字段保留 PID 下所有 LISTENING 端口（含 JMX/RMI/H2 等噪声端口），
    /// 用于冲突检测；前端展示用 `service_ports`（从 Spring Boot 启动日志解析）。
    pub fn refresh_ports(&self, app: &AppHandle) {
        let service_pids: Vec<(String, u32)> = {
            let rt = self.runtimes.lock();
            rt.values()
                .filter(|r| r.status == ServiceStatus::Running)
                .filter_map(|r| r.pid.map(|p| (r.service_id.clone(), p)))
                .collect()
        };
        if service_pids.is_empty() {
            return;
        }
        let table = match crate::port::all_listening_ports() {
            Ok(t) => t,
            Err(_) => return,
        };
        let mut pid_ports: HashMap<u32, Vec<u16>> = HashMap::new();
        for (port, owner_pid) in &table {
            // 去重：IPv4/IPv6 双栈绑定会让同一端口对同一 PID 出现两次
            let vec = pid_ports.entry(*owner_pid).or_default();
            if !vec.contains(port) {
                vec.push(*port);
            }
        }
        let mut changed = false;
        {
            let mut rt = self.runtimes.lock();
            for (service_id, pid) in &service_pids {
                // 过滤噪声端口（JMX/DevTools/H2 等）：后端统一过滤，前端无需
                // 维护重复的 NOISE_PORTS 列表，避免前后端漂移。
                let all_ports: Vec<u16> = pid_ports.get(pid)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| !NOISE_PORTS.contains(p))
                    .collect();
                let entry = rt.entry(service_id.clone()).or_default();
                entry.service_id = service_id.clone();
                if entry.ports != all_ports {
                    entry.ports = all_ports;
                    changed = true;
                }
                // service_ports 由日志解析设置，这里不覆盖；前端展示时若 service_ports
                // 为空则回退到 ports（兜底，保证日志未匹配上时也有显示）
            }
        }
        if changed {
            // 【优化】合并冲突刷新与状态推送为一次 emit，避免同一轮事件推送两遍
            self.refresh_port_conflicts(app);
            // refresh_port_conflicts 内部已 emit 所有 runtimes，无需再重复 emit
        }
    }

    pub fn set_status(&self, app: &AppHandle, service_id: &str, status: ServiceStatus) {
        // 瀑布图：转 Running 时补 ready 阶段（start() 未发起则无副作用）
        if status == ServiceStatus::Running {
            super::waterfall::mark_ready(service_id);
        }
        let mut rt = self.runtimes.lock();
        let entry = rt.entry(service_id.to_string()).or_default();
        entry.service_id = service_id.to_string();
        entry.status = status;
        if status == ServiceStatus::Stopped || status == ServiceStatus::Error {
            entry.pid = None;
            entry.ports.clear();
            entry.service_ports.clear();
            entry.port_conflict = false;
            entry.conflict_with.clear();
            // 清掉陈旧的 CPU/内存，避免 UI 在停止/异常状态下仍显示上一次的数值
            entry.cpu_usage = None;
            entry.memory_mb = None;
            if status == ServiceStatus::Stopped {
                entry.started_at = None;
            }
        }
        let snapshot = entry.clone();
        drop(rt);
        if let Err(e) = app.emit("service://status", snapshot) {
            log::warn!("emit service://status 失败: {}", e);
        }
    }

    fn set_pid(&self, app: &AppHandle, service_id: &str, pid: u32) {
        // 同步 handle.pid：daemon 委托路径此前只更新 runtime/DB，handle 仍停在 pid=0；
        // daemon 断连后本地停止分支会因此拿不到可杀 PID。
        if let Some(h) = self.handles.lock().get_mut(service_id) {
            h.pid = pid;
        }
        let mut rt = self.runtimes.lock();
        let entry = rt.entry(service_id.to_string()).or_default();
        entry.service_id = service_id.to_string();
        entry.pid = Some(pid);
        entry.started_at = Some(Utc::now().to_rfc3339());
        let snapshot = entry.clone();
        drop(rt);
        if let Err(e) = app.emit("service://status", snapshot) {
            log::warn!("emit service://status 失败: {}", e);
        }
        if let Err(e) = db::save_run_pid(service_id, pid) {
            log::warn!("save_run_pid 失败 (服务 {} PID {}): {}", service_id, pid, e);
        }
    }

    /// P4：daemon 周期性回填的 CPU/内存指标，写入 runtime 并推送前端。
    pub fn set_metrics(&self, app: &AppHandle, service_id: &str, cpu: Option<f32>, mem: Option<f64>) {
        let mut rt = self.runtimes.lock();
        let entry = rt.entry(service_id.to_string()).or_default();
        entry.service_id = service_id.to_string();
        entry.cpu_usage = cpu;
        entry.memory_mb = mem;
        let snapshot = entry.clone();
        drop(rt);
        if let Err(e) = app.emit("service://status", snapshot) {
            log::warn!("emit service://status 失败: {}", e);
        }
    }

    /// 标记端口冲突
    ///
    /// 仅统计非噪声端口（过滤 JMX/devtools/H2/JMXMP 等），避免误报冲突；
    /// `ports` 字段仍保留全量端口供前端展示。
    pub fn refresh_port_conflicts(&self, app: &AppHandle) {
        let mut rt = self.runtimes.lock();
        let mut port_owners: HashMap<u16, Vec<String>> = HashMap::new();
        for r in rt.values() {
            for p in r.ports.iter().filter(|p| !NOISE_PORTS.contains(p)) {
                port_owners.entry(*p).or_default().push(r.service_id.clone());
            }
        }
        for r in rt.values_mut() {
            let mut conflicts: Vec<String> = vec![];
            for p in r.ports.iter().filter(|p| !NOISE_PORTS.contains(p)) {
                if let Some(owners) = port_owners.get(p) {
                    for o in owners {
                        if o != &r.service_id && !conflicts.contains(o) {
                            conflicts.push(o.clone());
                        }
                    }
                }
            }
            r.port_conflict = !conflicts.is_empty();
            r.conflict_with = conflicts;
        }
        let snapshots: Vec<ServiceRuntime> = rt.values().cloned().collect();
        drop(rt);
        for s in snapshots {
            if let Err(e) = app.emit("service://status", s) {
                log::warn!("emit service://status 失败: {}", e);
            }
        }
    }

    fn emit_log(app: &AppHandle, service_id: &str, source: LogSource, line: &str) {
        emit_log_raw(app, service_id, source.tag(), line);
    }

    /// 公开静态方法：供其他模块（如 git）推送日志
    pub fn emit_log_static(app: &AppHandle, service_id: &str, tag: &str, line: &str) {
        emit_log_raw(app, service_id, tag, line);
    }

    /// 是否处于「占用中」：进程存活，或 runtime 仍处于启动/编译/拉取等过程态。
    ///
    /// - `Stopped` / `Error` 一律 false（即使 handle 尚未被 reaper 清理）
    /// - 仅有 placeholder（pid==0）且状态为 Starting/Recompiling → true（防重复 start）
    /// - `Stopping` 不算 running（自动重启应跳过），但由 prepare_start 单独闸控
    pub fn is_running(&self, service_id: &str) -> bool {
        let status = self.runtimes.lock().get(service_id).map(|r| r.status);
        if matches!(
            status,
            Some(ServiceStatus::Stopped) | Some(ServiceStatus::Error)
        ) {
            return false;
        }

        // 先取 pid 再锁 SYS（禁止 holds handles → SYS，遵守 SYS → handles 顺序）
        let pid = {
            let handles = self.handles.lock();
            handles.get(service_id).map(|h| h.pid).filter(|p| *p > 0)
        };
        if let Some(pid) = pid {
            let mut sys = SYS.lock();
            sys.refresh_processes(
                sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
                false,
            );
            if sys.process(sysinfo::Pid::from_u32(pid)).is_some() {
                return true;
            }
        }

        // 无存活 pid：仅过程态视为占用（启动中/编译中/拉取中）
        matches!(
            status,
            Some(ServiceStatus::Running)
                | Some(ServiceStatus::Starting)
                | Some(ServiceStatus::Recompiling)
        )
    }

    /// 置为运行中（幂等）。日志解析（check_started）与 actuator 探测共用。
    pub(crate) fn mark_running(&self, app: &AppHandle, service_id: &str) {
        // 已是 Running 则跳过，避免日志中多次出现 "started" 关键字时反复 set_status + emit
        if self.get_runtime(service_id).status == ServiceStatus::Running {
            return;
        }
        self.set_status(app, service_id, ServiceStatus::Running);
    }

    /// 设置从 Spring Boot 启动日志解析出的 HTTP 服务端口
    ///
    /// 前端会优先展示 `service_ports`；为空时回退到 `ports`（PID 所有 LISTENING 端口）。
    /// 仅在端口列表实际发生变化时才 emit 事件，避免启动高峰期大量克隆和事件风暴。
    fn set_service_ports(&self, app: &AppHandle, service_id: &str, ports: Vec<u16>) {
        let mut rt = self.runtimes.lock();
        let entry = rt.entry(service_id.to_string()).or_default();
        entry.service_id = service_id.to_string();
        // 【修复】整表替换而非追加，避免端口变更后残留旧端口
        let changed = entry.service_ports != ports;
        if changed {
            entry.service_ports = ports;
            let snapshot = entry.clone();
            drop(rt);
            if let Err(e) = app.emit("service://status", snapshot) {
                log::warn!("emit service://status 失败: {}", e);
            }
        }
    }
}

/// 单个服务打包结果
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct PackageResult {
    /// 产物 jar 绝对路径（找不到则为 None，如 packaging=pom 的聚合模块）
    pub jar_path: Option<String>,
    /// jar 文件大小（字节）
    pub jar_size: u64,
}

/// 批量打包结果
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct BatchPackageResult {
    /// 每个成功打包的服务 → jar 路径
    pub succeeded: Vec<(String, Option<String>)>,
    /// 失败的服务 → 错误消息
    pub failed: Vec<(String, String)>,
}

/// 批量启动结果
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct BatchStartResult {
    pub succeeded: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub skipped: Vec<String>,
}

// ================================================================
// 配置覆盖属性解析
// ================================================================

/// 解析 service.override_properties（JSON）为有序 (key, value) 列表。
///
/// JSON 格式：`[{"key":"spring.cloud.nacos.discovery.ip","value":"192.168.1.100"}]`
/// 跳过 key 为空的条目。
///
/// 返回 `(overrides, parse_error)`：
/// - 解析成功：`(Vec<...>, None)`
/// - 解析失败：`(空 Vec, Some(错误消息))`，调用方应将错误推送到前端日志
fn parse_override_properties(json: &Option<String>) -> (Vec<(String, String)>, Option<String>) {
    let raw = match json.as_ref() {
        Some(s) => s.trim(),
        None => return (vec![], None),
    };
    if raw.is_empty() {
        return (vec![], None);
    }
    #[derive(serde::Deserialize)]
    struct Kv {
        key: String,
        value: String,
    }
    match serde_json::from_str::<Vec<Kv>>(raw) {
        Ok(list) => {
            let v: Vec<(String, String)> = list
                .into_iter()
                .filter(|kv| !kv.key.trim().is_empty())
                .map(|kv| (kv.key.trim().to_string(), kv.value))
                .collect();
            (v, None)
        }
        Err(e) => {
            let msg = format!("override_properties JSON 解析失败: {}", e);
            log::warn!("{}", msg);
            (vec![], Some(msg))
        }
    }
}

// ================================================================
// 全局单例
// ================================================================

static MANAGER: Lazy<ProcessManager> = Lazy::new(ProcessManager::new);

pub fn get_manager() -> &'static ProcessManager {
    &MANAGER
}

static SYS: Lazy<PMutex<sysinfo::System>> = Lazy::new(|| PMutex::new(sysinfo::System::new()));

// ================================================================
// cwd / module_rel 计算（公共逻辑，消除 4 处重复）
// ================================================================

/// 计算 Maven 执行目录和模块相对路径。
///
/// 有 `project_root` 且（`require_strategy` 为 false 或策略为 CompileAll/CompileCurrent）时，
/// 在项目根目录执行 Maven 并通过 `-pl <module_rel> -am` 指定模块；
/// 否则直接在 `working_dir` 下执行。
///
/// 返回 `(cwd, module_rel)`：module_rel 为空表示在 cwd 根下编译，无需 -pl。
fn resolve_cwd_and_module(
    working_dir: &Path,
    project_root: &Option<String>,
    strategy: Option<&BuildStrategy>,
) -> (PathBuf, String) {
    let use_root = match (project_root, strategy) {
        (Some(root), Some(s))
            if *s == BuildStrategy::CompileAll || *s == BuildStrategy::CompileCurrent =>
        {
            Some(root)
        }
        (Some(root), None) => Some(root),
        _ => None,
    };

    match use_root {
        Some(root) => {
            let root_path = std::path::Path::new(root);
            let rel = match working_dir.strip_prefix(root_path) {
                Ok(r) => r.to_string_lossy().replace('\\', "/").trim_matches('/').to_string(),
                Err(_) => {
                    let wd = working_dir.canonicalize().unwrap_or_default();
                    let pr = root_path.canonicalize().unwrap_or_default();
                    wd.strip_prefix(&pr)
                        .map(|r| r.to_string_lossy().replace('\\', "/").trim_matches('/').to_string())
                        .unwrap_or_default()
                }
            };
            if rel.is_empty() {
                (working_dir.to_path_buf(), String::new())
            } else {
                (root_path.to_path_buf(), rel)
            }
        }
        None => (working_dir.to_path_buf(), String::new()),
    }
}

/// 扫描 `working_dir/target/` 找打包产物 jar。
///
/// 排除以下文件：
/// - `*-sources.jar` / `*-javadoc.jar`（源码/文档包，非可执行产物）
/// - `original-*`（repackage 前的原始 jar，spring-boot-maven-plugin 会保留）
/// - `.javaboot-*.txt`（classpath 缓存文件，非 jar）
///
/// 多个候选时取**文件最大**的那个（fat jar 通常比普通 jar 大）。
fn find_package_jar(working_dir: &Path) -> Option<PathBuf> {
    let target_dir = working_dir.join("target");
    let entries = std::fs::read_dir(&target_dir).ok()?;
    let mut best: Option<(PathBuf, u64)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if !name.ends_with(".jar") {
            continue;
        }
        if name.ends_with("-sources.jar") || name.ends_with("-javadoc.jar") {
            continue;
        }
        if name.starts_with("original-") {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if best.as_ref().map_or(true, |(_, s)| size > *s) {
            best = Some((path, size));
        }
    }
    best.map(|(p, _)| p)
}

// ================================================================
// 拓扑排序：服务依赖编排
// ================================================================

/// 对目标服务及其递归依赖做拓扑排序，返回启动顺序（依赖在前，目标在后）。
///
/// 使用 Kahn 算法（BFS）：
/// 1. 以 target 为根做 BFS，收集所有可达的依赖关系
/// 2. 统计入度，入度为 0 的先入队
/// 3. 逐个出队并降低后继入度，入度归 0 则入队
/// 4. 若最终排序数 != 节点数 → 存在循环依赖
/// 拓扑排序：从多个目标服务出发，收集相关依赖子图并排序。
/// 使用 Kahn 算法（BFS）：
/// - `targets` 为空时返回空列表
/// - 检测到循环依赖时返回 Err（调用方可选择尽力而为或中止）
fn topo_sort_multi(
    targets: &[String],
    all_deps: &[db::Dependency],
) -> AppResult<Vec<String>> {
    use std::collections::{HashMap, HashSet, VecDeque};

    if targets.is_empty() {
        return Ok(vec![]);
    }

    // 构建邻接表：dep.depends_on → dep.service_id（depends_on 在前，service_id 在后）
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut nodes: HashSet<String> = HashSet::new();
    for t in targets {
        nodes.insert(t.clone());
    }

    // 从所有目标出发 BFS，收集相关依赖子图
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for t in targets {
        queue.push_back(t.clone());
    }
    while let Some(node) = queue.pop_front() {
        if !visited.insert(node.clone()) {
            continue;
        }
        nodes.insert(node.clone());
        for dep in all_deps {
            if dep.service_id == node {
                nodes.insert(dep.depends_on.clone());
                adj.entry(dep.depends_on.clone())
                    .or_default()
                    .push(dep.service_id.clone());
                queue.push_back(dep.depends_on.clone());
            }
        }
    }

    // 计算入度
    let mut in_degree: HashMap<String, usize> = HashMap::new();
    for n in &nodes {
        in_degree.insert(n.clone(), 0);
    }
    for (_from, tos) in &adj {
        for to in tos {
            if let Some(d) = in_degree.get_mut(to) {
                *d += 1;
            }
        }
    }

    // BFS：入度 0 先入队
    let mut q: VecDeque<String> = VecDeque::new();
    for (n, &d) in &in_degree {
        if d == 0 {
            q.push_back(n.clone());
        }
    }

    let mut sorted: Vec<String> = vec![];
    while let Some(n) = q.pop_front() {
        sorted.push(n.clone());
        if let Some(succs) = adj.get(&n) {
            for s in succs {
                if let Some(d) = in_degree.get_mut(s) {
                    *d -= 1;
                    if *d == 0 {
                        q.push_back(s.clone());
                    }
                }
            }
        }
    }

    if sorted.len() != nodes.len() {
        return Err(AppError::Other(format!(
            "检测到循环依赖，涉及 {} 个服务，无法编排启动顺序",
            nodes.len() - sorted.len()
        )));
    }

    Ok(sorted)
}

/// 单目标拓扑排序的便捷封装
fn topo_sort(
    target: &str,
    all_deps: &[db::Dependency],
) -> AppResult<Vec<String>> {
    topo_sort_multi(&[target.to_string()], all_deps)
}
