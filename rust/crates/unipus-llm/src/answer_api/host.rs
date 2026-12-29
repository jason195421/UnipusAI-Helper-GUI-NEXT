//! 接口基地址校验（validate_answer_api_host）与错误文本脱敏（redact_error_text）。
//!
//! 对应 Python unipus_helper/answer_api.py:119-196。校验顺序与错误文案逐字对齐，
//! 因为这些文案会出现在日志和测试断言里。

use std::net::IpAddr;
use std::sync::LazyLock;

use regex::Regex;

static CONTROL_CHAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x00-\x1f\x7f]").unwrap());
static SAFE_HOSTNAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9.-]+$").unwrap());
static URL_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)[a-z][a-z0-9+.-]*://[^\s'"<>()]+"#).unwrap());
static JWT_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b").unwrap());

/// 校验答案接口基地址，返回归一化后的 https://host[:port]（无尾部斜杠）。
///
/// 错误文案与 Python 版一致；restrict_to_unipus=true 时禁止 IP 且只允许 *.unipus.cn。
pub fn validate_answer_api_host(host: &str, restrict_to_unipus: bool) -> Result<String, String> {
    let cleaned = host.trim();
    if cleaned.is_empty() {
        return Err("答案接口地址为空".into());
    }
    if CONTROL_CHAR.is_match(cleaned) || cleaned.chars().any(char::is_whitespace) {
        return Err("答案接口地址包含非法控制或空白字符".into());
    }
    let parts = UrlParts::split(cleaned);
    if !parts.scheme.eq_ignore_ascii_case("https") {
        return Err("答案接口仅允许使用 https:// 协议".into());
    }
    let netloc = parts.netloc.as_deref().unwrap_or("");
    if netloc.contains('@') {
        return Err("答案接口地址不允许包含内嵌凭据".into());
    }
    let has_query = parts.query.as_deref().is_some_and(|q| !q.is_empty());
    let has_fragment = parts.fragment.as_deref().is_some_and(|f| !f.is_empty());
    if has_query || has_fragment {
        return Err("答案接口基地址不允许包含查询串或片段".into());
    }
    let path = parts.path.as_str();
    if !path.is_empty() && path != "/" {
        return Err("答案接口基地址不允许包含自定义路径".into());
    }
    let authority = Authority::parse(netloc).ok_or("答案接口地址缺少主机名")?;
    let hostname = authority.hostname();
    if hostname.is_empty() {
        return Err("答案接口地址缺少主机名".into());
    }
    let ip: Option<IpAddr> = hostname.parse().ok();
    if restrict_to_unipus && ip.is_some() {
        return Err("答案接口不允许直接指向 IP 地址".into());
    }
    // Python 的 .port 对 0..65535 之外一律抛 ValueError → 端口无效；0 通过解析后再被范围检查拒绝。
    let port = match authority.port_text() {
        None | Some("") => None,
        Some(text) => match parse_port(text) {
            Some(0) => return Err("答案接口端口超出合法范围".into()),
            Some(p) if p <= 65_535 => Some(p),
            Some(_) => return Err("答案接口端口无效".into()),
            None => return Err("答案接口端口无效".into()),
        },
    };
    let host_norm = match ip {
        Some(IpAddr::V6(v6)) => format!("[{v6}]"),
        Some(IpAddr::V4(v4)) => v4.to_string(),
        None => {
            let ascii = to_ascii_hostname(&hostname).ok_or("答案接口主机名 IDNA 编码无效")?;
            let norm = ascii.trim_end_matches('.').to_ascii_lowercase();
            if norm.is_empty() || norm.contains("..") || !SAFE_HOSTNAME.is_match(&norm) {
                return Err("答案接口主机名包含非法字符".into());
            }
            norm
        }
    };
    if restrict_to_unipus && !(host_norm == "unipus.cn" || host_norm.ends_with(".unipus.cn")) {
        return Err(format!(
            "答案接口仅允许访问 *.unipus.cn 域名，已拒绝：{host_norm}"
        ));
    }
    Ok(match port {
        Some(p) => format!("https://{host_norm}:{p}"),
        None => format!("https://{host_norm}"),
    })
}

/// 把错误文本里的密钥、URL 与 JWT 打码。
pub fn redact_error_text(text: &str, secrets: &[&str]) -> String {
    let mut raw = text.to_owned();
    for secret in secrets {
        if secret.chars().count() >= 6 {
            raw = raw.replace(secret, "<redacted>");
        }
    }
    raw = URL_IN_TEXT
        .replace_all(&raw, |caps: &regex::Captures| mask_url(&caps[0]))
        .into_owned();
    JWT_IN_TEXT.replace_all(&raw, "<redacted-jwt>").into_owned()
}

