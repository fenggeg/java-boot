//! ProcessManager 构建/编译/打包流程（自原 manager.rs 拆分）：
//! Maven 执行、classpath 解析与本地仓库 jar 替换、编译启动、clean 与 package。
//! 本文件方法均为 `impl ProcessManager` 的延续块，锁顺序等约定见 `manager` 模块文档。

use super::*;

impl ProcessManager {
    // ================================================================
    // Maven 执行（按策略）
    // ================================================================

    pub(super) async fn run_maven_build(
        &self,
        app: &AppHandle,
        service: &Service,
        env_cfg: &EnvConfig,
        working_dir: &std::path::Path,
        program: &str,
        base_args: &[String],
        compile_pid: &CompilePidSlot,
        cancel: &Arc<AtomicBool>,
        strategy: BuildStrategy,
        clean: bool,
    ) -> AppResult<()> {
        // mvn clean 会删除各模块 target/classes，提前失效兄弟模块缓存，
        // 防止并发启动的服务读到「兄弟已全部编译」的过期结论
        if clean {
            crate::process::build::invalidate_siblings_cache();
        }
        let project_root = env_cfg.project_root.clone();
        let (cwd, module_rel) = resolve_cwd_and_module(
            &working_dir,
            &project_root,
            Some(&strategy),
        );

        let mut args: Vec<String> = base_args.to_vec();
        args.extend(common_mvn_flags());
        if clean {
            args.push("clean".to_string());
        }
        args.push("compile".to_string());
        if !module_rel.is_empty() {
            args.push("-pl".into());
            args.push(module_rel.clone());
            if strategy == BuildStrategy::CompileAll {
                args.push("-am".into());
            }
        }
        let action_desc = if clean {
            if module_rel.is_empty() {
                "清理并编译当前模块"
            } else if strategy == BuildStrategy::CompileAll {
                "清理并编译当前模块+依赖模块"
            } else {
                "清理并编译当前模块"
            }
        } else if module_rel.is_empty() {
            "编译当前模块"
        } else if strategy == BuildStrategy::CompileAll {
            "编译当前模块+依赖模块"
        } else {
            "编译当前模块"
        };

        Self::emit_log(
            app,
            &service.id,
            LogSource::Mvn,
            &format!(
                "[javaboot] {}: mvn {}",
                action_desc,
                jb_core::redact::redact_argv(&args).join(" ")
            ),
        );

        let program = program.to_string();
        let cwd_clone = cwd.clone();
        let env_cfg_clone = env_cfg.clone();
        let compile_pid_clone = compile_pid.clone();
        let cancel_clone = cancel.clone();
        let app_clone = app.clone();
        let sid_clone = service.id.clone();

        let status = tokio::task::spawn_blocking(move || {
            run_mvn_offline_first(
                &program,
                &args,
                &cwd_clone,
                &env_cfg_clone,
                compile_pid_clone,
                cancel_clone,
                app_clone,
                sid_clone,
            )
        })
        .await
        .map_err(|e| AppError::Process(format!("Maven 任务失败: {}", e)))?
        .map_err(|e| AppError::Process(format!("Maven 执行失败: {}", e)))?;

        if !status.success() {
            return Err(AppError::Process(format!(
                "Maven 编译失败（exit code: {:?}）",
                status.code()
            )));
        }
        Ok(())
    }

