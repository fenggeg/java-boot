//! 运行事实存储：SQLite(WAL) 三表。
//!
//! 表结构与 ADR-0001 决策 3 完全一致。同步内层用阻塞 `rusqlite`，所有公开的异步
//! 方法通过 `spawn_blocking` 将任务委托到阻塞线程，绝不在 async 上下文直接做阻塞 IO。
//!
//! 线程安全说明：`rusqlite::Connection` 是 `Send` 而非 `Sync`，故用
//! `parking_lot::Mutex<Connection>` 包住，使 `Store: Send + Sync`，
//! 可整体放进 `Arc` 供各服务共享。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};

use jb_core::model::{LogLine, ProcessSpec, Stream};
use tokio::task::spawn_blocking;

use crate::error::{Error, Result};

/// 默认数据目录下的 DB 文件名。
pub const DB_FILE: &str = "daemon.db";

pub struct Store {
    conn: Mutex<Connection>,
    /// 每个 run 已落库的日志字节数（近似：body.len()+1）。
    /// 用于在写入时低成本判断是否超过 `LOG_RUN_MAX_BYTES`，避免每条都 `SUM()`。
    run_bytes: Mutex<HashMap<i64, i64>>,
}

impl Store {
    /// 打开（或创建）数据库并建表。返回 `Arc<Store>`。
    pub fn open(db_path: &Path) -> Result<Arc<Store>> {
        if let Some(dir) = db_path.parent() {
            std::fs::create_dir_all(dir).map_err(Error::Io)?;
        }
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        migrate_schema(&conn)?;
        Ok(Arc::new(Store {
            conn: Mutex::new(conn),
            run_bytes: Mutex::new(HashMap::new()),
        }))
    }

    /// daemon 默认数据目录：`%LOCALAPPDATA%\javaboot-daemon`。
    pub fn default_dir() -> PathBuf {
        dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("javaboot-daemon")
    }

    /// 默认 DB 完整路径。
    pub fn default_db_path() -> PathBuf {
        Self::default_dir().join(DB_FILE)
    }
}

/// 当前 daemon 数据库 schema 版本（写入 `PRAGMA user_version`）。
///
/// 后续新增/修改表结构时：递增此值并在此处按 `version < N` 追加迁移步骤。
const DAEMON_SCHEMA_VERSION: i64 = 1;

