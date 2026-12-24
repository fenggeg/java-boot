//! 应用自更新：安装包下载 + 静默安装
//!
//! 流程：
//! 1. 前端从更新接口拿到 download_url（GitHub Releases 安装包直链）
//! 2. [`download_update`] 后端流式下载到本地更新目录，
//!    进度经 `update://progress` 事件上报（前端 listen 渲染进度条）
//! 3. [`install_update`] 以 `/S /R` 启动 NSIS 安装器：
//!    `/S` 静默安装（运行中的实例会被安装器自动结束），
//!    `/R` 安装完成后自动重启应用，当前进程随后退出

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Emitter, State};
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::sha256::sha256_file;
use crate::util::NoWindow;

/// 下载进度事件名
const PROGRESS_EVENT: &str = "update://progress";

/// 允许的下载域名白名单（GitHub Releases 直链 + GitHub 资产 CDN + 更新代理）
///
/// GitHub 下载 release 资产时会 302 到资产 CDN：当前为
/// `release-assets.githubusercontent.com`，历史/部分场景为
/// `objects.githubusercontent.com` / `github-releases.githubusercontent.com`。
const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "node-red.gyfwork.cc.cd",
];

/// 检查 URL host 是否在白名单中
fn is_allowed_download_host(url: &str) -> bool {
    let parsed = match url::Url::parse(url) {
        Ok(u) => u,
        Err(_) => return false,
    };
    // 仅允许 HTTPS
    if parsed.scheme() != "https" {
        return false;
    }
    let host = parsed.host_str().unwrap_or("");
    ALLOWED_DOWNLOAD_HOSTS.iter().any(|h| host == *h)
}

/// 安全获取 Mutex guard，poison 时恢复而非 panic
fn safe_lock(mutex: &Mutex<Option<CancellationToken>>) -> std::sync::MutexGuard<'_, Option<CancellationToken>> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 进度上报与速度采样的固定间隔：
/// 固定时间窗保证 speed = 窗口内实际字节数 ÷ 实际耗时，与真实吞吐一致
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// 当前下载任务的取消令牌（同一时刻只允许一个下载）
///
/// `download_update` 启动时新建令牌并存入；`cancel_update` 触发取消；
/// 下载结束（完成/失败/取消）清空。用 Mutex 包裹保证线程安全。
#[derive(Default)]
pub struct DownloadCancel(Mutex<Option<CancellationToken>>);

/// 更新包存放目录：%LOCALAPPDATA%\javaboot-launcher\updates
fn update_dir() -> PathBuf {
    let base = dirs::data_local_dir()
        .unwrap_or_else(|| std::env::temp_dir())
        .join("javaboot-launcher")
        .join("updates");
    let _ = std::fs::create_dir_all(&base);
    base
}

/// 从 URL 提取安全的文件名（仅保留字母数字与 . _ -）
fn file_name_from_url(url: &str) -> Option<String> {
    let raw = url.split(['?', '#']).next()?;
    let name = raw.rsplit(['/', '\\']).next()?.trim();
    let sanitized: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-')
        .collect();
    if sanitized.is_empty() {
        return None;
    }
    Some(sanitized)
}

#[derive(Clone, serde::Serialize)]
struct UpdateProgress {
    /// 百分比 0-100（total 未知时保持 0，由前端按 downloaded 展示）
    percent: u32,
    /// 已下载字节数
    downloaded: u64,
    /// 总字节数（未知为 0）
    total: u64,
    /// 实时下载速度（字节/秒，EMA 平滑）
    speed: u64,
}

/// 清理更新目录中的历史安装包（上次升级遗留），失败忽略
fn clean_stale_installers(keep: &std::path::Path) {
    if let Ok(entries) = std::fs::read_dir(update_dir()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p != keep && p.is_file() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

/// 展开错误及 source 链：reqwest 的顶层错误（如 `error following redirect for url`）
/// 不包含具体原因，需附带 source 才能看到「重定向目标不在白名单」等真实失败信息。
fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut msg = err.to_string();
    let mut source = err.source();
    while let Some(s) = source {
        let part = s.to_string();
        if !part.is_empty() && !msg.contains(&part) {
            msg.push_str(": ");
            msg.push_str(&part);
        }
        source = s.source();
    }
    msg
}

/// 校验并归一化 SHA-256（支持 `sha256:<hex>` 与裸 hex；返回小写 64 位 hex）。
///
/// `None` / 空串表示元数据未提供哈希（跳过校验）。
fn normalize_sha256(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = s.to_ascii_lowercase();
    let hex = lower.strip_prefix("sha256:").unwrap_or(&lower);
    if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(Some(hex.to_string()))
    } else {
        Err(AppError::Other(format!(
            "更新包 SHA-256 格式非法（需要 64 位十六进制）: {}",
            s
        )))
    }
}

