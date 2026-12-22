// Tauri [lib] 含 cdylib，MSVC 链接器在生成 DLL 时会输出
// 「正在创建库 .lib 和对象 .exp」的信息性提示，被 Cargo 当作 linker_messages
// 警告；属正常现象，显式允许以保持构建输出干净。
#![allow(linker_messages)]

pub mod commands;
pub mod db;
pub mod error;
pub mod ipc;
pub mod pom;
pub mod port;
pub mod process;
pub mod project_fs;
pub mod secret;
pub mod sha256;
pub mod update;
pub mod util;
pub mod watcher;

use std::sync::Arc;

use tauri::Manager;

/// 显示并聚焦主窗口（托盘菜单 / 托盘单击复用）
#[cfg(desktop)]
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 优雅退出：按配置停止全部服务后 exit(0)。
///
/// 托盘「退出」与窗口关闭共用；窗口关闭路径另有 exited 守卫防卡死，
/// 托盘路径简单一些（用户可再次点击退出兜底）。
fn request_exit(app: &tauri::AppHandle) {
    let cfg = db::load_config().unwrap_or_default();
    let app_c = app.clone();
    tauri::async_runtime::spawn(async move {
        if cfg.stop_all_on_exit {
            let _ = process::get_manager().stop_all(app_c.clone()).await;
        }
        app_c.exit(0);
    });
}

/// env_logger 自定义格式：使用**本地时区**时间戳。
///
/// 默认 `format_timestamp_secs()` 输出 UTC（带 `Z` 后缀），排查日志时与系统时间
/// 对上不；这里改用 `chrono::Local` 生成本地时间，便于对照告警/操作时刻。
fn log_writer(
    buf: &mut env_logger::fmt::Formatter,
    record: &log::Record,
) -> std::io::Result<()> {
    use std::io::Write;
    let now = chrono::Local::now();
    writeln!(
        buf,
        "[{} {:<5} {}] {}",
        now.format("%Y-%m-%dT%H:%M:%S"),
        record.level(),
        record.target(),
        record.args()
    )
}

/// 单个日志文件大小上限（超过后轮转）。
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// 带大小轮转的日志写入器：`javaboot.log` 超过 5MB 时轮转为 `javaboot.log.1`
/// （旧备份直接删除，磁盘占用上限约 10MB），避免长期运行日志无限膨胀。
///
/// env_logger 内部对 writer 加锁，`write` 不会并发进入，无需额外同步。
struct RotatingLogWriter {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    written: u64,
}

impl RotatingLogWriter {
    fn new(path: std::path::PathBuf) -> Self {
        let written = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self { path, file: None, written }
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(f) = self.file.as_mut() {
            let _ = f.flush();
            let _ = f.sync_all();
        }
        // 关闭旧句柄：Windows 上 rename 前必须释放文件占用
        self.file = None;
        let backup = self.path.with_extension("log.1");
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(&self.path, &backup);
        self.open()?;
        self.written = 0;
        // 注意：绝不能在这里调用 log::*！env_logger 会把 Pipe writer 包在
        // std::sync::Mutex 中，并在持锁期间回调本 writer 的 write()；
        // 重入 logger 会再次锁同一把非重入锁 → 必然死锁。直接写入新文件即可。
        if let Some(f) = self.file.as_mut() {
            let marker = format!(
                "[{} INFO  javaboot::log] 日志超过 {}MB，已轮转为 {}\n",
                chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
                LOG_MAX_BYTES / 1024 / 1024,
                backup.display()
            );
            let n = f.write(marker.as_bytes())?;
            self.written = n as u64;
        }
        Ok(())
    }

    fn open(&mut self) -> std::io::Result<()> {
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            self.file = Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?,
            );
        }
        Ok(())
    }
}