    /// 用 `mvn dependency:build-classpath` 拉全量依赖 classpath 并写入缓存
    ///
    /// 在项目根目录用 `-pl <module> -am` 执行，让 Maven 精确解析当前模块及其上游依赖模块的
    /// classpath（含兄弟模块的 target/classes），避免无差别加入所有兄弟模块导致 Flyway 等
    /// classpath 扫描型工具冲突。
    pub(super) async fn resolve_classpath_via_mvn(
        &self,
        app: &AppHandle,
        service: &Service,
        env_cfg: &EnvConfig,
        working_dir: &std::path::Path,
        program: &str,
        base_args: &[String],
        compile_pid: &CompilePidSlot,
        cancel: &Arc<AtomicBool>,
        cache: &ClasspathCache,
        cache_key: &str,
    ) -> AppResult<String> {
        Self::emit_log(app, &service.id, LogSource::Mvn, "[javaboot] 解析依赖 classpath...");

        let _ = std::fs::create_dir_all(working_dir.join("target"));
        let cp_file = cache.cp_file.clone();

        // 计算执行目录和模块相对路径：有 project_root 时在根目录执行 -pl <mod> -am
        let (cwd, module_rel) = resolve_cwd_and_module(
            &working_dir,
            &env_cfg.project_root,
            None,
        );

        let mut args: Vec<String> = base_args.to_vec();
        args.push("dependency:build-classpath".into());
        args.push(format!("-Dmdep.outputFile={}", cp_file.to_string_lossy()));
        if !module_rel.is_empty() {
            args.push("-pl".into());
            args.push(module_rel.clone());
            args.push("-am".into());
        }
        args.push("--batch-mode".into());
        args.push("--no-transfer-progress".into());

        let program = program.to_string();
        let env_cfg_clone = env_cfg.clone();
        let compile_pid_clone = compile_pid.clone();
        let cancel_clone = cancel.clone();
        let app_clone = app.clone();
        let sid_clone = service.id.clone();

        let status = tokio::task::spawn_blocking(move || {
            run_mvn_offline_first(
                &program,
                &args,
                &cwd,
                &env_cfg_clone,
                compile_pid_clone,
                cancel_clone,
                app_clone,
                sid_clone,
            )
        })
        .await
        .map_err(|e| AppError::Process(format!("classpath 任务失败: {}", e)))?
        .map_err(|e| AppError::Process(format!("classpath 执行失败: {}", e)))?;

        if !status.success() {
            return Err(AppError::Process(format!(
                "无法解析依赖 classpath（exit code: {:?}）",
                status.code()
            )));
        }

        let dep_cp = std::fs::read_to_string(&cp_file)
            .unwrap_or_default()
            .trim()
            .to_string();
        if dep_cp.is_empty() {
            return Err(AppError::Process("classpath 输出为空".into()));
        }
        if let Err(e) = cache.save(&dep_cp, cache_key) {
            log::warn!("写 classpath 缓存失败: {}", e);
        } else {
            Self::emit_log(
                app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] classpath 已缓存 ({} 字节)", dep_cp.len()),
            );
        }
        Ok(dep_cp)
    }

    /// 冷启动合并执行：单次 Maven JVM 同时完成「编译 + classpath 解析」
    ///
    /// `mvn [-pl mod -am] compile dependency:build-classpath`：
    /// 反应堆内每个模块按序先 compile 再写自己的 classpath 文件，
    /// `-Dmdep.outputFile=${project.build.directory}/...` 使各模块写到各自的 target 下，
    /// 只读当前服务模块那份，避免多模块互相覆盖。
    /// 相比两段式省掉一次 JVM 启动 + 依赖图重复解析（约 1.5~3.5s）。
    /// 任一环节失败由调用方降级为原两段式流程。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn build_and_resolve_classpath(
        &self,
        app: &AppHandle,
        service: &Service,
        env_cfg: &EnvConfig,
        working_dir: &std::path::Path,
        program: &str,
        base_args: &[String],
        compile_pid: &CompilePidSlot,
        cancel: &Arc<AtomicBool>,
        strategy: &BuildStrategy,
        cache: &ClasspathCache,
        cache_key: &str,
    ) -> AppResult<String> {
        Self::emit_log(
            app,
            &service.id,
            LogSource::Mvn,
            "[javaboot] 合并模式：编译 + 解析 classpath（单次 Maven 调用）...",
        );

        // 计算执行目录和模块相对路径（与 run_maven_build 同逻辑）
        let project_root = env_cfg.project_root.clone();
        let (cwd, module_rel) = resolve_cwd_and_module(
            &working_dir,
            &project_root,
            Some(strategy),
        );

        let mut args: Vec<String> = base_args.to_vec();
        args.extend(common_mvn_flags());
        if !module_rel.is_empty() {
            args.push("-pl".into());
            args.push(module_rel.clone());
            if *strategy == BuildStrategy::CompileAll {
                args.push("-am".into());
            }
        }
        args.push("compile".into());
        args.push("dependency:build-classpath".into());
        // 每个反应堆模块写各自 target 下的文件，最终只读当前模块那份
        args.push(format!(
            "-Dmdep.outputFile=${{project.build.directory}}/.javaboot-cp.txt"
        ));
        args.push("--batch-mode".into());
        args.push("--no-transfer-progress".into());

        Self::emit_log(
            app,
            &service.id,
            LogSource::Mvn,
            &format!("[javaboot] 合并构建: mvn {}", jb_core::redact::redact_argv(&args).join(" ")),
        );

        let program = program.to_string();
        let env_cfg_clone = env_cfg.clone();
        let compile_pid_clone = compile_pid.clone();
        let cancel_clone = cancel.clone();
        let app_clone = app.clone();
        let sid_clone = service.id.clone();

        let status = tokio::task::spawn_blocking(move || {
            run_mvn_offline_first(
                &program,
                &args,
                &cwd,
                &env_cfg_clone,
                compile_pid_clone,
                cancel_clone,
                app_clone,
                sid_clone,
            )
        })
        .await
        .map_err(|e| AppError::Process(format!("合并构建任务失败: {}", e)))?
        .map_err(|e| AppError::Process(format!("合并构建执行失败: {}", e)))?;

        if !status.success() {
            return Err(AppError::Process(format!(
                "合并构建失败（exit code: {:?}）",
                status.code()
            )));
        }

        let cp_file = working_dir.join("target").join(".javaboot-cp.txt");
        let dep_cp = std::fs::read_to_string(&cp_file)
            .unwrap_or_default()
            .trim()
            .to_string();
        if dep_cp.is_empty() {
            return Err(AppError::Process(
                "合并模式下 classpath 输出为空（可能 Maven 版本不支持 outputFile 表达式）".into(),
            ));
        }
        if let Err(e) = cache.save(&dep_cp, cache_key) {
            log::warn!("写 classpath 缓存失败: {}", e);
        } else {
            let jars = dep_cp.split(CP_SEP).filter(|s| !s.is_empty()).count();
            Self::emit_log(
                app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] classpath 已缓存 ({} 个依赖)", jars),
            );
        }
        Ok(dep_cp)
    }

    /// 组装完整 classpath：target/classes + jar 依赖
    ///
    /// **关键优化**：把 `dependency:build-classpath` 输出中属于**项目内模块**的本地仓库 jar
    /// 替换为该模块的 `target/classes`（如果存在）。
    ///
    /// 原因：多模块项目中，兄弟模块 `mvn install` 到本地仓库后源码再更新但没重新 install，
    /// `dependency:build-classpath` 输出的是本地仓库的**过期 jar**，而 `target/classes` 是最新编译的。
    /// IDEA 直接用 `target/classes` 所以正常，我们替换后行为与 IDEA 一致。
    ///
    /// 同时避免了之前 `collect_sibling_classes` 无差别加入所有兄弟模块导致的 Flyway 冲突——
    /// 只有 Maven 依赖解析中出现的模块才会被替换。
    pub(super) fn assemble_classpath(
        working_dir: &std::path::Path,
        env_cfg: &EnvConfig,
        dep_cp: &str,
    ) -> String {
        let classes_dir = working_dir.join("target").join("classes");
        let mut parts: Vec<String> = vec![classes_dir.to_string_lossy().to_string()];

        if !dep_cp.is_empty() {
            // 扫描项目内所有有 target/classes 的模块，建立 artifactId → classes 路径 映射
            // 使用 TTL 缓存：同一项目 5 秒内多次启动服务时复用扫描结果，避免重复遍历目录
            let module_map = env_cfg.project_root
                .as_ref()
                .map(|root| get_cached_module_classes_map(std::path::Path::new(root)))
                .unwrap_or_default();

            // 预排序：按 artifact_id 长度降序，确保最长前缀优先匹配
            // 在循环外只排序一次，避免 replace_with_module_classes 每次调用都排序
            let mut sorted_entries: Vec<(&String, &String)> = module_map.iter().collect();
            sorted_entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

            for entry in dep_cp.split(CP_SEP) {
                if entry.is_empty() {
                    continue;
                }
                // 尝试从本地仓库 jar 路径提取 artifactId，替换为项目内 target/classes
                let replaced = replace_with_module_classes(entry, &sorted_entries);
                parts.push(replaced);
            }
        }
        parts.join(CP_SEP)
    }

    /// 编译并启动：由 watcher 触发的自动重启流程
    ///
    /// 根据 `AppConfig.stop_on_compile_fail` 决定编译失败后是否保留旧进程：
    /// - `false`（默认）：先编译，编译成功再停旧进程并启动；失败则旧进程不受影响
    /// - `true`：先停旧进程再编译；失败后旧进程已停止（与原行为一致）
    pub async fn compile_and_start(&self, app: AppHandle, service: Service) -> AppResult<()> {
        let cfg = db::load_config().unwrap_or_default();
        let stop_on_fail = cfg.stop_on_compile_fail;

        if stop_on_fail {
            // 兼容旧行为：先停再编译，失败后服务保持停止
            self.stop(app.clone(), &service.id).await?;
            self.set_status(&app, &service.id, ServiceStatus::Recompiling);
            self.start(app, service).await
        } else {
            // 新行为：先编译，成功后再停旧进程并启动
            // 复用 start() 的编译逻辑，但不实际启动 java 进程
            self.set_status(&app, &service.id, ServiceStatus::Recompiling);
            match self.compile_only(&app, &service).await {
                Ok(()) => {
                    // 编译成功，停旧进程并启动
                    self.stop(app.clone(), &service.id).await?;
                    self.start(app, service).await
                }
                Err(e) => {
                    // 编译失败：检查旧进程是否真的还活着再恢复状态。
                    // 仅凭 rt.pid.is_some() 不够——进程可能在此期间自行崩溃退出，
                    // pid 尚未被后台 reaper 清理，会误恢复为 Running。
                    //
                    // 【修复】清理 compile_only 插入的 placeholder handle（pid==0），
                    // 否则残留的 placeholder 会被 start() 判定为"并发启动中"而拒绝启动。
                    {
                        let mut handles = self.handles.lock();
                        if let Some(h) = handles.get(&service.id) {
                            if h.pid == 0 {
                                h.kill_token.store(true, Ordering::Relaxed);
                                handles.remove(&service.id);
                            }
                        }
                    }
                    let rt = self.get_runtime(&service.id);
                    let restore = match rt.pid {
                        Some(pid) if pid > 0 => {
                            let alive = {
                                let mut sys = SYS.lock();
                                sys.refresh_processes(
                                    sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
                                    false,
                                );
                                sys.process(sysinfo::Pid::from_u32(pid)).is_some()
                            };
                            if alive {
                                ServiceStatus::Running
                            } else {
                                Self::emit_log(
                                    &app, &service.id, LogSource::Mvn,
                                    "[javaboot] 编译失败，且旧进程已退出",
                                );
                                ServiceStatus::Stopped
                            }
                        }
                        _ => ServiceStatus::Stopped,
                    };
                    self.set_status(&app, &service.id, restore);
                    Err(e)
                }
            }
        }
    }

    /// 仅执行编译流程（复用 start() 的编译逻辑，不启动 java 进程）
    async fn compile_only(&self, app: &AppHandle, service: &Service) -> AppResult<()> {
        use crate::process::build::{
            decide_build_strategy, strip_verbatim_prefix, BuildStrategy, ClasspathCache,
        };
        use crate::process::env::{preflight_check, resolve_env_config, resolve_maven_cmd};

        let working_dir = strip_verbatim_prefix(&PathBuf::from(&service.working_dir));
        let env_cfg = resolve_env_config(service)?;
        let (program, base_args) = resolve_maven_cmd(&working_dir, &env_cfg);
        preflight_check(&env_cfg, &working_dir, &program)?;

        let cache = ClasspathCache::for_module(&working_dir);
        let cache_key = ClasspathCache::compute_key(&working_dir, &env_cfg);
        let cache_valid = cache.is_valid(&cache_key);
        let strategy = decide_build_strategy(&working_dir, &env_cfg, cache_valid);

        Self::emit_log(
            app, &service.id, LogSource::Mvn,
            &format!("[javaboot] 构建策略: {:?}（classpath cache: {}）", strategy, if cache_valid { "hit" } else { "miss" }),
        );

        if strategy != BuildStrategy::Skip {
            // 复用同一个 placeholder 的取消令牌：stop() 不仅杀 Maven 子进程，
            // 还会 signal 令牌，让整条 compile_and_start 链路在此终止。
            let (compile_pid, cancel) = self.operation_slot(&service.id);
            let result = self.run_maven_build(
                app, service, &env_cfg, &working_dir, &program, &base_args,
                &compile_pid, &cancel, strategy, false,
            ).await;
            if cancel.load(Ordering::Relaxed) {
                return Err(self.cancelled(app, &service.id, ServiceStatus::Stopped));
            }
            result?;
        }
        Ok(())
    }

    /// 重新编译并启动：先停旧进程，强制 `mvn clean compile`，再启动
    ///
    /// 与 `compile_and_start` 的区别：
    /// - 强制 clean，清除 target 下旧编译产物
    /// - 强制走编译（忽略 classpath 缓存命中和 Skip 策略）
    /// - 先停旧进程再编译（clean 会删除 target/classes，旧进程可能持有 class 文件锁）
    ///
    /// `stop()` 会等待 Java 进程真正退出（轮询 sysinfo）再返回，确保 clean 时
    /// 不会撞上 class 文件锁冲突。
    pub async fn recompile_and_start(&self, app: AppHandle, service: Service) -> AppResult<()> {
        // 先停旧进程并等待其真正退出（clean 会删 target，避免 class 文件锁冲突）
        self.stop(app.clone(), &service.id).await?;
        self.set_status(&app, &service.id, ServiceStatus::Recompiling);

        use crate::process::build::{strip_verbatim_prefix, BuildStrategy};
        use crate::process::env::{preflight_check, resolve_env_config, resolve_maven_cmd};

        let working_dir = strip_verbatim_prefix(&PathBuf::from(&service.working_dir));
        let env_cfg = resolve_env_config(&service)?;
        let (program, base_args) = resolve_maven_cmd(&working_dir, &env_cfg);
        preflight_check(&env_cfg, &working_dir, &program)?;

        // clean 后 classpath 缓存必然失效，强制 CompileAll
        let strategy = BuildStrategy::CompileAll;
        Self::emit_log(
            &app, &service.id, LogSource::Mvn,
            "[javaboot] 重新编译：强制 clean compile（忽略缓存）",
        );

        // 复用同一个 placeholder 的取消令牌：stop() 会 signal 它，
        // 使编译中断后不再继续 start()，避免「停止后进程又起来」。
        let (compile_pid, cancel) = self.operation_slot(&service.id);
        let result = self.run_maven_build(
            &app, &service, &env_cfg, &working_dir, &program, &base_args,
            &compile_pid, &cancel, strategy, true,
        ).await;
        if cancel.load(Ordering::Relaxed) {
            return Err(self.cancelled(&app, &service.id, ServiceStatus::Stopped));
        }
        result?;

        // 编译已结束、尚未进入 start()：这里再检查一次取消信号。
        // 之后到 self.start() 之间没有 await 点，stop() 无法插入，不存在竞态窗口。
        if cancel.load(Ordering::Relaxed) {
            return Err(self.cancelled(&app, &service.id, ServiceStatus::Stopped));
        }

        // 编译成功，启动（mvn clean 已删除 target，classpath 缓存文件也随之删除）
        // 关键：清理编译期间插入的 placeholder handle（pid==0, kill_token=false），
        // 否则 start() 会把它当作"并发启动中"的 placeholder 而拒绝启动
        // （start() 仅在 kill_token 已 signal 或创建超 5 分钟时才清理 placeholder）。
        {
            let mut handles = self.handles.lock();
            if let Some(h) = handles.get(&service.id) {
                if h.pid == 0 {
                    h.kill_token.store(true, Ordering::Relaxed);
                    handles.remove(&service.id);
                }
            }
        }
        self.start(app, service).await
    }

    /// 清理服务编译产物（mvn clean），不重新启动
    ///
    /// - 先停止运行中的服务（避免 class 文件锁冲突）
    /// - 执行 `mvn clean`，删除 target 目录
    /// - 清除 classpath 缓存
    pub async fn clean_service(&self, app: AppHandle, service: Service) -> AppResult<()> {
        // 先停止服务
        self.stop(app.clone(), &service.id).await?;
        self.set_status(&app, &service.id, ServiceStatus::Recompiling);

        use crate::process::build::strip_verbatim_prefix;
        use crate::process::env::{preflight_check, resolve_env_config, resolve_maven_cmd};

        let working_dir = strip_verbatim_prefix(&PathBuf::from(&service.working_dir));
        let env_cfg = resolve_env_config(&service)?;
        let (program, base_args) = resolve_maven_cmd(&working_dir, &env_cfg);
        preflight_check(&env_cfg, &working_dir, &program)?;

        // 计算执行目录和模块相对路径
        let (cwd, module_rel) = resolve_cwd_and_module(
            &working_dir,
            &env_cfg.project_root,
            None,
        );

        let mut args: Vec<String> = base_args.to_vec();
        args.extend(common_mvn_flags());
        args.push("clean".to_string());
        // clean 将删除模块 target/classes：提前失效兄弟模块缓存，
        // 防止并发启动读到「兄弟已全部编译」的过期结论
        crate::process::build::invalidate_siblings_cache();
        if !module_rel.is_empty() {
            args.push("-pl".into());
            args.push(module_rel.clone());
        }

        let action_desc = if module_rel.is_empty() {
            "清理当前模块"
        } else {
            "清理当前模块"
        };
        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            &format!(
                "[javaboot] {}: mvn {}",
                action_desc,
                jb_core::redact::redact_argv(&args).join(" ")
            ),
        );

        // 获取 compile_pid + 取消令牌，让 stop() 能中止整个流程
        let (compile_pid, cancel) = self.operation_slot(&service.id);

        let program = program.to_string();
        let cwd_clone = cwd.clone();
        let env_cfg_clone = env_cfg.clone();
        let compile_pid_clone = compile_pid.clone();
        let cancel_clone = cancel.clone();
        let app_clone = app.clone();
        let sid_clone = service.id.clone();

        let status = tokio::task::spawn_blocking(move || {
            run_mvn_capture(
                &program,
                &args,
                &cwd_clone,
                &env_cfg_clone,
                compile_pid_clone,
                cancel_clone,
                app_clone,
                sid_clone,
            )
        })
        .await;
        if cancel.load(Ordering::Relaxed) {
            return Err(self.cancelled(&app, &service.id, ServiceStatus::Stopped));
        }
        let status = status
        .map_err(|e| AppError::Process(format!("Maven 任务失败: {}", e)))?
        .map_err(|e| AppError::Process(format!("Maven 执行失败: {}", e)))?;

        if !status.success() {
            // 【修复】清理 clean_service 插入的 placeholder handle（pid==0），
            // 避免残留 placeholder 阻塞后续 start()
            {
                let mut handles = self.handles.lock();
                if let Some(h) = handles.get(&service.id) {
                    if h.pid == 0 {
                        h.kill_token.store(true, Ordering::Relaxed);
                        handles.remove(&service.id);
                    }
                }
            }
            self.set_status(&app, &service.id, ServiceStatus::Error);
            return Err(AppError::Process(format!(
                "Maven clean 失败（exit code: {:?}）",
                status.code()
            )));
        }

        // 清除 classpath 缓存
        let cache = ClasspathCache::for_module(&working_dir);
        let _ = std::fs::remove_file(&cache.cp_file);
        let _ = std::fs::remove_file(&cache.key_file);

        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            "[javaboot] 清理完成",
        );
        self.set_status(&app, &service.id, ServiceStatus::Stopped);
        Ok(())
    }

    /// 打包单个服务（mvn clean package -DskipTests），生成可执行 jar
    ///
    /// - **不停止服务**：本项目用 exploded classpath（`java -cp target/classes:...`）启动，
    ///   运行中的 JVM 不锁定 fat jar，clean package 可安全执行（与 IDEA 行为一致）
    /// - 执行 `mvn clean package -pl <module> -am`，**不**带 `spring-boot.repackage.skip`，
    ///   让 spring-boot-maven-plugin 正常执行 repackage 生成可执行 fat jar
    /// - 跳过测试（-Dmaven.test.skip=true -DskipTests）加速打包
    /// - 打包完成后恢复打包前状态（运行中的服务继续运行，不自动重启）
    pub async fn package_service(&self, app: AppHandle, service: Service) -> AppResult<PackageResult> {
        // 不停止服务：本项目用 exploded classpath（java -cp target/classes:...）启动，
        // 运行中的 JVM 不锁定 fat jar，clean package 可安全执行（与 IDEA 行为一致）。
        // 记录打包前状态，打包后恢复（避免把运行中的服务误标为 Stopped）。
        let prev_status = self
            .runtimes
            .lock()
            .get(&service.id)
            .map(|r| r.status.clone())
            .unwrap_or(ServiceStatus::Stopped);
        self.set_status(&app, &service.id, ServiceStatus::Recompiling);

        use crate::process::build::strip_verbatim_prefix;
        use crate::process::env::{preflight_check, resolve_env_config, resolve_maven_cmd};

        let working_dir = strip_verbatim_prefix(&PathBuf::from(&service.working_dir));
        let env_cfg = resolve_env_config(&service)?;
        let (program, base_args) = resolve_maven_cmd(&working_dir, &env_cfg);
        preflight_check(&env_cfg, &working_dir, &program)?;

        // 计算执行目录和模块相对路径
        let (cwd, module_rel) = resolve_cwd_and_module(
            &working_dir,
            &env_cfg.project_root,
            None,
        );

        // 打包参数：clean package，跳过测试，**不**带 repackage.skip
        let mut args: Vec<String> = base_args.to_vec();
        // 只保留并行 + 静默进度条 + 编码相关 flag，**不**用 common_mvn_flags()
        // （common_mvn_flags 含 -Dspring-boot.repackage.skip=true，打包必须保留 repackage）
        args.push("-T".into());
        args.push("1C".into());
        args.push("--no-transfer-progress".into());
        args.push("-Dmaven.test.skip=true".into());
        args.push("-DskipTests".into());
        args.push("-Dproject.build.sourceEncoding=UTF-8".into());
        args.push("-Dresource.encoding=UTF-8".into());
        args.push("clean".to_string());
        args.push("package".to_string());
        if !module_rel.is_empty() {
            args.push("-pl".into());
            args.push(module_rel.clone());
            args.push("-am".into());
        }

        let action_desc = if module_rel.is_empty() {
            "打包当前模块"
        } else {
            "打包当前模块"
        };
        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            &format!(
                "[javaboot] {}: mvn {}",
                action_desc,
                jb_core::redact::redact_argv(&args).join(" ")
            ),
        );

        // 获取 compile_pid + 取消令牌，让 stop() 能中止整个流程
        let (compile_pid, cancel) = self.operation_slot(&service.id);

        let program = program.to_string();
        let cwd_clone = cwd.clone();
        let env_cfg_clone = env_cfg.clone();
        let compile_pid_clone = compile_pid.clone();
        let cancel_clone = cancel.clone();
        let app_clone = app.clone();
        let sid_clone = service.id.clone();

        let status = tokio::task::spawn_blocking(move || {
            run_mvn_capture(
                &program,
                &args,
                &cwd_clone,
                &env_cfg_clone,
                compile_pid_clone,
                cancel_clone,
                app_clone,
                sid_clone,
            )
        })
        .await;
        if cancel.load(Ordering::Relaxed) {
            // 取消只可能来自用户点停止（含停止全部）：此时服务确实已被停止，
            // 不能恢复到打包前的 Running，否则 UI 会显示一个已死进程仍在运行。
            return Err(self.cancelled(&app, &service.id, ServiceStatus::Stopped));
        }
        let status = status
        .map_err(|e| AppError::Process(format!("Maven 任务失败: {}", e)))?
        .map_err(|e| AppError::Process(format!("Maven 执行失败: {}", e)))?;

        if !status.success() {
            // 清理 placeholder handle，避免残留阻塞后续 start()
            {
                let mut handles = self.handles.lock();
                if let Some(h) = handles.get(&service.id) {
                    if h.pid == 0 {
                        h.kill_token.store(true, Ordering::Relaxed);
                        handles.remove(&service.id);
                    }
                }
            }
            // 恢复打包前状态（运行中的服务继续运行，不因打包失败误标 Error）
            self.set_status(&app, &service.id, prev_status);
            return Err(AppError::Process(format!(
                "Maven package 失败（exit code: {:?}）",
                status.code()
            )));
        }

        // 清理 placeholder handle（打包成功后也要清理，否则会阻塞后续 start）
        {
            let mut handles = self.handles.lock();
            if let Some(h) = handles.get(&service.id) {
                if h.pid == 0 {
                    h.kill_token.store(true, Ordering::Relaxed);
                    handles.remove(&service.id);
                }
            }
        }

        // 清除 classpath 缓存（clean 已删 target，缓存失效）
        let cache = ClasspathCache::for_module(&working_dir);
        let _ = std::fs::remove_file(&cache.cp_file);
        let _ = std::fs::remove_file(&cache.key_file);

        Self::emit_log(
            &app,
            &service.id,
            LogSource::Mvn,
            "[javaboot] 打包完成",
        );
        // 恢复打包前状态（运行中的服务继续显示运行中，不误标为 Stopped）
        self.set_status(&app, &service.id, prev_status);

        // 扫描 target 目录找产物 jar（排除 *-sources.jar、*-javadoc.jar、original-*）
        let jar = find_package_jar(&working_dir);
        if let Some(ref j) = jar {
            Self::emit_log(
                &app,
                &service.id,
                LogSource::Mvn,
                &format!("[javaboot] 产物: {}", j.display()),
            );
        }

        Ok(PackageResult {
            jar_path: jar.as_ref().map(|p| p.to_string_lossy().to_string()),
            jar_size: jar.as_ref().and_then(|p| p.metadata().ok().map(|m| m.len())).unwrap_or(0),
        })
    }

    /// 批量打包项目下所有已添加的服务
    ///
    /// 逐个执行 `package_service`（串行，避免多模块并发打包争抢 target/资源）。
    /// 返回 `BatchPackageResult`，包含每个成功服务的 jar 路径。
    pub async fn package_project_services(
        &self,
        app: AppHandle,
        service_ids: &[String],
    ) -> AppResult<BatchPackageResult> {
        let mut result = BatchPackageResult::default();

        if service_ids.is_empty() {
            return Ok(result);
        }

        let total = service_ids.len();
        let epoch = self.stop_epoch.load(Ordering::SeqCst);
        // 推送开始日志到第一个服务面板（让用户看到批量进度）
        Self::emit_log(
            &app,
            &service_ids[0],
            LogSource::Mvn,
            &format!("[javaboot] 开始批量打包 {} 个服务...", total),
        );

        for (idx, sid) in service_ids.iter().enumerate() {
            if self.stop_requested(epoch) {
                Self::emit_log_static(&app, sid, "[javaboot]", "[javaboot] 批量打包已被停止中止");
                break;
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
                &format!("[javaboot] 批量打包 ({}/{})：{}", idx + 1, total, service.name),
            );

            match self.package_service(app.clone(), service).await {
                Ok(pkg) => {
                    result.succeeded.push((sid.clone(), pkg.jar_path));
                }
                Err(e) => {
                    result.failed.push((sid.clone(), e.to_string()));
                    // 不中止，继续下一个
                }
            }
        }

        Self::emit_log(
            &app,
            &service_ids[0],
            LogSource::Mvn,
            &format!(
                "[javaboot] 批量打包完成: {} 成功, {} 失败",
                result.succeeded.len(),
                result.failed.len()
            ),
        );

        Ok(result)
    }
}

