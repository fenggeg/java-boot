//! 本地托管模式的运行期产物落盘（日志镜像 + spec 快照）。
//!
//! 背景：daemon 托管的服务由 daemon 写日志镜像与 spec 快照；而**本地托管**
//! （@argfile 超长命令行、daemon 未就绪降级等）此前不写任何运行期文件——
//! 微服务项目 classpath 普遍超长走 @argfile，导致「软件生成数据」统计恒为空。
//! 现本地模式由 launcher 在消费 stdout/stderr 时写同类文件，目录布局与 daemon
//! 完全一致（`jb_core::run_paths`），统一纳入统计 / 一键清除 / 保留期回收。
//!
//! 写入策略：BufWriter 攒批（满 8KB 自动落盘），管道 EOF 句柄 drop 时 flush；
//! 打开失败仅告警不阻断启动（镜像是旁路产物，不能影响服务可用性）。

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::db::models::Service;

/// stdout / stderr 两个读任务共享的镜像句柄
pub type SharedMirror = Arc<Mutex<Option<BufWriter<File>>>>;

/// 打开（或创建）某服务的本地日志镜像。失败返回空句柄（后续写入静默跳过）。
pub fn open(working_dir: &str, module: &str) -> SharedMirror {
    let dir = jb_core::run_paths::run_log_dir(working_dir);
    let path = dir.join(format!("{}.log", jb_core::run_paths::sanitize(module)));
    let file = std::fs::create_dir_all(&dir)
        .ok()
        .and_then(|_| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok()
        });
    if file.is_none() {
        log::warn!("本地日志镜像打开失败（不影响服务运行）: {}", path.display());
    }
    Arc::new(Mutex::new(file.map(BufWriter::new)))
}

/// 追加一行日志正文（与 daemon 镜像格式一致：仅正文 + 换行）。
pub fn write_line(mirror: &SharedMirror, line: &str) {
    let mut guard = mirror.lock();
    if let Some(w) = guard.as_mut() {
        let _ = writeln!(w, "{}", line);
    }
}

/// 写本地启动的 spec 快照（argv 已脱敏；不含环境变量，避免敏感值落盘）。
pub fn write_spec(working_dir: &str, service: &Service, pid: u32, redacted_argv: &[String]) {
    let dir = jb_core::run_paths::run_log_dir(working_dir);
    let path = dir.join(format!(".spec-local-{}.json", pid));
    let spec = serde_json::json!({
        "mode": "local",
        "pid": pid,
        "module_name": service.name,
        "working_dir": working_dir,
        "argv": redacted_argv,
        "launcher_version": env!("CARGO_PKG_VERSION"),
        "created_at": chrono::Utc::now().to_rfc3339(),
    });
    let write = std::fs::create_dir_all(&dir).and_then(|_| {
        std::fs::write(&path, serde_json::to_vec_pretty(&spec).unwrap_or_default())
    });
    if let Err(e) = write {
        log::warn!("本地 spec 快照写入失败（不影响服务运行）: {}: {}", path.display(), e);
    }
}