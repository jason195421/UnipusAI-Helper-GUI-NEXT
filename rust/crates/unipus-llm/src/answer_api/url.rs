//! 从播放器地址里解析课程实例与任务节点（parse_player_url）。
//!
//! 对应 Python unipus_helper/answer_api.py:232-270。

use std::sync::LazyLock;

use regex::Regex;
use url::form_urlencoded;

use super::{is_valid_instance, is_valid_node};

static HEX_SEGMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{12,}$").unwrap());
static COURSEWARE_NODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z]\d+[a-zA-Z0-9_-]*$").unwrap());

/// 解析结果：(instance, node)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerTarget {
    pub instance: String,
    pub node: String,
}

/// 从播放器 URL 的 fragment（或查询串）中找出课程实例 id 与 taskId。
///
/// 错误文案与 Python 版一致：
/// - 播放器地址为空
/// - 地址里找不到课程实例 id（course-…）
/// - 地址里找不到 taskId（12 位以上的 hex 段）
pub fn parse_player_url(url: &str) -> Result<PlayerTarget, String> {
    let text = url.trim();
    if text.is_empty() {
        return Err("播放器地址为空".into());
    }
    let fragment = fragment_of(text);
    let fragment = percent_decode(&fragment);
    let frag_path = fragment.split('?').next().unwrap_or("");
    let segments: Vec<&str> = frag_path
        .split(['/', '?', '#'])
        .filter(|s| !s.is_empty())
        .collect();

    let mut instance = segments
        .iter()
        .find(|seg| is_valid_instance(seg))
        .map(|seg| (*seg).to_owned())
        .unwrap_or_default();
    if instance.is_empty() {
        for (key, value) in query_pairs_of(text) {
            if matches!(
                key.as_str(),
                "courseInstanceId" | "course_instance_id" | "courseId"
            ) {
                let candidate = value.trim();
                if is_valid_instance(candidate) {
                    instance = candidate.to_owned();
                    break;
                }
            }
        }
    }
    if instance.is_empty() {
        return Err("地址里找不到课程实例 id（course-…）".into());
    }

    let hexes: Vec<&str> = segments
        .iter()
        .copied()
        .filter(|seg| HEX_SEGMENT.is_match(seg) && is_valid_node(seg))
        .collect();
    if let Some(node) = hexes.last() {
        return Ok(PlayerTarget {
            instance,
            node: (*node).to_owned(),
        });
    }
    if let Some(index) = segments.iter().position(|seg| *seg == "courseware") {
        let node = segments[index + 1..]
            .iter()
            .copied()
            .filter(|seg| COURSEWARE_NODE.is_match(seg) && is_valid_node(seg))
            .last();
        if let Some(node) = node {
            return Ok(PlayerTarget {
                instance,
                node: node.to_owned(),
            });
        }
    }
    Err("地址里找不到 taskId（12 位以上的 hex 段）".into())
}

/// Python urlsplit 的 fragment：第一个 # 之后的内容（没有 # 则为空）。
fn fragment_of(input: &str) -> &str {
    match input.find('#') {
        Some(i) => &input[i + 1..],
        None => "",
    }
}

/// Python urlsplit 的 query：第一个 ? 到第一个 # 之间。
fn query_of(input: &str) -> &str {
    // fragment 先于 query 被切掉（与 urlsplit 一致），fragment 内的 ? 不算查询串。
    let input = &input[..input.find('#').unwrap_or(input.len())];
    let start = match input.find('?') {
        Some(i) => i + 1,
        None => return "",
    };
    let rest = &input[start..];
    match rest.find('#') {
        Some(j) => &rest[..j],
        None => rest,
    }
}

/// 等价于 parse_qs(..., keep_blank_values=False)：空值与无 = 的字段丢弃，按出现顺序返回。
fn query_pairs_of(input: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(query_of(input).as_bytes())
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// 等价于 urllib.parse.unquote：%XX 按 UTF-8 解码（非法序列替换为 U+FFFD），+ 不变。
fn percent_decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(url: &str) -> PlayerTarget {
        parse_player_url(url).unwrap()
    }

    #[test]
    fn parses_fragment_with_hex_node() {
        let t = ok("https://ucontent.unipus.cn/courselearning/course/ai#/courseware/course-v2:abc123/abcdef1234567890abcdef1234567890/1");
        assert_eq!(t.instance, "course-v2:abc123");
        assert_eq!(t.node, "abcdef1234567890abcdef1234567890");
    }

    #[test]
    fn prefers_last_hex_segment() {
        let t = ok("https://x/#/course-v2:a/111111111111/abcdefabcdefabcdef");
        assert_eq!(t.node, "abcdefabcdefabcdef");
    }

    #[test]
    fn courseware_node_fallback() {
        let t = ok("https://x/#course-v2:a/courseware/u123456-abc/1");
        assert_eq!(t.instance, "course-v2:a");
        assert_eq!(t.node, "u123456-abc");
    }

    #[test]
    fn instance_falls_back_to_query() {
        let t =
            ok("https://x/?courseInstanceId=course-v2%3Aq%2B101#/courseware/abcdefabcdefabcdef");
        assert_eq!(t.instance, "course-v2:q+101");
        assert_eq!(t.node, "abcdefabcdefabcdef");
    }

    #[test]
    fn fragment_percent_decoding_keeps_plus() {
        // %2B → +，且 + 不会变成空格
        let t = ok("https://x/#course-v2:demo%2B101/abcdefabcdefabcdef");
        assert_eq!(t.instance, "course-v2:demo+101");
    }

    #[test]
    fn errors_match_python() {
        assert_eq!(parse_player_url("").unwrap_err(), "播放器地址为空");
        assert_eq!(
            parse_player_url("https://x/#/foo").unwrap_err(),
            "地址里找不到课程实例 id（course-…）"
        );
        assert_eq!(
            parse_player_url("https://x/#course-v2:a/foo").unwrap_err(),
            "地址里找不到 taskId（12 位以上的 hex 段）"
        );
    }
}