/// 校验已落盘安装包的 SHA-256；`expected` 为 None 时跳过并返回 false。
fn verify_file_sha256(path: &std::path::Path, expected: Option<&str>) -> AppResult<bool> {
    let Some(want) = expected else {
        return Ok(false);
    };
    let actual = sha256_file(path)
        .map_err(|e| AppError::Other(format!("计算安装包 SHA-256 失败: {}", e)))?;
    if actual != want {
        return Err(AppError::Other(format!(
            "安装包校验失败：SHA-256 不匹配（期望 {}，实际 {}）",
            want, actual
        )));
    }
    log::info!("安装包 SHA-256 校验通过: {}", actual);
    Ok(true)
}

/// 流式下载安装包，返回落盘路径
///
/// 进度经 `update://progress` 事件推送 `{ percent, downloaded, total, speed }`，
/// speed 为固定 250ms 窗口实测（Δ字节 ÷ Δ耗时）并轻度 EMA 平滑的速度（字节/秒）。
/// 按固定间隔节流上报，避免高频事件刷爆前端；空闲超时也会采样，停滞时速度能回落到 0。
///
/// `expected_sha256` / `expected_size` 来自更新元数据（GitHub Release asset 的
/// `digest` / `size`），下载完成后校验，不匹配则删除安装包并报错。
///
/// 下载过程中可通过 `cancel_update` 命令取消：取消后删除半成品文件并返回错误。
#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    cancel_state: State<'_, DownloadCancel>,
    url: String,
    expected_sha256: Option<String>,
    expected_size: Option<u64>,
) -> AppResult<String> {
    if url.is_empty() {
        return Err(AppError::Other("下载地址为空".to_string()));
    }
    // URL 白名单校验：阻止非可信来源的下载
    if !is_allowed_download_host(&url) {
        return Err(AppError::Other(format!(
            "下载地址域名不在白名单中: {}",
            url.split('/').nth(2).unwrap_or("未知")
        )));
    }
    let expected_hash = normalize_sha256(expected_sha256.as_deref())?;
    let expected_bytes = expected_size.filter(|v| *v > 0);

    // 注册本次下载的取消令牌；若已有旧令牌（异常残留）先取消旧的
    let token = CancellationToken::new();
    {
        let mut guard = safe_lock(&cancel_state.0);
        if let Some(old) = guard.take() {
            old.cancel();
        }
        *guard = Some(token.clone());
    }

    // rustls TLS：复用 http 插件同款栈；连接超时防挂死，读超时不设（大文件慢速链路）
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // 重定向逐跳校验：仅允许白名单 host，且最多 5 跳，防止 302 绕过下载白名单。
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("更新包重定向次数过多")
            } else if is_allowed_download_host(attempt.url().as_str()) {
                attempt.follow()
            } else {
                let host = attempt.url().host_str().unwrap_or("未知").to_string();
                attempt.error(format!("更新包重定向目标不在下载白名单中: {}", host))
            }
        }))
        .build()
        .map_err(|e| AppError::Process(format!("创建 HTTP 客户端失败: {}", e)))?;

    let res = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|e| AppError::Process(format!("下载请求失败: {}", format_error_chain(&e))))?;
    if !res.status().is_success() {
        *safe_lock(&cancel_state.0) = None;
        return Err(AppError::Process(format!(
            "下载服务器返回 {}",
            res.status().as_u16()
        )));
    }

    let total = res.content_length().unwrap_or(0);
    // 总大小上限：防止错误/恶意地址写满磁盘。
    const MAX_UPDATE_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2GB
    if total > MAX_UPDATE_BYTES {
        *safe_lock(&cancel_state.0) = None;
        return Err(AppError::Process(format!(
            "更新包过大（{} bytes，上限 {} bytes）",
            total, MAX_UPDATE_BYTES
        )));
    }

    let file_name = file_name_from_url(&url)
        .unwrap_or_else(|| format!("javaboot-setup-{}.exe", chrono::Local::now().format("%Y%m%d%H%M%S")));
    let mut target = update_dir().join(file_name);
    if target.extension().is_none() {
        target.set_extension("exe");
    }
    clean_stale_installers(&target);

    let file = std::fs::File::create(&target)
        .map_err(|e| AppError::Io(std::io::Error::new(e.kind(), format!("创建文件失败: {}", e))))?;
    let mut writer = std::io::BufWriter::with_capacity(1024 * 1024, file);

    // 速度统计：固定 250ms 时间窗采样，瞬时速度 = 窗口内新增字节 ÷ 实际耗时，
    // 再做轻度 EMA 平滑。窗口时长恒定，数值与真实网络吞吐一致，
    // 不会像按百分比事件驱动的可变窗口那样被突发/停顿扭曲。
    let mut stream = res.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_tick = std::time::Instant::now();
    let mut last_bytes: u64 = 0;
    let mut speed_ema = 0f64;

    use futures_util::StreamExt;
    loop {
        // 取消检查：cancel_update 触发后立即中止
            if token.is_cancelled() {
                writer.flush().ok();
                drop(writer);
                let _ = std::fs::remove_file(&target);
                {
                    let mut guard = safe_lock(&cancel_state.0);
                    *guard = None;
                }
                return Err(AppError::Other("下载已取消".to_string()));
            }

        // 空闲超时也走一轮采样：停滞时速度能及时回落到 0，而不是停留在旧值
        match tokio::time::timeout(SAMPLE_INTERVAL, stream.next()).await {
            Ok(Some(chunk)) => {
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(e) => {
                        writer.flush().ok();
                        drop(writer);
                        let _ = std::fs::remove_file(&target);
                        *safe_lock(&cancel_state.0) = None;
                        return Err(AppError::Process(format!("下载数据流中断: {}", e)));
                    }
                };
                if downloaded + chunk.len() as u64 > MAX_UPDATE_BYTES {
                    writer.flush().ok();
                    drop(writer);
                    let _ = std::fs::remove_file(&target);
                    *safe_lock(&cancel_state.0) = None;
                    return Err(AppError::Process("更新包超过 2GB 上限，已中止下载".into()));
                }
                writer.write_all(&chunk).map_err(AppError::Io)?;
                downloaded += chunk.len() as u64;
            }
            Ok(None) => break,
            Err(_) => {}
        }

        let now = std::time::Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f64();
        if dt < SAMPLE_INTERVAL.as_secs_f64() {
            continue;
        }
        let inst = (downloaded - last_bytes) as f64 / dt;
        speed_ema = if speed_ema == 0f64 {
            inst
        } else {
            speed_ema * 0.6 + inst * 0.4
        };
        last_tick = now;
        last_bytes = downloaded;

        let percent = if total > 0 {
            (((downloaded as f64 / total as f64) * 100.0).round() as i64).clamp(0, 100)
        } else {
            -1
        };
        let _ = app.emit(
            PROGRESS_EVENT,
            UpdateProgress {
                percent: percent.max(0) as u32,
                downloaded,
                total,
                speed: speed_ema as u64,
            },
        );
    }
    writer.flush().map_err(|e| {
        *safe_lock(&cancel_state.0) = None;
        AppError::Io(e)
    })?;
    // Windows 上必须关闭写句柄后才能读取校验/删除文件
    drop(writer);

    // 完整性校验：大小 + SHA-256（元数据提供时）
    if let Some(want_size) = expected_bytes {
        if downloaded != want_size {
            let _ = std::fs::remove_file(&target);
            *safe_lock(&cancel_state.0) = None;
            return Err(AppError::Process(format!(
                "安装包大小不匹配（期望 {} 字节，实际 {} 字节），已删除下载文件",
                want_size, downloaded
            )));
        }
    }
    if let Err(e) = verify_file_sha256(&target, expected_hash.as_deref()) {
        let _ = std::fs::remove_file(&target);
        *safe_lock(&cancel_state.0) = None;
        return Err(e);
    }
    if expected_hash.is_none() {
        log::warn!("更新元数据未提供 SHA-256，跳过哈希校验");
    }

    // 下载完成：清理取消令牌
    {
        let mut guard = safe_lock(&cancel_state.0);
        *guard = None;
    }

    // 收尾：确保前端收到 100% 终态（速度归零）
    if total > 0 {
        let _ = app.emit(
            PROGRESS_EVENT,
            UpdateProgress { percent: 100, downloaded, total, speed: 0 },
        );
    }

    log::info!("更新包下载完成: {} ({} bytes)", target.display(), downloaded);
    Ok(target.to_string_lossy().to_string())
}

