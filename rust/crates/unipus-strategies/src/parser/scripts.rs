//! 解析策略注入浏览器的内联 JavaScript（UnipusAI_Helper.py 中未迁入
//! unipus_browser::scripts 的零散片段）。
//!
//! 与 Python 源码逐字一致：Python 三引号字符串里的 '\\n' / '\\s' 在 JS 中是单反斜杠转义，
//! 这里直接写在 raw string 中。策略代码通过 execute_script 执行，异常一律按空结果处理。

use unipus_browser::ScriptArg;

/// 选词填空：取空格所在段落（克隆后把 input/textarea 换成 " ____ "）的文本。
/// 来源：UnipusAI_Helper.py:2463-2470。参数：[p]
pub const BANKED_CLOZE_CONTEXT_JS: &str = r#"
                    const p = arguments[0];
                    const clone = p.cloneNode(true);
                    for (const el of clone.querySelectorAll('input, textarea')) {
                        el.replaceWith(document.createTextNode(' ____ '));
                    }
                    return (clone.textContent || '').trim();
                "#;

/// 录音题：页面所有 Directions 容器文本，换行连接。
/// 来源：UnipusAI_Helper.py:3893-3897。参数：无
pub const RECORD_PAGE_DIRECTIONS_JS: &str = r#"
                return [...document.querySelectorAll('.layout-direction-container, .direction-content')]
                    .map(el => (el.innerText || el.textContent || '').trim())
                    .filter(Boolean).join('\n');
            "#;

/// 视频配音：从 React fiber 读每行的字幕时间点 {start, end}；视频地址须为 http(s)。
/// 来源：UnipusAI_Helper.py:3980-3996。参数：[root, rows]
pub const VIDEO_DUB_CUES_JS: &str = r#"
                const root = arguments[0];
                const video = root.querySelector('video');
                const url = video?.currentSrc || video?.src || '';
                if (!/^https?:/i.test(url)) return [];
                return arguments[1].map(row => {
                    const key = Object.keys(row).find(k => k.startsWith('__reactFiber$'));
                    for (let fiber = row[key], depth = 0; fiber && depth < 12;
                         fiber = fiber.return, depth++) {
                        const {start, end} = fiber.memoizedProps?.point || {};
                        if (Number.isFinite(start) && Number.isFinite(end) && start >= 0 && end > start) {
                            return {url, start, end};
                        }
                    }
                    return null;
                });
            "#;

/// 填空题全文：克隆父容器，把指定输入框所在的 .fe-scoop 换成 "【空N】"，移除其余输入控件。
/// 来源：UnipusAI_Helper.py:4482-4496。参数：[root, inputs]
pub const PAGE_MATERIAL_JS: &str = r#"
                const root = arguments[0];
                const clone = root.cloneNode(true);
                const originals = [...root.querySelectorAll('input, textarea')];
                const copies = [...clone.querySelectorAll('input, textarea')];
                arguments[1].forEach((input, i) => {
                    const copy = copies[originals.indexOf(input)];
                    if (copy) {
                        const blank = copy.closest('.fe-scoop') || copy;
                        blank.replaceWith(document.createTextNode('【空' + (i + 1) + '】'));
                    }
                });
                for (const el of clone.querySelectorAll('input, textarea, .fe-scoop')) { el.remove(); }
                return (clone.textContent || '').replace(/\s+/g, ' ').trim();
            "#;

/// 下拉填空全文：克隆容器，把文本为 "点击选择" 的节点换成 " ____ "。
/// 来源：UnipusAI_Helper.py:4614-4622。参数：[container]
pub const CLOZE_MATERIAL_JS: &str = r#"
                const clone = arguments[0].cloneNode(true);
                const walker = document.createTreeWalker(clone, NodeFilter.SHOW_TEXT);
                let n;
                while ((n = walker.nextNode())) {
                    if ((n.textContent || '').trim() === '点击选择') n.textContent = ' ____ ';
                }
                return (clone.textContent || '').trim();
            "#;

/// 下拉填空：某个触发器所在句子的上下文（克隆后把触发器文本换成 " ____ "）。
/// 来源：UnipusAI_Helper.py:4661-4674。参数：[box, trigger]
pub const DROPDOWN_CONTEXT_JS: &str = r#"
                    const box = arguments[0], trigger = arguments[1];
                    const clone = box.cloneNode(true);
                    const label = (trigger.textContent || '').trim();
                    const walker = document.createTreeWalker(clone, NodeFilter.SHOW_TEXT);
                    let n, done = false;
                    while ((n = walker.nextNode())) {
                        if (!done && label && (n.textContent || '').trim() === label) {
                            n.textContent = ' ____ ';
                            done = true;
                        }
                    }
                    return (clone.textContent || '').trim();
                "#;

