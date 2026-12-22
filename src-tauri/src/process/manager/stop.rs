//! ProcessManager 停止流程（自原 manager.rs 拆分）：
//! 单服务停止、重启、批量停止与 PID 退出等待。
//! 本文件方法均为 `impl ProcessManager` 的延续块，锁顺序等约定见 `manager` 模块文档。

use super::*;

impl ProcessManager {
    // ================================================================
    // stop / restart / stop_all
    // ================================================================

    /// 等待指定 PID 的进程真正退出（轮询 sysinfo），带超时。
    ///
    /// `stop()` 发出 kill 后立即返回，但进程（尤其 JVM 带 shutdown hook）实际退出
    /// 可能需要 1~2 秒。后续操作（`mvn clean` 删 target、重启绑定端口）若不等待，
    /// 会撞上文件锁 / 端口占用。返回 true 表示进程已退出，false 表示超时仍存活。
    async fn wait_for_pid_exit(pid: u32, timeout: std::time::Duration) -> bool {
        if pid == 0 {
            return true;
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let alive = {
                let mut sys = SYS.lock();
                sys.refresh_processes(
                    sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
                    false,
                );
                sys.process(sysinfo::Pid::from_u32(pid)).is_some()
            };
            if !alive {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            // 【优化】轮询间隔从 100ms 提升到 250ms，减少全局 SYS 锁争用
            tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_MS)).await;
        }
    }

    pub async fn stop(&self, app: AppHandle, service_id: &str) -> AppResult<()> {
        // 推进停止纪元：正在运行的依赖链 / 批量启动会因此中止
        self.stop_epoch.fetch_add(1, Ordering::SeqCst);
        // P4：daemon 托管的服务，停止交给 daemon（进程/管道/退出由 daemon 承担）
        if crate::process::delegate::daemon_online(&app) && crate::process::delegate::is_managed(service_id) {
            Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 停止（daemon 托管）...");
            self.handles.lock().remove(service_id);
            self.set_status(&app, service_id, ServiceStatus::Stopping);
            // 带超时：daemon 停止最坏约 20s（8s 等退出 + 12s 端口释放探测）。
            // 超过上限或失败则回退本地强杀 PID，避免 UI 无限等待。
            let stopped = match tokio::time::timeout(
                std::time::Duration::from_secs(STOP_DELEGATE_TIMEOUT_SECS),
                crate::process::delegate::stop_service(&app, service_id),
            )
            .await
            {
                Ok(Ok(_)) => true,
                Ok(Err(e)) => {
                    log::warn!("daemon 停止 {service_id} 失败: {e}，回退本地强杀");
                    false
                }
                Err(_) => {
                    log::warn!("daemon 停止 {service_id} 超时，回退本地强杀");
                    false
                }
            };
            if !stopped {
                if let Some(pid) = self.get_runtime(service_id).pid {
                    kill_process_tree_by_pid(pid);
                    let _ = Self::wait_for_pid_exit(
                        pid,
                        std::time::Duration::from_secs(STOP_WAIT_PID_SECS),
                    ).await;
                }
            }
            self.set_status(&app, service_id, ServiceStatus::Stopped);
            let _ = db::clear_run_pid(service_id);
            crate::process::delegate::clear(service_id);
            Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 服务已停止");
            return Ok(());
        }

        Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 正在停止服务...");
        let handle = {
            let mut handles = self.handles.lock();
            handles.remove(service_id)
        };
        if let Some(h) = handle {
            h.kill_token.store(true, Ordering::Relaxed);
            self.set_status(&app, service_id, ServiceStatus::Stopping);
            if let Some(cpid) = h.compile_pid.lock().take() {
                kill_process_tree_by_pid(cpid);
            }
            // handle.pid 可能为 0（如 daemon 断连后遗留的 placeholder），回退取 runtime.pid
            let mut run_pid = h.pid;
            if run_pid == 0 {
                run_pid = self.get_runtime(service_id).pid.unwrap_or(0);
            }
            if let Some(job) = h.job {
                job.lock().kill();
            } else if run_pid > 0 {
                kill_process_tree_by_pid(run_pid);
            }
            // 等待 Java 进程真正退出：JVM shutdown hook 可能需要 1~2 秒，
            // 不等待会导致后续 restart/recompile 撞上端口占用 / class 文件锁
            if run_pid > 0 {
                if !Self::wait_for_pid_exit(run_pid, std::time::Duration::from_secs(STOP_WAIT_PID_SECS)).await {
                    log::warn!("stop: 等待 PID {} 退出超时，继续后续操作", run_pid);
                }
            }
            let _ = db::clear_run_pid(service_id); // clear: 失败影响小，restore 有 java 进程名校验兜底
            self.set_status(&app, service_id, ServiceStatus::Stopped);
            Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 服务已停止");
        } else {
            let pid = self.get_runtime(service_id).pid;
            if let Some(pid) = pid {
                self.set_status(&app, service_id, ServiceStatus::Stopping);
                kill_process_tree_by_pid(pid);
                if !Self::wait_for_pid_exit(pid, std::time::Duration::from_secs(STOP_WAIT_PID_SECS)).await {
                    log::warn!("stop: 等待 PID {} 退出超时，继续后续操作", pid);
                }
                let _ = db::clear_run_pid(service_id); // clear: 失败影响小，restore 有 java 进程名校验兜底
                self.set_status(&app, service_id, ServiceStatus::Stopped);
                Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 服务已停止");
            } else {
                self.set_status(&app, service_id, ServiceStatus::Stopped);
                Self::emit_log(&app, service_id, LogSource::Mvn, "[javaboot] 服务未在运行");
            }
        }
        Ok(())
    }

    pub async fn restart(&self, app: AppHandle, service: Service) -> AppResult<()> {
        // runtime.ports 已由后端过滤噪声端口，这里直接使用。
        // 等待业务端口被 OS 回收（TIME_WAIT 等），避免新进程 bind 失败。
        let old_ports: Vec<u16> = self.get_runtime(&service.id).ports.clone();
        self.stop(app.clone(), &service.id).await?;
        // stop() 已等待进程真正退出；这里额外等待业务端口被 OS 回收（TIME_WAIT 等）。
        // old_ports 为空（未解析到业务端口，如启动失败即重启）时无需等待端口，
        // 进程已退出即可启动；否则轮询确认端口释放，避免新进程 bind 失败。
        if !old_ports.is_empty() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(KILL_WAIT_SECS);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_FAST_MS)).await;
                let listening = crate::port::all_listening_ports().unwrap_or_default();
                let listening_ports: std::collections::HashSet<u16> =
                    listening.into_iter().map(|(p, _)| p).collect();
                if !old_ports.iter().any(|p| listening_ports.contains(p)) {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    log::warn!("重启：等待端口释放超时，继续启动");
                    break;
                }
            }
        }
        self.start(app, service).await
    }

    /// 停止所有运行中的服务（真正并行：每个 stop 独立 spawn 到 tokio runtime）
    pub async fn stop_all(&self, app: AppHandle) -> AppResult<()> {
        self.stop_epoch.fetch_add(1, Ordering::SeqCst);
        let ids: Vec<String> = self.handles.lock().keys().cloned().collect();
        let count = ids.len();
        if count == 0 {
            return Ok(());
        }
        // 推送到每个相关服务面板，让用户在每个 tab 都能看到停止原因
        let msg = format!("[javaboot] 正在停止全部 {} 个服务...", count);
        for id in &ids {
            Self::emit_log_static(&app, id, "[javaboot]", &msg);
        }
        // 用 JoinSet 真正并行 spawn，每个 stop 在独立的 tokio task 上执行，
        // 避免 join_all 在单 task 内并发 await 导致异步操作（emit 等）串行化。
        let mut set = tokio::task::JoinSet::new();
        for id in ids {
            let app = app.clone();
            set.spawn(async move { get_manager().stop(app, &id).await });
        }
        while let Some(res) = set.join_next().await {
            match res {
                Err(join_err) => log::warn!("stop_all task panicked: {}", join_err),
                Ok(Err(app_err)) => log::warn!("stop_all: {}", app_err),
                Ok(Ok(())) => {}
            }
        }
        Ok(())
    }
}
