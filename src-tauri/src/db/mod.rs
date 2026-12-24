pub mod models;
pub mod schema;

use chrono::Utc;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::OptionalExtension;
use std::sync::OnceLock;
use uuid::Uuid;

use crate::error::AppResult;

use models::{AppConfig, Project, Service};

// 依赖关系 pair（service_id 依赖 depends_on）
pub struct Dependency {
    pub service_id: String,
    pub depends_on: String,
}

// ================================================================
// 环境变量敏感值加解密（DPAPI，见 crate::secret）
// ================================================================

/// 读库后解密：含 `dpapi:` 前缀才做转换，避免常规路径重复序列化 JSON
fn decrypt_service_env(mut s: Service) -> Service {
    if let Some(ev) = &s.env_vars {
        if ev.contains(crate::secret::DPAPI_PREFIX) {
            s.env_vars = Some(crate::secret::decrypt_env_vars_json(ev));
        }
    }
    s
}

fn decrypt_project_env(mut p: Project) -> Project {
    if let Some(ev) = &p.env_vars {
        if ev.contains(crate::secret::DPAPI_PREFIX) {
            p.env_vars = Some(crate::secret::decrypt_env_vars_json(ev));
        }
    }
    p
}

/// 写库前加密：`secret: true` 条目值加密落库
fn encrypt_env_vars_for_store(ev: &str) -> String {
    crate::secret::encrypt_env_vars_json(ev)
}

/// 空串 / 纯空白视为「清空」→ 存 NULL。
///
/// Tauri 命令参数 `Option<Option<String>>` 无法从 JSON 区分「不修改」与「清空」，
/// 前端约定用空字符串表达清空；这里统一转成 NULL，避免库中残留空串。
fn clear_if_blank(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// 全局数据库连接池（r2d2 管理的多连接池，支持并发读取）
static DB: OnceLock<Pool<SqliteConnectionManager>> = OnceLock::new();

/// 初始化数据库，在 app setup 阶段调用一次
pub fn init() -> AppResult<()> {
    let db_dir = dirs::data_dir()
        .ok_or_else(|| crate::error::AppError::Other("无法定位数据目录".into()))?
        .join("javaboot-launcher");
    std::fs::create_dir_all(&db_dir)?;
    let db_path = db_dir.join("data.db");
    log::info!("数据库路径: {}", db_path.display());

    // 先用单连接做迁移，再建连接池
    let conn = rusqlite::Connection::open(&db_path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // 多服务并发写（run_pid/status）时避免直接抛 SQLITE_BUSY：等待最多 5s。
    conn.pragma_update(None, "busy_timeout", 5000)?;
    schema::run_migrations(&conn)?;
    drop(conn); // 迁移完成后关闭，由连接池管理后续连接

    let manager = SqliteConnectionManager::file(&db_path)
        .with_init(|c| {
            c.pragma_update(None, "journal_mode", "WAL")?;
            c.pragma_update(None, "foreign_keys", "ON")?;
            c.pragma_update(None, "busy_timeout", 5000)?;
            Ok(())
        });
    let pool = Pool::builder()
        .max_size(8)
        .build(manager)
        .map_err(|e| crate::error::AppError::Other(format!("连接池创建失败: {}", e)))?;

    DB.set(pool).map_err(|_| {
        crate::error::AppError::Other("数据库已初始化，不可重复调用".into())
    })?;
    Ok(())
}

fn with_conn<F, R>(f: F) -> AppResult<R>
where
    F: FnOnce(&rusqlite::Connection) -> AppResult<R>,
{
    let pool = DB.get().ok_or_else(|| {
        crate::error::AppError::Other("数据库未初始化".into())
    })?;
    let conn = pool.get().map_err(|e| {
        crate::error::AppError::Other(format!("获取数据库连接失败: {}", e))
    })?;
    f(&conn)
}

// ============================ Project CRUD ============================

const PROJECT_COLS: &str = "id, name, root_path, java_home, maven_home, maven_settings, env_vars, created_at";

macro_rules! row_to_project {
    ($row:expr) => {
        Project {
            id: $row.get(0)?,
            name: $row.get(1)?,
            root_path: $row.get(2)?,
            java_home: $row.get(3)?,
            maven_home: $row.get(4)?,
            maven_settings: $row.get(5)?,
            env_vars: $row.get(6)?,
            created_at: $row.get(7)?,
        }
    };
}

pub fn list_projects() -> AppResult<Vec<Project>> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM projects ORDER BY created_at", PROJECT_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| Ok(row_to_project!(row)))?;
        let mut out = vec![];
        for r in rows {
            out.push(decrypt_project_env(r?));
        }
        Ok(out)
    })
}