// ================================================================
// classpath 替换：本地仓库 jar → 项目内 target/classes
// ================================================================

/// module_classes_map 缓存 TTL：同一项目根目录 5 秒内复用扫描结果，
/// 避免批量启动多个服务时重复遍历项目目录树。
const MODULE_MAP_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// module_classes_map 缓存：`project_root → (Instant, HashMap<artifactId, classes_path>)`
static MODULE_MAP_CACHE: Lazy<PMutex<HashMap<PathBuf, (Instant, HashMap<String, String>)>>> =
    Lazy::new(|| PMutex::new(HashMap::new()));

/// 获取带 TTL 缓存的 module_classes_map：5 秒内复用，过期后重新扫描。
/// 批量启动同一项目下多个服务时，首次调用扫描目录树并缓存，后续调用直接命中缓存。
fn get_cached_module_classes_map(root: &std::path::Path) -> std::collections::HashMap<String, String> {
    let root_canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let now = Instant::now();
    {
        let cache = MODULE_MAP_CACHE.lock();
        if let Some((ts, map)) = cache.get(&root_canonical) {
            if now.duration_since(*ts) < MODULE_MAP_TTL {
                return map.clone();
            }
        }
    }
    // 缓存 miss 或过期：重新扫描并更新缓存
    let map = build_module_classes_map(root);
    let mut cache = MODULE_MAP_CACHE.lock();
    cache.insert(root_canonical, (now, map.clone()));
    map
}

