//! JVM 诊断工具：对运行中的 Java 服务一键执行 jstack / jmap / jcmd，
//! 输出返回给前端弹窗展示（不进服务日志面板，避免几千行线程转储淹没业务日志）。
//!
//! 安全约束：
//! - 工具名白名单映射，不拼接用户输入到命令行
//! - 仅允许对「本启动器托管且正在运行」的服务执行（按 service_id 查 runtime pid）
//! - 工具二进制路径来自该服务项目配置的 JDK（java_home\bin），不存在时明确报错

use serde::Serialize;

use crate::db;
use crate::error::{AppError, AppResult};
use crate::process::get_manager;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JvmDiagResult {
    /// 诊断工具（thread_dump / jmap_histo / jcmd_gc / jcmd_vm / jinfo_sysprops）
    pub tool: String,
    /// 完整输出（UTF-8 解码；超长截断到 2MB）
    pub output: String,
    /// 目标进程 PID
    pub pid: u32,
    /// 实际执行的工具（如 jstack.exe / jmap.exe）
    pub tool_exe: String,
}

/// 输出上限：jstack 全线程转储约 100~500KB，2MB 兜底防前端卡顿
const OUTPUT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// 白名单工具映射：tool → (exe, 附加参数)
fn tool_spec(tool: &str) -> Option<(&'static str, Vec<String>)> {
    match tool {
        // 线程转储（含锁信息）：jstack -l
        "thread_dump" => Some(("jstack.exe", vec!["-l".to_string()])),
        // 堆直方图：jmap -histo（轻量，不落盘 dump）
        "jmap_histo" => Some(("jmap.exe", vec!["-histo".to_string()])),
        // GC 类直方图（JDK 9+ jcmd 等价物）
        "jcmd_gc" => Some(("jcmd.exe", vec![])),
        // JVM 启动参数与 flags
        "jcmd_vm" => Some(("jcmd.exe", vec![])),
        // 系统属性
        "jinfo_sysprops" => Some(("jinfo.exe", vec!["-sysprops".to_string()])),
        _ => None,
    }
}

fn tool_args(tool: &str, pid: u32) -> Vec<String> {
    match tool {
        "thread_dump" | "jmap_histo" => {
            let mut args = tool_spec(tool).expect("已白名单校验").1;
            args.push(pid.to_string());
            args
        }
        "jcmd_gc" => vec![pid.to_string(), "GC.class_histogram".to_string()],
        "jcmd_vm" => vec![pid.to_string(), "VM.flags".to_string()],
        "jinfo_sysprops" => vec![pid.to_string()],
        _ => unreachable!("已白名单校验"),
    }
}

/// 对运行中的服务执行 JVM 诊断工具。
///
/// - 服务必须处于 Running（本地或 daemon 托管均可，pid 以 runtime 为准）
/// - 工具二进制从项目 JDK 解析：项目 java_home → 系统 JAVA_HOME → PATH
/// - 超时 60s（jmap -histo 大堆可能较慢）；进程不存在/权限不足时返回工具 stderr
#[tauri::command]
pub async fn run_jvm_diagnostic(service_id: String, tool: String) -> AppResult<JvmDiagResult> {
    let (exe_name, _) = tool_spec(&tool)
        .ok_or_else(|| AppError::Other(format!("未知诊断工具: {}（支持 thread_dump/jmap_histo/jcmd_gc/jcmd_vm/jinfo_sysprops）", tool)))?;

    // 服务必须存在且正在运行
    let service = db::get_service(&service_id)?;
    let runtime = get_manager().get_runtime(&service_id);
    let pid = runtime.pid.ok_or_else(|| {
        AppError::Other(format!("服务 {} 未在运行，无法执行 JVM 诊断", service.name))
    })?;

    // 解析项目 JDK 的 bin 目录
    let env_cfg = crate::process::env::resolve_env_config(&service)?;
    let java_home = crate::process::env::resolve_java_home(&env_cfg).ok_or_else(|| {
        AppError::Other("未找到可用的 JDK（项目配置与系统 JAVA_HOME 均无效）".into())
    })?;
    let tool_bin = std::path::Path::new(&java_home).join("bin").join(exe_name);
    if !crate::util::path_exists_follow_junction(&tool_bin) {
        return Err(AppError::Other(format!(
            "JDK 中未找到 {}（{}）",
            exe_name,
            tool_bin.display()
        )));
    }

    let args = tool_args(&tool, pid);
    let tool_bin_str = tool_bin.to_string_lossy().to_string();

    // 执行（60s 超时：jmap -histo 大堆可能较慢；CREATE_NO_WINDOW 防闪窗）
    // kill_on_drop(true)：超时后 output() future 被 drop 时自动终止子进程，
    // 否则 jstack/jmap 会作为孤儿进程继续运行并占住管道。
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        {
            use crate::util::NoWindow;
            tokio::process::Command::new(&tool_bin_str)
                .args(&args)
                .creation_flags_no_window()
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .output()
        }
    )
    .await
    .map_err(|_| {
        AppError::Other(format!("{} 执行超时（60s），可能目标进程负载过高", exe_name))
    })?
    .map_err(|e| AppError::Other(format!("启动 {} 失败: {}", exe_name, e)))?;

    let stdout = crate::util::decode_output(&output.stdout);
    let stderr = crate::util::decode_output(&output.stderr);

    let mut text = if stdout.trim().is_empty() {
        stderr.clone()
    } else {
        stdout
    };
    // 失败时附 stderr 便于定位（如 "Insufficient memory or permissions"）
    if !output.status.success() && !stderr.trim().is_empty() && !text.contains(&stderr) {
        text.push_str("\n\n--- stderr ---\n");
        text.push_str(&stderr);
    }
    // 截断保护：按 UTF-8 字符边界截断，避免在多字节字符中间切片 panic
    if text.len() > OUTPUT_MAX_BYTES {
        let cut = truncate_utf8_head(&text, OUTPUT_MAX_BYTES);
        text = format!("{}...（输出超长已截断）", cut);
    }

    Ok(JvmDiagResult {
        tool: tool.clone(),
        output: text,
        pid,
        tool_exe: exe_name.to_string(),
    })
}

/// 取字符串前 `max_bytes` 字节，回退到最近的 UTF-8 字符边界。
fn truncate_utf8_head(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::truncate_utf8_head;

    #[test]
    fn truncate_respects_utf8_boundaries() {
        // 3 字节中文，边界落在字符中间时回退而不是 panic
        let text = "ab中文";
        assert_eq!(truncate_utf8_head(text, 0), "");
        assert_eq!(truncate_utf8_head(text, 2), "ab");
        assert_eq!(truncate_utf8_head(text, 3), "ab");
        assert_eq!(truncate_utf8_head(text, 4), "ab");
        assert_eq!(truncate_utf8_head(text, 5), "ab中");
        assert_eq!(truncate_utf8_head(text, 100), text);
        assert_eq!(truncate_utf8_head("", 5), "");
    }
}