pub fn get_project(id: &str) -> AppResult<Project> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM projects WHERE id = ?1", PROJECT_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let p = stmt.query_row(rusqlite::params![id], |row| Ok(row_to_project!(row)))?;
        Ok(decrypt_project_env(p))
    })
}

pub fn insert_project(name: &str, root_path: &str) -> AppResult<Project> {
    let project = Project {
        id: Uuid::new_v4().to_string(),
        name: name.to_string(),
        root_path: root_path.to_string(),
        java_home: None,
        maven_home: None,
        maven_settings: None,
        env_vars: None,
        created_at: Utc::now().to_rfc3339(),
    };
    with_conn(|conn| {
        conn.execute(
            "INSERT INTO projects (id, name, root_path, java_home, maven_home, maven_settings, env_vars, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                project.id, project.name, project.root_path,
                project.java_home, project.maven_home, project.maven_settings,
                project.env_vars, project.created_at
            ],
        )?;
        Ok(())
    })?;
    Ok(project)
}

/// 按根路径找已存在的项目
pub fn find_project_by_path(root_path: &str) -> AppResult<Option<Project>> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM projects WHERE root_path = ?1", PROJECT_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let res = stmt.query_row(rusqlite::params![root_path], |row| Ok(row_to_project!(row)));
        match res {
            Ok(p) => Ok(Some(p)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    })
}

pub fn delete_project(id: &str) -> AppResult<()> {
    with_conn(|conn| {
        // 事务保证原子性：先删服务（及其运行 PID），再删项目
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM service_run_pids WHERE service_id IN (SELECT id FROM services WHERE project_id = ?1)",
            rusqlite::params![id],
        )?;
        tx.execute("DELETE FROM services WHERE project_id = ?1", rusqlite::params![id])?;
        tx.execute("DELETE FROM projects WHERE id = ?1", rusqlite::params![id])?;
        tx.commit()?;
        Ok(())
    })
}

// ============================ Service CRUD ============================

const SERVICE_COLS: &str = "id, name, pom_path, working_dir, project_id, auto_restart, maven_opts, profiles, main_class, dev_mode, override_properties, env_vars, created_at";

macro_rules! row_to_service {
    ($row:expr) => {
        Service {
            id: $row.get(0)?,
            name: $row.get(1)?,
            pom_path: $row.get(2)?,
            working_dir: $row.get(3)?,
            project_id: $row.get(4)?,
            auto_restart: $row.get::<_, i64>(5)? != 0,
            maven_opts: $row.get(6)?,
            profiles: $row.get(7)?,
            main_class: $row.get(8)?,
            dev_mode: $row.get::<_, i64>(9)? != 0,
            override_properties: $row.get(10)?,
            env_vars: $row.get(11)?,
            created_at: $row.get(12)?,
        }
    };
}

pub fn list_services() -> AppResult<Vec<Service>> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM services ORDER BY created_at", SERVICE_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| Ok(row_to_service!(row)))?;
        let mut out = vec![];
        for r in rows {
            out.push(decrypt_service_env(r?));
        }
        Ok(out)
    })
}