/// 扫描项目根下所有含 `target/classes` 的模块目录，建立 `artifactId → classes 路径` 映射。
///
/// 扫描深度：根下一级和两级子目录（匹配 `scs-common/scs-common-core`、`wip-eims/wip-eims-api` 等结构）。
/// artifactId 取目录名（与 Maven 默认 artifactId 一致）。
fn build_module_classes_map(root: &std::path::Path) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    scan_module_dir(root, root, &mut map, 0, 2);
    map
}

fn scan_module_dir(
    root: &std::path::Path,
    dir: &std::path::Path,
    map: &mut std::collections::HashMap<String, String>,
    depth: usize,
    max_depth: usize,
) {
    if depth > max_depth {
        return;
    }
    // 当前目录有 pom.xml 且有 target/classes → 注册
    let classes = dir.join("target").join("classes");
    if dir.join("pom.xml").exists() && classes.exists() {
        let artifact_id = dir.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if !artifact_id.is_empty() {
            map.insert(artifact_id, classes.to_string_lossy().to_string());
        }
    }
    // 递归子目录
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                // 跳过 target、node_modules、.git 等
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name == "target" || name == "node_modules" || name.starts_with('.') {
                        continue;
                    }
                }
                scan_module_dir(root, &p, map, depth + 1, max_depth);
            }
        }
    }
}

