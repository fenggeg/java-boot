//! 敏感值落库加密（Windows DPAPI）。
//!
//! 服务/项目环境变量 JSON 中标记 `"secret": true` 的条目，写库前用 DPAPI
//! （`CryptProtectData`，绑定当前用户 + 机器）加密，读库时解密。
//! 加密结果以 `dpapi:` 前缀 + hex 编码存储——data.db 被直接拷走也无法还原。
//!
//! 非 Windows 平台：加密为空实现，解密对无前缀值恒等返回。

use crate::error::AppResult;

/// 加密值前缀（落库标识）
pub const DPAPI_PREFIX: &str = "dpapi:";

/// 加密明文：返回 `dpapi:<hex>`；失败抛错（调用方决定是否降级明文）。
pub fn encrypt(plain: &str) -> AppResult<String> {
    #[cfg(windows)]
    {
        let blob = dpapi_protect(plain.as_bytes())?;
        Ok(format!("{}{}", DPAPI_PREFIX, hex_encode(&blob)))
    }
    #[cfg(not(windows))]
    {
        let _ = plain;
        // 非 Windows 无 DPAPI：返回错误让调用方降级为明文，绝不能返回空串把值抹掉
        Err(crate::error::AppError::Other("DPAPI 仅支持 Windows".into()))
    }
}

/// 解密落库值：`dpapi:<hex>` 前缀才尝试解密，其余原样返回。
///
/// 解密失败（用户 profile 变更 / 跨机器拷贝 / 数据损坏）时**保留原始密文**并返回，
/// 而不是返回占位文本：这样用户打开配置再保存时，原密文可原样回写不会被覆盖丢失；
/// 前端识别 `dpapi:` 前缀后以「无法解密，原密文已保留」提示，重新输入新值即可替换。
pub fn decrypt(stored: &str) -> String {
    if let Some(hex) = stored.strip_prefix(DPAPI_PREFIX) {
        #[cfg(windows)]
        {
            match hex_decode(hex) {
                Some(bytes) => match dpapi_unprotect(&bytes) {
                    Ok(plain) => plain,
                    Err(e) => {
                        log::warn!("DPAPI 解密失败，保留原密文: {}", e);
                        stored.to_string()
                    }
                },
                None => {
                    log::warn!("DPAPI 密文非法编码，保留原值");
                    stored.to_string()
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = hex;
            log::warn!("当前平台不支持 DPAPI 解密，保留原密文");
            stored.to_string()
        }
    } else {
        stored.to_string()
    }
}

/// 判断是否为加密值（避免二次加密 / 误当明文展示）
pub fn is_encrypted(s: &str) -> bool {
    s.starts_with(DPAPI_PREFIX)
}

// ================================================================
// DPAPI 调用
// ================================================================

#[cfg(windows)]
fn dpapi_protect(input: &[u8]) -> AppResult<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    // blob 的 pbData 是 *mut u8，拷贝一份避免修改调用方数据
    let mut in_bytes = input.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_bytes.len() as u32,
        pbData: in_bytes.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| crate::error::AppError::Other(format!("DPAPI 加密失败: {}", e)))?;
    }
    Ok(take_blob(out_blob))
}

#[cfg(windows)]
fn dpapi_unprotect(input: &[u8]) -> AppResult<String> {
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_bytes = input.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_bytes.len() as u32,
        pbData: in_bytes.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| crate::error::AppError::Other(format!("DPAPI 解密失败: {}", e)))?;
    }
    let plain = take_blob(out_blob);
    // 环境变量值均为 UTF-8 文本；from_utf8_lossy 兜底非法字节
    Ok(String::from_utf8_lossy(&plain).into_owned())
}

/// 拷出 blob 内容并 LocalFree 释放缓冲，避免泄漏
#[cfg(windows)]
fn take_blob(blob: windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB) -> Vec<u8> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    if blob.pbData.is_null() {
        return Vec::new();
    }
    let out =
        unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(HLOCAL(blob.pbData as _));
    }
    out
}

// ================================================================
// 环境变量 JSON 转换（`[{"key":"K","value":"V","secret":true}]`）
// ================================================================

#[derive(serde::Deserialize)]
struct EnvVarJsonEntry {
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    secret: bool,
}

