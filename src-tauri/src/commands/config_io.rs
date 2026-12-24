//! 配置导入/导出：把项目 + 服务 + 依赖关系打包成单文件 JSON，
//! 便于换机迁移、团队共享环境拓扑。
//!
//! - 导出：`export_config(path)` — 全量导出（敏感环境变量值脱敏为 ******，
//!   secret 标记保留；导入后本地已有同名密钥会保留原值，新服务需重新填值）
//! - 导入：`import_config(path, mode)` — mode = "merge"（按项目根路径 +
//!   服务名匹配，已存在则更新配置，不存在则新建）/ "replace"（先停止全部服务、
//!   清空后重建）；整个导入在单个事务内完成，失败整体回滚

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::db;
use crate::db::models::{Project, Service};
use crate::error::{AppError, AppResult};

/// 导出文件结构（v1）
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigBundle {
    /// 格式版本（当前 1）
    version: u32,
    exported_at: String,
    app_version: String,
    projects: Vec<Project>,
    services: Vec<Service>,
    /// 依赖关系：service_id 依赖 depends_on（ID 均指向 bundle 内的 services）
    dependencies: Vec<(String, String)>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    /// 新建项目数
    pub projects_created: usize,
    /// 新建服务数
    pub services_created: usize,
    /// 更新服务数（merge 模式下已存在服务被覆盖配置）
    pub services_updated: usize,
    /// 跳过服务数（replace 模式外的重复项等）
    pub services_skipped: usize,
}

/// 导出全部配置到 JSON 文件。
///
/// 敏感值脱敏：环境变量 JSON 中 `secret: true` 条目值导出为 `******`
/// （DPAPI 密文绑定本机用户，导出无意义且解不开）。
#[tauri::command]
pub fn export_config(path: String) -> AppResult<String> {
    if path.trim().is_empty() {
        return Err(AppError::Other("导出路径不能为空".into()));
    }
    let projects = db::list_projects()?;
    let services = db::list_services()?;
    let dependencies = db::list_all_dependencies()?
        .into_iter()
        .map(|d| (d.service_id, d.depends_on))
        .collect();

    // 敏感值脱敏（环境变量）
    let projects: Vec<Project> = projects
        .into_iter()
        .map(|mut p| {
            if let Some(ev) = &p.env_vars {
                p.env_vars = Some(crate::secret::redact_env_vars_json(ev));
            }
            p
        })
        .collect();
    let services: Vec<Service> = services
        .into_iter()
        .map(|mut s| {
            if let Some(ev) = &s.env_vars {
                s.env_vars = Some(crate::secret::redact_env_vars_json(ev));
            }
            s
        })
        .collect();

    let bundle = ConfigBundle {
        version: 1,
        exported_at: chrono::Local::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        projects,
        services,
        dependencies,
    };
    let json = serde_json::to_string_pretty(&bundle)
        .map_err(|e| AppError::Other(format!("配置序列化失败: {e}")))?;
    std::fs::write(&path, json)?;
    Ok(path)
}

/// 从 JSON 文件导入配置。
///
/// ID 策略：导入的 UUID 与本地重复概率可忽略，但为避免「同 ID 不同配置」
/// 的混乱，merge 模式下按 (project_root, service.name) 匹配已有服务——
/// 命中则更新该服务的配置字段（jvm 参数/profiles/环境变量等），
/// 未命中则用 bundle 中的原 ID 新建。
///
/// `replace` 模式会先停止全部运行中的服务并清空监听，再在单个事务内重建配置。
#[tauri::command]
pub async fn import_config(path: String, mode: String, app: AppHandle) -> AppResult<ImportReport> {
    if path.trim().is_empty() {
        return Err(AppError::Other("导入路径不能为空".into()));
    }
    if mode != "merge" && mode != "replace" {
        return Err(AppError::Other(format!(
            "未知导入模式: {}（支持 merge / replace）",
            mode
        )));
    }
    // replace：先停止全部服务，避免数据库清空后残留孤儿 Java 进程
    if mode == "replace" {
        crate::process::get_manager().stop_all(app.clone()).await?;
        crate::watcher::get_watch_manager().unwatch_all();
    }
    // 文件读取 + 解析放后台线程（大文件 fs 读）
    let path_c = path.clone();
    let bundle = tokio::task::spawn_blocking(move || -> AppResult<ConfigBundle> {
        let text = std::fs::read_to_string(&path_c)
            .map_err(|e| AppError::Other(format!("读取导入文件失败: {}", e)))?;
        let bundle: ConfigBundle = serde_json::from_str(&text)
            .map_err(|e| AppError::Other(format!("导入文件格式错误: {}", e)))?;
        if bundle.version != 1 {
            return Err(AppError::Other(format!(
                "不支持的配置版本: {}（当前支持 1）",
                bundle.version
            )));
        }
        Ok(bundle)
    })
    .await
    .map_err(|e| AppError::Other(format!("导入任务失败: {}", e)))??;

    // DB 写入：单事务完成，失败整体回滚
    let replace = mode == "replace";
    let report = tokio::task::spawn_blocking(move || -> AppResult<ImportReport> {
        let projects: Vec<db::ImportProject> = bundle
            .projects
            .iter()
            .map(|p| db::ImportProject {
                id: p.id.clone(),
                name: p.name.clone(),
                root_path: p.root_path.clone(),
                java_home: p.java_home.clone(),
                maven_home: p.maven_home.clone(),
                maven_settings: p.maven_settings.clone(),
                env_vars: p.env_vars.clone(),
            })
            .collect();
        let services: Vec<db::ImportService> = bundle
            .services
            .iter()
            .map(|s| db::ImportService {
                id: s.id.clone(),
                project_id: s.project_id.clone(),
                name: s.name.clone(),
                pom_path: s.pom_path.clone(),
                working_dir: s.working_dir.clone(),
                auto_restart: s.auto_restart,
                maven_opts: s.maven_opts.clone(),
                profiles: s.profiles.clone(),
                main_class: s.main_class.clone(),
                dev_mode: s.dev_mode,
                override_properties: s.override_properties.clone(),
                env_vars: s.env_vars.clone(),
            })
            .collect();
        let counts = db::import_config_tx(&projects, &services, &bundle.dependencies, replace)?;
        Ok(ImportReport {
            projects_created: counts.projects_created,
            services_created: counts.services_created,
            services_updated: counts.services_updated,
            services_skipped: counts.services_skipped,
        })
    })
    .await
    .map_err(|e| AppError::Other(format!("导入写入失败: {}", e)))??;
    Ok(report)
}