pub fn list_services_by_project(project_id: &str) -> AppResult<Vec<Service>> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM services WHERE project_id = ?1 ORDER BY created_at", SERVICE_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params![project_id], |row| Ok(row_to_service!(row)))?;
        let mut out = vec![];
        for r in rows {
            out.push(decrypt_service_env(r?));
        }
        Ok(out)
    })
}

pub fn get_service(id: &str) -> AppResult<Service> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM services WHERE id = ?1", SERVICE_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let s = stmt.query_row(rusqlite::params![id], |row| Ok(row_to_service!(row)))?;
        Ok(decrypt_service_env(s))
    })
}

pub fn insert_service(
    name: &str,
    pom_path: &str,
    working_dir: &str,
    project_id: Option<&str>,
    main_class: Option<&str>,
) -> AppResult<Service> {
    let service = Service {
        id: Uuid::new_v4().to_string(),
        name: name.to_string(),
        pom_path: pom_path.to_string(),
        working_dir: working_dir.to_string(),
        project_id: project_id.map(String::from),
        auto_restart: false,
        maven_opts: None,
        profiles: None,
        main_class: main_class.map(String::from),
        dev_mode: false,
        override_properties: None,
        env_vars: None,
        created_at: Utc::now().to_rfc3339(),
    };
    with_conn(|conn| {
        conn.execute(
            "INSERT INTO services (id, name, pom_path, working_dir, project_id, auto_restart, maven_opts, profiles, main_class, dev_mode, override_properties, env_vars, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            rusqlite::params![
                service.id, service.name, service.pom_path, service.working_dir,
                service.project_id, service.auto_restart as i32,
                service.maven_opts, service.profiles,
                service.main_class, service.dev_mode as i32,
                service.override_properties,
                service.env_vars,
                service.created_at
            ],
        )?;
        Ok(())
    })?;
    Ok(service)
}

