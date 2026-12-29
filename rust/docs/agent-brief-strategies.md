# unipus-strategies 子代理工作简报

你在把 Python 项目 UnipusAI_Helper.py（19134 行）重写为 Rust。工作区：`C:\Users\Jason\Downloads\UnipusAI-Helper-GUI-NEXT`。规格文档在 `rust/docs/analysis/`，是按 Python 源码行号逐段整理的，正则与 JS 均为源码逐字摘录。**行为等价优先于"写得更优雅"**：选择器、正则、打印文案、重试次数、睡眠时长都要与规格一致；Rust 侧的改进只体现在模块边界、错误类型与可测试性上。

## 只准改分配给你的文件
- 不得修改 `rust/Cargo.toml`、`rust/crates/unipus-strategies/{Cargo.toml,src/lib.rs}`、`src/{webdriver,tts,stop}.rs` 以及其它 crate 的任何文件。
- 需要新依赖、需要改 lib.rs、需要改其它模块的接口时，**停手并给 lead 发消息**（`send_message`，agent 名 `lead`），说明需要什么、为什么。
- 新增的 rust 源文件必须在分配给你的模块目录下，由你在自己的 `mod.rs` 里用 `pub mod x;` 登记。

## 工具链
- 工具链不是默认的：每条 cargo 命令前都要 `$env:RUSTUP_TOOLCHAIN='stable-x86_64-pc-windows-msvc'`。
- cargo 命令需要 `sandbox_permissions="danger-full-access"`（沙箱内 Schannel 无法取凭据，下载依赖会失败）。
- 长命令用 `run_in_background`；**不要用 pwsh 管道 `2>&1 | Select-Object` 捕获 cargo 输出**（会吞输出）。用 `cmd /c "cargo check -p unipus-strategies > check.log 2>&1"`，日志写到 `rust/` 下，再用 Node `fs.readFileSync(path,'utf8')` 读（pwsh Get-Content 会按 GBK 解码导致中文乱码）。
- 其它子代理同时在写同 crate 的其它模块，所以整 crate 的 `cargo check` 可能因别人的半成品报错：只看你负责文件的诊断，忽略其它模块的错误；等所有人完成后由 lead 统一编译。
- 编译时若报其它模块的错误导致无法产出测试二进制，可以把你的文件 + 必要依赖用 `#[path]` 挂到 `rust/target/` 下的临时壳 crate 里单独测（用完删掉）。

## 转义陷阱（务必遵守）
用 write 工具写 Rust 源码时，字符串字面量里的反斜杠转义容易被写丢（`"~\""` 丢成 `"~\\"`）。为避免：
- 含引号/反斜杠/大括号的 JS 和正则一律用**原始字符串** `r#"…"#` / `r##"…"##`，不要用转义字符串。
- 写完后用 Node 读回文件并检查关键行（`JSON.stringify` 或逐码点），不要只相信 read 工具的显示。
- 正则里有 `\d`、`\s` 等，在原始字符串里直接写 `\d`。

