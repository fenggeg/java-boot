//! daemon 本地 IPC 鉴权。
//!
//! 命名管道的默认安全描述符由进程 token 派生，通常已限制到当前用户；本模块叠加
//! 一层一次性 token，阻止同机其它进程（含误连的脚本）在未握手的情况下调用
//! `proc.spawn` / `recovery.*` 等高风险方法。
//!
//! token 由 daemon 首次启动时生成，写入 `%LOCALAPPDATA%\javaboot-daemon\auth.token`；
//! launcher 读取同一文件并在 `daemon.hello` 中回传。token 仅用于本机同用户进程，
//! 不承担跨用户/网络场景的安全职责。

use std::path::PathBuf;

use jb_core::consts as C;

use crate::store::Store;

/// token 文件路径（与 daemon 数据库同目录）。
pub fn token_path() -> PathBuf {
    Store::default_dir().join(C::AUTH_TOKEN_FILE)
}

/// 读取已有 token；不存在或内容非法时生成并落盘。
pub fn load_or_create() -> String {
    let path = token_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let token = raw.trim();
        if is_valid_token(token) {
            return token.to_string();
        }
        log::warn!("auth.token 内容非法，重新生成");
    }

    let token = uuid::Uuid::new_v4().simple().to_string();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, &token) {
        // 写失败不阻断 daemon：内存中仍有 token，本次连接仍可鉴权，
        // 但 launcher 无法读取 → 会在握手阶段被拒绝，日志给出明确原因。
        log::error!("写入 auth.token 失败({}): {}", path.display(), e);
    }
    token
}

fn is_valid_token(s: &str) -> bool {
    s.len() >= 16 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// 常量时间比较，避免逐字节短路泄露 token 前缀。
pub fn verify(expected: &str, got: Option<&str>) -> bool {
    let Some(got) = got else {
        return false;
    };
    let a = expected.as_bytes();
    let b = got.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_accepts_exact_and_rejects_others() {
        assert!(verify("abcdef0123456789", Some("abcdef0123456789")));
        assert!(!verify("abcdef0123456789", Some("abcdef0123456780")));
        assert!(!verify("abcdef0123456789", Some("short")));
        assert!(!verify("abcdef0123456789", None));
    }

    #[test]
    fn token_shape_is_validated() {
        assert!(is_valid_token("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_token("short"));
        assert!(!is_valid_token("has space in token"));
    }
}
