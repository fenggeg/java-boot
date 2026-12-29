//! ProcessManager 启动流程（自原 manager.rs 拆分）：
//! placeholder 准备、java 参数构建、进程 spawn 与监控、日志 pipe、
//! 带依赖启动与批量启动。本文件方法均为 `impl ProcessManager` 的延续块，
//! 锁顺序等约定见 `manager` 模块文档。

use super::*;

impl ProcessManager {
    // ================================================================
    // start：核心启动流程（三档策略 + classpath 缓存 + dev_mode）
    // ================================================================

    /// 清理残留 handle 并创建 placeholder，返回 (kill_token, compile_pid)。
    ///
    /// 三种情况：
    ///   (a) pid > 0 且 sysinfo 查得到       → 真运行中，拒绝（返回 Err）
    ///   (b) pid > 0 但进程已死（僵尸）     → 静默清理后继续
    ///   (c) pid == 0（placeholder）：
    ///         - kill_token 已 signal / 超时 / runtime 已失败 → 清理
    ///         - 否则看作并发启动中 → 拒绝（返回 Err）
    fn prepare_start_placeholder(&self, service: &Service) -> Result<(Arc<AtomicBool>, CompilePidSlot), AppError> {
        let (kill_token, compile_pid) = {
            let mut handles = self.handles.lock();
            if let Some(existing) = handles.get(&service.id) {
                let existing_pid = existing.pid;
                let existing_kill_token = existing.kill_token.clone();
                let existing_created_at = existing.created_at;

                if existing_pid > 0 {
                    // 释放 handles 锁后再获取 SYS 锁，遵守锁顺序 SYS→handles
                    drop(handles);
                    let alive = {
                        let pid = sysinfo::Pid::from_u32(existing_pid);
                        let mut sys = SYS.lock();
                        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), false);
                        sys.process(pid).is_some()
                    };
                    let mut handles = self.handles.lock();
                    if let Some(h) = handles.get(&service.id) {
                        if h.pid == existing_pid {
                            if alive {
                                let rt_status = self.runtimes.lock()
                                    .get(&service.id)
                                    .map(|r| r.status);
                                if matches!(rt_status, Some(ServiceStatus::Error) | Some(ServiceStatus::Stopped)) {
                                    log::warn!(
                                        "PID {} sysinfo 显示存活但 runtime 状态为 {:?}，清理残留后允许重启：{}",
                                        existing_pid, rt_status, service.id
                                    );
                                    h.kill_token.store(true, Ordering::Relaxed);
                                    handles.remove(&service.id);
                                    let _ = db::clear_run_pid(&service.id);
                                } else {
                                    return Err(AppError::ServiceRunning(service.id.clone()));
                                }
                            } else {
                                log::info!(
                                    "堆叠残留 handle(PID {}, elapsed {:?})，已自动清理：{}",
                                    h.pid,
                                    h.created_at.elapsed(),
                                    service.id
                                );
                                h.kill_token.store(true, Ordering::Relaxed);
                                handles.remove(&service.id);
                                let _ = db::clear_run_pid(&service.id);
                            }
                        }
                    }
                    let placeholder = ProcessHandle::placeholder();
                    let kt = placeholder.kill_token.clone();
                    let cp = placeholder.compile_pid.clone();
                    handles.insert(service.id.clone(), placeholder);
                    (kt, cp)
                } else {
                    // placeholder（pid==0）：不需要 SYS 锁，直接在 handles 锁内判断
                    let signaled = existing_kill_token.load(Ordering::Relaxed);
                    let stale = existing_created_at.elapsed() > std::time::Duration::from_secs(STALE_PLACEHOLDER_SECS);
                    let rt_status = self.runtimes.lock()
                        .get(&service.id)
                        .map(|r| r.status);
                    let failed = matches!(rt_status, Some(ServiceStatus::Error) | Some(ServiceStatus::Stopped));
                    let alive = !(signaled || stale || failed);
                    if alive {
                        return Err(AppError::ServiceRunning(service.id.clone()));
                    }
                    log::info!(
                        "堆叠残留 handle(PID {}, elapsed {:?})，已自动清理：{}",
                        existing.pid,
                        existing.created_at.elapsed(),
                        service.id
                    );
                    existing.kill_token.store(true, Ordering::Relaxed);
                    handles.remove(&service.id);
                    let _ = db::clear_run_pid(&service.id);
                    let placeholder = ProcessHandle::placeholder();
                    let kt = placeholder.kill_token.clone();
                    let cp = placeholder.compile_pid.clone();
                    handles.insert(service.id.clone(), placeholder);
                    (kt, cp)
                }
            } else {
                let placeholder = ProcessHandle::placeholder();
                let kt = placeholder.kill_token.clone();
                let cp = placeholder.compile_pid.clone();
                handles.insert(service.id.clone(), placeholder);
                (kt, cp)
            }
        };
        Ok((kill_token, compile_pid))
    }

    /// 构造 Java 启动参数列表（dev_mode JVM 优化、profiles、maven_opts、覆盖属性）。
    ///
    /// 返回 `(args, classpath_placeholder)` — args 中已包含 `-cp <classpath>` 和主类。
    fn build_java_args(
        &self,
        app: &AppHandle,
        service: &Service,
        classpath: &str,
        main_class: &str,
    ) -> Vec<String> {
        let mut args: Vec<String> = vec!["-Dfile.encoding=UTF-8".to_string()];
        if service.dev_mode {
            args.extend([
                "-XX:TieredStopAtLevel=1".into(),
                "-XX:+AlwaysPreTouch".into(),
                "-Dspring.jmx.enabled=false".into(),
                "-Dspring.output.ansi.enabled=never".into(),
                "-Dspring.devtools.restart.enabled=false".into(),
            ]);
            // 可选：Bean 懒加载，显著缩短 Spring 上下文启动（设置里开启）
            if db::load_config()
                .map(|c| c.dev_lazy_init)
                .unwrap_or(false)
            {
                args.push("-Dspring.main.lazy-initialization=true".into());
                Self::emit_log(
                    &app,
                    &service.id,
                    LogSource::Mvn,
                    "[javaboot] 已启用 Spring 懒加载 (lazy-initialization)",
                );
            }
        }
        if let Some(pf) = &service.profiles {
            if !pf.trim().is_empty() {
                args.push(format!("-Dspring.profiles.active={}", pf.trim()));
            }
        }
        if let Some(mo) = &service.maven_opts {
            for a in split_args(mo) {
                if a.starts_with("-D") || a.starts_with("-X") {
                    args.push(a);
                }
            }
        }
        // 配置覆盖属性：JSON → -Dkey=value，放在 maven_opts 的 -D 之后，
        // 确保用户在 UI 里配置的覆盖值优先级最高（Spring Boot 系统属性优先于 application.yml）
        let (overrides, parse_err) = parse_override_properties(&service.override_properties);
        if let Some(err_msg) = parse_err {
            Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] 警告: {}", err_msg),
            );
        }
        if !overrides.is_empty() {
            for (k, v) in &overrides {
                args.push(format!("-D{}={}", k, v));
            }
            Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] 注入 {} 个覆盖属性", overrides.len()),
            );
        }
        args.push("-cp".into());
        args.push(classpath.to_string());
        args.push(main_class.to_string());
        if let Some(mo) = &service.maven_opts {
            for a in split_args(mo) {
                if !a.starts_with("-D") && !a.starts_with("-X") {
                    args.push(a);
                }
            }
        }
        args
    }

    /// Spawn java 子进程，绑定 Job Object，启动日志读取和 reaper。
    ///
    /// 包含 spawn 后的竞态修复（kill_token 检查）、Job Object 绑定、
    /// 日志 pipe 和进程退出 reaper。
    async fn spawn_and_monitor(
        &self,
        app: &AppHandle,
        service: &Service,
        mut cmd: Command,
        kill_token: Arc<AtomicBool>,
        working_dir: &Path,
        daemon_launch: Option<crate::process::delegate::Launch>,
        redacted_argv: &[String],
    ) -> AppResult<()> {
        // daemon 就绪门控：确保 daemon 已握手后再决定托管归属，避免「daemon 尚未
        // 就绪时启动服务」被静默回退到本地路径，导致同一批服务托管归属不一致。
        let daemon_ready = if daemon_launch.is_some() {
            if crate::process::delegate::daemon_online(app) {
                true
            } else {
                // 未就绪：尝试拉起 daemon 并等待握手（有上限，超时才降级本地）
                let state = app.state::<Arc<crate::ipc::IpcState>>();
                state.inner().ensure_daemon_ready(std::time::Duration::from_secs(5)).await
            }
        } else {
            false // 无 daemon_launch（超长命令行等）本身就不走 daemon
        };

        let has_daemon_launch = daemon_launch.is_some();
        // P4：daemon 就绪且可委托时，把 java 进程整体交给 daemon 托管
        // （spawn / 管道消费 / 退出 / 就绪 / 指标均由 daemon 承担）
        if let Some(l) = daemon_launch {
            if daemon_ready {
                Self::emit_log(&app, &service.id, LogSource::Mvn, "[javaboot] 启动（daemon 托管）...");
                let (run_id, pid) = crate::process::delegate::spawn_service(
                    app, &service.id, &l.module_name, &l.project_id,
                    l.argv, l.env_vars, l.working_dir, l.startup_port,
                )
                .await
                .map_err(|e| {
                    self.handles.lock().remove(&service.id);
                    self.set_status(app, &service.id, ServiceStatus::Stopped);
                    AppError::Process(format!("daemon 启动失败: {}", e))
                })?;
                if pid > 0 {
                    self.set_pid(app, &service.id, pid);
                    // actuator /actuator/health 就绪兜底探测（日志解析不到 Started 行时）
                    crate::process::actuator::spawn_probe(app.clone(), service.id.clone(), pid);
                }
                // 启动后补对账：注册瞬间被丢弃的 `proc.status running` / metrics
                // 事件（事件先于 bridge 映射到达时被 normalize_event 丢弃）会导致
                // 服务一直停在 "starting"。这里注册完成后立即向 daemon 拉一次该 run
                // 的当前状态，把错过的 Running 推进补回来（幂等，仍在 Starting 则无副作用）。
                crate::process::delegate::reconcile_after_spawn(app, &service.id, run_id).await;
                // 状态转 Running/Error 由 daemon proc.status 事件归一驱动
                return Ok(());
            }
        }
        // 走到这里是本地托管：要么无 daemon_launch（超长命令行不走 daemon），
        // 要么 daemon 未就绪降级。显式提示便于排查托管归属不一致问题。
        if has_daemon_launch && !daemon_ready {
            Self::emit_log(
                &app, &service.id, LogSource::Mvn,
                "[javaboot] daemon 未就绪，服务以本地模式运行（重启后可能需手动恢复）",
            );
        }
        Self::emit_log(&app, &service.id, LogSource::Mvn, "[javaboot] 启动 java 子进程...");
        let mut child = cmd.spawn().map_err(|e| {
            let msg = format!("启动失败: {}", e);
            Self::emit_log(&app, &service.id, LogSource::Mvn, &format!("[javaboot] {}", msg));
            self.handles.lock().remove(&service.id);
            self.set_status(&app, &service.id, ServiceStatus::Stopped);
            AppError::Process(format!(
                "{}\n请检查该服务配置的 JDK 路径和 Maven 是否可用。\n（若 classpath 过长，已自动切换 @argfile (JDK≥9) 或 CLASSPATH 环境变量 (JDK<9)；若仍失败请检查日志中的启动命令）",
                msg
            ))
        })?;
        let pid = child.id().unwrap_or(0);

        // 竞态修复：spawn 成功后立即将 PID 写入 handle
        if pid > 0 {
            let mut handles = self.handles.lock();
            if let Some(h) = handles.get_mut(&service.id) {
                h.pid = pid;
            }
            if kill_token.load(Ordering::Relaxed) {
                drop(handles);
                kill_process_tree_by_pid(pid);
                let _ = db::clear_run_pid(&service.id);
                self.set_status(&app, &service.id, ServiceStatus::Stopped);
                return Err(AppError::Other("启动已被停止中断".to_string()));
            }
        }

        let job = JobObject::new().map_err(|e| {
            kill_token.store(true, Ordering::Relaxed);
            kill_process_tree_by_pid(pid);
            self.handles.lock().remove(&service.id);
            self.set_status(&app, &service.id, ServiceStatus::Stopped);
            let _ = db::clear_run_pid(&service.id);
            AppError::Process(format!("Job Object 创建失败: {}", e))
        })?;
        // 本地托管也写运行期产物（日志镜像 + spec 快照）：此前仅 daemon 托管写，
        // 本地模式（@argfile 超长命令行等）不写任何文件，导致「软件生成数据」恒为空。
        // 目录布局与 daemon 同源（jb_core::run_paths），统一统计/清除/保留期回收。
        let mirror = crate::process::mirror::open(&working_dir.to_string_lossy(), &service.name);
        crate::process::mirror::write_spec(&working_dir.to_string_lossy(), service, pid, redacted_argv);
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::HANDLE;
            if let Some(h) = child.raw_handle() {
                if let Err(e) = job.assign(HANDLE(h)) {
                    log::warn!("Job assign 失败 (pid={}): {}，stop 将兜底用 kill_process_tree_by_pid", pid, e);
                    self.set_pid(&app, &service.id, pid);
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();
                    Self::spawn_log_reader(app.clone(), service.id.clone(), stdout, stderr, mirror.clone());
                    let app_c = app.clone();
                    let sid_c = service.id.clone();
                    let pid_c = pid;
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                        log::info!("进程 {} ({}): assign 失败后的 reaper 回收退出", sid_c, pid_c);
                        let mgr = get_manager();
                        mgr.handles.lock().remove(&sid_c);
                        let _ = db::clear_run_pid(&sid_c);
                        mgr.set_status(&app_c, &sid_c, ServiceStatus::Stopped);
                    });
                    return Ok(());
                }
            }
        }
        let job_arc = Arc::new(PMutex::new(job));
        {
            let mut handles = self.handles.lock();
            if let Some(h) = handles.get_mut(&service.id) {
                h.pid = pid;
                h.job = Some(job_arc.clone());
            }
        }
        self.set_pid(&app, &service.id, pid);
        // actuator /actuator/health 就绪兜底探测（日志解析不到 Started 行时）
        crate::process::actuator::spawn_probe(app.clone(), service.id.clone(), pid);

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Self::spawn_log_reader(app.clone(), service.id.clone(), stdout, stderr, mirror);

        let app3 = app.clone();
        let sid3 = service.id.clone();
        let kill_token2 = kill_token.clone();
        let working_dir3 = working_dir.to_path_buf();
        tokio::spawn(async move {
            let status = child.wait().await;
            let killed = kill_token2.load(Ordering::Relaxed);
            if !killed {
                match status {
                    Ok(s) => {
                        Self::emit_log(
                            &app3, &sid3, LogSource::App,
                            &format!("[javaboot] 进程退出，退出码: {:?}", s.code()),
                        );
                        if !s.success() {
                            tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_SLOW_MS)).await;
                            let argfile_path = working_dir3
                                .join("target").join(".javaboot-args.txt");
                            if argfile_path.exists() {
                                Self::emit_log(
                                    &app3, &sid3, LogSource::Mvn,
                                    &format!("[javaboot] argfile 路径: {}", argfile_path.display()),
                                );
                                if let Ok(content) = std::fs::read_to_string(&argfile_path) {
                                    let lines: Vec<&str> = content.lines().collect();
                                    Self::emit_log(
                                        &app3, &sid3, LogSource::Mvn,
                                        &format!("[javaboot] argfile 共 {} 行，前 5 行:", lines.len()),
                                    );
                                    for (i, l) in lines.iter().take(5).enumerate() {
                                        let preview = if l.len() > 200 { format!("{}...(共{}字符)", &l[..200], l.len()) } else { l.to_string() };
                                        Self::emit_log(&app3, &sid3, LogSource::Mvn, &format!("  [{}] {}", i, preview));
                                    }
                                }
                            }
                            Self::emit_log(
                                &app3, &sid3, LogSource::Mvn,
                                "[javaboot] 启动失败。可能原因：classpath 缓存过期、argfile 编码/路径问题、主类不存在或端口被占用。可尝试「重新编译并启动」刷新 classpath。",
                            );
                            get_manager().set_status(&app3, &sid3, ServiceStatus::Error);
                        } else {
                            get_manager().set_status(&app3, &sid3, ServiceStatus::Stopped);
                        }
                    }
                    Err(e) => {
                        Self::emit_log(
                            &app3, &sid3, LogSource::App,
                            &format!("[javaboot] 进程等待错误: {}", e),
                        );
                        get_manager().set_status(&app3, &sid3, ServiceStatus::Error);
                    }
                }
            } else {
                get_manager().set_status(&app3, &sid3, ServiceStatus::Stopped);
            }
            get_manager().handles.lock().remove(&sid3);
            let _ = db::clear_run_pid(&sid3);
        });

        Ok(())
    }

    pub async fn start(&self, app: AppHandle, service: Service) -> AppResult<()> {
        let (kill_token, compile_pid) = self.prepare_start_placeholder(&service)?;

        // 瀑布图：本次启动的阶段计时从零开始
        crate::process::waterfall::begin(&service.id);

        self.set_status(&app, &service.id, ServiceStatus::Starting);

        macro_rules! check_cancel {
            () => {
                if kill_token.load(Ordering::Relaxed) {
                    self.handles.lock().remove(&service.id);
                    self.set_status(&app, &service.id, ServiceStatus::Stopped);
                    Self::emit_log(&app, &service.id, LogSource::Mvn, "[javaboot] 启动已取消");
                    return Ok(());
                }
            };
        }
        macro_rules! try_cleanup {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => {
                        self.handles.lock().remove(&service.id);
                        self.set_status(&app, &service.id, ServiceStatus::Stopped);
                        return Err(e.into());
                    }
                }
            };
        }

        // 【P1-1】环境解析 / maven 命令定位 / 预检集中到 spawn_blocking：
        // 这些是 fs + DB + PATH 扫描的阻塞操作，直接跑在 async 线程上会
        // 卡住其他服务的并发启动（多服务批量启动时尤其明显）。
        let service_for_env = service.clone();
        let env_res = tokio::task::spawn_blocking(move || {
                let working_dir =
                    strip_verbatim_prefix(&PathBuf::from(&service_for_env.working_dir));
                let env_cfg = resolve_env_config(&service_for_env)?;
                let (program, base_args) = resolve_maven_cmd(&working_dir, &env_cfg);
                preflight_check(&env_cfg, &working_dir, &program)?;
                let resolution = resolve_java_home_ex(&env_cfg);
                AppResult::Ok((working_dir, env_cfg, program, base_args, resolution))
            })
            .await
            .map_err(|e| AppError::Process(format!("环境解析任务失败: {}", e)))
            // 展平双层 Result（join 失败 / 业务失败统一走 try_cleanup 清理）
            .and_then(|inner| inner);
        let (working_dir, env_cfg, program, base_args, jdk_resolution) = try_cleanup!(env_res);
        let java_home = jdk_resolution.home;
        // JDK 修复 / 回退说明推送到服务日志：让用户看见 JDK 为何与配置不同，
        // 避免「配置了 17 却用系统默认 25 编译失败」这类问题被静默掩盖
        if let Some(note) = &jdk_resolution.note {
            Self::emit_log(&app, &service.id, LogSource::Mvn, &format!("[javaboot] {}", note));
        }
        // 修复后的稳定路径回写项目配置（scoop current 随升级自动跟随，长期有效）
        if let (Some(fixed), Some(pid)) = (&jdk_resolution.repaired, &service.project_id) {
            match db::update_project_env(pid, Some(Some(fixed.as_str())), None, None, None) {
                Ok(()) => Self::emit_log(
                    &app, &service.id, LogSource::Mvn,
                    &format!("[javaboot] 项目 JDK 配置已自动更新为: {}", fixed),
                ),
                Err(e) => log::warn!("回写 JDK 修复配置失败 (项目 {}): {}", pid, e),
            }
        }
        crate::process::waterfall::mark(&service.id, "env");

        // 输出实际生效的 JAVA_HOME，便于排查 "JAVA_HOME is not defined correctly" 类问题
        match &java_home {
            Some(jh) => Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] JAVA_HOME: {}", jh),
            ),
            None => Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                "[javaboot] 警告: 未找到有效的 JAVA_HOME（项目配置与系统环境变量均无效）",
            ),
        }

        // 【P1-1 + 5.5】缓存校验 + 策略决策（fs 读 + 目录扫描）同样放后台线程
        let (cache, cache_key, cache_valid, strategy) =
            tokio::task::spawn_blocking({
                let working_dir = working_dir.clone();
                let env_cfg = env_cfg.clone();
                move || {
                    let cache = ClasspathCache::for_module(&working_dir);
                    let cache_key = ClasspathCache::compute_key(&working_dir, &env_cfg);
                    let cache_valid = cache.is_valid(&cache_key);
                    let strategy = decide_build_strategy(&working_dir, &env_cfg, cache_valid);
                    (cache, cache_key, cache_valid, strategy)
                }
            })
            .await
            .map_err(|e| AppError::Process(format!("构建策略决策任务失败: {}", e)))?;
        crate::process::waterfall::mark(&service.id, "strategy");

        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            &format!(
                "[javaboot] 构建策略: {:?}（classpath cache: {}）",
                strategy,
                if cache_valid { "hit" } else { "miss" }
            ),
        );

        // 冷启动优化：编译与 classpath 解析合并为单次 Maven JVM，
        // 省掉第二次 JVM 启动 + 依赖图重复解析（约 1.5~3.5s）；失败降级两段式
        let mut merged_cp: Option<String> = None;
        if strategy != BuildStrategy::Skip {
            if cache_valid {
                try_cleanup!(
                    self.run_maven_build(
                        &app, &service, &env_cfg, &working_dir, &program, &base_args,
                        &compile_pid, &kill_token, strategy, false,
                    ).await
                );
            } else {
                match self
                    .build_and_resolve_classpath(
                        &app, &service, &env_cfg, &working_dir, &program, &base_args,
                        &compile_pid, &kill_token, &strategy, &cache, &cache_key,
                    )
                    .await
                {
                    Ok(cp) => merged_cp = Some(cp),
                    Err(e) => {
                        Self::emit_log(
                            &app,
                            &service.id,
                            LogSource::Mvn,
                            &format!(
                                "[javaboot] 合并编译+classpath 失败({})，降级为两段式...",
                                e
                            ),
                        );
                        try_cleanup!(
                            self.run_maven_build(
                                &app, &service, &env_cfg, &working_dir, &program, &base_args,
                                &compile_pid, &kill_token, strategy, false,
                            ).await
                        );
                    }
                }
            }
        }
        crate::process::waterfall::mark(&service.id, "build");
        check_cancel!();

        // 编译已就绪：记录模块干净标记，后续启动可跳过全树 mtime 扫描
        crate::watcher::get_watch_manager()
            .mark_module_clean(&working_dir.to_string_lossy());

        // 【P1-1】classpath 组装 / 缓存加载均在后台线程执行（fs 读 + 模块目录扫描）
        let assemble = |wd: &Path, cfg: &EnvConfig, cp: &str| {
            let wd = wd.to_path_buf();
            let cfg = cfg.clone();
            let cp = cp.to_string();
            async move {
                tokio::task::spawn_blocking(move || Self::assemble_classpath(&wd, &cfg, &cp))
                    .await
                    .map_err(|e| AppError::Process(format!("classpath 组装任务失败: {}", e)))
            }
        };

        let classpath: String = if let Some(cp) = merged_cp {
            try_cleanup!(assemble(&working_dir, &env_cfg, &cp).await)
        } else if cache_valid {
            let cached = try_cleanup!(
                tokio::task::spawn_blocking({
                    let cache = cache.clone();
                    move || cache.load()
                })
                .await
                .map_err(|e| AppError::Process(format!("classpath 缓存加载任务失败: {}", e)))
            );
            match cached {
                Some(cp) => {
                    let jars = cp.split(CP_SEP).filter(|s| !s.is_empty()).count();
                    Self::emit_log(
                        &app,
                        &service.id,
                        LogSource::Mvn,
                        &format!("[javaboot] classpath 缓存已加载 ({} 个依赖)", jars),
                    );
                    try_cleanup!(assemble(&working_dir, &env_cfg, &cp).await)
                }
                None => {
                    let cp = try_cleanup!(
                        self.resolve_classpath_via_mvn(
                            &app, &service, &env_cfg, &working_dir, &program, &base_args,
                            &compile_pid, &kill_token, &cache, &cache_key,
                        ).await
                    );
                    try_cleanup!(assemble(&working_dir, &env_cfg, &cp).await)
                }
            }
        } else {
            let cp = try_cleanup!(
                self.resolve_classpath_via_mvn(
                    &app, &service, &env_cfg, &working_dir, &program, &base_args,
                    &compile_pid, &kill_token, &cache, &cache_key,
                ).await
            );
            try_cleanup!(assemble(&working_dir, &env_cfg, &cp).await)
        };
        crate::process::waterfall::mark(&service.id, "classpath");
        check_cancel!();

        Self::emit_log(&app, &service.id, LogSource::Mvn, "[javaboot] 探测主类...");
        // 【P1-1】主类探测是 fs 全扫 + DB 回写，放后台线程
        let main_res = tokio::task::spawn_blocking({
                let service = service.clone();
                let working_dir = working_dir.clone();
                move || detect_main_class(&service, &working_dir)
            })
            .await
            .map_err(|e| AppError::Process(format!("主类探测任务失败: {}", e)))
            .and_then(|inner| inner);
        let main_class = try_cleanup!(main_res);
        crate::process::waterfall::mark(&service.id, "main_class");

        let java_bin = java_home
            .as_ref()
            .map(|jh| format!("{}\\bin\\java.exe", jh))
            .unwrap_or_else(|| "java".to_string());

        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            &format!(
                "[javaboot] 启动: {}{}{}",
                main_class,
                service.profiles.as_deref().map(|pf| format!(" [profiles={}]", pf.trim())).unwrap_or_default(),
                if service.dev_mode { " [dev_mode]" } else { "" },
            ),
        );

        // 构造 Java 参数（dev_mode、profiles、maven_opts、覆盖属性、-cp、主类）
        let args = self.build_java_args(&app, &service, &classpath, &main_class);

        // 估算命令行长度：java_bin + 各 arg + 分隔符
        let cmd_len = java_bin.len() + 1 + args.iter().map(|a| a.len() + 1).sum::<usize>();
        // Windows CreateProcessW 命令行上限 32767 字符；留余量给 quoting/program
        let over_limit = cmd_len > 30000;

        // 检测 Java 主版本：@argfile 是 JDK 9 引入的功能（JEP 294），JDK 8 不支持。
        // 【P1-1】`java -version` 是阻塞子进程调用，放后台线程（仅超长命令行时触发）
        let java_major = if over_limit {
            let cfg = env_cfg.clone();
            tokio::task::spawn_blocking(move || detect_java_major_version(&cfg))
                .await
                .unwrap_or(None)
        } else {
            None // 不需要时不执行版本检测（有开销）
        };
        let use_argfile = over_limit && java_major.is_some_and(|v| v >= 9);
        let use_env_classpath = over_limit && !use_argfile;

        // CLASSPATH 环境变量模式下的启动参数（供本地 cmd 与 daemon 委托复用）。
        // 提升到分支外：后续构造 daemon 载荷时仍需要这两份数据。
        let mut clp_filtered_args: Vec<String> = Vec::new();
        let mut clp_value = String::new();

        let mut cmd = Command::new(&java_bin);

        if use_env_classpath {
            // JDK < 9（或版本检测失败）：@argfile 不可用
            // 将 classpath 从命令行参数移至 CLASSPATH 环境变量，大幅缩短命令行
            //
            // args 中 "-cp" 和 classpath 是连续的两个元素（见上方 push 顺序），
            // 这里把它们从 args 中移除，改为注入环境变量
            let mut cp_value = String::new();
            let mut filtered_args: Vec<String> = Vec::with_capacity(args.len() - 2);
            let mut skip_next = false;
            for arg in &args {
                if skip_next {
                    cp_value = arg.clone();
                    skip_next = false;
                    continue;
                }
                if arg == "-cp" {
                    skip_next = true;
                    continue;
                }
                filtered_args.push(arg.clone());
            }
            clp_filtered_args = filtered_args.clone();
            clp_value = cp_value.clone();
            // 检查移除 -cp 后命令行是否仍在限制内
            let new_cmd_len = java_bin.len() + 1
                + filtered_args.iter().map(|a| a.len() + 1).sum::<usize>();
            if new_cmd_len > 30000 {
                // 极端情况：移除 classpath 后仍超长（罕见，可能有超长 -D 属性）
                Self::emit_log(
                    &app, &service.id, LogSource::Mvn,
                    &format!(
                        "[javaboot] 警告: 移除 classpath 后命令行仍 {} 字符（上限 32767），可能启动失败",
                        new_cmd_len
                    ),
                );
            }
            for arg in &filtered_args {
                cmd.arg(arg);
            }
            Self::emit_log(
                &app, &service.id, LogSource::Mvn,
                &format!(
                    "[javaboot] 命令行较长 ({} 字符)，JDK {} 不支持 @argfile，改用 CLASSPATH 环境变量 ({} 字符)",
                    cmd_len,
                    java_major.map_or("未知".to_string(), |v| v.to_string()),
                    cp_value.len()
                ),
            );
            // 注入标准环境变量后再设置 CLASSPATH（确保 inject_env 不覆盖）
            inject_env(&mut cmd, &env_cfg);
            cmd.env("CLASSPATH", &cp_value);
        } else if use_argfile {
            // JDK ≥ 9：classpath 太长，写入 @argfile 启动（Java 原生支持）
            let argfile_path = working_dir.join("target").join(".javaboot-args.txt");
            let mut content = String::new();
            for arg in &args {
                // argfile 里含空格/tab 的参数需要双引号包裹；路径里的反斜杠在引号内是字面量
                if arg.contains(' ') || arg.contains('\t') {
                    let escaped = arg.replace('"', "\\\"");
                    content.push('"');
                    content.push_str(&escaped);
                    content.push('"');
                } else {
                    content.push_str(arg);
                }
                content.push('\n');
            }
            if let Some(parent) = argfile_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // java launcher 用系统默认编码读取 @argfile（JDK 文档明确：
            // "characters in system default encoding"），中文 Windows 默认 GBK，
            // 直接写 UTF-8 会让 classpath 中的中文路径乱码，故按 ANSI 代码页编码
            let bytes = encode_argfile(&content);
            if let Err(e) = std::fs::write(&argfile_path, &bytes) {
                self.handles.lock().remove(&service.id);
                self.set_status(&app, &service.id, ServiceStatus::Stopped);
                return Err(AppError::Process(format!(
                    "写入 argfile 失败 ({}): {}",
                    argfile_path.display(), e
                )));
            }
            // 关键：用 raw_arg 避免 std::process::Command 对含空格路径自动加引号。
            // Java launcher 解析 `@argfile` 时不识别 `"@path"` 这种带引号形式，
            // Command::arg 会把 `@C:\a b\args.txt` 转成 `"@C:\a b\args.txt"` 导致
            // Java 找不到文件（退出码 1）。这里自行处理：路径含空格时用 Java
            // 支持的 `@"path"` 形式（引号紧跟 @ 之后），并用 raw_arg 直传。
            let argfile_str = argfile_path.to_string_lossy().to_string();
            let at_arg = if argfile_str.contains(' ') || argfile_str.contains('\t') {
                format!("@\"{}\"", argfile_str)
            } else {
                format!("@{}", argfile_str)
            };
            cmd.raw_arg(at_arg);
            Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                &format!(
                    "[javaboot] 命令行较长 ({} 字符)，使用 @argfile 启动: {}",
                    cmd_len,
                    argfile_path.file_name().unwrap_or_default().to_string_lossy()
                ),
            );
        } else {
            for arg in &args {
                cmd.arg(arg);
            }
        }
        cmd.current_dir(&working_dir);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.stdin(std::process::Stdio::null());
        // use_env_classpath 分支已提前调用 inject_env + CLASSPATH，
        // 其他分支在这里统一注入
        if !use_env_classpath {
            inject_env(&mut cmd, &env_cfg);
        }
        #[cfg(windows)]
        {
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }

        check_cancel!();

        // 诊断：输出完整的 java 启动命令（argfile 模式下输出 @path 和 args 摘要），
        // 便于定位"退出码 1 且 stderr 为空"的启动失败。
        // 注意：日志会进入 UI/镜像/数据库，必须先对 -D 敏感参数脱敏再输出。
        let redacted_args = jb_core::redact::redact_argv(&args);
        if use_argfile {
            let argfile_path = working_dir.join("target").join(".javaboot-args.txt");
            Self::emit_log(
                &app, &service.id, LogSource::Mvn,
                &format!("[javaboot] java {} @{}  (cwd: {})", java_bin, argfile_path.display(), working_dir.display()),
            );
        } else if use_env_classpath {
            // CLASSPATH 环境变量模式：输出不含 -cp 的参数 + CLASSPATH 长度
            let filtered: Vec<&str> = redacted_args
                .iter()
                .enumerate()
                .filter(|(i, a)| !(*a == "-cp" || (*i > 0 && redacted_args[*i - 1] == "-cp")))
                .map(|(_, a)| a.as_str())
                .collect();
            Self::emit_log(
                &app, &service.id, LogSource::Mvn,
                &format!("[javaboot] java {} {}  [CLASSPATH=env] (cwd: {})", java_bin, filtered.join(" "), working_dir.display()),
            );
        } else {
            Self::emit_log(
                &app, &service.id, LogSource::Mvn,
                &format!("[javaboot] java {} {}  (cwd: {})", java_bin, redacted_args.join(" "), working_dir.display()),
            );
        }

        // P4：构造可委托给 daemon 的启动载荷，保证**同一批服务托管归属一致**。
        //
        // 三种情形：
        // - 常规（未超长）：传完整 java 命令。
        // - 超长 + JDK<9（@argfile 不可用，改用 CLASSPATH 环境变量模式）：把 `-cp`
        //   从 argv 移除、CLASSPATH 并入 env_vars 后委托。该类命令行没有 @argfile
        //   引号问题，daemon 的 Command::args() 可安全托管；否则只要项目里有任一服务
        //   命令行长于 30000 字符就会被强制本地运行，出现「同时启动两个服务只有
        //   一个被托管」。
        // - 超长 + JDK>=9（@argfile 模式）：daemon 的 Command::args() 会把含空格的
        //   @argfile 路径再套一层引号，Java 不识别带引号的 @file 形式，故保持本地。
        let startup_port = detect_configured_port(&args);
        let daemon_launch = if over_limit && !use_env_classpath {
            None
        } else if use_env_classpath {
            let mut argv = Vec::with_capacity(clp_filtered_args.len() + 1);
            argv.push(java_bin.clone());
            argv.extend(clp_filtered_args.iter().cloned());
            let mut env_vars = env_cfg.env_vars.clone();
            env_vars.push(("CLASSPATH".to_string(), clp_value.clone()));
            Some(crate::process::delegate::Launch {
                argv,
                env_vars,
                working_dir: working_dir.to_string_lossy().to_string(),
                project_id: service.project_id.as_deref().unwrap_or("").to_string(),
                module_name: service.name.clone(),
                startup_port,
            })
        } else {
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push(java_bin.clone());
            argv.extend(args.iter().cloned());
            Some(crate::process::delegate::Launch {
                argv,
                env_vars: env_cfg.env_vars.clone(),
                working_dir: working_dir.to_string_lossy().to_string(),
                project_id: service.project_id.as_deref().unwrap_or("").to_string(),
                module_name: service.name.clone(),
                startup_port,
            })
        };

        crate::process::waterfall::mark(&service.id, "spawn");

        self.spawn_and_monitor(
            &app, &service, cmd, kill_token, &working_dir, daemon_launch, &redacted_args,
        ).await
    }

    /// stdout / stderr 分别读取，不再合并 & 不再滑窗去重；
    /// 同时把正文追加到本地日志镜像（与 daemon 镜像同目录同格式）。
    fn spawn_log_reader(
        app: AppHandle,
        service_id: String,
        stdout: Option<tokio::process::ChildStdout>,
        stderr: Option<tokio::process::ChildStderr>,
        mirror: crate::process::mirror::SharedMirror,
    ) {
        if let Some(out) = stdout {
            let app_c = app.clone();
            let sid_c = service_id.clone();
            let mirror_c = mirror.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    crate::process::mirror::write_line(&mirror_c, &line);
                    Self::emit_log(&app_c, &sid_c, LogSource::App, &line);
                    if check_started(&line) {
                        // 从 Spring Boot 启动日志中解析 HTTP 服务端口，覆盖噪声端口
                        let ports = extract_service_ports(&line);
                        if !ports.is_empty() {
                            get_manager().set_service_ports(&app_c, &sid_c, ports);
                        }
                        get_manager().mark_running(&app_c, &sid_c);
                    } else if check_failed(&line) {
                        get_manager().set_status(&app_c, &sid_c, ServiceStatus::Error);
                    }
                }
            });
        }
        if let Some(err) = stderr {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    crate::process::mirror::write_line(&mirror, &line);
                    Self::emit_log(&app, &service_id, LogSource::App, &line);
                    if check_failed(&line) {
                        get_manager().set_status(&app, &service_id, ServiceStatus::Error);
                    }
                }
            });
        }
    }

    /// 带依赖的启动：拓扑排序后按序启动（依赖先启动并等待 Running）
    ///
    /// 1. 从 DB 读取目标服务及其递归依赖链
    /// 2. Kahn 拓扑排序 + 循环检测
    /// 3. 按序启动，跳过已 Running 的
    /// 4. 每个启动后轮询等待变为 Running（超时 120s）
    pub async fn start_with_dependencies(
        &self,
        app: AppHandle,
        service: Service,
    ) -> AppResult<()> {
        let target_id = service.id.clone();
        let epoch = self.stop_epoch.load(Ordering::SeqCst);

        // 1. 递归收集所有依赖
        let all_deps = db::list_all_dependencies()?;
        let sorted = topo_sort(&target_id, &all_deps)?;

        // 2. 按拓扑序启动
        for sid in &sorted {
            if self.stop_requested(epoch) {
                return Err(self.cancelled(&app, &target_id, ServiceStatus::Stopped));
            }
            // 跳过目标服务本身（在循环结束后由调用方启动）
            if sid == &target_id {
                continue;
            }
            // 已在运行则跳过
            if self.is_running(sid) {
                Self::emit_log(
                    &app,
                    &target_id,
                    LogSource::Mvn,
                    &format!("[javaboot] 依赖服务 {} 已在运行，跳过", sid),
                );
                continue;
            }

            let dep_service = db::get_service(sid)?;
            Self::emit_log(
                &app,
                &target_id,
                LogSource::Mvn,
                &format!("[javaboot] 正在启动依赖服务: {}", dep_service.name),
            );
            // 每个依赖也递归走 start_with_dependencies，确保多层依赖被正确处理
            // 但 sorted 已经包含了完整依赖链，直接 start 即可
            self.start(app.clone(), dep_service).await?;

            // 等待依赖变为 Running（轮询 runtime status）
let deadline = std::time::Instant::now() + std::time::Duration::from_secs(DEPENDENCY_START_TIMEOUT_SECS);
                loop {
                    if self.stop_requested(epoch) {
                        return Err(self.cancelled(&app, &target_id, ServiceStatus::Stopped));
                    }
                    let rt = self.get_runtime(sid);
                if rt.status == ServiceStatus::Running {
                    break;
                }
                if rt.status == ServiceStatus::Error {
                    return Err(AppError::Process(format!(
                        "依赖服务 {} 启动失败，中止编排",
                        sid
                    )));
                }
                if std::time::Instant::now() >= deadline {
                    return Err(AppError::Process(format!(
                        "等待依赖服务 {} 启动超时（120s），中止编排",
                        sid
                    )));
                }
                tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_SLOW_MS)).await;
            }
            Self::emit_log(
                &app,
                &target_id,
                LogSource::Mvn,
                &format!("[javaboot] 依赖服务 {} 已就绪", sid),
            );
        }

        // 3. 启动目标服务本身
        if self.stop_requested(epoch) {
            return Err(self.cancelled(&app, &target_id, ServiceStatus::Stopped));
        }
        Self::emit_log(
            &app,
            &target_id,
            LogSource::Mvn,
            "[javaboot] 所有依赖已就绪，启动目标服务",
        );
        self.start(app, service).await
    }

    /// 批量启动多个服务（一键启动项目下所有服务）
    ///
    /// 策略：
    /// 1. 收集所有服务 ID（去重），加上它们的递归依赖，做全局拓扑排序
    /// 2. 按拓扑序逐个启动，跳过已 Running 的
    /// 3. 每个启动后等待 Running（超时 120s）
    /// 4. 单个服务失败不中止整体流程，记录错误并继续下一个
    /// 5. 返回成功/失败计数
    pub async fn start_services_batch(
        &self,
        app: AppHandle,
        service_ids: &[String],
    ) -> AppResult<BatchStartResult> {
        let mut result = BatchStartResult::default();
        if service_ids.is_empty() {
            return Ok(result);
        }
        let epoch = self.stop_epoch.load(Ordering::SeqCst);

        // 收集所有服务的递归依赖关系
        let all_deps = db::list_all_dependencies()?;

        // 从所有目标服务出发做全局拓扑排序
        let sorted = match topo_sort_multi(service_ids, &all_deps) {
            Ok(s) => s,
            Err(e) => {
                // 有循环依赖时尽力而为：直接按原顺序启动
                Self::emit_log(
                    &app,
                    &service_ids[0],
                    LogSource::Mvn,
                    &format!("[javaboot] 警告: {}，受影响服务将按不确定顺序启动", e),
                );
                service_ids.to_vec()
            }
        };

        // 按拓扑序逐个启动
        for sid in &sorted {
            if self.stop_requested(epoch) {
                Self::emit_log_static(&app, sid, "[javaboot]", "[javaboot] 批量启动已被停止中止");
                break;
            }
            // 已在运行则跳过
            if self.is_running(sid) {
                result.skipped.push(sid.clone());
                continue;
            }

            let service = match db::get_service(sid) {
                Ok(s) => s,
                Err(e) => {
                    result.failed.push((sid.clone(), format!("服务不存在: {}", e)));
                    continue;
                }
            };

            Self::emit_log(
                &app,
                sid,
                LogSource::Mvn,
                &format!("[javaboot] 批量启动: {}", service.name),
            );

            match self.start(app.clone(), service).await {
                Ok(()) => {
                    // 等待变为 Running（或 Error）
                    let deadline = std::time::Instant::now()
+ std::time::Duration::from_secs(DEPENDENCY_START_TIMEOUT_SECS);
                        loop {
                            if self.stop_requested(epoch) {
                                Self::emit_log_static(&app, sid, "[javaboot]", "[javaboot] 批量启动已被停止中止");
                                return Ok(result);
                            }
                            let rt = self.get_runtime(sid);
                        if rt.status == ServiceStatus::Running {
                            result.succeeded.push(sid.clone());
                            break;
                        }
                        if rt.status == ServiceStatus::Error {
                            result.failed.push((
                                sid.clone(),
                                "启动后进入错误状态".to_string(),
                            ));
                            break;
                        }
                        if rt.status == ServiceStatus::Stopped {
                            // 可能启动后立即退出（如端口冲突后 kill）
                            result.failed.push((
                                sid.clone(),
                                "启动后立即退出".to_string(),
                            ));
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            result.failed.push((
                                sid.clone(),
                                "等待启动超时（120s）".to_string(),
                            ));
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_SLOW_MS))
                            .await;
                    }
                }
                Err(e) => {
                    result.failed.push((sid.clone(), e.to_string()));
                    // 不中止，继续下一个
                }
            }
        }

        Self::emit_log(
            &app,
            &sorted[0].clone(),
            LogSource::Mvn,
            &format!(
                "[javaboot] 批量启动完成: {} 成功, {} 失败, {} 跳过",
                result.succeeded.len(),
                result.failed.len(),
                result.skipped.len()
            ),
        );

        Ok(result)
    }
}

/// 从最终 JVM 参数中解析用户配置的服务端口（`-Dserver.port=` / `--server.port=`）。
///
/// 仅用于 daemon 就绪探测（TCP connect）；解析不到则回退日志正则 + actuator 探测。
/// override_properties 已合成进 args，因此同样被覆盖。
fn detect_configured_port(args: &[String]) -> Option<u16> {
    for arg in args {
        let value = arg
            .strip_prefix("-Dserver.port=")
            .or_else(|| arg.strip_prefix("--server.port="));
        if let Some(v) = value {
            if let Ok(port) = v.trim().parse::<u16>() {
                if port > 0 {
                    return Some(port);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_configured_port() {
        let args: Vec<String> = ["-Dserver.port=9090", "-Xmx512m", "-cp", "x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(detect_configured_port(&args), Some(9090));
        let args2: Vec<String> = ["--server.port=8081"].iter().map(|s| s.to_string()).collect();
        assert_eq!(detect_configured_port(&args2), Some(8081));
        assert_eq!(detect_configured_port(&["-Dserver.port=abc".to_string()]), None);
        assert_eq!(detect_configured_port(&[]), None);
    }
}