/// 尝试把本地仓库 jar 路径替换为项目内模块的 `target/classes`。
///
/// jar 路径格式：`D:\repository\com\gyyjy\wip-eims-api\1.0-SNAPSHOT\wip-eims-api-1.0-SNAPSHOT.jar`
/// 提取文件名 `wip-eims-api-1.0-SNAPSHOT.jar`，去掉版本号后得到 artifactId `wip-eims-api`。
/// 如果映射表中有该 artifactId，返回对应的 `target/classes` 路径；否则返回原路径。
///
/// `sorted_entries` 需按 artifact_id 长度降序排序，确保最长前缀优先匹配。
/// 否则当存在前缀关系（如 "foo" 和 "foo-bar"）时，HashMap 迭代顺序不确定，
/// 可能将 "foo-bar-1.0.jar" 错误匹配到 "foo" 的 classes 目录。
fn replace_with_module_classes(
    jar_path: &str,
    sorted_entries: &[(&String, &String)],
) -> String {
    // 只处理 .jar 路径
    if !jar_path.to_lowercase().ends_with(".jar") {
        return jar_path.to_string();
    }
    // 提取文件名（不含扩展名）
    let file_name = std::path::Path::new(jar_path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if file_name.is_empty() {
        return jar_path.to_string();
    }
    // 文件名格式：artifactId-version[-classifier]
    // artifactId 本身可能含 '-'（如 wip-eims-api），所以用映射表匹配：
    // 遍历已排序的 entries，找 file_name 以 "key-" 开头的
    for (artifact_id, classes_path) in sorted_entries {
        if file_name == **artifact_id || file_name.starts_with(&format!("{}-", artifact_id)) {
            return classes_path.to_string();
        }
    }
    jar_path.to_string()
}