/// 取消正在进行的下载
///
/// 触发当前下载任务的取消令牌，`download_update` 循环检测到后
/// 删除半成品文件并返回"下载已取消"错误。无下载任务时为空操作。
#[tauri::command]
pub async fn cancel_update(cancel_state: State<'_, DownloadCancel>) -> AppResult<()> {
    let token = {
        let guard = safe_lock(&cancel_state.0);
        guard.as_ref().cloned()
    };
    if let Some(t) = token {
        t.cancel();
        log::info!("用户取消更新下载");
    }
    Ok(())
}

/// 启动 NSIS 安装器完成升级
///
/// - `/S`：静默模式（若当前实例仍存活，安装器会自动结束它）
/// - `/R`：安装完成后自动重启应用
///
/// 安装器拉起后短暂等待再退出当前进程，确保子进程稳定启动；
/// 安装器不加入 Job Object、无 kill-on-close，本进程退出不影响其继续安装。
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    path: String,
    expected_sha256: Option<String>,
) -> AppResult<()> {
    let installer = PathBuf::from(&path);
    let expected_hash = normalize_sha256(expected_sha256.as_deref())?;

    // 安全校验：安装包路径必须位于 update_dir() 内，阻止执行任意路径的可执行文件
    let update_dir = update_dir();
    let canonical_installer = crate::util::canonicalize_clean(&installer);
    let canonical_update_dir = crate::util::canonicalize_clean(&update_dir);
    match (&canonical_installer, &canonical_update_dir) {
        (Some(ci), Some(cud)) => {
            if !ci.starts_with(cud) {
                return Err(AppError::Other(
                    "安装包路径不在允许的更新目录中".to_string(),
                ));
            }
        }
        // 若 canonicalize 失败（如路径不存在），用逻辑比较兜底
        _ => {
            let installer_abs = if installer.is_absolute() {
                installer.clone()
            } else {
                std::env::current_dir().unwrap_or_default().join(&installer)
            };
            if !installer_abs.starts_with(&update_dir) {
                return Err(AppError::Other(
                    "安装包路径不在允许的更新目录中".to_string(),
                ));
            }
        }
    }

    if !crate::util::path_exists_follow_junction(&installer) {
        return Err(AppError::NotFound(format!("安装包不存在: {}", path)));
    }

    // 安全校验：仅允许执行 .exe 文件
    match installer.extension().and_then(|e| e.to_str()) {
        Some("exe") => {}
        _ => return Err(AppError::Other("安装包必须是 .exe 文件".to_string())),
    }

    // 安装前再次校验完整性（防止下载后被替换）
    verify_file_sha256(&installer, expected_hash.as_deref())?;

    // Windows Authenticode 签名校验：已签名但校验失败则拒绝安装；未签名仅告警
    #[cfg(windows)]
    match verify_authenticode(&installer) {
        Ok(SignatureCheck::Signed) => log::info!("安装包 Authenticode 签名校验通过"),
        Ok(SignatureCheck::Unsigned) => {
            log::warn!("安装包未签名（Authenticode），跳过签名校验");
        }
        Err(e) => {
            return Err(AppError::Other(format!(
                "安装包签名校验失败，已中止安装: {}",
                e
            )));
        }
    }

    std::process::Command::new(&installer)
        .arg("/S")
        .arg("/R")
        .creation_flags_no_window()
        .spawn()
        .map_err(|e| AppError::Process(format!("启动安装器失败: {}", e)))?;

    // 升级前结束运行中的 daemon：主程序退出后仅有 daemon 常驻、占用
    // javaboot-daemon.exe，若不结束，Windows 会锁定该文件导致安装器无法覆盖
    // resources 里的新版 daemon。daemon 的 Job 不设 KILL_ON_JOB_CLOSE，其托管的
    // java 服务进程不会被连带杀掉，新版 daemon 启动后经崩溃恢复重新接管。
    let killed = crate::ipc::stop_daemon();
    if killed > 0 {
        log::info!("升级前已结束 {} 个旧 daemon 进程", killed);
    }

    log::info!("安装器已启动: {}，即将退出当前应用", installer.display());
    tokio::time::sleep(Duration::from_millis(800)).await;
    app.exit(0);
    Ok(())
}