/// 写库前：加密 JSON 中标记 `secret: true` 的条目值。
///
/// - JSON 解析失败 / 加密失败：原样返回（不阻断保存），仅打日志
/// - 已加密值（`dpapi:` 前缀）跳过，防止二次加密
pub fn encrypt_env_vars_json(json: &str) -> String {
    let entries: Vec<EnvVarJsonEntry> = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return json.to_string(),
    };
    let mut out = String::with_capacity(json.len() + 64);
    out.push('[');
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let value = if e.secret && !e.value.starts_with(DPAPI_PREFIX) {
            match encrypt(&e.value) {
                Ok(v) => v,
                Err(err) => {
                    log::warn!("环境变量 {} 加密失败，明文落库: {}", e.key, err);
                    e.value.clone()
                }
            }
        } else {
            e.value.clone()
        };
        let _ = write_json_entry(&mut out, &e.key, &value, e.secret);
    }
    out.push(']');
    out
}

/// 读库后：解密 JSON 中带 `dpapi:` 前缀的条目值。
///
/// JSON 解析失败：原样返回（老数据兼容）。
pub fn decrypt_env_vars_json(json: &str) -> String {
    if !json.contains(DPAPI_PREFIX) {
        return json.to_string();
    }
    let entries: Vec<EnvVarJsonEntry> = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return json.to_string(),
    };
    let mut out = String::with_capacity(json.len());
    out.push('[');
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write_json_entry(&mut out, &e.key, &decrypt(&e.value), e.secret);
    }
    out.push(']');
    out
}

/// 展示/导出脱敏：`secret: true` 或已加密条目的值替换为 `******`。
///
/// 用于诊断包导出，避免敏感值跟随诊断包离开本机。
pub fn redact_env_vars_json(json: &str) -> String {
    let entries: Result<Vec<EnvVarJsonEntry>, _> = serde_json::from_str(json);
    let Ok(entries) = entries else {
        return "<未导出>".to_string();
    };
    let mut out = String::with_capacity(json.len());
    out.push('[');
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let value = if e.secret || e.value.starts_with(DPAPI_PREFIX) {
            "******".to_string()
        } else {
            e.value.clone()
        };
        let _ = write_json_entry(&mut out, &e.key, &value, e.secret);
    }
    out.push(']');
    out
}