## 依赖 crate 的 API
### unipus-core（已定稿，不得改；写代码前先读 `rust/crates/unipus-core/src/model.rs`）
- **两套句柄**：`unipus_core::model::ElementId(pub u64)`（Question 里存的）与 `unipus_browser::ElementId(pub u64)`（Driver 用的）是同一个 u64，已提供 `From` 互转：存进 Question 用 `el.into()`，交回驱动用 `q.element.unwrap().into()`。
- `enum QuestionType`（23 个，与 Python 同名，`name()` 返回 "SINGLE_CHOICE" 等）：SingleChoice, MultipleChoice, FillIn, Text, Sorting, VocabularyFlashcard, BankedCloze, VocabularyTest, Video, Audio, DiscussionBoard, SelfCheck, MyVoiceText, DropdownSelect, ListeningFillIn, ListeningChoice, VideoChoice, TrueFalse, Matching, Record, OralAloud, LinkMatch, ParagraphMatch。方法：`name()/to_str()/parse(&Value)`、`Question::is_interactive()/needs_speech_script()/is_self_submitting_record()/is_phrase_mode()/answer_count()`。
- `struct QuestionOption { letter: String, text: String, element: Option<ElementId>, is_selected: bool, extra }`
- `struct BankedBlank { context: String, right_context: String, hint: String, options: Vec<String>, input: Option<ElementId>, element: Option<ElementId>, extra }`
- `struct RecordItem { index: usize, url: String, name: String, duration: Option<f64>, lines: Vec<String>, text: String, prompt: String, timed_start: bool, vocab: bool, role_play: bool, vocab_index: Option<usize>, vocab_total: Option<usize>, group_type: String, element: Option<ElementId> }`（Python 里 record_items 是自由 dict，Rust 固化为结构体；确需携带额外键时放进 Question.extra）
- `struct LinkItem { text: String, element: Option<ElementId>, extra }`
- `struct Question { number: usize, text: String, q_type: QuestionType, element: Option<ElementId>, options, inputs: Vec<ElementId>, banked_options: Vec<String>, banked_blanks: Vec<BankedBlank>, directions: String, group: Option<ElementId>, needs_upload: bool, blank_count: usize, record_items: Vec<RecordItem>, link_items: Vec<LinkItem>, is_evaluation: bool, question_id: String, group_key: String, speaking_intent: Option<SpeakingIntent>, recording_limit_seconds: Option<f64>, extra: BTreeMap<String, Value> }`；`Question::new(number, text, q_type, element)` 构造。
- `unipus_core::text`：`normalize_vocab_key`、`split_sentences`、`best_sentence_positions`、`json_to_plain_string`、`extract_cjk_hints` 等。
- `unipus_core::speaking`：`infer_speaking_intent`、`parse_recording_limit_seconds`、`speaking_script_target_seconds`、`parse_speaking_decision`、`SpeakingDecision`、`EXPRESSION_BANK_HINTS`、`is_expression_bank_question`。
- `unipus_core::vocab::VocabularyStore`、`unipus_core::config::Config`、`unipus_core::error::{Error, Result}`。

### unipus-browser（`rust/crates/unipus-browser/src/driver.rs`，已定稿，不得改）
- `ElementId(pub u64)`，`ElementId::NONE = 0`。
- `trait Driver: Send + Sync`（同步；找不到返回 `Ok(None)`）：
  - 导航：`get(&self,url)/back/refresh/current_url/title/page_source/screenshot_png`
  - 脚本：`execute_script(&self, script:&str, args:&[ScriptArg]) -> DriverResult<ScriptValue>`；`execute_async_script(&self, script, args, timeout:Duration)`；`cdp(method:&str, params:Value)`。
  - 查找：`find_element(css)->Result<Option<ElementId>>`、`find_elements(css)->Result<Vec<ElementId>>`、`find_element_in(scope,css)`、`find_elements_in(scope,css)`（容器子树内）、`find_ancestor(element,css)->Result<Option<ElementId>>`（最近匹配祖先）。
  - 元素：`click/send_keys(el,&str)/clear/attribute(el,name)->Result<Option<String>>/property(el,name)->Result<Option<Value>>/is_displayed/is_selected/is_enabled/tag_name/text/rect/parent`。
  - frame/窗口：`switch_to_frame(Frame)/switch_to_default_content/window_handles/switch_to_window(&str)/current_window_handle/close_window`；`Frame{Default,Parent,Index(usize),Name(String),Element(ElementId)}`。
  - 对话框：`alert_text/accept_alert/dismiss_alert`；Cookie：`cookie_value(name)`；超时：`set_page_load_timeout/set_script_timeout`；`quit()`。