/// 判断 pom_path 是否已添加为服务
pub fn find_service_by_pom(pom_path: &str) -> AppResult<Option<Service>> {
    with_conn(|conn| {
        let sql = format!("SELECT {} FROM services WHERE pom_path = ?1", SERVICE_COLS);
        let mut stmt = conn.prepare(&sql)?;
        let res = stmt.query_row(rusqlite::params![pom_path], |row| Ok(row_to_service!(row)));
        match res {
            Ok(s) => Ok(Some(s)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    })
}

pub fn update_service(
    id: &str,
    name: Option<&str>,
    auto_restart: Option<bool>,
    maven_opts: Option<Option<&str>>,
    profiles: Option<Option<&str>>,
    dev_mode: Option<bool>,
    main_class: Option<Option<&str>>,
    override_properties: Option<Option<&str>>,
    env_vars: Option<Option<&str>>,
) -> AppResult<()> {
    with_conn(|conn| {
        let mut sets: Vec<String> = vec![];
        // 用 rusqlite::types::Value 统一参数类型，避免 Box<dyn ToSql> 的 trait 对象问题
        let mut values: Vec<rusqlite::types::Value> = vec![];

        if let Some(n) = name {
            sets.push("name = ?".to_string());
            values.push(n.to_string().into());
        }
        if let Some(ar) = auto_restart {
            sets.push("auto_restart = ?".to_string());
            values.push((ar as i32).into());
        }
        if let Some(mo) = maven_opts {
            sets.push("maven_opts = ?".to_string());
            values.push(mo.and_then(clear_if_blank).into());
        }
        if let Some(pf) = profiles {
            sets.push("profiles = ?".to_string());
            values.push(pf.and_then(clear_if_blank).into());
        }
        if let Some(dm) = dev_mode {
            sets.push("dev_mode = ?".to_string());
            values.push((dm as i32).into());
        }
        if let Some(mc) = main_class {
            sets.push("main_class = ?".to_string());
            values.push(mc.and_then(clear_if_blank).into());
        }
        if let Some(op) = override_properties {
            sets.push("override_properties = ?".to_string());
            values.push(op.and_then(clear_if_blank).into());
        }
        if let Some(ev) = env_vars {
            sets.push("env_vars = ?".to_string());
            // 空串 = 清空；非空：敏感条目 DPAPI 加密后落库
            let stored = ev.and_then(|s| clear_if_blank(s).map(|v| encrypt_env_vars_for_store(&v)));
            values.push(stored.into());
        }

        if sets.is_empty() {
            return Ok(());
        }

        values.push(id.to_string().into());
        let sql = format!(
            "UPDATE services SET {} WHERE id = ?",
            sets.join(", ")
        );
        let params: Vec<&dyn rusqlite::types::ToSql> = values.iter().map(|v| v as &dyn rusqlite::types::ToSql).collect();
        conn.execute(&sql, params.as_slice())?;
        Ok(())
    })
}

/// 快速写入主类（探测到后内部缓存，失败不阻断启动）
pub fn set_service_main_class(id: &str, main_class: &str) -> AppResult<()> {
    with_conn(|conn| {
        conn.execute(
            "UPDATE services SET main_class = ?1 WHERE id = ?2",
            rusqlite::params![main_class, id],
        )?;
        Ok(())
    })
}

/// 更新项目级 JDK / Maven / Maven 配置文件 / 环境变量配置
pub fn update_project_env(
    id: &str,
    java_home: Option<Option<&str>>,
    maven_home: Option<Option<&str>>,
    maven_settings: Option<Option<&str>>,
    env_vars: Option<Option<&str>>,
) -> AppResult<()> {
    with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        if let Some(jh) = java_home {
            // 空串 = 清空（存 NULL），恢复「使用系统默认」
            let cleaned = jh.filter(|s| !s.trim().is_empty());
            tx.execute(
                "UPDATE projects SET java_home = ?1 WHERE id = ?2",
                rusqlite::params![cleaned, id],
            )?;
        }
        if let Some(mh) = maven_home {
            let cleaned = mh.filter(|s| !s.trim().is_empty());
            tx.execute(
                "UPDATE projects SET maven_home = ?1 WHERE id = ?2",
                rusqlite::params![cleaned, id],
            )?;
        }
        if let Some(ms) = maven_settings {
            // 空串 = 清空（存 NULL），恢复使用 Maven 默认 settings.xml
            let cleaned = ms.filter(|s| !s.trim().is_empty());
            tx.execute(
                "UPDATE projects SET maven_settings = ?1 WHERE id = ?2",
                rusqlite::params![cleaned, id],
            )?;
        }
        if let Some(ev) = env_vars {
            // 空串 = 清空；非空：敏感条目 DPAPI 加密后落库
            let stored = ev.and_then(|s| clear_if_blank(s).map(|v| encrypt_env_vars_for_store(&v)));
            tx.execute(
                "UPDATE projects SET env_vars = ?1 WHERE id = ?2",
                rusqlite::params![stored, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

pub fn delete_service(id: &str) -> AppResult<()> {
    // 确保外键约束生效
    with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM services WHERE id = ?1", rusqlite::params![id])?;
        tx.execute(
            "DELETE FROM service_run_pids WHERE service_id = ?1",
            rusqlite::params![id],
        )?;
        // service_dependencies 的 FK 是 ON DELETE CASCADE，但 SQLite 的
        // unchecked_transaction 下 PRAGMA foreign_keys=ON 已在连接初始化时设置，
        // 所以服务删除后依赖行会自动清理。这里显式删一次更保险。
        tx.execute(
            "DELETE FROM service_dependencies WHERE service_id = ?1 OR depends_on = ?1",
            rusqlite::params![id],
        )?;
        tx.commit()?;
        Ok(())
    })
}

// ============================ Service Dependencies ============================

/// 查询某个服务的直接依赖列表（depends_on IDs）
pub fn list_dependencies(service_id: &str) -> AppResult<Vec<String>> {
    with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT depends_on FROM service_dependencies WHERE service_id = ?1 ORDER BY depends_on",
        )?;
        let rows = stmt.query_map(rusqlite::params![service_id], |row| {
            row.get::<_, String>(0)
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

/// 查询全部依赖关系
pub fn list_all_dependencies() -> AppResult<Vec<Dependency>> {
    with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT service_id, depends_on FROM service_dependencies",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Dependency {
                service_id: row.get(0)?,
                depends_on: row.get(1)?,
            })
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

/// 全量替换某个服务的依赖列表（先删后插，事务保护）
pub fn set_dependencies(service_id: &str, depends_on_ids: &[String]) -> AppResult<()> {
    with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM service_dependencies WHERE service_id = ?1",
            rusqlite::params![service_id],
        )?;
        for dep in depends_on_ids {
            // 不允许自引用
            if dep == service_id {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO service_dependencies (service_id, depends_on) VALUES (?1, ?2)",
                rusqlite::params![service_id, dep],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

// ============================ 配置导入/导出（事务） ============================

/// 导入文件中的项目数据（由 commands::config_io 转换后传入）
#[derive(Debug, Clone)]
pub struct ImportProject {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub java_home: Option<String>,
    pub maven_home: Option<String>,
    pub maven_settings: Option<String>,
    pub env_vars: Option<String>,
}

/// 导入文件中的服务数据
#[derive(Debug, Clone)]
pub struct ImportService {
    pub id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub pom_path: String,
    pub working_dir: String,
    pub auto_restart: bool,
    pub maven_opts: Option<String>,
    pub profiles: Option<String>,
    pub main_class: Option<String>,
    pub dev_mode: bool,
    pub override_properties: Option<String>,
    pub env_vars: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ImportCounts {
    pub projects_created: usize,
    pub services_created: usize,
    pub services_updated: usize,
    pub services_skipped: usize,
}

fn decrypt_env_raw(raw: Option<String>) -> Option<String> {
    raw.map(|ev| {
        if ev.contains(crate::secret::DPAPI_PREFIX) {
            crate::secret::decrypt_env_vars_json(&ev)
        } else {
            ev
        }
    })
}

/// 在单个事务内导入配置。
///
/// - `replace = true`：清空全部项目/服务/依赖后重建
/// - `replace = false`（merge）：项目按 `root_path` 匹配，服务按 `(project, name)` 匹配
/// - 环境变量按 key 合并：导入文件中的 `******` 占位符不会覆盖本地密钥
/// - 依赖关系对导入过的服务做全量同步（不再只追加）
pub fn import_config_tx(
    projects: &[ImportProject],
    services: &[ImportService],
    dependencies: &[(String, String)],
    replace: bool,
) -> AppResult<ImportCounts> {
    with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let mut counts = ImportCounts::default();

        if replace {
            tx.execute("DELETE FROM service_dependencies", [])?;
            tx.execute("DELETE FROM service_run_pids", [])?;
            tx.execute("DELETE FROM services", [])?;
            tx.execute("DELETE FROM projects", [])?;
        }

        // ---- 项目 ----
        let mut project_map: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for p in projects {
            let existing = tx
                .query_row(
                    "SELECT id, java_home, maven_home, maven_settings, env_vars FROM projects WHERE root_path = ?1",
                    rusqlite::params![p.root_path],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                        ))
                    },
                )
                .optional()?;
            let local_id = match existing {
                Some((id, local_jh, local_mh, local_ms, local_env_raw)) => {
                    let local_plain = decrypt_env_raw(local_env_raw);
                    let merged_env = crate::secret::merge_env_vars_json(
                        p.env_vars.as_deref(),
                        local_plain.as_deref(),
                    );
                    let stored_env = merged_env.map(|s| encrypt_env_vars_for_store(&s));
                    // 路径与本机环境强相关：本机已有则保留，仅在缺失时用导入值补全
                    let jh = local_jh
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| p.java_home.clone().filter(|s| !s.trim().is_empty()));
                    let mh = local_mh
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| p.maven_home.clone().filter(|s| !s.trim().is_empty()));
                    let ms = local_ms
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| p.maven_settings.clone().filter(|s| !s.trim().is_empty()));
                    tx.execute(
                        "UPDATE projects SET java_home = ?1, maven_home = ?2, maven_settings = ?3, env_vars = ?4 WHERE id = ?5",
                        rusqlite::params![jh, mh, ms, stored_env, id],
                    )?;
                    id
                }
                None => {
                    let id = Uuid::new_v4().to_string();
                    let merged_env =
                        crate::secret::merge_env_vars_json(p.env_vars.as_deref(), None);
                    let stored_env = merged_env.map(|s| encrypt_env_vars_for_store(&s));
                    tx.execute(
                        "INSERT INTO projects (id, name, root_path, java_home, maven_home, maven_settings, env_vars, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                        rusqlite::params![
                            id,
                            p.name,
                            p.root_path,
                            p.java_home,
                            p.maven_home,
                            p.maven_settings,
                            stored_env,
                            Utc::now().to_rfc3339()
                        ],
                    )?;
                    counts.projects_created += 1;
                    id
                }
            };
            project_map.insert(p.id.clone(), local_id);
        }

        // ---- 服务 ----
        let mut service_map: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut touched: Vec<String> = Vec::new();
        for s in services {
            let local_project_id = match &s.project_id {
                Some(pid) => match project_map.get(pid) {
                    Some(v) => Some(v.clone()),
                    None => {
                        // 服务引用了导入文件中不存在的项目：跳过并计数
                        counts.services_skipped += 1;
                        continue;
                    }
                },
                None => None,
            };
            let existing = if replace {
                None
            } else {
                // SQLite 中 `IS` 可安全比较 NULL 与非 NULL
                tx.query_row(
                    "SELECT id, env_vars FROM services WHERE name = ?1 AND project_id IS ?2",
                    rusqlite::params![s.name, local_project_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .optional()?
            };
            let local_id = match existing {
                Some((id, local_env_raw)) => {
                    let local_plain = decrypt_env_raw(local_env_raw);
                    let merged = crate::secret::merge_env_vars_json(
                        s.env_vars.as_deref(),
                        local_plain.as_deref(),
                    );
                    let stored = merged.map(|v| encrypt_env_vars_for_store(&v));
                    tx.execute(
                        "UPDATE services SET auto_restart=?1, maven_opts=?2, profiles=?3, dev_mode=?4, override_properties=?5, env_vars=?6 WHERE id=?7",
                        rusqlite::params![
                            s.auto_restart as i32,
                            s.maven_opts,
                            s.profiles,
                            s.dev_mode as i32,
                            s.override_properties,
                            stored,
                            id
                        ],
                    )?;
                    counts.services_updated += 1;
                    id
                }
                None => {
                    let id = Uuid::new_v4().to_string();
                    let merged =
                        crate::secret::merge_env_vars_json(s.env_vars.as_deref(), None);
                    let stored = merged.map(|v| encrypt_env_vars_for_store(&v));
                    tx.execute(
                        "INSERT INTO services (id, name, pom_path, working_dir, project_id, auto_restart, maven_opts, profiles, main_class, dev_mode, override_properties, env_vars, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                        rusqlite::params![
                            id,
                            s.name,
                            s.pom_path,
                            s.working_dir,
                            local_project_id,
                            s.auto_restart as i32,
                            s.maven_opts,
                            s.profiles,
                            s.main_class,
                            s.dev_mode as i32,
                            s.override_properties,
                            stored,
                            Utc::now().to_rfc3339()
                        ],
                    )?;
                    counts.services_created += 1;
                    id
                }
            };
            service_map.insert(s.id.clone(), local_id.clone());
            if !touched.contains(&local_id) {
                touched.push(local_id);
            }
        }

        // ---- 依赖：对导入过的服务全量替换（bundle 内 ID → 本地 ID） ----
        let mut dep_map: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (sid, dep) in dependencies {
            let (Some(ls), Some(ld)) = (service_map.get(sid), service_map.get(dep)) else {
                continue;
            };
            if ls == ld {
                continue;
            }
            let entry = dep_map.entry(ls.clone()).or_default();
            if !entry.contains(ld) {
                entry.push(ld.clone());
            }
        }
        for local_sid in &touched {
            tx.execute(
                "DELETE FROM service_dependencies WHERE service_id = ?1",
                rusqlite::params![local_sid],
            )?;
            if let Some(deps) = dep_map.get(local_sid) {
                for dep in deps {
                    tx.execute(
                        "INSERT OR IGNORE INTO service_dependencies (service_id, depends_on) VALUES (?1, ?2)",
                        rusqlite::params![local_sid, dep],
                    )?;
                }
            }
        }

        tx.commit()?;
        Ok(counts)
    })
}

