//! Spring Boot Actuator `/actuator/health` 就绪探测：日志解析不到
//! "Started ... in N seconds" 行时的兜底就绪判定。
//!
//! 触发：本地/daemon spawn 成功后各起一个探测任务。
//! 行为：每 2s 扫描该 PID 的 LISTENING 端口（netstat），对未探测过的端口
//! 发 `GET /actuator/health`（1s 超时），返回 200 且 body 含 `"UP"` 判定就绪。
//! 服务已 Running / 已停止 / 超时 120s 自动退出；`mark_running` 幂等，
//! 与日志解析路径互不冲突（谁先到谁生效）。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use tauri::AppHandle;

use super::manager::get_manager;
use crate::db::models::ServiceStatus;

const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const PROBE_DEADLINE: Duration = Duration::from_secs(120);

/// 服务管理端点可能是独立 management.port，除业务端口外逐一尝试
pub fn spawn_probe(app: AppHandle, service_id: String, pid: u32) {
    if pid == 0 {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mgr = get_manager();
        let deadline = Instant::now() + PROBE_DEADLINE;
        let mut probed: HashSet<u16> = HashSet::new();

        while Instant::now() < deadline {
            // 终态（就绪 / 停止 / 异常）不再兜底
            let status = mgr.get_runtime(&service_id).status;
            if !matches!(status, ServiceStatus::Starting | ServiceStatus::Recompiling) {
                return;
            }
            // 进程退出：探测无意义（reaper 会把状态推到 Stopped/Error）
            if let Ok(ports) = crate::port::ports_for_pid(pid) {
                for port in ports {
                    if !probed.insert(port) {
                        continue;
                    }
                    if probe_health(port).await {
                        emit_ready_log(&app, &service_id, port);
                        mgr.mark_running(&app, &service_id);
                        return;
                    }
                }
            }
            tokio::time::sleep(PROBE_INTERVAL).await;
        }
    });
}

// Self 在自由函数里不可用——用普通函数
fn emit_ready_log(app: &AppHandle, service_id: &str, port: u16) {
    crate::process::ProcessManager::emit_log_static(
        app,
        service_id,
        "[javaboot]",
        &format!(
            "[javaboot] /actuator/health (端口 {}) 探测到服务就绪",
            port
        ),
    );
}

/// 探测单个端口的 actuator health；非 actuator 端口（404/超时）返回 false
async fn probe_health(port: u16) -> bool {
    let url = format!("http://127.0.0.1:{}/actuator/health", port);
    let client = match reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .no_proxy()
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => match resp.text().await {
            // HealthResult JSON：{"status":"UP"}；DOWN / OUT_OF_SERVICE 不算就绪
            Ok(body) => body.contains("\"UP\""),
            Err(_) => false,
        },
        _ => false,
    }
}
