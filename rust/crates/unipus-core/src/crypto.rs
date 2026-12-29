//! 官方答案接口的 AES 解密（对应 `unipus_helper/android_crypto.py` 与
//! `answer_api.py:322-346`）。
//!
//! 算法固定：AES-128-ECB、无 IV、无填充（明文尾部以 `0x00` 补齐）。
//! 密钥直接由前缀和日轮换参数拼接而成，没有任何 KDF。
//!
//! Python 版为了在 Android 上运行，额外做了一层“后端选择”（pycryptodome / Android 桥）；
//! Rust 用纯 Rust 的 `aes` crate，所有平台同一条路径，这层分支就不需要了。

use std::fmt;

use aes::cipher::{BlockDecrypt, KeyInit};
use aes::Aes128;
use serde_json::Value;

use crate::error::{Error, Result};

/// 密钥前缀（`KEY_PREFIX`）。
pub const KEY_PREFIX: &str = "1a2b3c4d";
/// 密文前缀（`CIPHER_PREFIX`）。
pub const CIPHER_PREFIX: &str = "unipus.";

/// 派生密钥：`"1a2b3c4d" + k`，必须恰好 16 字节。
pub fn derive_key(k: &str) -> Result<[u8; 16]> {
    let raw = format!("{KEY_PREFIX}{k}");
    if raw.len() != 16 {
        return Err(Error::Config(format!(
            "AES 密钥长度异常（{} 字节），k={k:?}",
            raw.len()
        )));
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(raw.as_bytes());
    Ok(key)
}

/// 原始 ECB 解密，不去填充。`data` 长度必须是 16 的倍数。
pub fn decrypt_ecb(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() % 16 != 0 {
        return Err(Error::Config(format!(
            "答案密文长度不是 AES 分组（16 字节）的整数倍（{} 字节）",
            data.len()
        )));
    }
    let cipher = Aes128::new_from_slice(key).expect("AES-128 key is always 16 bytes");
    let mut out = data.to_vec();
    for chunk in out.chunks_exact_mut(16) {
        let mut block = aes::Block::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    Ok(out)
}

/// 去掉尾部零字节（对应 Python 的 `rstrip(b"\x00")`）。
pub fn strip_zero_padding(data: &[u8]) -> &[u8] {
    match data.iter().rposition(|&b| b != 0) {
        Some(i) => &data[..=i],
        None => &[],
    }
}

/// 解密官方答案接口返回的密文并解析为 JSON 对象数组。
///
/// 对应 `AnswerProvider` 的解密步骤：校验前缀 → hex 解码 → AES-ECB → 去零填充 →
/// UTF-8 JSON → 必须是数组 → 只保留对象元素。
pub fn decrypt_answers(cipher: &str, k: &str) -> Result<Vec<Value>> {
    // 检查顺序与 Python 版一致：前缀 → 密钥长度 → hex → 分组长度。
    let hex = cipher
        .strip_prefix(CIPHER_PREFIX)
        .ok_or_else(|| Error::Config("答案密文格式不正确（缺少 unipus. 前缀）".into()))?;
    let key = derive_key(k)?;
    let bytes = decode_hex(hex).ok_or_else(|| Error::Config("答案密文不是合法 hex".into()))?;
    if bytes.is_empty() || bytes.len() % 16 != 0 {
        return Err(Error::Config(
            "答案密文长度不是 AES 分组（16 字节）的整数倍".into(),
        ));
    }
    let plain =
        decrypt_ecb(&key, &bytes).map_err(|_| Error::Config("答案密文 AES 解密失败".into()))?;
    let plain = strip_zero_padding(&plain);
    let text = std::str::from_utf8(plain)
        .map_err(|_| Error::Config("答案明文不是合法 JSON（k 可能已轮换）".into()))?;
    let value: Value = serde_json::from_str(text)
        .map_err(|_| Error::Config("答案明文不是合法 JSON（k 可能已轮换）".into()))?;
    match value {
        Value::Array(items) => Ok(items.into_iter().filter(Value::is_object).collect()),
        _ => Err(Error::Config("答案明文不是数组".into())),
    }
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// 测试与联调用：按官方约定加密（零填充 → AES-128-ECB → unipus. + hex）。
#[doc(hidden)]
pub fn encrypt_answers_for_test(plain: &[u8], k: &str) -> Result<String> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let key = derive_key(k)?;
    let mut buf = plain.to_vec();
    while buf.len() % 16 != 0 {
        buf.push(0);
    }
    let cipher =
        Aes128::new_from_slice(&key).map_err(|_| Error::Config("AES 初始化失败".into()))?;
    for chunk in buf.chunks_exact_mut(16) {
        let mut block = aes::Block::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    let hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{CIPHER_PREFIX}{hex}"))
}

/// 便于日志展示的解密错误分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecryptFailure {
    Prefix,
    Hex,
    Length,
    Aes,
    Json,
    Shape,
}

impl fmt::Display for DecryptFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DecryptFailure::Prefix => "prefix",
            DecryptFailure::Hex => "hex",
            DecryptFailure::Length => "length",
            DecryptFailure::Aes => "aes",
            DecryptFailure::Json => "json",
            DecryptFailure::Shape => "shape",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_derivation_and_errors() {
        assert_eq!(derive_key("12345678").unwrap(), *b"1a2b3c4d12345678");
        assert!(derive_key("").is_err(), "前缀 8 字节 + 空 k 不是 16");
        assert!(derive_key("abc").is_err(), "8+3 字节不是 16");
        let err = decrypt_answers("noprefix", "12345678").unwrap_err();
        assert!(err.to_string().contains("缺少 unipus. 前缀"));
        assert!(decrypt_answers("unipus.zz", "").is_err());
        assert!(
            decrypt_answers("unipus.00", "").is_err(),
            "长度不是 16 的倍数"
        );
    }

    #[test]
    fn round_trip_filters_non_objects() {
        let plain = br#"[{"q":"a","a":"B"},{"q":"b"},1,"x"]"#;
        let cipher = encrypt_answers_for_test(plain, "12345678").unwrap();
        let items = decrypt_answers(&cipher, "12345678").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["a"], "B");
        // 明文恰好是 16 的倍数时没有零填充，也要能解
        let exact = b"[{\"a\":1,\"b\":2}]  ";
        let cipher = encrypt_answers_for_test(exact, "12345678").unwrap();
        assert_eq!(decrypt_answers(&cipher, "12345678").unwrap().len(), 1);
    }

    #[test]
    fn wrong_key_or_rotated_key_is_reported() {
        let cipher = encrypt_answers_for_test(br#"[{"a":1}]"#, "20260101").unwrap();
        // 用错误 k 解出的几乎不可能是合法 UTF-8 JSON
        assert!(decrypt_answers(&cipher, "20260102").is_err());
    }

    #[test]
    fn zero_padding_rules() {
        assert_eq!(strip_zero_padding(b"abc\x00\x00"), b"abc");
        assert_eq!(strip_zero_padding(b"\x00"), b"");
        assert_eq!(strip_zero_padding(b"a\x00b"), b"a\x00b");
    }
}