/// 段落匹配材料：标题 + 有序列表各段（依次编号 A、B…）。
/// 来源：UnipusAI_Helper.py:4743-4762。参数：[root]。返回 {text, letters}
pub const PARAGRAPH_MATERIAL_JS: &str = r#"
                var root = arguments[0];
                var scope = root.querySelector('.layout-material-container') || root;
                var out = [], letters = [];
                var title = scope.querySelector('.component-htmlview > p');
                if (title) out.push((title.innerText || title.textContent || '').trim());
                var ol = scope.querySelector('ol');
                if (ol) {
                    var lis = [].filter.call(ol.children, function (n) {
                        return n.tagName === 'LI';
                    });
                    for (var i = 0; i < lis.length; i++) {
                        var L = String.fromCharCode(65 + i);
                        letters.push(L);
                        out.push(L + '. ' + (lis[i].innerText || lis[i].textContent || '').trim());
                    }
                }
                if (!out.length) out.push((scope.innerText || scope.textContent || '').trim());
                return {text: out.join('\n'), letters: letters};
            "#;

/// 段落匹配：每个输入框前的陈述文本。
/// 来源：UnipusAI_Helper.py:4773-4781。参数：[root]
pub const PARAGRAPH_STATEMENTS_JS: &str = r#"
                var root = arguments[0];
                return [].map.call(
                    root.querySelectorAll('.question-common-abs-textmatch .input-wrapper'),
                    function (w) {
                        var p = w.querySelector('.component-htmlview');
                        return p ? (p.innerText || p.textContent || '').trim() : '';
                    });
            "#;

/// 匹配题：把容器文本按 .fe-scoop 切成 [{text, idx}]。
/// 来源：UnipusAI_Helper.py:4953-4974。参数：[root]
pub const CONTAINER_SEGMENTS_JS: &str = r#"
                const root = arguments[0];
                const out = [];
                let buf = '';
                const walk = (n) => {
                    for (const child of n.childNodes) {
                        if (child.nodeType === 3) { buf += child.textContent; continue; }
                        if (child.nodeType !== 1) continue;
                        if (child.tagName === 'INPUT') { continue; }
                        if (child.classList && child.classList.contains('fe-scoop')) {
                          const idx = child.getAttribute('data-scoop-index');
                          out.push({text: buf, idx: idx === null ? null : Number(idx)});
                          buf = '';
                          continue;
                        }
                        walk(child);
                    }
                };
                walk(root);
                out.push({text: buf, idx: null});
                return out;
            "#;

/// 匹配题/填空题：输入框前导文本、括号提示与后继文本。
/// 来源：UnipusAI_Helper.py:5012-5043。参数：[input]。返回 {leading, hint, trailing}
pub const LEADING_TEXT_JS: &str = r#"
                const input = arguments[0];
                const scoop = input.closest('.fe-scoop');
                if (!scoop) return {leading: '', hint: ''};
                let node = scoop.previousSibling, out = '';
                for (let guard = 0; guard < 12 && node; guard++) {
                  if (node.nodeType === 1 && node.querySelector && node.querySelector('.fe-scoop')) break;
                  out = (node.textContent || '') + out;
                  if (node.nodeType === 1 && /^(P|DIV|TD|LI|TR|TABLE|SECTION)$/.test(node.tagName)) break;
                  node = node.previousSibling;
                }
                const rawTail = out;
                out = out.replace(/\s+/g, ' ').trim();


                let hint = '';
                const m = rawTail.match(/([A-Za-z]{1,4})$/);
                if (m && !/\s$/.test(rawTail)) {
                  hint = m[1];
                  out = out.slice(0, out.length - hint.length).trim();
                }

                let next = scoop.nextSibling, after = '';
                for (let guard = 0; guard < 8 && next; guard++) {
                  if (next.nodeType === 1 && next.querySelector && next.querySelector('.fe-scoop')) break;
                  after += (next.textContent || '');
                  if (next.nodeType === 1 && /^(P|DIV|TD|LI|TR|TABLE|SECTION)$/.test(next.tagName)) break;
                  next = next.nextSibling;
                }
                after = after.replace(/\s+/g, ' ').trim();
                return {leading: out, hint: hint, trailing: after.slice(0, 90)};
            "#;

