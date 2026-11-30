//! 配置导入/导出：把项目 + 服务 + 依赖关系打包成单文件 JSON，
//! 便于换机迁移、团队共享环境拓扑。
//!
//! - 导出：`export_config(path)` — 全量导出（敏感环境变量值脱敏为 ******，
//!   secret 标记保留，导入后需重新填值）
//! - 导入：`import_config(path, mode)` — mode = "merge"（按项目根路径 +
//!   服务名匹配，已存在则更新配置，不存在则新建）/ "replace"（清空后重建）

use serde::{Deserialize, Serialize};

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
#[tauri::command]
pub async fn import_config(path: String, mode: String) -> AppResult<ImportReport> {
    if path.trim().is_empty() {
        return Err(AppError::Other("导入路径不能为空".into()));
    }
    if mode != "merge" && mode != "replace" {
        return Err(AppError::Other(format!(
            "未知导入模式: {}（支持 merge / replace）",
            mode
        )));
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

    // DB 写入串行执行（事务安全）
    let mode_c = mode.clone();
    let report = tokio::task::spawn_blocking(move || -> AppResult<ImportReport> {
        import_bundle(&bundle, &mode_c)
    })
    .await
    .map_err(|e| AppError::Other(format!("导入写入失败: {}", e)))??;
    Ok(report)
}

fn import_bundle(bundle: &ConfigBundle, mode: &str) -> AppResult<ImportReport> {
    let mut report = ImportReport {
        projects_created: 0,
        services_created: 0,
        services_updated: 0,
        services_skipped: 0,
    };

    if mode == "replace" {
        // 清空重建：删除全部服务（含依赖）+ 项目
        let existing = db::list_services()?;
        for s in &existing {
            let _ = db::delete_service(&s.id);
        }
        let projects = db::list_projects()?;
        for p in &projects {
            let _ = db::delete_project(&p.id);
        }
    }

    // 项目：按 root_path 去重；已存在则复用本地 ID
    let mut project_id_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for p in &bundle.projects {
        let existing = db::find_project_by_path(&p.root_path)?;
        let local_id = match existing {
            Some(local) => local.id,
            None => {
                let created = db::insert_project(&p.name, &p.root_path)?;
                report.projects_created += 1;
                created.id
            }
        };
        project_id_map.insert(p.id.clone(), local_id);
    }

    // 服务：merge 按 (project_root, name) 匹配更新；否则新建
    let mut service_id_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for s in &bundle.services {
        let local_project_id = s
            .project_id
            .as_ref()
            .and_then(|pid| project_id_map.get(pid))
            .cloned();

        // merge 模式：找同名同项目服务
        let existing = if mode == "merge" {
            find_local_service(s, local_project_id.as_deref())?
        } else {
            None
        };

        let local_id = match existing {
            Some(local) => {
                // 更新配置字段（不动 id / created_at / main_class 缓存）
                db::update_service(
                    &local.id,
                    Some(&s.name),
                    Some(s.auto_restart),
                    Some(s.maven_opts.as_deref()),
                    Some(s.profiles.as_deref()),
                    Some(s.dev_mode),
                    None,
                    Some(s.override_properties.as_deref()),
                    Some(s.env_vars.as_deref()),
                )?;
                report.services_updated += 1;
                local.id
            }
            None => {
                let created = db::insert_service(
                    &s.name,
                    &s.pom_path,
                    &s.working_dir,
                    local_project_id.as_deref(),
                    s.main_class.as_deref(),
                )?;
                // 补充 maven_opts / profiles / dev_mode / 环境变量等
                db::update_service(
                    &created.id,
                    None,
                    Some(s.auto_restart),
                    Some(s.maven_opts.as_deref()),
                    Some(s.profiles.as_deref()),
                    Some(s.dev_mode),
                    None,
                    Some(s.override_properties.as_deref()),
                    Some(s.env_vars.as_deref()),
                )?;
                report.services_created += 1;
                created.id
            }
        };
        service_id_map.insert(s.id.clone(), local_id);
    }

    // 依赖：bundle 内 ID → 本地 ID 映射后写入
    for (sid, dep) in &bundle.dependencies {
        let (Some(local_sid), Some(local_dep)) = (
            service_id_map.get(sid),
            service_id_map.get(dep),
        ) else {
            continue;
        };
        if local_sid == local_dep {
            continue;
        }
        let existing_deps = db::list_dependencies(local_sid)?;
        if !existing_deps.contains(local_dep) {
            let mut all = existing_deps;
            all.push(local_dep.clone());
            db::set_dependencies(local_sid, &all)?;
        }
    }

    Ok(report)
}

/// merge 模式：找本地「同项目 + 同名」的服务（导入源的服务身份匹配）
fn find_local_service(
    imported: &Service,
    local_project_id: Option<&str>,
) -> AppResult<Option<Service>> {
    let candidates = match local_project_id {
        Some(pid) => db::list_services_by_project(pid)?,
        None => db::list_services()?,
    };
    Ok(candidates
        .into_iter()
        .find(|s| s.name == imported.name && s.project_id.as_deref() == local_project_id))
}