fn mask_url(matched: &str) -> String {
    let Some(parts) = UrlParts::try_split(matched) else {
        return "<redacted-url>".into();
    };
    let scheme = if parts.scheme.is_empty() {
        "https"
    } else {
        &parts.scheme
    };
    // 先丢掉 userinfo（user:pw@），再切 host/port。
    let host = parts
        .netloc
        .as_deref()
        .and_then(|netloc| netloc.rsplit('@').next())
        .and_then(Authority::parse)
        .map(|authority| {
            let hostname = authority.hostname();
            let hostname = if hostname.contains(':') {
                format!("[{hostname}]")
            } else {
                hostname
            };
            match authority.port_text().filter(|port| !port.is_empty()) {
                Some(port) => format!("{hostname}:{port}"),
                None => hostname,
            }
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "<host>".to_owned());
    let path = parts.path.as_str();
    let path = if path.chars().count() > 64 {
        let truncated: String = path.chars().take(61).collect();
        format!("{truncated}...")
    } else {
        path.to_owned()
    };
    let query = if parts.query.as_deref().is_some_and(|q| !q.is_empty()) {
        "?<redacted>"
    } else {
        ""
    };
    format!("{scheme}://{host}{path}{query}")
}

// ---------------------------------------------------------------------------
// 最小 urlsplit
// ---------------------------------------------------------------------------

/// 与 Python urlsplit 对应的五个部分；netloc 仅在 // 之后存在。
#[derive(Debug, Default, PartialEq)]
struct UrlParts {
    scheme: String,
    netloc: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl UrlParts {
    fn try_split(input: &str) -> Option<Self> {
        let parts = Self::split(input);
        let netloc = parts.netloc.as_deref()?;
        if netloc.starts_with('[') && !netloc.contains(']') {
            return None;
        }
        Some(parts)
    }

    fn split(input: &str) -> Self {
        let (scheme, rest) = match split_scheme(input) {
            Some(pair) => pair,
            None => (String::new(), input),
        };
        let (netloc, rest) = match rest.strip_prefix("//") {
            Some(after) => {
                let end = after.find(['/', '?', '#']).unwrap_or(after.len());
                (Some(after[..end].to_owned()), &after[end..])
            }
            None => (None, rest),
        };
        let (before_fragment, fragment) = match rest.find('#') {
            Some(i) => (&rest[..i], Some(rest[i + 1..].to_owned())),
            None => (rest, None),
        };
        let (path, query) = match before_fragment.find('?') {
            Some(i) => (
                &before_fragment[..i],
                Some(before_fragment[i + 1..].to_owned()),
            ),
            None => (before_fragment, None),
        };
        Self {
            scheme: scheme.to_ascii_lowercase(),
            netloc,
            path: path.to_owned(),
            query,
            fragment,
        }
    }
}

/// Python 规则：scheme 是第一个 : 之前、首字符为字母且只含字母数字 +.- 的串。
fn split_scheme(input: &str) -> Option<(String, &str)> {
    let colon = input.find(':')?;
    let scheme = &input[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some((scheme.to_owned(), &input[colon + 1..]))
}

/// host:port 中的 host 与 port（调用方已保证没有 @）。
struct Authority<'a> {
    host: &'a str,
    port: Option<&'a str>,
}

impl<'a> Authority<'a> {
    /// 按 Python urlsplit 的规则切 host/port；IPv6 括号不闭合时返回 None。
    fn parse(netloc: &'a str) -> Option<Self> {
        let (host, port) = if let Some(after) = netloc.strip_prefix('[') {
            let close = after.find(']')?;
            let host = &after[..close];
            let rest = &after[close + 1..];
            match rest.strip_prefix(':') {
                Some(p) => (host, Some(p)),
                None if rest.is_empty() => (host, None),
                None => return None,
            }
        } else {
            match netloc.rfind(':') {
                Some(i) => (&netloc[..i], Some(&netloc[i + 1..])),
                None => (netloc, None),
            }
        };
        Some(Self { host, port })
    }

    fn hostname(&self) -> String {
        self.host.to_ascii_lowercase()
    }

    fn port_text(&self) -> Option<&'a str> {
        self.port
    }
}

/// Python int(text, 10)：允许 + 号与前导空白，负数在此视为非法（随后会被范围检查拒绝）。
fn parse_port(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('+').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// 非 ASCII 主机名走 IDNA；纯 ASCII 直接返回（与 Python encode("idna") 对 ASCII 的结果一致）。
fn to_ascii_hostname(hostname: &str) -> Option<String> {
    if hostname.is_ascii() {
        return Some(hostname.to_owned());
    }
    let url = url::Url::parse(&format!("https://{hostname}")).ok()?;
    url.host_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(host: &str) -> String {
        validate_answer_api_host(host, false).unwrap()
    }

    #[test]
    fn accepts_and_normalizes() {
        assert_eq!(
            ok(" https://ucontent.unipus.cn "),
            "https://ucontent.unipus.cn"
        );
        assert_eq!(ok("HTTPS://Example.COM/"), "https://example.com");
        assert_eq!(ok("https://example.com:8443"), "https://example.com:8443");
        assert_eq!(ok("https://example.com:"), "https://example.com");
        assert_eq!(ok("https://[::1]:443"), "https://[::1]:443");
        assert_eq!(ok("https://1.2.3.4"), "https://1.2.3.4");
        assert_eq!(ok("https://münchen.de"), "https://xn--mnchen-3ya.de");
    }

    #[test]
    fn rejects_with_python_messages() {
        let cases = [
            ("", "答案接口地址为空"),
            ("  ", "答案接口地址为空"),
            ("https://exa mple.com", "答案接口地址包含非法控制或空白字符"),
            (
                "https://exa\tmple.com",
                "答案接口地址包含非法控制或空白字符",
            ),
            ("http://example.com", "答案接口仅允许使用 https:// 协议"),
            ("example.com", "答案接口仅允许使用 https:// 协议"),
            (
                "https://user:pw@example.com",
                "答案接口地址不允许包含内嵌凭据",
            ),
            ("https://user@example.com", "答案接口地址不允许包含内嵌凭据"),
            (
                "https://example.com?x=1",
                "答案接口基地址不允许包含查询串或片段",
            ),
            (
                "https://example.com#frag",
                "答案接口基地址不允许包含查询串或片段",
            ),
            (
                "https://example.com/api",
                "答案接口基地址不允许包含自定义路径",
            ),
            ("https://example.com:abc", "答案接口端口无效"),
            ("https://example.com:99999", "答案接口端口无效"),
            ("https://example.com:0", "答案接口端口超出合法范围"),
            ("https://example..com", "答案接口主机名包含非法字符"),
            ("https://example_com", "答案接口主机名包含非法字符"),
        ];
        for (host, expected) in cases {
            assert_eq!(
                validate_answer_api_host(host, false).unwrap_err(),
                expected,
                "{host}"
            );
        }
        assert_eq!(ok("https://example.com."), "https://example.com");
    }

    #[test]
    fn unipus_restriction() {
        assert_eq!(
            validate_answer_api_host("https://ucontent.unipus.cn", true).unwrap(),
            "https://ucontent.unipus.cn"
        );
        assert_eq!(
            validate_answer_api_host("https://unipus.cn", true).unwrap(),
            "https://unipus.cn"
        );
        let err = validate_answer_api_host("https://evil.example.com", true).unwrap_err();
        assert_eq!(
            err,
            "答案接口仅允许访问 *.unipus.cn 域名，已拒绝：evil.example.com"
        );
        assert_eq!(
            validate_answer_api_host("https://1.2.3.4", true).unwrap_err(),
            "答案接口不允许直接指向 IP 地址"
        );
    }

    #[test]
    fn redacts_secrets_urls_and_jwt() {
        let secret = "a824b379f126b8b7aa5e33dee83fb0a05aa7462c";
        let text = "failed https://user:pw@example.com:8443/api/x?token=abc with eyJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJ4In0.c2ln and secret";
        let out = redact_error_text(&format!("{text} {secret}"), &[secret, "abc"]);
        assert!(out.contains("<redacted>"));
        assert!(!out.contains("user:pw"));
        assert!(out.contains("https://example.com:8443/api/x"), "{out}");
        assert!(!out.contains("token=abc"));
        assert!(out.contains("?<redacted>"));
        assert!(out.contains("<redacted-jwt>"));
        assert!(!out.contains("eyJ"));
    }

    #[test]
    fn redacts_long_path() {
        let long = "a".repeat(70);
        let out = redact_error_text(&format!("https://h.example/{long}"), &[]);
        // 截断长度按整个路径计数，其中包括开头的斜杠。
        assert!(out.ends_with(&format!("{}...", "a".repeat(60))), "{out}");
    }
}
