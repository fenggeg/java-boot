//! 端口占用总览与释放。
//!
//! 复用 `port::all_listening_ports`（GetExtendedTcpTable），补充进程名，
//! 并提供按 PID 结束进程树的能力，解决「端口被占用导致服务起不来」的常见问题。

use serde::Serialize;

use crate::error::{AppError, AppResult};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortOwner {
    pub port: u16,
    pub pid: u32,
    pub process_name: String,
}

/// 列出所有 LISTENING 端口及其占用进程（按端口升序、去重）。
#[tauri::command]
pub fn list_listening_ports() -> AppResult<Vec<PortOwner>> {
    let table = crate::port::all_listening_ports()?;
    let mut sys = sysinfo::System::new_all();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<PortOwner> = Vec::with_capacity(table.len());
    for (port, pid) in table {
        if !seen.insert(port) {
            continue;
        }
        let process_name = sys
            .process(sysinfo::Pid::from_u32(pid))
            .map(|p| p.name().to_string_lossy().to_string())
            .unwrap_or_else(|| "未知进程".to_string());
        out.push(PortOwner { port, pid, process_name });
    }
    out.sort_by_key(|p| p.port);
    Ok(out)
}

/// 结束占用端口的进程（含子进程）。
#[tauri::command]
pub fn kill_process_by_pid(pid: u32) -> AppResult<()> {
    if pid == 0 {
        return Err(AppError::Other("无效 PID：0".into()));
    }
    #[cfg(windows)]
    {
        use crate::util::NoWindow;
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags_no_window()
            .status()?;
        if !status.success() {
            return Err(AppError::Process(format!(
                "结束进程 {pid} 失败（可能权限不足或进程已退出）"
            )));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        return Err(AppError::Other("仅支持 Windows".into()));
    }
    Ok(())
}