/// 写单个 JSON 条目（字符串转义由 serde 完成保证正确性）
fn write_json_entry(out: &mut String, key: &str, value: &str, secret: bool) -> std::fmt::Result {
    use std::fmt::Write;
    let key = serde_json::to_string(key).unwrap_or_default();
    let value = serde_json::to_string(value).unwrap_or_default();
    if secret {
        write!(out, r#"{{"key":{},"value":{},"secret":true}}"#, key, value)
    } else {
        write!(out, r#"{{"key":{},"value":{}}}"#, key, value)
    }
}

/// 导入配置时合并环境变量 JSON（明文，返回后由调用方再加密落库）。
///
/// - 导出时 `secret: true` 的值会被脱敏为 `******`；导入时遇到该占位符：
///   - 本机已有同名条目 → 沿用本机明文值（merge 不覆盖本地密钥）；
///   - 本机没有 → 值置空并保留 `secret: true`，提示用户重新填写。
/// - 其他条目按 key 覆盖；本机存在但导入文件没有的条目保留。
/// - `imported` 为空 → 保持 `existing` 不变。
pub fn merge_env_vars_json(imported: Option<&str>, existing: Option<&str>) -> Option<String> {
    let imported_trim = imported.map(str::trim).filter(|s| !s.is_empty());
    let existing_trim = existing.map(str::trim).filter(|s| !s.is_empty());
    let Some(imported_str) = imported_trim else {
        return existing_trim.map(|s| s.to_string());
    };

    let imported_entries: Vec<EnvVarJsonEntry> = match serde_json::from_str(imported_str) {
        Ok(v) => v,
        Err(_) => {
            // 导入文件里的 env_vars 非法：不要用它覆盖本地配置
            return existing_trim
                .map(|s| s.to_string())
                .or_else(|| Some(imported_str.to_string()));
        }
    };
    let existing_entries: Vec<EnvVarJsonEntry> = existing_trim
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    let mut out: Vec<EnvVarJsonEntry> = Vec::new();
    for e in existing_entries {
        let key = e.key.trim().to_string();
        if key.is_empty() || out.iter().any(|x| x.key == key) {
            continue;
        }
        out.push(EnvVarJsonEntry { key, value: e.value, secret: e.secret });
    }

    for imp in imported_entries {
        let key = imp.key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let masked = imp.secret && (imp.value == "******" || imp.value == "«redacted»");
        let (value, secret) = if masked {
            match out.iter().find(|x| x.key == key) {
                Some(local) if !local.value.is_empty() => (local.value.clone(), true),
                _ => (String::new(), true),
            }
        } else {
            (imp.value, imp.secret)
        };
        if let Some(slot) = out.iter_mut().find(|x| x.key == key) {
            slot.value = value;
            slot.secret = secret;
        } else {
            out.push(EnvVarJsonEntry { key, value, secret });
        }
    }

    if out.is_empty() {
        return None;
    }
    let mut json = String::from("[");
    for (i, e) in out.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        let _ = write_json_entry(&mut json, &e.key, &e.value, e.secret);
    }
    json.push(']');
    Some(json)
}

// ================================================================
// hex 编解码（无 base64 依赖；DPAPI blob 短，hex 足够）
// ================================================================

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let chars: Vec<char> = s.chars().collect();
    for pair in chars.chunks(2) {
        let hi = pair[0].to_digit(16)?;
        let lo = pair[1].to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let data = b"hello \xe4\xb8\x96\xe7\x95\x8c";
        assert_eq!(hex_decode(&hex_encode(data)).unwrap(), data.to_vec());
        assert_eq!(hex_decode("zz"), None);
    }

    #[test]
    fn decrypt_passthrough_for_plaintext() {
        assert_eq!(decrypt("plain-value"), "plain-value");
        assert!(!is_encrypted("plain-value"));
        assert!(!is_encrypted(""));
    }

    #[test]
    fn decrypt_failure_keeps_ciphertext() {
        // 非法密文不抛错、不丢原值：保存时能原样回写，避免永久覆盖
        let broken = "dpapi:not-a-valid-hex";
        assert_eq!(decrypt(broken), broken);
        let broken2 = "dpapi:00ff";
        assert_eq!(decrypt(broken2), broken2);
    }

    #[test]
    fn merge_env_vars_preserves_local_secret_and_empty_new_masked() {
        let existing = r#"[{"key":"DB_PASSWORD","value":"local-secret","secret":true},{"key":"LOCAL_ONLY","value":"x"}]"#;
        let imported = r#"[{"key":"DB_PASSWORD","value":"******","secret":true},{"key":"NEW_SECRET","value":"******","secret":true},{"key":"PORT","value":"8080"}]"#;
        let merged = merge_env_vars_json(Some(imported), Some(existing)).unwrap();
        assert!(merged.contains(r#""key":"DB_PASSWORD","value":"local-secret","secret":true"#));
        assert!(merged.contains(r#""key":"NEW_SECRET","value":"","secret":true"#));
        assert!(merged.contains(r#""key":"PORT","value":"8080""#));
        assert!(merged.contains(r#""key":"LOCAL_ONLY","value":"x""#));
        assert!(!merged.contains("******"));

        // 导入文件没有 env_vars → 保持本地不变
        assert_eq!(
            merge_env_vars_json(None, Some(existing)).as_deref(),
            Some(existing)
        );
    }

    #[test]
    #[cfg(windows)]
    fn dpapi_roundtrip() {
        let enc = encrypt("s3cret-中文-密码").unwrap();
        assert!(is_encrypted(&enc));
        assert_eq!(decrypt(&enc), "s3cret-中文-密码");
    }

    #[test]
    fn env_vars_json_encryption_flow() {
        let json = r#"[{"key":"PLAIN","value":"abc"},{"key":"TOKEN","value":"xyz","secret":true}]"#;
        // 非 Windows：encrypt 为空实现，仅验证结构不变
        let stored = encrypt_env_vars_json(json);
        assert!(stored.starts_with('[') && stored.ends_with(']'));
        assert!(stored.contains(r#""key":"PLAIN""#));
        assert!(stored.contains(r#""secret":true"#));
        // 解密幂等（无 dpapi: 前缀时原样返回）
        assert_eq!(decrypt_env_vars_json(json), json);
        // 脱敏：secret 条目 → ******
        let redacted = redact_env_vars_json(json);
        assert!(redacted.contains("******"));
        assert!(!redacted.contains("xyz"));
        // 非法 JSON 原样返回
        assert_eq!(encrypt_env_vars_json("not-json"), "not-json");
        assert_eq!(decrypt_env_vars_json("not-json"), "not-json");
    }
}