/// 匹配题：某节点的文本（克隆后移除 input 与 .fe-scoop）。
/// 来源：UnipusAI_Helper.py:5094-5100。参数：[node]
pub const NODE_TEXT_WITHOUT_INPUT_JS: &str = r#"
                const node = arguments[0];
                const clone = node.cloneNode(true);
                for (const el of clone.querySelectorAll('input, .fe-scoop')) { el.remove(); }

                return (clone.textContent || '').replace(/\s+/g, ' ').trim();
            "#;

/// 元素真实可见性：自身 display 非 none（父链最多 3 代也检查）。
/// 来源：UnipusAI_Helper.py:2090
pub const COMPUTED_DISPLAY_JS: &str = "return window.getComputedStyle(arguments[0]).display";

/// 元素几何可见性：有客户端矩形且宽或高大于 0。
/// 来源：UnipusAI_Helper.py:623-627
pub const ELEMENT_VISIBLE_JS: &str = r#"const el = arguments[0];if (!el || !el.getClientRects) return true;if (!el.getClientRects().length) return false;const r = el.getBoundingClientRect();return (r.width > 0 || r.height > 0);"#;

/// 录音题限时：收集倒计时文本。
/// 来源：UnipusAI_Helper.py:2855-2861。参数：[root]
pub const RECORDING_TIMER_JS: &str = r#"
                const root = arguments[0];
                if (!root) return '';
                return [...root.querySelectorAll('.count-down-time, [class*="i-record-count-down_title-wrapper"]')]
                    .map(el => (el.innerText || el.textContent || '').trim())
                    .filter(Boolean).join('\n');
            "#;

/// W3C WebDriver 协议里元素引用的键：{"element-6066-11e4-a52e-4f735466cecf": "<id>"}。
///
/// Python 版把 WebElement 列表直接传给 execute_script（Selenium 负责序列化）；
/// Rust 的 ScriptArg 只能携带单个元素，列表参数统一编码为该格式的 JSON 数组，
/// 由 CdpDriver 在注入前还原为 DOM 节点（FakeDriver 下测试直接按 id 断言）。
pub const ELEMENT_REF_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";

/// 把元素列表编码为脚本参数（W3C 元素引用数组）。
pub fn element_list_arg(elements: &[unipus_browser::ElementId]) -> ScriptArg {
    ScriptArg::Json(serde_json::Value::Array(
        elements
            .iter()
            .map(|element| serde_json::json!({ ELEMENT_REF_KEY: element.0.to_string() }))
            .collect(),
    ))
}

/// 把脚本参数解码回元素列表；非该编码格式返回空。
#[cfg(test)]
fn element_list_from_arg(arg: &ScriptArg) -> Option<Vec<unipus_browser::ElementId>> {
    match arg {
        ScriptArg::Json(serde_json::Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(|item| {
                    item.get(ELEMENT_REF_KEY)
                        .and_then(serde_json::Value::as_str)
                        .and_then(|id| id.parse::<u64>().ok())
                        .map(unipus_browser::ElementId)
                })
                .collect(),
        ),
        _ => None,
    }
}

/// 把 DROPDOWN_TRIGGER_JS 的两个 %s 占位填成 JSON 字面量（Python 用 json.dumps(…, ensure_ascii=False)）。
pub fn fill_dropdown_trigger_js(selector: &str, label: &str) -> String {
    let sel = serde_json::to_string(selector).unwrap_or_else(|_| "null".to_owned());
    let lab = serde_json::to_string(label).unwrap_or_else(|_| "null".to_owned());
    unipus_browser::scripts::DROPDOWN_TRIGGER_JS
        .replacen("%s", &sel, 1)
        .replacen("%s", &lab, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_list_arguments_round_trip() {
        let elements = [unipus_browser::ElementId(7), unipus_browser::ElementId(42)];
        let encoded = element_list_arg(&elements);
        assert_eq!(element_list_from_arg(&encoded), Some(elements.to_vec()));
    }

    #[test]
    fn dropdown_trigger_js_placeholders_are_filled_in_order() {
        let js = fill_dropdown_trigger_js(".a, .b", "点击选择");
        assert!(js.contains("const SEL = \".a, .b\";"), "{js}");
        assert!(js.contains("const LABEL = \"点击选择\";"), "{js}");
        assert!(!js.contains("%s"));
    }

    #[test]
    fn inline_scripts_keep_single_backslashes() {
        // Python 非原始字符串中的 '\\s' / '\\n' 在 JS 里是单反斜杠：raw string 直接写。
        assert!(PAGE_MATERIAL_JS.contains(r"replace(/\s+/g, ' ')"));
        assert!(RECORD_PAGE_DIRECTIONS_JS.contains(r".join('\n')"));
        assert!(LEADING_TEXT_JS.contains(r"/([A-Za-z]{1,4})$/"));
    }
}
