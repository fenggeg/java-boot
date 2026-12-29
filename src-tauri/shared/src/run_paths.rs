//! 运行期产物（日志镜像 / spec 快照）落盘路径 —— launcher 与 daemon 单一事实来源。
//!
//! 背景：daemon 托管与本地托管（@argfile 超长命令行等）都会产生运行期文件，
//! 两侧必须落在**同一目录布局**，「软件生成数据」统计 / 一键清除 / 保留期回收
//! 才能覆盖全部托管模式。此前路径逻辑分散在 daemon `run_logs` 与 launcher
//! `run_data` 两处复制，现收敛到本模块。
//!
//! 本模块只做路径解析（读环境变量定位数据目录），不做文件 IO。

use std::path::PathBuf;

/// launcher 数据目录下运行期产物的根目录：`<data_dir>/javaboot-launcher/run/`
pub fn run_root() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("javaboot-launcher")
        .join("run")
}

/// 某服务（按 working_dir）的运行期产物目录。
///
/// 用 FNV-1a 稳定哈希分目录（不能用 `DefaultHasher`，其种子每次进程不同，
/// 跨进程/重启会散落到不同目录）。
pub fn run_log_dir(working_dir: &str) -> PathBuf {
    run_root().join(format!("{:016x}", fnv1a(working_dir)))
}

/// 稳定哈希：跨进程可复现。
pub fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325; // FNV-1a offset basis
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3); // FNV-1a prime
    }
    h
}

/// 镜像文件名清洗：仅保留字母数字与 `-_.`，其余替换为 `_`。
pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_empty_is_offset_basis() {
        assert_eq!(fnv1a(""), 0xcbf29ce484222325);
    }

    #[test]
    fn fnv1a_stable_and_distinct() {
        assert_eq!(fnv1a("D:\\proj\\a"), fnv1a("D:\\proj\\a"));
        assert_ne!(fnv1a("D:\\proj\\a"), fnv1a("D:\\proj\\b"));
    }

    #[test]
    fn sanitize_name() {
        assert_eq!(sanitize("user-service_1.2"), "user-service_1.2");
        assert_eq!(sanitize("a b\\c:d?"), "a_b_c_d_");
    }

    #[test]
    fn run_log_dir_under_run_root_with_hash_name() {
        let dir = run_log_dir("D:\\proj\\a");
        assert!(dir.starts_with(run_root()));
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(name.len(), 16);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
    }
}