/// 版本化迁移：新库建表；旧库按版本补迁移；高版本库拒绝打开防止降级损坏数据。
fn migrate_schema(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > DAEMON_SCHEMA_VERSION {
        return Err(Error::Other(format!(
            "daemon 数据库版本 {} 高于当前支持的 {}，请升级 launcher/daemon",
            version, DAEMON_SCHEMA_VERSION
        )));
    }
    if version < 1 {
        conn.execute_batch(SCHEMA)?;
    }
    // v1 之后的增量迁移写在这里（保持幂等，按版本顺序执行）。
    if version < DAEMON_SCHEMA_VERSION {
        conn.execute_batch(&format!("PRAGMA user_version = {}", DAEMON_SCHEMA_VERSION))?;
    }
    Ok(())
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS process_spec (
    run_id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL,
    module_name TEXT NOT NULL,
    main_class TEXT,
    classpath_key TEXT,
    jvm_args TEXT,
    env_vars TEXT,
    working_dir TEXT,
    dev_mode INTEGER,
    auto_restart INTEGER,
    log_file TEXT,
    launcher_version TEXT,
    startup_port INTEGER,
    created_at INTEGER
);

CREATE TABLE IF NOT EXISTS service_run (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT,
    module_name TEXT,
    pid INTEGER,
    started_at INTEGER,
    exit_code INTEGER,
    exit_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_run_module ON service_run(project_id, module_name);

CREATE TABLE IF NOT EXISTS service_log (
    run_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    stream TEXT NOT NULL,
    level TEXT,
    body TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS scan_cache (
    project_key TEXT PRIMARY KEY,
    modules_json TEXT NOT NULL,
    scanned_at INTEGER NOT NULL
);
"#;

// ---------------------------------------------------------------------------
// 同步内层（须在 spawn_blocking 线程内调用）
// ---------------------------------------------------------------------------
impl Store {
    fn _insert_run(&self, project_id: &str, module_name: &str) -> Result<i64> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO service_run (project_id, module_name, started_at) VALUES (?1, ?2, ?3)",
            params![project_id, module_name, jb_core::model::now_ms()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn _insert_spec(&self, spec: &ProcessSpec) -> Result<()> {
        self.conn.lock().execute(
            "INSERT OR REPLACE INTO process_spec (
                run_id, project_id, module_name, main_class, classpath_key,
                jvm_args, env_vars, working_dir, dev_mode, auto_restart,
                log_file, launcher_version, startup_port, created_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                spec.run_id,
                spec.project_id,
                spec.module_name,
                spec.main_class,
                spec.classpath_key,
                spec.jvm_args,
                spec.env_vars,
                spec.working_dir,
                i64::from(spec.dev_mode),
                i64::from(spec.auto_restart),
                spec.log_file,
                spec.launcher_version,
                spec.startup_port,
                spec.created_at,
            ],
        )?;
        Ok(())
    }

    fn _set_run_pid(&self, run_id: i64, pid: u32) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE service_run SET pid = ?1 WHERE id = ?2",
            params![i64::from(pid), run_id],
        )?;
        Ok(())
    }

    fn _finish_run(&self, run_id: i64, exit_code: i32) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE service_run SET exit_code = ?1, exit_at = ?2
             WHERE id = ?3 AND exit_at IS NULL",
            params![exit_code, jb_core::model::now_ms(), run_id],
        )?;
        Ok(())
    }

    fn _write_logs(&self, lines: &[LogLine]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        // 单事务批量写入：500 条/批时可减少 2 个数量级的 fsync 次数。
        {
            let conn = self.conn.lock();
            let tx = conn.unchecked_transaction()?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO service_log (run_id, seq, ts, stream, level, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for l in lines {
                    stmt.execute(params![
                        l.run_id,
                        l.seq,
                        l.ts,
                        stream_str(l.stream),
                        l.level,
                        l.body,
                    ])?;
                }
            }
            tx.commit()?;
        }

        // 字节账本 + 超限裁剪（ADR：单 run > 50MB 保留首尾各 5MB）。
        let mut per_run: HashMap<i64, i64> = HashMap::new();
        for l in lines {
            *per_run.entry(l.run_id).or_insert(0) += l.body.len() as i64 + 1;
        }
        let mut bytes = self.run_bytes.lock();
        for (run_id, delta) in per_run {
            let total = bytes
                .entry(run_id)
                .or_insert_with(|| self._run_bytes(run_id).unwrap_or(0));
            *total += delta;
            if *total > jb_core::consts::LOG_RUN_MAX_BYTES {
                match self._truncate_run(run_id) {
                    Ok(new_total) => {
                        log::info!(
                            "run {run_id} 日志超过 {}MB，已裁剪中间段（保留首尾各 {}MB）",
                            jb_core::consts::LOG_RUN_MAX_BYTES / 1024 / 1024,
                            jb_core::consts::LOG_RUN_KEEP_HEAD_TAIL_BYTES / 1024 / 1024
                        );
                        bytes.insert(run_id, new_total);
                    }
                    Err(e) => log::warn!("run {run_id} 日志裁剪失败: {e}"),
                }
            }
        }
        Ok(())
    }

    /// 统计某个 run 的日志字节数（首次使用 / 账本丢失时校准）。
    fn _run_bytes(&self, run_id: i64) -> Result<i64> {
        let conn = self.conn.lock();
        let n: i64 = conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(body) + 1), 0) FROM service_log WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 裁剪单个 run 的中间日志，保留首尾各 `LOG_RUN_KEEP_HEAD_TAIL_BYTES`，
    /// 并在中间插入一条 `[TRUNCATED]` 标记。返回裁剪后的近似字节数。
    fn _truncate_run(&self, run_id: i64) -> Result<i64> {
        let keep = jb_core::consts::LOG_RUN_KEEP_HEAD_TAIL_BYTES;
        let conn = self.conn.lock();

        // 用窗口函数求「累计字节 ≤ keep」的首段边界与尾段边界。
        let head_seq: Option<i64> = conn
            .query_row(
                "SELECT seq FROM (
                     SELECT seq, SUM(LENGTH(body) + 1) OVER (ORDER BY seq ASC) AS cum
                     FROM service_log WHERE run_id = ?1
                 ) WHERE cum <= ?2 ORDER BY seq DESC LIMIT 1",
                params![run_id, keep],
                |r| r.get(0),
            )
            .optional()?;
        let tail_seq: Option<i64> = conn
            .query_row(
                "SELECT seq FROM (
                     SELECT seq, SUM(LENGTH(body) + 1) OVER (ORDER BY seq DESC) AS cum
                     FROM service_log WHERE run_id = ?1
                 ) WHERE cum <= ?2 ORDER BY seq ASC LIMIT 1",
                params![run_id, keep],
                |r| r.get(0),
            )
            .optional()?;

        let (Some(head), Some(tail)) = (head_seq, tail_seq) else {
            // 数据量不足/查询失败：保持现状，等下一批再试。
            return self._run_bytes_locked(&conn, run_id);
        };
        if head + 1 >= tail {
            // 首尾已相邻，没有可裁剪的中间段。
            return self._run_bytes_locked(&conn, run_id);
        }

        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM service_log WHERE run_id = ?1 AND seq > ?2 AND seq < ?3",
            params![run_id, head, tail],
        )?;
        // 在被删区间起点插入标记（seq 使用 head+1，已被删除）。
        tx.execute(
            "INSERT OR IGNORE INTO service_log (run_id, seq, ts, stream, level, body)
             VALUES (?1, ?2, ?3, 'stdout', NULL, ?4)",
            params![
                run_id,
                head + 1,
                jb_core::model::now_ms(),
                "[TRUNCATED] 单次运行日志超过 50MB，已保留首尾各约 5MB；更早的中间内容已丢弃。"
            ],
        )?;
        tx.commit()?;
        self._run_bytes_locked(&conn, run_id)
    }

    /// 调用方已持有 `conn` 锁时的字节统计。
    fn _run_bytes_locked(&self, conn: &Connection, run_id: i64) -> Result<i64> {
        let n: i64 = conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(body) + 1), 0) FROM service_log WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    fn _tail(&self, run_id: i64, after_seq: i64, limit: usize) -> Result<(i64, Vec<LogLine>)> {
        let cap = lim(limit, 5000);
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT run_id, seq, ts, stream, level, body
             FROM service_log WHERE run_id = ?1 AND seq > ?2
             ORDER BY seq ASC LIMIT ?3",
        )?;
        let mut rows = stmt.query(params![run_id, after_seq, cap as i64])?;
        let mut entries = Vec::with_capacity(cap as usize);
        while let Some(r) = rows.next()? {
            let run: i64 = r.get(0)?;
            let seq: i64 = r.get(1)?;
            let ts: i64 = r.get(2)?;
            let stream_raw: String = r.get(3)?;
            let level: Option<String> = r.get(4)?;
            let body: String = r.get(5)?;
            entries.push(LogLine {
                run_id: run,
                seq,
                ts,
                stream: parse_stream(&stream_raw),
                level,
                body,
            });
        }
        let next_seq = entries.last().map(|l| l.seq).unwrap_or(after_seq);
        Ok((next_seq, entries))
    }

    fn _get_spec(&self, run_id: i64) -> Result<Option<ProcessSpec>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT run_id, project_id, module_name, main_class, classpath_key,
                    jvm_args, env_vars, working_dir, dev_mode, auto_restart,
                    log_file, launcher_version, startup_port, created_at
             FROM process_spec WHERE run_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![run_id], |r| {
            Ok(ProcessSpec {
                run_id: r.get(0)?,
                project_id: r.get(1)?,
                module_name: r.get(2)?,
                main_class: r.get(3)?,
                classpath_key: r.get(4)?,
                jvm_args: r.get(5)?,
                env_vars: r.get(6)?,
                working_dir: r.get(7)?,
                dev_mode: r.get::<_, i64>(8)? != 0,
                auto_restart: r.get::<_, i64>(9)? != 0,
                log_file: r.get(10)?,
                launcher_version: r.get(11)?,
                startup_port: r.get(12)?,
                created_at: r.get(13)?,
            })
        })?;
        rows.next().transpose().map_err(Error::from)
    }

    fn _cleanup(&self, retention_days: i64) -> Result<()> {
        let cutoff_ms = jb_core::model::now_ms() - retention_days * 86_400_000;
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM service_log WHERE ts < ?1",
            params![cutoff_ms],
        )?;
        conn.execute(
            "DELETE FROM service_run WHERE exit_at IS NOT NULL AND exit_at < ?1",
            params![cutoff_ms],
        )?;
        // 孤儿 spec（对应 run 已被删除）
        conn.execute(
            "DELETE FROM process_spec WHERE run_id NOT IN (SELECT id FROM service_run)",
            [],
        )?;
        Ok(())
    }

    fn _list_specs_all(&self) -> Result<Vec<ProcessSpec>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT run_id, project_id, module_name, main_class, classpath_key,
                    jvm_args, env_vars, working_dir, dev_mode, auto_restart,
                    log_file, launcher_version, startup_port, created_at
             FROM process_spec",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ProcessSpec {
                run_id: r.get(0)?,
                project_id: r.get(1)?,
                module_name: r.get(2)?,
                main_class: r.get(3)?,
                classpath_key: r.get(4)?,
                jvm_args: r.get(5)?,
                env_vars: r.get(6)?,
                working_dir: r.get(7)?,
                dev_mode: r.get::<_, i64>(8)? != 0,
                auto_restart: r.get::<_, i64>(9)? != 0,
                log_file: r.get(10)?,
                launcher_version: r.get(11)?,
                startup_port: r.get(12)?,
                created_at: r.get(13)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Error::from)
    }

    fn _list_run_pids(&self) -> Result<Vec<(i64, Option<u32>)>> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare_cached("SELECT id, pid FROM service_run WHERE exit_at IS NULL")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i32>>(1)?.map(|p| p as u32),
            ))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Error::from)
    }

    fn _get_scan_cache(&self, project_key: &str) -> Result<Option<(String, i64)>> {
        self.conn
            .lock()
            .query_row(
                "SELECT modules_json, scanned_at FROM scan_cache WHERE project_key = ?1",
                params![project_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(Error::from)
    }

    fn _set_scan_cache(&self, project_key: &str, modules_json: &str) -> Result<()> {
        self.conn.lock().execute(
            "INSERT OR REPLACE INTO scan_cache (project_key, modules_json, scanned_at) VALUES (?1, ?2, ?3)",
            params![project_key, modules_json, jb_core::model::now_ms()],
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 异步公开接口：clone Arc 后经 spawn_blocking 委托同步内层
// ---------------------------------------------------------------------------
impl Store {
    pub async fn insert_run(self: Arc<Self>, project_id: String, module_name: String) -> Result<i64> {
        spawn_blocking(move || self._insert_run(&project_id, &module_name))
            .await
            .map_err(|e| Error::Other(format!("插入 run 任务失败: {e}")))?
    }

    pub async fn insert_spec(self: Arc<Self>, spec: ProcessSpec) -> Result<()> {
        spawn_blocking(move || self._insert_spec(&spec))
            .await
            .map_err(|e| Error::Other(format!("写 spec 任务失败: {e}")))?
    }

    pub async fn set_run_pid(self: Arc<Self>, run_id: i64, pid: u32) -> Result<()> {
        spawn_blocking(move || self._set_run_pid(run_id, pid))
            .await
            .map_err(|e| Error::Other(format!("写 PID 任务失败: {e}")))?
    }

    pub async fn finish_run(self: Arc<Self>, run_id: i64, exit_code: i32) -> Result<()> {
        let runner = self.clone();
        let result = spawn_blocking(move || runner._finish_run(run_id, exit_code))
            .await
            .map_err(|e| Error::Other(format!("结束 run 任务失败: {e}")))?;
        // run 已结束，释放字节账本条目（否则长驻 daemon 的 map 随运行次数无限增长）
        self.run_bytes.lock().remove(&run_id);
        result
    }

    pub async fn write_logs(self: Arc<Self>, lines: Vec<LogLine>) -> Result<()> {
        spawn_blocking(move || self._write_logs(&lines))
            .await
            .map_err(|e| Error::Other(format!("批量写日志任务失败: {e}")))?
    }

    pub async fn tail(self: Arc<Self>, run_id: i64, after_seq: i64, limit: usize) -> Result<(i64, Vec<LogLine>)> {
        spawn_blocking(move || self._tail(run_id, after_seq, limit))
            .await
            .map_err(|e| Error::Other(format!("拉取日志任务失败: {e}")))?
    }

    pub async fn get_spec(self: Arc<Self>, run_id: i64) -> Result<Option<ProcessSpec>> {
        spawn_blocking(move || self._get_spec(run_id))
            .await
            .map_err(|e| Error::Other(format!("读取 spec 任务失败: {e}")))?
    }

    pub async fn cleanup(self: Arc<Self>, retention_days: i64) -> Result<()> {
        spawn_blocking(move || self._cleanup(retention_days))
            .await
            .map_err(|e| Error::Other(format!("清理任务失败: {e}")))?
    }

    pub async fn list_specs_all(self: Arc<Self>) -> Result<Vec<ProcessSpec>> {
        spawn_blocking(move || self._list_specs_all())
            .await
            .map_err(|e| Error::Other(format!("列出 spec 任务失败: {e}")))?
    }

    pub async fn list_run_pids(self: Arc<Self>) -> Result<Vec<(i64, Option<u32>)>> {
        spawn_blocking(move || self._list_run_pids())
            .await
            .map_err(|e| Error::Other(format!("列出 run 任务失败: {e}")))?
    }

    pub async fn get_scan_cache(self: Arc<Self>, project_key: String) -> Result<Option<(String, i64)>> {
        spawn_blocking(move || self._get_scan_cache(&project_key))
            .await
            .map_err(|e| Error::Other(format!("读扫描缓存失败: {e}")))?
    }

    pub async fn set_scan_cache(self: Arc<Self>, project_key: String, modules_json: String) -> Result<()> {
        spawn_blocking(move || self._set_scan_cache(&project_key, &modules_json))
            .await
            .map_err(|e| Error::Other(format!("写扫描缓存失败: {e}")))?
    }
}

fn lim(v: usize, max: usize) -> usize {
    v.min(max)
}

fn stream_str(s: Stream) -> &'static str {
    match s {
        Stream::Stdout => "stdout",
        Stream::Stderr => "stderr",
    }
}

fn parse_stream(s: &str) -> Stream {
    if s.eq_ignore_ascii_case("stderr") {
        Stream::Stderr
    } else {
        Stream::Stdout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_store() -> Arc<Store> {
        let dir = std::env::temp_dir().join(format!("jb-store-test-{}", uuid::Uuid::new_v4()));
        Store::open(&dir.join(DB_FILE)).unwrap()
    }

    #[tokio::test]
    async fn insert_run_and_spec_roundtrip() {
        let s = tmp_store();
        let run_id = s.clone().insert_run("proj".into(), "mod".into()).await.unwrap();
        let spec = ProcessSpec {
            run_id,
            project_id: "proj".into(),
            module_name: "mod".into(),
            main_class: Some("com.Main".into()),
            classpath_key: None,
            jvm_args: r#"["java","-cp","."]"#.into(),
            env_vars: r#"{"DB_PASSWORD":"«redacted»","PORT":"8080"}"#.into(),
            working_dir: r"C:\work".into(),
            dev_mode: false,
            auto_restart: true,
            log_file: String::new(),
            launcher_version: "0.16.0".into(),
            startup_port: Some(8080),
            created_at: 1,
        };
        s.clone().insert_spec(spec).await.unwrap();
        let got = s.clone().get_spec(run_id).await.unwrap().unwrap();
        assert_eq!(got.main_class.as_deref(), Some("com.Main"));
        assert_eq!(got.startup_port, Some(8080));
        assert!(got.env_vars.contains("«redacted»"));
    }

    #[tokio::test]
    async fn batch_write_logs_then_tail() {
        let s = tmp_store();
        let run_id = s.clone().insert_run("p".into(), "m".into()).await.unwrap();
        let lines: Vec<LogLine> = (0..30)
            .map(|i| LogLine {
                run_id,
                seq: i as i64 + 1,
                ts: i,
                stream: if i % 2 == 0 { Stream::Stdout } else { Stream::Stderr },
                level: None,
                body: format!("line {i}"),
            })
            .collect();
        s.clone().write_logs(lines.clone()).await.unwrap();
        let (next, got) = s.clone().tail(run_id, 0, 100).await.unwrap();
        assert_eq!(got.len(), 30);
        assert_eq!(next, 30);
        assert_eq!(got.first().unwrap().body, "line 0");
        // 增量拉取
        let (_, delta) = s.clone().tail(run_id, 20, 100).await.unwrap();
        assert_eq!(delta.len(), 10);
    }

    #[tokio::test]
    async fn finish_run_sets_exit() {
        let s = tmp_store();
        let run_id = s.clone().insert_run("p".into(), "m".into()).await.unwrap();
        s.clone().set_run_pid(run_id, 1234).await.unwrap();
        s.clone().finish_run(run_id, 0).await.unwrap();
        // 幂等：重复 finish 不报错
        s.clone().finish_run(run_id, 1).await.unwrap();
    }
}