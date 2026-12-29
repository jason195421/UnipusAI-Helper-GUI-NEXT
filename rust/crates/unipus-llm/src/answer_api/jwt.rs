//! 自签 JWT（HS256）与 openId 提取（`answer_api.py:199-305`）。

use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;

use super::{is_valid_open_id, normalize_open_id, AnswerApiError, Result};

type HmacSha256 = Hmac<Sha256>;

/// 默认有效期：365 天（毫秒）。
pub const DEFAULT_TTL_MS: i64 = 31_536_000_000;

fn b64url(raw: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

/// 生成放入 `x-annotator-auth-token` 的 JWT。
///
/// * `expires_ms` — 有效期（毫秒），`None` 为 365 天。
/// * `now` — 当前时间（秒），`None` 取系统时间；测试里可固定。
pub fn build_token(
    open_id: &str,
    secret: &str,
    issuer: &str,
    expires_ms: Option<i64>,
    now: Option<f64>,
) -> Result<String> {
    if secret.is_empty() {
        return Err(AnswerApiError::message("答案接口签名密钥为空"));
    }
    let clock = now.unwrap_or_else(|| unix_seconds());
    let ttl = expires_ms.unwrap_or(DEFAULT_TTL_MS);
    let header = json!({"typ": "JWT", "alg": "HS256"});
    let payload = json!({
        "open_id": normalize_open_id(open_id),
        "iss": issuer,
        "name": "",
        "email": "",
        "administrator": false,
        "exp": (clock * 1000.0) as i64 + ttl,
        "aud": "edx.unipus.cn",
    });
    let signing = format!(
        "{}.{}",
        b64url(serde_json::to_string(&header).unwrap().as_bytes()),
        b64url(serde_json::to_string(&payload).unwrap().as_bytes()),
    );
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| AnswerApiError::message(format!("签名密钥不可用：{e}")))?;
    mac.update(signing.as_bytes());
    let signature = mac.finalize().into_bytes();
    Ok(format!("{signing}.{}", b64url(&signature)))
}

fn unix_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 从 JWT（可带 `Bearer ` 前缀、可被 URL 编码）里取 openId；解析失败返回 `None`。
pub fn open_id_from_token(token: &str) -> Option<String> {
    let decoded = percent_encoding::percent_decode_str(token.trim())
        .decode_utf8_lossy()
        .into_owned();
    let body = decoded.trim();
    let body = if body.len() >= 7 && body[..7].eq_ignore_ascii_case("bearer ") {
        body[7..].trim()
    } else {
        body
    };
    let mut parts = body.split('.');
    let payload = parts.nth(1)?;
    let mut padded = payload.to_owned();
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let raw = base64::engine::general_purpose::URL_SAFE
        .decode(padded)
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let obj = value.as_object()?;
    for key in ["openId", "open_id", "openid", "openID"] {
        if let Some(candidate) = obj.get(key).and_then(|v| v.as_str()) {
            if is_valid_open_id(candidate) {
                return Some(candidate.trim().to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_structure_and_signature() {
        let token = build_token(
            "0123456789abcdef0123456789abcdef",
            "secret",
            "iss",
            Some(1000),
            Some(1_700_000_000.0),
        )
        .unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let decode = |s: &str| -> serde_json::Value {
            let mut padded = s.to_owned();
            while padded.len() % 4 != 0 {
                padded.push('=');
            }
            serde_json::from_slice(
                &base64::engine::general_purpose::URL_SAFE
                    .decode(padded)
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(decode(parts[0]), json!({"typ": "JWT", "alg": "HS256"}));
        let payload = decode(parts[1]);
        assert_eq!(payload["open_id"], "0123456789abcdef0123456789abcdef");
        assert_eq!(payload["iss"], "iss");
        assert_eq!(payload["exp"], 1_700_000_000_000_i64 + 1000);

        let mut mac = HmacSha256::new_from_slice(b"secret").unwrap();
        mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
        assert_eq!(b64url(&mac.finalize().into_bytes()), parts[2]);

        // 非法 openId → 占位
        let token = build_token("bad", "secret", "iss", None, None).unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(decode(parts[1])["open_id"], "0".repeat(32));
        assert!(build_token("x", "", "iss", None, None).is_err());
    }

    #[test]
    fn open_id_roundtrip() {
        let token = build_token("0123456789abcdef0123456789abcdef", "s", "i", None, None).unwrap();
        assert_eq!(
            open_id_from_token(&format!("Bearer {token}")),
            Some("0123456789abcdef0123456789abcdef".into())
        );
        assert_eq!(open_id_from_token("broken"), None);
    }
}
