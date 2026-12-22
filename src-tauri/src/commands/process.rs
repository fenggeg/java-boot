//! 进程：启动 / 停止 / 编译 / 打包 / 运行时查询 / 端口冲突刷新。
use tauri::AppHandle;
use crate::db;
use crate::db::models::ServiceRuntime;
use crate::error::AppResult;
use crate::process;

// ============================ Process ============================

#[tauri::command]
pub async fn start_service(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().start(app, service).await
}

#[tauri::command]
pub async fn stop_service(id: String, app: AppHandle) -> AppResult<()> {
    process::get_manager().stop(app, &id).await
}

#[tauri::command]
pub async fn restart_service(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().restart(app, service).await
}

#[tauri::command]
pub async fn compile_and_start(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().compile_and_start(app, service).await
}

#[tauri::command]
pub async fn recompile_and_start(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().recompile_and_start(app, service).await
}

/// 清理服务编译产物（mvn clean），不重新启动
#[tauri::command]
pub async fn clean_service(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().clean_service(app, service).await
}

/// 打包单个服务（mvn clean package -DskipTests），生成可执行 jar
#[tauri::command]
pub async fn package_service(id: String, app: AppHandle) -> AppResult<process::manager::PackageResult> {
    let service = db::get_service(&id)?;
    process::get_manager().package_service(app, service).await
}

/// 批量打包项目下所有已添加的服务（逐个打包，避免资源争抢）
#[tauri::command]
pub async fn package_project_services(
    ids: Vec<String>,
    app: AppHandle,
) -> AppResult<process::manager::BatchPackageResult> {
    process::get_manager().package_project_services(app, &ids).await
}

#[tauri::command]
pub async fn stop_all(app: AppHandle) -> AppResult<()> {
    process::get_manager().stop_all(app).await
}

/// 带依赖启动：按拓扑序先启动依赖，再启动目标服务
#[tauri::command]
pub async fn start_service_with_dependencies(id: String, app: AppHandle) -> AppResult<()> {
    let service = db::get_service(&id)?;
    process::get_manager().start_with_dependencies(app, service).await
}

/// 批量启动多个服务（一键启动项目下所有服务，含依赖编排）
#[tauri::command]
pub async fn start_services_batch(
    ids: Vec<String>,
    app: AppHandle,
) -> AppResult<process::manager::BatchStartResult> {
    process::get_manager().start_services_batch(app, &ids).await
}
/// 查询服务的直接依赖列表
#[tauri::command]
pub fn get_service_dependencies(id: String) -> AppResult<Vec<String>> {
    db::list_dependencies(&id)
}

/// 设置服务的依赖列表（全量替换）。
///
/// 写入前校验：依赖服务必须存在，且不允许形成循环依赖（保存即拒绝，
/// 而不是等到启动编排时才报错）。
#[tauri::command]
pub fn set_service_dependencies(id: String, depends_on_ids: Vec<String>) -> AppResult<()> {
    db::get_service(&id)?;
    let mut cleaned: Vec<String> = Vec::new();
    for dep in depends_on_ids {
        if dep == id || cleaned.contains(&dep) {
            continue;
        }
        db::get_service(&dep)?;
        cleaned.push(dep);
    }
    let all = db::list_all_dependencies()?;
    if would_create_cycle(&id, &cleaned, &all) {
        return Err(crate::error::AppError::Other(
            "保存失败：配置的依赖关系形成了循环依赖".into(),
        ));
    }
    db::set_dependencies(&id, &cleaned)
}

/// 以现有依赖图为基础（替换掉 `service_id` 的出边）判断新增依赖是否成环。
fn would_create_cycle(
    service_id: &str,
    depends_on: &[String],
    all: &[db::Dependency],
) -> bool {
    use std::collections::{HashMap, HashSet};
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for d in all {
        // 出边由本次写入全量替换，旧边不参与判断
        if d.service_id == service_id {
            continue;
        }
        adj.entry(d.service_id.as_str())
            .or_default()
            .push(d.depends_on.as_str());
    }
    for dep in depends_on {
        adj.entry(service_id).or_default().push(dep.as_str());
    }
    let mut stack: Vec<&str> = vec![service_id];
    let mut visited: HashSet<&str> = HashSet::new();
    while let Some(cur) = stack.pop() {
        if let Some(nexts) = adj.get(cur) {
            for next in nexts {
                if *next == service_id {
                    return true;
                }
                if visited.insert(*next) {
                    stack.push(*next);
                }
            }
        }
    }
    false
}

#[tauri::command]
pub fn get_runtime(id: String) -> ServiceRuntime {
    process::get_manager().get_runtime(&id)
}

#[tauri::command]
pub fn get_all_runtimes() -> Vec<ServiceRuntime> {
    process::get_manager().all_runtimes()
}

#[tauri::command]
pub fn refresh_port_conflicts(app: AppHandle) {
    process::get_manager().refresh_port_conflicts(&app);
}

/// 查询服务最近一次启动的阶段耗时瀑布（构建/类路径/进程启动/就绪）
#[tauri::command]
pub fn get_startup_waterfall(id: String) -> Vec<process::waterfall::PhaseTiming> {
    process::waterfall::get(&id)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn dep(a: &str, b: &str) -> db::Dependency {
        db::Dependency {
            service_id: a.to_string(),
            depends_on: b.to_string(),
        }
    }

    #[test]
    fn dependency_cycle_detection() {
        // A -> B -> C；给 C 加依赖 A 会成环
        let existing = vec![dep("A", "B"), dep("B", "C")];
        assert!(would_create_cycle("C", &["A".to_string()], &existing));
        // 给 C 加依赖 D 不成环
        assert!(!would_create_cycle("C", &["D".to_string()], &existing));
        // 自依赖已被过滤，但函数本身也应判成环
        assert!(would_create_cycle("A", &["A".to_string()], &existing));
        // 替换 A 的旧出边后 A -> C 不成环（B -> C 保留）
        assert!(!would_create_cycle("A", &["C".to_string()], &existing));
    }
}