impl std::io::Write for RotatingLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.open()?;
        if self.written >= LOG_MAX_BYTES {
            self.rotate()?;
        }
        let n = self.file.as_mut().expect("open 保证句柄存在").write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = self.file.as_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 日志写入文件（%APPDATA%/javaboot-launcher/javaboot.log），便于排查安装器启动时环境缺失等问题
    // 超过 5MB 自动轮转为 .log.1，防止长期运行磁盘无限膨胀（R-5）
    {
        let log_dir = dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("javaboot-launcher");
        let _ = std::fs::create_dir_all(&log_dir);
        let writer = RotatingLogWriter::new(log_dir.join("javaboot.log"));
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
            .target(env_logger::Target::Pipe(Box::new(writer)))
            .format(log_writer)
            .try_init()
            .ok();
    }

    let run_result = tauri::Builder::default()
        .manage(update::DownloadCancel::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_http::init())
        .on_window_event(|window, event| {
            // 应用关闭时停止所有服务
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // 「关闭到托盘」模式：应用继续运行（保持 watcher / 服务 / 托盘），
                // 仅隐藏窗口；从托盘菜单「退出」走完整退出流程。
                let cfg = db::load_config().unwrap_or_default();
                if cfg.close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                    return;
                }

                // 先同步停止所有文件监听：watcher 防抖 worker 是独立线程，
                // 退出竞态中可能恰好触发 trigger_restart → compile_and_start
                // → stop 杀进程，导致 stop_all_on_exit=false 时服务被误杀。
                watcher::get_watch_manager().unwatch_all();
                // 退出守卫的可取消标志：正常退出流程走到 app.exit 后置 true，
                // 守卫线程发现后自行结束，不再强制杀进程。
                let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
                if cfg.stop_all_on_exit {
                    let app_handle = window.app_handle().clone();
                    let exited = exited.clone();
                    api.prevent_close();
                    tauri::async_runtime::spawn(async move {
                        process::get_manager().stop_all(app_handle.clone()).await.ok();
                        // 用 app.exit 走正常退出流程，确保 Drop/清理执行
                        exited.store(true, std::sync::atomic::Ordering::Relaxed);
                        app_handle.exit(0);
                    });
                } else {
                    let app_handle = window.app_handle().clone();
                    let exited = exited.clone();
                    api.prevent_close();
                    tauri::async_runtime::spawn(async move {
                        exited.store(true, std::sync::atomic::Ordering::Relaxed);
                        app_handle.exit(0);
                    });
                }
                // 兜底：如果 async task panic 或 runtime 提前关闭，app.exit(0) 不会执行，
                // 窗口会被永久阻止关闭。10 秒后强制退出；但正常退出路径会先取消守卫，
                // 避免 stop_all 耗时较长时被硬截断（服务清理不完整）。
                std::thread::spawn(move || {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while !exited.load(std::sync::atomic::Ordering::Relaxed) {
                        if std::time::Instant::now() >= deadline {
                            log::warn!("退出超时，强制退出进程");
                            std::process::exit(0);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                });
            }
        })
        .setup(|app| {
            // 最早期：从注册表合并完整 PATH（修复安装器启动时 PATH 不完整导致 git/java/maven 检测失败）
            process::env::merge_registry_path();

            // 确保常驻 daemon 已拉起（IpcState 只负责连接，不负责拉起）。
            // 若已在跑，新拉的 daemon 会因命名管道被占而自行退出，安全幂等。
            if let Err(e) = ipc::spawn_daemon_process() {
                log::warn!("拉起 daemon 失败: {}（守护将保持离线，启动/恢复回退本地路径）", e);
            }

            // IPC 客户端：连接/拉起 daemon（UI 崩溃不影响 daemon）
            let ipc_state = ipc::IpcState::spawn();
            app.manage(ipc_state.clone());
            // daemon 事件（日志/状态/监控指标/连接）转发到前端
            ipc_state.forward_to_frontend(app.handle().clone());
            // P4：daemon 事件归一到 service 维度，驱动既有 service://status / service://log
            {
                let app = app.handle().clone();
                let mut rx = ipc_state.events.subscribe();
                tauri::async_runtime::spawn(async move {
                    loop {
                        // 与 forward_to_frontend 一致：Lagged 只丢弃本轮，不能退出循环，
                        // 否则一次日志风暴就会让 service://log / status 永久失联。
                        match rx.recv().await {
                            Ok(ev) => process::delegate::normalize_event(&app, &ev),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                log::warn!("服务事件归一 lagged，丢弃 {n} 条");
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                });
            }

            // 诊断：打印关键环境变量（排查安装器启动时环境缺失问题）
            {
                log::info!("=== 环境变量诊断 ===");
                log::info!("USERPROFILE = {:?}", std::env::var("USERPROFILE"));
                log::info!("JAVA_HOME = {:?}", std::env::var("JAVA_HOME"));
                log::info!("MAVEN_HOME = {:?}", std::env::var("MAVEN_HOME"));
                log::info!("M2_HOME = {:?}", std::env::var("M2_HOME"));
                let path = std::env::var("PATH").unwrap_or_default();
                log::info!("PATH ({} chars): {}", path.len(), path);
                log::info!("=== 环境变量诊断结束 ===");
            }

            // 初始化数据库
            db::init().map_err(|e| {
                log::error!("数据库初始化失败: {}", e);
                e
            })?;

            // 恢复上次运行中的服务：本地托管（service_run_pids）与 daemon 托管（run_id
            // 映射）两类进程**并行恢复**，而非二选一。
            //
            // - `restore_running_services`：恢复 launcher 本地直接 spawn 的存活 Java 进程
            //   （严格按 PID + java.exe/javaw.exe 进程名校验），并重新绑定 Job Object。
            // - `delegate::rebind`：daemon 在线时，用 daemon `proc.list` 的 run_id 重建
            //   service_id ↔ run_id 映射，让 daemon 托管服务的实时日志/状态/metrics 续传。
            //
            // 二者互斥、幂等。此前按 daemon 在线与否二选一，会漏掉「daemon 离线时本地
            // 启动、重启后 daemon 又在线」的服务，导致 UI 错误显示为已停止。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    // 先恢复本地托管的存活进程（不受 daemon 在线状态影响）
                    let restored = process::get_manager().restore_running_services(&handle);
                    // daemon 在线时，再叠加重建 daemon 托管服务的映射
                    if handle.state::<Arc<ipc::IpcState>>().inner().is_connected() {
                        let _ = process::delegate::rebind(&handle).await;
                        // L2：把本地托管且存活的进程引导纳管进 daemon，归一托管归属
                        let _ = process::delegate::adopt_local_processes(&handle).await;
                    }
                    // 仅对「仍为本地托管」的恢复服务提示日志管道已断开：
                    // - daemon 托管的服务经 rebind 重建 run_id 映射，实时日志可经 daemon
                    //   续传，无需提示「管道已断开」；
                    // - 本地托管（daemon 离线或纳管失败）的服务，stdout/stderr 管道随应用
                    //   重启已断开且无法重新接管，提示用户重启该服务才能看实时日志。
                    let still_local: Vec<String> = restored
                        .into_iter()
                        .filter(|sid| !process::delegate::is_managed(sid))
                        .collect();
                    if !still_local.is_empty() {
                        let app_clone = handle.clone();
                        let ids = still_local.clone();
                        tauri::async_runtime::spawn(async move {
                            // 延迟推送：setup 阶段前端 WebView 可能还没加载完、
                            // listen("service://log") 尚未注册，立即 emit 会丢失。
                            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            for sid in &ids {
                                process::ProcessManager::emit_log_static(
                                    &app_clone,
                                    sid,
                                    "[javaboot]",
                                    "[javaboot] 应用重启后已恢复对该服务的托管，但日志输出管道已断开。如需查看实时日志，请重启该服务。",
                                );
                            }
                        });
                    }
                });
            }

            // 初始化文件监听
            let handle = app.handle().clone();
            watcher::get_watch_manager().refresh_all(&handle);
            // 清理旧版本遗留的 <working_dir>/.javaboot 目录（后台执行，不阻塞启动）
            tauri::async_runtime::spawn_blocking(|| {
                process::get_manager().cleanup_legacy_javaboot_dirs();
            });

            // 后台预热：为历史服务回填 main_class（旧版本添加的服务可能为空，避免启动阶段现扫）
            // 把 7 秒消耗移到 app 启动后的后台，用户手动启动服务时已 DB 命中。
            // 直接复用 process::build::detect_main_class，避免逻辑重复。
            tauri::async_runtime::spawn_blocking(|| {
                let services = match db::list_services() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                for s in services {
                    if s.main_class.as_deref().map(|m| !m.trim().is_empty()).unwrap_or(false) {
                        continue;
                    }
                    let dir = std::path::PathBuf::from(&s.working_dir);
                    // detect_main_class 内部会回写 DB，忽略错误（服务可能已删除等）
                    let _ = process::build::detect_main_class(&s, &dir);
                }
            });

            // 启动 CPU/内存占用 + 端口定时刷新（集中执行，避免每服务独立轮询）
            // 间隔由 AppConfig.port_refresh_interval_secs 控制（默认 2s）
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    let interval = db::load_config()
                        .map(|c| c.port_refresh_interval_secs)
                        .unwrap_or(2)
                        .max(1);
                    tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                    let mgr = process::get_manager();
                    mgr.refresh_resource_usage(&handle);
                    mgr.refresh_ports(&handle);
                }
            });

            // 系统托盘：主界面 / 停止全部 / 退出；配合 close_to_tray 实现关窗驻留
            #[cfg(desktop)]
            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::{
                    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
                };

                let open_i =
                    MenuItem::with_id(app, "tray_open", "打开主界面", true, None::<&str>)?;
                let stop_i = MenuItem::with_id(
                    app,
                    "tray_stop_all",
                    "停止全部服务",
                    true,
                    None::<&str>,
                )?;
                let quit_i =
                    MenuItem::with_id(app, "tray_quit", "退出 JavaBoot", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&open_i, &stop_i, &quit_i])?;

                let _tray = TrayIconBuilder::with_id("javaboot-tray")
                    .icon(app.default_window_icon().cloned().ok_or_else(|| {
                        crate::error::AppError::Other("应用图标缺失，无法创建托盘".into())
                    })?)
                    .tooltip("JavaBoot Launcher")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "tray_open" => show_main_window(app),
                        "tray_stop_all" => {
                            let app_c = app.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) =
                                    process::get_manager().stop_all(app_c.clone()).await
                                {
                                    log::warn!("托盘停止全部服务失败: {}", e);
                                }
                            });
                        }
                        "tray_quit" => {
                            watcher::get_watch_manager().unwatch_all();
                            request_exit(app);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        // 左键单击：显示/聚焦主窗口（Windows 习惯）
                        if matches!(
                            event,
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            }
                        ) {
                            show_main_window(tray.app_handle());
                        }
                    })
                    .build(app)?;
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // project
            commands::list_projects,
            commands::list_services,
            commands::scan_project,
            commands::add_project,
            commands::rescan_project,
            commands::delete_project,
            commands::update_project_env,
            // service
            commands::add_service,
            commands::update_service,
            commands::delete_service,
            commands::toggle_auto_restart,
            // process
            commands::start_service,
            commands::stop_service,
            commands::restart_service,
            commands::compile_and_start,
            commands::recompile_and_start,
            commands::clean_service,
            commands::package_service,
            commands::package_project_services,
            commands::stop_all,
            commands::start_service_with_dependencies,
            commands::start_services_batch,
            commands::get_service_dependencies,
            commands::set_service_dependencies,
            commands::get_runtime,
            commands::get_all_runtimes,
            commands::refresh_port_conflicts,
            // util（文件系统）
            commands::reveal_path_in_file_manager,
            // config
            commands::get_config,
            commands::save_config,
            // 运行数据（软件自身数据目录）
            commands::get_run_data_usage,
            commands::clear_run_data,
            // util
            commands::open_in_browser,
            commands::detect_jdks,
            commands::detect_mavens,
            // 端口工具
            commands::list_listening_ports,
            commands::kill_process_by_pid,
            // 诊断包
            commands::collect_diagnostics,
            commands::export_diagnostics,
            // JVM 诊断
            commands::run_jvm_diagnostic,
            // 配置导入/导出
            commands::export_config,
            commands::import_config,
            // 开机自启（注册表）
            commands::get_autostart,
            commands::set_autostart,
            // 瀑布图
            commands::get_startup_waterfall,
            // daemon (IPC 代理)
            commands::daemon_connected,
            commands::daemon_hello,
            commands::daemon_reconcile,
            commands::daemon_ensure_started,
            commands::daemon_spawn,
            commands::daemon_stop,
            commands::daemon_logtail,
            commands::daemon_recovery_list,
            commands::daemon_recovery_takeover,
            commands::daemon_recovery_restart,
            commands::daemon_recovery_ignore,
            commands::daemon_scan_start,
            commands::daemon_scan_cancel,
            // update
            update::download_update,
            update::install_update,
            update::cancel_update,
        ])
        .run(tauri::generate_context!());

    // 不用 expect：事件循环异常退出时至少留下日志，并让上层有机会做清理，
    // 而不是以 panic 形式直接崩溃（绕过 stop_all / Job Object 收尾）。
    if let Err(e) = run_result {
        log::error!("Tauri 应用运行异常退出: {e}");
    }
}


#[cfg(test)]
mod log_rotation_tests {
    use super::*;

    #[test]
    fn rotate_without_logging_does_not_deadlock() {
        let dir = std::env::temp_dir().join(format!(
            "javaboot-rot-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("javaboot.log");
        std::fs::write(&path, b"old-content").unwrap();
        let mut w = RotatingLogWriter::new(path.clone());
        w.written = LOG_MAX_BYTES;
        // 若 rotate 内再次调用 log::info! 并持有外部 logger 锁会死锁；
        // 这里验证 rotate 本身能在无 logger 环境下正常完成并写入新文件。
        w.rotate().unwrap();
        assert!(dir.join("javaboot.log.1").exists());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("已轮转"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
