# UnipusAI-Helper Rust 重写 —— 子代理通用简报

> 所有实现子代理开工前必读。项目根：`C:\Users\Jason\Downloads\UnipusAI-Helper-GUI-NEXT`，Rust 代码在 `rust/`（Cargo workspace，7 个 crate）。回复、注释、文档一律用中文。

## 1. 目标与原则

用户要求：**“将整个项目重写为 rust 优化代码，减少屎山”**。我们在把 19134 行的单文件 `UnipusAI_Helper.py` + `unipus_helper/` 拆成清晰的 crate：

| crate | 职责 |
| --- | --- |
| unipus-core | 配置、题目模型、文本/口语/词汇工具、答案解密 |
| unipus-llm | OpenAI 客户端、API 连通性检测、官方答案接口、控分、更新检查 |
| unipus-prompt | 提示词构造 |
| unipus-browser | Driver 抽象、CDP 直连实现、浏览器启动、注入 JS 常量 |
| unipus-strategies | 页面解析（parser）、答案填写（executor）、提交（publish）、内容处理器（handlers） |
| unipus-bot | 课程目录 / 评分 / 求解状态机 / TTS / 登录与弹窗监控 |
| unipus-cli | 命令行入口 |

硬性原则：
1. **行为与 Python 版本一致**：提示词、JS、错误文案、选择器、阈值、正则一律逐字复刻；需要偏离时在注释里写明原因。
2. **减少屎山**：小函数、明确类型、无 `unwrap()` 于运行期路径（用 `?` + 错误枚举）、不复制粘贴大段逻辑、公共逻辑下沉到 core / strategies::webdriver::Helper。
3. **不要修改分配给你的文件之外的文件**。若必须（例如需要新依赖、需要改 lib.rs 导出），在最终汇报里明确提出，由主代理处理。
4. **先读规格再写代码**：规格文档在 `rust/docs/analysis/`，按章节对照 Python 源码行号。

## 2. 工具链（Windows，已安装）

- 工具链：`stable-x86_64-pc-windows-msvc`，rustc 1.101.0。每次 pwsh 命令开头设置 `$env:RUSTUP_TOOLCHAIN='stable-x86_64-pc-windows-msvc'`。
- cargo 命令**必须** `sandbox_permissions: "danger-full-access"`（沙箱内 Schannel 报 `SEC_E_NO_CREDENTIALS`，且 target 目录在 C 盘）。
- 不要用 `2>&1 | Select-Object` 捕获 cargo 输出（会吞掉），用 `cmd /c "cargo … > xxx.log 2>&1"` 写文件后，**用 Node `fs.readFileSync(path, "utf8")` 读日志**（pwsh Get-Content 会按 GBK 解码，中文乱码）。
- 依赖已预取（`--offline` 可用），crates 镜像为 mirrors.ustc.edu.cn。若报缺依赖，先用 `cargo fetch`（同样需要 danger-full-access）。
- 长命令用 `run_in_background: true`，再用 `job_output` 收集。
- 工作目录：`C:\Users\Jason\Downloads\UnipusAI-Helper-GUI-NEXT\rust`。

## 3. 写文件时的转义陷阱（已踩过坑）

`write` 工具写入含 `\n`、`\\"` 等转义的 Rust 源码时**偶发丢失反斜杠**，导致字符串跨行吞并、在很远的行才报词法错误。规矩：
- 写完每个 .rs 文件后，用 Node 读回并抽查：`JSON.stringify` 相关行，确认 `\n` 仍是两个字符、引号成对；
- 优先用 **raw string** `r#"…"#` 写正则与 JS/模板文本；
- 编译报 `unknown start of token` / `unterminated string` 时，先怀疑转义，而不是语法。

## 4. 关键接口（已定稿，直接使用）

- 浏览器抽象：`rust/crates/unipus-browser/src/driver.rs` 的 `trait Driver`（同步；`execute_script(&str, &[ScriptArg]) -> Result<ScriptValue>`、`execute_async_script`、`find_element(s)`、`find_element_in/find_elements_in/find_ancestor`、`click/send_keys/attribute/property/is_displayed/rect/parent`、`switch_to_frame(Frame)`、`cdp`、alert、cookie、超时设置、`quit`）；`ElementId(pub u64)`；`ScriptValue::{Null,Json,Element,List}`；`error.rs` 的 `DriverError` + `FailureKind`；测试用 `fake.rs` 的 `FakeDriver`（内存实现，支持脚本处理器、元素树、窗口、alert、cookie）。
- 注入 JS 常量：`unipus_browser::scripts::*_JS`（与 Python 同名，逐字节一致，**不要**再手抄 JS）。
- 页面操作辅助：`rust/crates/unipus-strategies/src/webdriver.rs` 的 `Helper`（`safe_find_element`、`safe_click`、`set_value_via_js`、`clear_input_verified`、`simulate_typing`、`ensure_focused`、`human_like_delay`…）与选择器常量 `selectors::*`；`stop.rs` 的 `StopToken`；`tts.rs` 的 `trait SpeechSynthesizer`。
- 题目模型：`unipus_core::model::{Question, QuestionType(23 种), QuestionOption, BankedBlank, RecordItem, LinkItem, ElementId}`；`Question` 有 `is_interactive/needs_speech_script/is_self_submitting_record/is_phrase_mode/answer_count`。
- 配置：`unipus_core::config::Config`（字段见 `config.rs`）。
- 控分 / 解析：`unipus_llm::accuracy::{AccuracyController, parse_choice_letters, parse_banked_values, …}`。
- LLM：`unipus_llm::OpenAICompatibleClient`（`ask(&str) -> Option<String>`，async）。
- 官方答案：`unipus_llm::OfficialAnswerProvider`。

## 5. 代码规范

- 错误：每个 crate 自己的 `thiserror` 枚举，`Result<T>` 别名；对外文案逐字沿用 Python。
- 异步只出现在 unipus-llm（HTTP）；浏览器层与 strategies 全部同步（CDP 走同步 WebSocket）。
- 日志用 `tracing`（`debug!/info!/warn!`），不 `println!`。
- 正则：能用 `regex` 就用 `regex`；需要 lookahead/lookbehind 时用 `fancy_regex`（已在工作区依赖）。
- 每个模块写单测（纯函数为主；涉及 Driver 的用 `FakeDriver`）。
- 完成标准：`cargo test -p <crate>` 全绿；汇报时列出公开 API、测试数量、与 Python 的已知差异、需要主代理处理的事项。
