//! 诊断包：一键导出环境、配置、运行态与最近日志，便于排障。
//!
//! 输出为单文件 JSON（避免引入 zip 依赖），前端通过保存对话框选择路径。
//! 所有敏感值均复用 `jb_core::redact`，不会导出明文密码。

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use tauri::State;

use crate::db;
use crate::db::models::{AppConfig, Project, Service, ServiceRuntime};
use crate::error::{AppError, AppResult};
use crate::ipc::IpcState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyPair {
    pub service_id: String,
    pub depends_on: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonDiag {
    pub connected: bool,
    pub hello: Option<jb_core::protocol::HelloResult>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsBundle {
    pub generated_at: String,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub data_dir: String,
    pub daemon: DaemonDiag,
    pub config: AppConfig,
    pub projects: Vec<Project>,
    pub services: Vec<Service>,
    pub dependencies: Vec<DependencyPair>,
    pub runtimes: Vec<ServiceRuntime>,
    pub env: Vec<(String, String)>,
    /// 最近 200 行 launcher 日志。
    pub log_tail: String,
}

fn launcher_data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("javaboot-launcher")
}

fn read_tail(path: &std::path::Path, max_lines: usize) -> String {
    let Ok(content) = std::fs::read_to_string(path) else {
        return format!("（无法读取 {}）", path.display());
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    // 日志行可能包含内嵌密码/令牌（如历史版本打印的启动命令），导出前逐行脱敏
    lines[start..]
        .iter()
        .map(|l| jb_core::redact::redact_value_content(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 关键环境变量：仅导出排障常用项，PATH 截断避免诊断包过大。
fn env_snapshot() -> Vec<(String, String)> {
    let keys = ["JAVA_HOME", "MAVEN_HOME", "M2_HOME", "USERPROFILE", "PROCESSOR_ARCHITECTURE"];
    let mut out: Vec<(String, String)> = keys
        .iter()
        .map(|k| (k.to_string(), std::env::var(k).unwrap_or_else(|_| "<未设置>".into())))
        .collect();
    let path = std::env::var("PATH").unwrap_or_default();
    let path_preview = if path.chars().count() > 4000 {
        format!("{}…（共 {} 字符，已截断）", path.chars().take(4000).collect::<String>(), path.chars().count())
    } else {
        path
    };
    out.push(("PATH".into(), path_preview));
    out
}

fn build_bundle(state: &IpcState) -> AppResult<DiagnosticsBundle> {
    let config = db::load_config().unwrap_or_default();
    // db 读路径已把 env_vars 解密为明文，导出前统一脱敏，避免敏感值随诊断包外泄。
    let mut projects = db::list_projects().unwrap_or_default();
    for p in &mut projects {
        if let Some(ev) = p.env_vars.as_deref() {
            p.env_vars = Some(crate::secret::redact_env_vars_json(ev));
        }
    }
    let mut services = db::list_services().unwrap_or_default();
    for s in &mut services {
        if let Some(ev) = s.env_vars.as_deref() {
            s.env_vars = Some(crate::secret::redact_env_vars_json(ev));
        }
    }
    let dependencies = db::list_all_dependencies()
        .unwrap_or_default()
        .into_iter()
        .map(|d| DependencyPair {
            service_id: d.service_id,
            depends_on: d.depends_on,
        })
        .collect();
    let runtimes = crate::process::get_manager().all_runtimes();
    let log_tail = read_tail(&launcher_data_dir().join("javaboot.log"), 200);

    Ok(DiagnosticsBundle {
        generated_at: chrono::Local::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        data_dir: launcher_data_dir().to_string_lossy().to_string(),
        daemon: DaemonDiag {
            connected: state.is_connected(),
            hello: state.hello.borrow().clone(),
        },
        config,
        projects,
        services,
        dependencies,
        runtimes,
        env: env_snapshot(),
        log_tail,
    })
}

/// 生成诊断 JSON 字符串（前端可直接展示或保存）。
#[tauri::command]
pub fn collect_diagnostics(state: State<'_, Arc<IpcState>>) -> AppResult<String> {
    let bundle = build_bundle(&state)?;
    serde_json::to_string_pretty(&bundle)
        .map_err(|e| AppError::Other(format!("诊断包序列化失败: {e}")))
}

/// 将诊断 JSON 写入指定路径，返回实际写入路径。
#[tauri::command]
pub fn export_diagnostics(state: State<'_, Arc<IpcState>>, path: String) -> AppResult<String> {
    if path.trim().is_empty() {
        return Err(AppError::Other("导出路径不能为空".into()));
    }
    let bundle = build_bundle(&state)?;
    let json = serde_json::to_string_pretty(&bundle)
        .map_err(|e| AppError::Other(format!("诊断包序列化失败: {e}")))?;
    if let Some(dir) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, json)?;
    Ok(path)
}