// ============================ Config ============================

pub fn load_config() -> AppResult<AppConfig> {
    let mut cfg = AppConfig::default();
    with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT key, value FROM app_config")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for r in rows {
            let (k, v) = r?;
            match k.as_str() {
                "port_refresh_interval_secs" => {
                    cfg.port_refresh_interval_secs = v.parse().unwrap_or(2)
                }
                "stop_on_compile_fail" => cfg.stop_on_compile_fail = v == "true",
                "auto_restart_debounce_secs" => {
                    cfg.auto_restart_debounce_secs = v.parse().unwrap_or(3)
                }
                "log_buffer_lines" => cfg.log_buffer_lines = v.parse().unwrap_or(10000),
                "stop_all_on_exit" => cfg.stop_all_on_exit = v == "true",
                "dev_lazy_init" => cfg.dev_lazy_init = v == "true",
                "close_to_tray" => cfg.close_to_tray = v == "true",
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(cfg)
}

pub fn save_config(cfg: &AppConfig) -> AppResult<()> {
    with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let pairs = [
            ("port_refresh_interval_secs", cfg.port_refresh_interval_secs.to_string()),
            ("stop_on_compile_fail", cfg.stop_on_compile_fail.to_string()),
            ("auto_restart_debounce_secs", cfg.auto_restart_debounce_secs.to_string()),
            ("log_buffer_lines", cfg.log_buffer_lines.to_string()),
            ("stop_all_on_exit", cfg.stop_all_on_exit.to_string()),
            ("dev_lazy_init", cfg.dev_lazy_init.to_string()),
            ("close_to_tray", cfg.close_to_tray.to_string()),
        ];
        for (k, v) in pairs {
            tx.execute(
                "INSERT INTO app_config (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                rusqlite::params![k, v],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

// ============================ Run PID tracking ============================

pub fn save_run_pid(service_id: &str, pid: u32) -> AppResult<()> {
    with_conn(|conn| {
        conn.execute(
            "INSERT INTO service_run_pids (service_id, pid, started_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(service_id) DO UPDATE SET pid = ?2, started_at = ?3",
            rusqlite::params![service_id, pid, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    })
}

pub fn clear_run_pid(service_id: &str) -> AppResult<()> {
    with_conn(|conn| {
        conn.execute(
            "DELETE FROM service_run_pids WHERE service_id = ?1",
            rusqlite::params![service_id],
        )?;
        Ok(())
    })
}

/// 加载所有持久化的运行 PID
pub fn load_all_run_pids() -> AppResult<Vec<(String, u32, String)>> {
    with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT service_id, pid, started_at FROM service_run_pids",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::clear_if_blank;

    #[test]
    fn clear_if_blank_maps_empty_to_none() {
        assert_eq!(clear_if_blank(""), None);
        assert_eq!(clear_if_blank("   \t\n"), None);
        assert_eq!(clear_if_blank(" -Xmx512m "), Some(" -Xmx512m ".to_string()));
    }
}
