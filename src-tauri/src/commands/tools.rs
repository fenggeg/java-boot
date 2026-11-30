//! JDK / Maven 探测命令（薄壳）。
//!
//! 探测逻辑已下沉到 `crate::process::env::detect`（R-2）：
//! 本文件只保留 Tauri 命令入口，便于前端 invoke 与内部复用同一份缓存。

use crate::process::env::detect::{cached_jdks, cached_mavens};

pub use crate::process::env::detect::{JdkInfo, MavenInfo};

/// 探测系统已安装的 JDK 列表（扫描常见安装位置，60s 缓存）
#[tauri::command]
pub async fn detect_jdks() -> Vec<JdkInfo> {
    cached_jdks().await
}

/// 探测系统已安装的 Maven 列表（60s 缓存，复用 JDK 探测结果）
#[tauri::command]
pub async fn detect_mavens() -> Vec<MavenInfo> {
    cached_mavens().await
}