- `enum ScriptArg { Json(Value), Element(ElementId) }`，`From<ElementId>/From<Value>/From<&str>`。
- `enum ScriptValue { Null, Json(Value), Element(ElementId), List(Vec<ScriptValue>) }`：`into_json()`（元素→null）、`into_element()`、`into_element_list()`、`truthy()`、`as_str/as_f64/as_i64`。
- `unipus_browser::error::{DriverError, FailureKind, DriverResult}`：`DriverError::{Disconnected, Script(String), Timeout(Duration), NotFound(String), Stale, NoAlert, Cdp{method,message}, Process(String), Io(..), Json(..), Other(String)}`；`is_window_closed()/is_timeout()/kind()`；`classify_message(&str)->FailureKind`。`DriverError::Stale` 对应 StaleElementReferenceException，规格要求"Stale 上抛"的地方原样返回 `Err(DriverError::Stale)`。
- 测试用 `unipus_browser::FakeDriver`：`new()`、`add_element(css, FakeElement::new(tag,text).attr(k,v))`、`add_child(parent, css, el)`（建 DOM 树）、`on_script(|script, args| -> DriverResult<ScriptValue>)`（按脚本内容分派）、`on_async_script`、`set_url`、`open_alert`、`set_cookie`、`call_log()`；`FakeElement{tag,text,attributes,properties,displayed,selected,enabled,rect,typed,parent}` 全 pub。`FakeDriver` 的 `elements`/`selectors`/`tags` 是 `Mutex<…>`，测试里可以 lock 修改。看 `src/fake.rs` 的测试学用法。

### unipus-strategies 内已就位的工具（不得改）
- `crate::webdriver::{Helper, selectors::*, LONG_TEXT_JS_THRESHOLD, require, arg}`：`Helper::with_sleep(driver, &|d: Duration| {})`；`safe_find_element(&[css], Option<parent>)->DriverResult<Option<ElementId>>`、`safe_find_elements(&[css], Option<parent>)->Vec<ElementId>`（只取可见）、`safe_click(el, retries)->bool`、`simulate_typing(el, text)`、`ensure_focused(el, retries)->bool`、`clear_input_verified(el)->bool`、`set_value_via_js(el, value, dispatch_blur)`、`human_like_delay(base)`、`is_element_focused(el)`。
- `crate::stop::StopToken`：`new()/cancel()/is_cancelled()/wait(Duration)->bool`。
- `crate::tts::{SpeechSynthesizer, NoSpeech}`：`enabled()`、`synthesize(text, max_seconds)->Result<(String, Vec<u8>), String>`、`last_error()`。

### unipus-llm（`unipus_llm`）
- `unipus_llm::{AccuracyController, effective_score_threshold, OfficialAnswerProvider, parse_player_url, OpenAICompatibleClient, UpdateInfo, check_for_update}`（accuracy/client 正由其它子代理编写，签名以 `rust/crates/unipus-llm/src/lib.rs` 重导出为准；如果你不需要控分就不要依赖）。

## 代码规范
- 日志：规格里的 `print("     找到 N 个题目容器")` 改为 `tracing::info!("找到 {} 个题目容器", n)`（去掉前导空白；文案保留）。`logger.error` → `tracing::error!`。
- Python 的 `try/except Exception: pass` 对应 `let _ = …;` 或 `if let Err(e) = … { tracing::debug!(…) }`，不要用 `unwrap`。
- 所有公开项写中文 doc 注释；私有函数只在逻辑不显然时注释。
- 每个模块至少写覆盖主要分支的单元测试（用 FakeDriver 与 no-op sleep），测试名沿用 Python 测试名语义。
- Python 的动态属性（`getattr(self,'x',default)`）改为带默认值的显式字段。
- 不要把 19134 行的"大类"照搬成一个 3000 行的 Rust 文件：按规格章节拆文件。

## 已知的坑
- Python `re` 的 lookaround（`(?<=…)`、`(?!…)`）在 `regex` crate 不支持，用 `fancy_regex`（workspace 已有）或改写。
- Python 正则默认 `re.DOTALL` 关闭；`.` 不匹配换行，Rust `regex` 默认一致。
- Python 的 `str.strip()` 去所有 Unicode 空白，Rust `trim()` 一致。
- 涉及 `time.sleep` 的固定等待统一用 `Helper.sleep`（`std::thread::sleep` 可直接用，但测试时请通过 Helper 的注入避免真实睡眠；纯函数逻辑不要混入 sleep）。