/// Windows Authenticode 签名校验结果
#[cfg(windows)]
enum SignatureCheck {
    Signed,
    Unsigned,
}

/// 使用 WinVerifyTrust 校验 PE 文件签名。
///
/// - 返回 `Signed`：签名有效且受信任
/// - 返回 `Unsigned`：文件未签名（`TRUST_E_NOSIGNATURE` / 无签名表单）
/// - 返回 `Err`：已签名但校验失败（摘要不匹配 / 证书不可信等）
#[cfg(windows)]
fn verify_authenticode(path: &std::path::Path) -> Result<SignatureCheck, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, TRUST_E_NOSIGNATURE, TRUST_E_SUBJECT_FORM_UNKNOWN};
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrustEx, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: Default::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file_info;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let hr = unsafe { WinVerifyTrustEx(HWND(std::ptr::null_mut()), &mut action, &mut data) };
    // 释放 WinVerifyTrust 分配的状态数据
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = unsafe { WinVerifyTrustEx(HWND(std::ptr::null_mut()), &mut action, &mut data) };

    if hr == 0 {
        return Ok(SignatureCheck::Signed);
    }
    let code = hr as u32;
    if code == TRUST_E_NOSIGNATURE.0 as u32 || code == TRUST_E_SUBJECT_FORM_UNKNOWN.0 as u32 {
        return Ok(SignatureCheck::Unsigned);
    }
    Err(format!("WinVerifyTrust 返回 0x{:08X}", code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_normalization() {
        let hex = "a".repeat(64);
        assert_eq!(normalize_sha256(None).unwrap(), None);
        assert_eq!(normalize_sha256(Some("   ")).unwrap(), None);
        assert_eq!(
            normalize_sha256(Some(&hex)).unwrap(),
            Some(hex.clone())
        );
        assert_eq!(
            normalize_sha256(Some(&format!("SHA256:{}", hex.to_uppercase()))).unwrap(),
            Some(hex.clone())
        );
        assert!(normalize_sha256(Some("abc")).is_err());
        assert!(normalize_sha256(Some(&"z".repeat(64))).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn authenticode_detects_unsigned_executable() {
        let exe = std::env::current_exe().unwrap();
        match verify_authenticode(&exe) {
            Ok(SignatureCheck::Unsigned) => {}
            Ok(SignatureCheck::Signed) => panic!("测试可执行文件不应带签名"),
            Err(e) => panic!("WinVerifyTrust 调用失败: {e}"),
        }
    }

    #[test]
    fn allows_github_release_asset_redirect_hosts() {
        assert!(is_allowed_download_host(
            "https://github.com/fenggeg/java-boot/releases/download/v0.26.1/a.exe"
        ));
        assert!(is_allowed_download_host(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?x=1"
        ));
        assert!(is_allowed_download_host(
            "https://objects.githubusercontent.com/foo"
        ));
        assert!(is_allowed_download_host(
            "https://github-releases.githubusercontent.com/foo"
        ));
        // 仅允许 HTTPS，且必须精确匹配域名（后缀/前缀伪装有风险）
        assert!(!is_allowed_download_host(
            "http://release-assets.githubusercontent.com/foo"
        ));
        assert!(!is_allowed_download_host(
            "https://release-assets.githubusercontent.com.evil.com/foo"
        ));
        assert!(!is_allowed_download_host(
            "https://evil.com/release-assets.githubusercontent.com"
        ));
    }

    #[test]
    fn format_error_chain_includes_sources() {
        #[derive(Debug)]
        struct Inner;
        impl std::fmt::Display for Inner {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "更新包重定向目标不在下载白名单中: release-assets.githubusercontent.com")
            }
        }
        impl std::error::Error for Inner {}

        #[derive(Debug)]
        struct Outer(Inner);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "error following redirect for url (https://github.com/x)")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let err = Outer(Inner);
        let msg = format_error_chain(&err);
        assert!(msg.contains("error following redirect"), "{msg}");
        assert!(msg.contains("不在下载白名单中"), "{msg}");
        assert!(msg.contains("release-assets.githubusercontent.com"), "{msg}");
    }

    #[test]
    fn verify_file_hash_rejects_mismatch() {
        let dir = std::env::temp_dir().join(format!(
            "javaboot-update-hash-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("installer.exe");
        std::fs::write(&path, b"test payload").unwrap();
        let want = crate::sha256::sha256_hex(b"test payload");
        assert!(verify_file_sha256(&path, Some(&want)).unwrap());
        let bad = "0".repeat(64);
        assert!(verify_file_sha256(&path, Some(&bad)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
