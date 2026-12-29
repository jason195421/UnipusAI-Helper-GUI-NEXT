# AISolver / UCampusBot / PopupWatcher 与 unipus_helper 辅助模块实现规格 + 测试验收清单

> 来源：C:\Users\Jason\Downloads\UnipusAI-Helper-GUI-NEXT（只读分析）。行号均指 Python 源文件行号，格式 文件:行号。
> 目标：Rust 实现者仅凭本文即可写出行为等价代码。所有魔法数字、正则、字符串均为原文。

## 0. 文件与范围总览

| 单元 | 位置 | 行数 | 职责 |
|---|---|---|---|
| AISolver | UnipusAI_Helper.py:11973-18451 | ~6479 | 任务调度主类：课程目录定位 → 任务页打开 → 题目解析/AI 作答/提交 → 平台进度核对 |
| UCampusBot | UnipusAI_Helper.py:18452-18974 | ~523 | 进程级编排：配置加载、环境检查、浏览器启动/重启、登录、后台线程 |
| PopupWatcher | UnipusAI_Helper.py:18975-19062 | ~88 | 后台线程，每 1.5s 关闭已知弹窗 |
| __main__ | UnipusAI_Helper.py:19064-19129 | 66 | CLI 入口：ffmpeg 注入 PATH、首启设置页、UCampusBot 启动与退出清理 |

依赖的进程级常量/函数（UnipusAI_Helper.py 顶层）：

- DEFAULT_LOGIN_URL = "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome" (UnipusAI_Helper.py:244)
- UCLOUD_HOME_URL = "https://ucloud.unipus.cn/home" (UnipusAI_Helper.py:245)
- gui_log_queue = queue.Queue() (UnipusAI_Helper.py:240)：GUI 线程日志队列，所有后台线程通过 put 推送字符串。
- logger = logging.getLogger('UCampusBot') (UnipusAI_Helper.py:247)；GUI_MODE = False (UnipusAI_Helper.py:49)。
- 从 unipus_helper 导入（UnipusAI_Helper.py:227-238）：AccuracyController, _normalize_tf(as _normalize_tf_answer), effective_score_threshold, parse_target_accuracy；DEFAULT_BROWSER, get_spec, normalize_browser；describe_directory_page_state, select_course_unit；normalize_skip_record_mode, should_skip_publish_group_fast, should_skip_record_question；READ_GRADING_JS, build_leaf_index, leaf_detail_rows, leaf_excluded_text, leaf_pending_text, row_status_text, summarize_automatable_completion, summarize_leaf_completion, task_key；keyword_positions。

## 1. AISolver 状态字段（__init__，UnipusAI_Helper.py:11982-12032）

构造签名：`__init__(self, driver, config: Config)`。

| 字段 | 类型 | 初始值 / 构造方式 | 行 |
|---|---|---|---|
| driver | WebDriver | 传入 | 11983 |
| config | Config | 传入 | 11984 |
| stop_requested | threading.Event | 新建（与 parser/executor 共享同一 Event） | 11985 |
| ai_client | OpenAICompatibleClient | OpenAICompatibleClient(config) | 11986 |
| parser | QuestionParser | QuestionParser(driver, stop_requested=stop_requested) | 11987 |
| vocab_store | VocabularyStore | VocabularyStore() | 11988 |
| tts_engine | TTSEngine | TTSEngine(getattr(config,'tts_engine','auto') or 'auto', getattr(config,'tts_voice','') or '', getattr(config,'tts_proxy','') or '') | 11989-11993 |
| prompt_builder | PromptBuilder | PromptBuilder(ai_client, vocab_store=vocab_store) | 11994 |
| executor | AnswerExecutor | AnswerExecutor(driver, tts=tts_engine, stop_requested=stop_requested) | 11995-11996 |
| publish_parser | PublishQuestionParser | PublishQuestionParser(driver) | 11997 |
| publish_executor | PublishAnswerExecutor | PublishAnswerExecutor(driver, tts=tts_engine, stop_requested=stop_requested) | 11998-11999 |
| executor.record_score_threshold | int | getattr(config,'record_score_threshold',70)（两个 executor 均设置） | 12000-12001 |
| executor.speech_review_callback | callable | self._review_speaking_for_record（两个 executor） | 12002-12003 |
| video_handler | VideoHandler | VideoHandler(driver, config, stop_requested) | 12004 |
| content_handlers | List[ContentHandler] | [AudioHandler(driver, stop), video_handler, FlashcardHandler(driver, stop), SelfCheckHandler(driver, stop), DiscussionBoardHandler(driver, ai_client, stop)] | 12005-12011 |
| processed_hashes | set | 空；元素为 content_hash 字符串 | 12012 |
| _processed_video_tabs | set | 空 | 12013 |
| _video_transcripts | Dict[str,str] | 空 | 12014 |
| _skipped_video_tabs | set | 空 | 12015 |
| _processed_audio_tabs | set | 空 | 12016 |
| _processed_audio_context | list | self.ai_client.material_messages（引用） | 12017 |
| _publish_processed_groups | set | 空 | 12018 |
| _publish_scope | Optional[PublishTaskScope] | None | 12019 |
| _publish_scope_url | str | '' | 12020 |
| _publish_played_media_keys | set | 空（按锚点去重的已播音视频） | 12022 |
| _publish_media_failed | bool | False | 12023 |
| _retry_hint | str | ''（平台答案解析，低分重做时拼进 prompt） | 12024 |
| _last_question_types | set | 空（当前任务出现过的 QuestionType） | 12025 |
| _last_tab_outcome | str | ''（见 §1.2 取值） | 12026 |
| _last_tab_upload_notes | List[str] | [] | 12027 |
| accuracy_controller | AccuracyController | AccuracyController(getattr(config,'target_accuracy_min',100.0), getattr(config,'target_accuracy_max',100.0)) | 12028-12031 |
| answer_api | None | None（官方答案接口，惰性创建） | 12032 |

类常量：ANCHOR_MISSING_REASONS = ('找不到当前任务正文锚点',) (11978-11980)，语义：仅此原因才适合换标签页重开。

运行期动态属性（在 _process_selected_tab 中重置，12951-12954）：_last_question_types=set(), _inline_learning_tried=False, _reading_ctx_tried=False, _pending_reading_context=None；_current_task_section = str(tab.section or tab.l2_title or '') (12946)。

### 1.1 派生取值

- _skip_record_mode() (12034-12039)：normalize_skip_record_mode(getattr(config,'skip_record_mode','off'))；ValueError → 'off'。
- _accuracy_controller() (12041-12054)：若 accuracy_controller 为 None 则按 config 重建：有 target_accuracy_min → AccuracyController(min,max)；否则有 target_accuracy → AccuracyController.from_config_value(getattr(config,'target_accuracy',100))；否则 AccuracyController(100.0,100.0)。
- _ai_available() (12056-12067)：ai_client 有 enabled 属性 → bool(enabled)；否则 config 为 None → True；否则 api_key/base_url/model 三者 strip 后均非空。
- _score_is_abnormal(score) (12727-12738)：threshold = effective_score_threshold(config.score_threshold, controller.target_range, is_record_or_subjective=bool(_last_question_types & {RECORD,ORAL_ALOUD,MY_VOICE_TEXT}), record_score_threshold=config.record_score_threshold)；返回 score < threshold。
- _read_task_score() (12754-12761)：execute_script(PAGE_SCORE_JS)；值为 int/float 且 0<=v<=100 → round(float(v),1)；否则 None。
- PAGE_SCORE_JS (11592-11627) 关键正则：
  - 正文拼接：TreeWalker 收集可见文本（忽略 nav, header, script, style, [class*="slider-menu"], [class*="pc-menu"], [class*="break-crumb"], [class*="breadcrumb"], [class*="pc-header"]）。
  - summary = body.match(/(?:最终得分|本次得分|得分|成绩|分数|总分)\s*[:：]?\s*(\d{1,3}(?:\.\d+)?)(?:\s*分)?(?![\u4e00-\u9fffA-Za-z0-9.])/) || body.match(/(?<![\d.])(\d{1,3}(?:\.\d+)?)\s*分(?![\u4e00-\u9fffA-Za-z0-9])/)；命中 → parseFloat。
  - 否则遍历可见 .score_layout 元素，取首个 /(\d{1,3}(?:\.\d+)?)/；1 个 → 该值；多个 → Math.round(平均*10)/10；无 → null。
- _read_answer_analysis() (12740-12752)：JS 选择器 '[class*="analysis"], [class*="answer-detail"], [class*="correct-answer"], .answer-content' 可见节点文本 join('\n')，match(/(正确答案|参考答案|答案解析)[\s\S]{0,1500}/) 取 match[0].slice(0,1500)。

### 1.2 _last_tab_outcome 取值表

| 值 | 写入位置 | 含义 |
|---|---|---|
| '' | 14348, 12959 | 每任务/每 tab 内容处理开始时重置 |
| 'skipped_no_ai' | 14445, 14537, 14602, 14969 | 需 AI 但未配置 AI |
| 'skipped_record' | 14805, 14972 | 跟读/录音题按配置跳过 |
| 'skipped' | 14814 | 页面无需作答（有非作答容器） |
| 'error' | 14791, 14800, 14817 | 提交失败/无提交按钮/无内容 |
| 'done' | 14824 | 本地处理完成 |
| 'rate_limited' | 18353, 18369, 14894 | 平台提交限流 |
| 'needs_upload' | 14909 | 需手动上传附件 |

_tab_failure_status() (12069-12087) 映射：'rate_limited'→'rate_limited'；'needs_upload'→'needs_upload'；'skipped_record'→'skipped_record'；'skipped_no_ai'→'skipped_no_ai'；'skipped'→'skipped_no_answer'；否则若 parser.non_answer_containers>0 且 not parser.incomplete 且 not _page_needs_answer() → 置 'skipped' 并返回 'skipped_no_answer'；否则 'error'。

## 2. 停止 / 致命错误判定

- request_stop() (12089-12090)：stop_requested.set()。clear_stop() (12092-12093)：clear()。_should_stop() (12095-12096)：is_set()。
- 所有点位等待统一使用 `stop_requested.wait(秒)`（可被停止打断），不是 time.sleep。
- _is_fatal_driver_error(exc) (12098-12109)：InvalidSessionIdException → True；WebDriverException 且 str(exc).lower() 含任一：'invalid session id', 'no such window', 'target window already closed', 'disconnected', 'not connected to devtools', 'chrome not reachable', 'unable to connect', 'connection refused', 'session deleted'。
- _is_window_closed_error(exc) (12111-12120)：NoSuchWindowException → True；WebDriverException 且含任一：'no such window', 'target window already closed', 'web view not found'。
- _is_driver_timeout_error(exc) (12122-12127)：TimeoutException → msg 含 'receiving message from renderer' 或 'script timeout'；否则 type(exc).__name__ in ('ReadTimeoutError','TimeoutError') 或 msg 含 'read timed out'。
- _ensure_active_window() (12129-12150)：读 current_window_handle 与 current_url 成功 → True；异常且非窗口关闭类 → 原样 raise；否则遍历 window_handles（逆序）尝试 switch_to.window + 读 current_url + UCampusBot._apply_background_keepalive(driver)，成功打印 "  检测到当前标签页已关闭，已自动切换到存活标签页继续" 并返回 True；全部失败 → False。

## 3. 批量主循环 process_selected_tabs（UnipusAI_Helper.py:12152-12442）

签名：`process_selected_tabs(self, selected_tabs: List[Dict], chapter_name: str = "", on_task_done: Optional[Callable[[Dict], None]] = None, on_task_skipped: Optional[Callable[[Dict], None]] = None, on_task_unconfirmed: Optional[Callable[[Dict], None]] = None, on_task_open: Optional[Callable[[Dict, int, int], Optional[bool]]] = None, study_submit: bool = False) -> None`。

返回：None；结果全部写入每个 tab dict（见 §3.3）。

### 3.1 有序步骤

1. 【入参归一】chapter_name 为空 → "selected_chapter" (12158-12159)。打印 "\n" + "="*60、f"开始处理 {len(selected_tabs)} 个选中任务"、"="*60 (12161-12163)。
2. 【每批重置】ai_client.start_new_chapter(chapter_name)；processed_hashes.clear()；_publish_processed_groups = set()；_accuracy_controller().reset() (12165-12168)。
3. 【课程目录 URL】course_home_url = selected_tabs[0]['_directory_url']，为空则 _ensure_active_window() 成功后取 driver.current_url，异常 → '' (12170-12176)。
4. 【计数器】done_count=0；skipped_tasks/failed_tasks/pending_done/upload_tasks 四个列表；aborted=False；consecutive_driver_timeouts=0 (12178-12184)。
5. 【遍历】for task_idx, tab in enumerate(selected_tabs) (12186)：
   - 5a. 若 _should_stop() → 打印 "  已请求停止，批量处理提前结束"，break (12187-12189)。
   - 5b. task_label = tab.display or tab.l1_title ('')；打印 f"\n  [{task_idx+1}/{len}] {task_label}" (12191-12192)。
   - 5c. 调 _process_selected_tab(tab, task_idx, len, chapter_name, course_home_url, on_task_open=on_task_open) 得 status (12193-12196)。
   - 5d. 异常分类 (12197-12231)：
     - 窗口关闭类：尝试 _ensure_active_window()；成功 → 打印 "  当前任务执行中标签页关闭，已切换到存活标签页，保留勾选并继续后续任务: {err[:120]}"，logger.warning("任务执行中途断窗已自愈: ...")，status='error'；失败 → 打印 "  浏览器连接异常，已中断批量处理；剩余勾选保持原样（请点击「重启浏览器」后继续）: ..."，logger.error("浏览器连接中断: ...")，aborted=True，break。
     - 致命驱动错误：同上中断打印，aborted=True，break。
     - 驱动超时：consecutive_driver_timeouts += 1；≥2 → 打印 "  浏览器连续响应超时，已中断批量处理；剩余勾选保持原样（请检查页面或点击「重启浏览器」后继续）"，logger.error("浏览器连续响应超时中断: ...")，aborted=True，break；否则打印 "  该任务处理异常，已保留勾选，继续处理剩余任务: ..."，status='error'。
     - 其他异常：打印 "  该任务处理异常，已保留勾选，继续处理剩余任务: {err[:120]}"，logger.error("任务处理异常: ...")，status='error'。
   - 5e. 按 status 分支 (12233-12404)，见 §3.2。
   - 5f. 任务间间隔：stop_requested.wait(0.5) 为 True → break (12406-12407)。
6. 【批量结束核对】若 _last_tab_outcome == 'rate_limited' → done_count = len(pending_done)，打印 "  因平台提交限流，暂不回读目录进度，避免继续请求提交服务"；否则 done_count = _apply_leaf_completion(pending_done, course_home_url, on_task_unconfirmed, failed_tasks) (12409-12414)。随后 _release_transcriber() (12415)。
7. 【汇总打印】"="*60；停止 → "批量处理已停止"；aborted → "已中断批量处理；剩余勾选保持原样，可直接从这里继续"；否则 f"全部 {N} 个任务处理完毕（完成 {done_count} / 跳过 {len(skipped_tasks)} / 待上传 {len(upload_tasks)} / 未确认 {len(failed_tasks)}）" (12417-12425)。skipped_tasks 非空 → "  已跳过 {n} 项: {前8项；分隔}" + (' …' 若 >8) (12426-12428)。upload_tasks 非空 → "  需你手动上传：{n} 个任务（已取消本轮勾选，上传后可再勾选重跑）"，逐项 "    · {unit_label or unit_name or '当前单元'} / {l1_title or display} / {section or l2_title or '课程任务'}"，有 upload_notes 则 "      其他未完成原因：{；'.join}" (12429-12438)。failed_tasks 非空 → "  未确认完成 {n} 项（已保留勾选）: ..." (12439-12441)。

### 3.2 status 分支（12233-12404）

- 'done'：
  - consecutive_driver_timeouts=0；_retry_hint='' (12234-12235)。
  - non_graded_types = {VIDEO, AUDIO, VOCABULARY_FLASHCARD, DISCUSSION_BOARD, SELF_CHECK}；skip_score_check = tab.is_scored is False 或 (is_scored is not True 且 _last_question_types 非空 且 ⊆ non_graded_types) (12236-12247)。
  - score = None if skip_score_check else _read_task_score()；若未跳过且 score None 且 _last_question_types & {RECORD, ORAL_ALOUD, MY_VOICE_TEXT}：循环 15 次，每次 stop_requested.wait(2) 后重读 _read_task_score()，读到打印 f"  朗读评分已返回: {score:g}" 并 break (12248-12258)。
  - 低分重做循环 (12259-12299)：条件 `not study_submit and score is not None and _score_is_abnormal(score) and retries < 3`；每轮：retries+=1；hint=_read_answer_analysis()；_retry_hint=hint；打印 f"  本次得分 {score:g} 偏低，{'使用答案解析' if hint else '用 AI 重做'}（第 {retries}/3 次）"；logger.warning("分数异常重试 %s: %.1f -> %s", display, score, '答案解析'|'AI 重做')；processed_hashes.clear()；_publish_processed_groups.clear()；重新调 _process_selected_tab（同参数）。异常：window closed → 尝试恢复失败则 aborted=True；fatal → aborted=True；timeout → consecutive_driver_timeouts+=1；retry_status='error'。retry_status != 'done' → break；否则 consecutive_driver_timeouts=0，score=_read_task_score()。
  - 重做未完成 (12301-12316)：打印 f"  重做未完成（{retry_status}），保留任务状态，不标记完成"，logger.warning("分数异常重做未完成 %s: status=%s")；aborted → break；retry_status=='stopped' → break；'error' → _retry_hint=''，tab.status='error'，tab.status_text='重做失败'，tab.score_abnormal=True，failed_tasks.append(task_label)，打印 "  重做未完成，已保留勾选，继续处理剩余任务"。
  - 重做完成/无需重做 (12317-12337)：tab.status='done'；tab.status_text='已完成'；tab.session_score=score；score 非 None → tab.score=score，打印 f"  本次得分 {score:g}"；score 非 None 且仍异常 → tab.score_abnormal=True，logger.error("任务分数仍异常 %s: %.1f（已重试 %d 次）")，打印 "  分数仍异常，标记红色并跳到下一题"；否则 tab.score_abnormal=False。调用 on_task_done(tab)（异常打印 f"  完成回调异常: {err[:60]}"）。pending_done.append(tab)。
- 'skipped_no_answer'：tab.skip_reason='no_answer'；skipped_tasks.append；打印 "  已跳过无需作答页面并取消勾选，继续处理剩余任务"；on_task_skipped(tab) (12238-12246)。
- 'skipped_record'：tab.skip_reason='record'；打印 "  已跳过跟读/录音任务并取消本次勾选（保留未完成状态），继续处理剩余任务"；on_task_skipped (12347-12355)。
- 'skipped_no_ai'：tab.skip_reason='no_ai'；打印 "  未配置 AI 接口，已跳过需 AI 作答的任务并取消本次勾选（保留未完成状态），继续处理剩余任务"；on_task_skipped (12356-12364)。
- 'skipped'：skipped_tasks.append；打印 "  已跳过当前任务，继续处理剩余任务" (12365-12367)。
- 'study_only'：tab.status_text='学习时长已完成'；打印 "  学习时长完成，保留任务勾选并继续后续题目" (12368-12370)。
- 'needs_upload'：tab.status='needs_upload'；status_text='待上传'；skip_reason='upload'；notes=_last_tab_upload_notes 非空则 tab.upload_notes=notes；upload_tasks.append；打印 f"  待上传（助手无法完成，需你手动上传录音/文件）：{task_label}"，notes → "    其他未完成原因：{；'.join}"；on_task_skipped(tab) (12371-12387)。
- 'stopped'：break (12388-12389)。
- 'error'：failed_tasks.append；打印 "  该任务未确认完成，已保留勾选，继续处理剩余任务" (12390-12392)。
- 'rate_limited'：_last_tab_outcome='rate_limited'；tab.status='todo'；tab.status_text='提交限流，待继续'；tab.skip_reason='rate_limited'；failed_tasks.append；aborted=True；rate_code = publish_executor.last_rate_limit_code 或 _submit_rate_limit_code(driver)；打印 f"  平台触发提交限流{（code）}，已暂停批量处理；当前及后续勾选保持原样"；break (12393-12404)。

所有回调调用均 try/except，异常仅打印 f"  {完成|跳过|未确认}回调异常: {err[:60]}"。

### 3.3 tab dict 字段契约（由调度器写入）

status: 'done' | 'error' | 'needs_upload' | 'unknown' | 'todo'；status_text: '已完成' | '重做失败' | '待上传' | '待确认' | '提交限流，待继续' | '学习时长已完成'；session_score: float|None；score: float（仅在 done 且读到分数时）；score_abnormal: bool（done 时总是写入）；skip_reason: 'no_answer' | 'record' | 'no_ai' | 'upload' | 'rate_limited' | 'unverified'；unverified_reason: 'platform' | 'stopped' | 'error'（核对时先 pop 再按需写入）；upload_notes: List[str]；_leaf_summary: 见 §4.2。

读取字段：display, l1_title, l2_title, section, _directory_url, _element, _unit_idx, _unit_id, _section_title, _name_occurrence, is_scored, _leaf_nodes, unit_label, unit_name。

### 3.4 停止与续跑状态保真规则

- 停止是协作式的：没有任何 kill；所有循环在每一步检查 _should_stop() 或使用 stop_requested.wait()。正在处理的任务返回 'stopped' → 批量 break，当前任务不改 status。
- 用户勾选即"续跑清单"：未完成的 tab（status 未置 'done'/'needs_upload'，skip_reason 未置）保持原勾选，用户再次点击开始即可从目录重新进入；没有持久化断点文件，processed_hashes 仅在内存中且每批清空 (12166)。
- 批量结束核对阶段若已停止 → pending_done 全部降级为 status='unknown' / status_text='待确认' / skip_reason='unverified' / unverified_reason='stopped'，并调用 on_task_unconfirmed (12449-12452, 12662-12666)。
- 限流中断：当前及后续任务保持原勾选，当前 tab 标记 status='todo' / '提交限流，待继续' / skip_reason='rate_limited'，且不再回读目录进度 (12409-12412)。
- 致命/断窗/连续超时中断：剩余勾选不动，汇总提示"可直接从这里继续"。
- 低分重做：重做前清空 processed_hashes 与 _publish_processed_groups，使同一 content_hash 可再次处理；重做失败 tab.status='error'，status_text='重做失败'，score_abnormal=True。

## 4. 批量结束后的平台进度核对（UnipusAI_Helper.py:12444-12725）

设计意图（12446 docstring）：本地处理完成不等于平台记为完成；按平台行状态/叶子进度核对，避免"只浏览正文"被记为完成。

### 4.1 _apply_leaf_completion(pending_done, course_home_url, on_task_unconfirmed, failed_tasks) -> int (12444-12479)

1. pending_done 为空 → 0。
2. _should_stop() → _mark_leaves_unverified(..., 'stopped')，返回 0。
3. verdicts = _leaf_verdicts(...)；异常 → 打印 "  平台行状态/叶子进度核对异常，全部记为待确认: {err[:80]}"，logger.warning，_mark_leaves_unverified(..., 'error')，返回 0。
4. 核对后再次 _should_stop() → _mark_leaves_unverified(..., 'stopped')，返回 0（不采信半途读数）。
5. 遍历 verdicts：累计 excluded_total += _leaf_summary.excludedCount；confirmed → confirmed+1；否则 _mark_leaf_unconfirmed(tab, ..., 'platform')。
6. excluded_total>0 → 打印 f"  因不可自动化而未计入必须完成：{n} 个叶子（discussion/多媒体上传等，详见各任务叶子明细）"。返回 confirmed 数。

_mark_leaf_unconfirmed(tab, cb, failed_tasks, reason) (12481-12498)：tab.status='unknown'；status_text='待确认'；skip_reason='unverified'；unverified_reason=reason；failed_tasks.append(display or l1_title)；打印：platform → "  平台未记录本行完成，保留为未确认：{l1_title}"，stopped → "  未确认（因停止未核对平台）：{l1_title}"，其他 → "  未确认（因异常未核对平台）：{l1_title}"；调用 on_task_unconfirmed(tab)。

_mark_leaves_unverified(tabs, cb, failed, reason) (12500-12509)：打印 stopped → f"  已请求停止，未核对平台行状态/叶子进度：{n} 项全部记为待确认（保留勾选）"，否则 f"  平台行状态/叶子进度核对异常：{n} 项全部记为待确认（保留勾选）"；逐个 _attach_unverified_leaf_summary + _mark_leaf_unconfirmed。

_attach_unverified_leaf_summary(tab, reason) (12511-12517)：basis_text = '因停止未核对' (stopped) / '因异常未核对'；rows = leaf_detail_rows(tab._leaf_nodes or [])；excluded = summarize_automatable_completion(leaves)['excluded']；tab._leaf_summary = _leaf_summary_payload(rows, excluded, False, 'unverified', basis_text)。

### 4.2 _leaf_summary_payload(rows, excluded, confirmed, basis, basis_text, row_status=None) -> Dict (12519-12540)

counted = [r for r in rows if r.counted]；completed = count(r.complete)：
{leaves: rows, total: len(rows), completed, pending: len(rows)-completed, complete: bool(rows) and completed==len(rows), requiredTotal: len(counted), requiredCompleted: count(counted & complete), excluded, excludedCount: len(excluded), automatableComplete: bool(counted) and all counted complete, confirmed: bool(confirmed), basis, basisText: basis_text, rowStatus: row_status, rowStatusText: row_status_text(row_status) if row_status else ''}

### 4.3 _leaf_verdicts(pending_done, course_home_url) -> List[{tab, confirmed}] (12542-12630)

1. unit_ids = list(dict.fromkeys(tab._unit_id 非空))；need_fresh = any(tab._leaf_nodes)。
2. row_statuses = _read_row_statuses_from_platform(course_home_url, unit_ids)；None → 打印 "  平台目录行状态未取到，改用叶子进度判定"。
3. need_fresh → fresh = _read_leaf_progress_from_platform(...)；None → "  平台叶子进度未取到，按扫描时的快照判定"。
4. 对每个 tab：pop unverified_reason；key = task_key(tab._unit_id, tab.section, tab.l1_title)；progress = fresh.get(key)（fresh 非 None）；row_status = row_statuses.get(key)。
   - row_status in ('done','doing','todo')（方案 A：行状态优先）：
     - confirmed = row_status == 'done'。
     - 有叶子：summary = summarize_leaf_completion(leaves, progress)；automatable = summarize_automatable_completion(leaves, progress)；打印 f"  叶子进度核对：{label}：叶子 {total}，已完成 {completed}，未完成 {len(pending)}" + f"（{leaf_pending_text(pending)}）" + (excludedCount>0 → f"，因不可自动化未计入 {n} 个（{leaf_excluded_text}）")；若 not confirmed 且 automatable.complete 且 not summary.complete → 打印 "  说明：本行仅剩 {n} 个不可自动化叶子未完成；放宽口径会判完成，但平台仍为{row_status_text(row_status)}，保持待确认"。
     - 无叶子 → "  叶子进度核对：{label}：无叶子明细，以平台行状态为准"。
     - 打印 f"  判定：{'完成'|'未确认'}（平台行状态={row_status_text(row_status)}）"；_leaf_summary basis='platform'，basisText=f'平台行状态：{row_status_text(row_status)}'，rowStatus=row_status。
   - leaves is None（无 _leaf_nodes 键）→ "  叶子进度核对：{label}：无叶子映射，沿用本地完成判定"，confirmed=True，basis='no_leaf'，basisText='无叶子映射'。
   - leaves == [] → "  该行无叶子，沿用正文已浏览判定"，confirmed=True，basis='no_leaf'，basisText='该行无叶子'。
   - 否则：note = fresh 非 None 且 progress None → '（平台未返回该行，按扫描快照判定）'；fresh None → '（按扫描快照判定）'；summary/automatable/rows 同上；打印 "  叶子进度核对：{label}：{detail}{note}"；confirmed = summary.complete（全部叶子 100）；打印 f"  判定：{'完成'|'未确认'}（按叶子进度，平台行状态未取到）"；basis='leaves'，basisText='叶子进度（平台行状态未取到）'。

### 4.4 _read_leaf_progress_from_platform(course_home_url, unit_ids) -> Optional[Dict[key, {nodeId: finishProgress}]] (12632-12666)

- course_home_url 或 unit_ids 为空 → None。
- route = urlsplit(course_home_url)；resource = re.fullmatch(r'/app/cmgt/resource-detail/(\d+)/?', route.path or '')；route.hostname != 'ucloud.unipus.cn' 或 resource None → None。
- _ensure_active_window() False → None；若当前 URL host != 'ucloud.unipus.cn' 或 path.rstrip('/') 不同 → driver.get(course_home_url)，stop_requested.wait(0.8) 命中 → None。
- result = driver.execute_async_script(READ_GRADING_JS, resource.group(1), list(unit_ids)) or {}；异常 → 打印 "  平台叶子进度读取失败：{err[:80]}"，logger.warning，None。
- result.units 为空 → 打印 f"  平台叶子进度读取失败：接口未返回任务树（失败 {result.failed or '?'} 个单元）"，None。
- index = build_leaf_index(units)；fresh[key] = {leaf.nodeId: leaf.finishProgress}（leaves None 的 key 跳过）。

### 4.5 _read_row_statuses_from_platform(course_home_url, unit_ids) -> Optional[Dict[key, 'done'|'doing'|'todo']] (12668-12725)

- 前置校验同 4.4。
- WebDriverWait(driver, 8) 等 [class*="unitTabScrollContainer"] > * 全部出现。
- 对每个 unit tab：_should_stop() → None；tab id 匹配 re.fullmatch(r'id-(.+)-tab', tab_id) 取 unit_id；不在 wanted → 跳过；select_course_unit(driver, tab, stop_requested, settle_timeout=2.0)；rows = execute_script(CourseCatalogMixin.READ_TASKS_JS)；异常 → logger.warning("读取单元 %s 行状态失败: %s") 并 continue。
- 每行 name 非空 → key = task_key(unit_id, section.strip(), name)，collected[key].append(CourseCatalogMixin._status_key(row.status))。
- 外层异常 → 打印 "  平台目录行状态读取失败：{err[:80]}"，None。
- 只有 collected[key] 恰好 1 个值时采用（同名同分节多行回退叶子判定）；返回 statuses 或 None（空 → None）。

## 5. 单任务处理 _process_selected_tab（UnipusAI_Helper.py:12941-13155）

签名：`_process_selected_tab(self, tab: Dict, task_idx: int, total: int, chapter_name: str, course_home_url: str, _retry: bool = True, on_task_open: Optional[Callable[[Dict,int,int],Optional[bool]]] = None) -> str`。返回 status 字符串（见 §3.2）。

1. tab_name = tab.l1_title or 'unknown'；_current_task_section = section or l2_title or '' (12945-12946)。
2. _should_stop() → 'stopped' (12948)。
3. 重置 _last_question_types/_inline_learning_tried/_reading_ctx_tried/_pending_reading_context (12951-12954)。
4. _ensure_active_window() False → raise NoSuchWindowException('target window already closed: 没有可用的浏览器窗口，请点击「重启浏览器」后继续') (12956-12957)。
5. _last_tab_outcome=''；_last_tab_upload_notes=[]；两个 executor.last_rate_limit_code=None (12959-12966)。
6. 【新版目录路径：tab 含非 None 的 _element】(12968-13094)：
   - a. 若 task_idx>0 或 current_url != course_home_url → driver.get(course_home_url)；stop_requested.wait(1.0) → 'stopped'；ai_client.force_reset(f"{chapter_name}_{tab_name}") (12969-12973)。
   - b. section_text = ' '.join([section, l2_title, display]).lower()；含 'collocation' 且 _unit_idx 非 None → _pending_reading_context = {mode:'directory', directory_url: course_home_url, unit_idx: _unit_idx, section_filter: section or l2_title or ''} (12975-12987)。
   - c. 若有 _unit_idx：_wait_for_unit_container(driver, course_home_url, stop_requested) → unit_tabs = container.find_elements(':scope > *')；有 _unit_id → 过滤 id == f"id-{_unit_id}-tab"，unit_index=0；否则 unit_index=_unit_idx；越界 → "    目标Unit不存在，跳过"，'skipped'；_should_stop → 'stopped'；select_course_unit(driver, unit_tabs[unit_index], stop_requested, settle_timeout=3.0)。异常：窗口关闭/致命/超时类 → raise；其他 → err=_format_webdriver_error(e, driver)，打印 f"    切换Unit失败: {err}"，logger.warning，'skipped' (12989-13017)。
   - d. 重新定位行 (13019-13057)：task_rows = execute_script(CourseCatalogMixin.READ_TASKS_JS)；expected_section = tab._section_title or tab.section；matching_rows = {row.index: row | name==tab_name 且 section==expected_section}；occurrence = tab._name_occurrence or 0；same_name = 同名行列表；若 0<=occurrence<len(same_name)：target=same_name[occurrence]，status in ('已锁定','locked') 且 tab.status in ('todo','doing','done') 且 target.index in matching_rows → 轮询 4 次，每次 wait(0.5) 后重读，状态不再锁定则 break。仍锁定且 index 匹配 → 打印 "    任务仍未解锁，请先完成前置学习任务"，'error'。然后 chapter_clicked = _click_publish_task_by_name(tab_name, set(matching_rows), course_home_url, name_occurrence=occurrence)；异常打印 f"    重新定位章节失败: {_format_webdriver_error(...)}"。
   - e. _should_stop → 'stopped'；not chapter_clicked → "  点击章节失败，跳过"，'skipped' (13059-13063)。
   - f. _wait_task_page_opened(course_home_url, timeout=12.0 if _retry else 8.0, task_name=tab_name) (13064-13066)。未打开且 _retry → "    任务页未打开，重新定位后重试..."，driver.get(course_home_url)（失败 → "    返回目录失败：..."，'skipped'），wait(1.0) → 'stopped'，递归 _retry=False；仍未打开 → "    任务页仍未打开，跳过"，'skipped' (13067-13080)。
   - g. wait(1.0) → 'stopped'；on_task_open(tab, task_idx, total) 返回 False → 'study_only' (13081-13088)。
   - h. success = _process_tab_with_accumulation(tab_name, task_idx, 0)；_should_stop → 'stopped'；success → 'done'；否则 _tab_failure_status() (13089-13094)。
7. 【旧版 Tab 路径】(13096-13155)：l1_idx = tab.l1_idx or 0；l2_idx = tab.l2_idx ?? -1；level1_tabs=_get_level1_tabs()；l1_idx 越界 → f"  一级Tab索引 {l1_idx} 越界，跳过" 'skipped'；打印 f"    一级Tab: {title}"；WebDriverHelper.safe_click 失败 → "  点击一级Tab失败，跳过"；wait(1.5)；l2_idx<0 → on_task_open → _process_tab_with_accumulation(l1_title, l1_idx, 0)；否则 _get_level2_tabs()，越界 → f"  二级Tab索引 {l2_idx} 越界，跳过"；打印 f"    二级Tab: {title}"；safe_click 失败 → "  点击二级Tab失败，跳过"；wait(1.5)；combined_name = f"{l1_title}_{l2_title}"；_process_tab_with_accumulation(combined_name, l1_idx, l2_idx)。成功 'done'，失败 _tab_failure_status()。

### 5.1 _wait_task_page_opened(course_home_url, timeout=12.0, task_name='') -> bool (12833-12852)

循环直到 deadline：raw_url=current_url.rstrip('/')，url=raw_url.split('#')[0].rstrip('/')，home=course_home_url.rstrip('/').split('#')[0].rstrip('/')；raw_home=course_home_url.rstrip('/')。成功条件一：raw_url 与 raw_home 非空，且 (url != home or raw_url != raw_home) 且 _task_page_has_marker(task_name)；条件二：PublishPlayer.find_frame(driver) is not None。每轮 stop_requested.wait(0.25)。超时 False。

TASK_PAGE_MARKER_JS (12765-12825) 判定为任务页的任一条件：
1. document.querySelector('[data-question-id], [data-ipublish-question-group-type]') 存在。
2. '.editor-content' 存在。
3. host == 'ucontent.unipus.cn' 且 hash 匹配 /^#[/]course-v2:[^/]+[/]courseware[/]/ 时，选择器组 '.layoutBody-container, .layout-reply-container, .reply-wrap, .question-common-abs-reply, .p-oral-aloud, .question-video-dub-pc' 中存在"已加载"元素：有 getClientRects、不在 [aria-busy="true"] 内、不含 .ant-spin-spinning/[aria-busy="true"]、文本不匹配 /^(?:正在)?加载中[.。…]*$|^loading[.。…]*$/i、且 (有文本 或 含 img/audio/video/input/textarea)。
4. 存在任一：'.question-common-course-page, .pc-header-tabs-container, .pc-header-tasks-container, .layout-container, .layoutBody-container, .layout-reply-container, .question-common-abs-reply, .question-common-abs-choice, .question-common-abs-fill, .question-common-abs-banked-cloze, .question-common-abs-dropdown, .p-oral-aloud, .oral-study-sentence, .oral-paragraph-container, .role-reply, .role-play-quiz, .question-video-dub-pc, .vocabulary-wrapper, .vocaluarContaner, .vocContainer, .ticket-view, [class*="questions--question"], [class*="MultipleChoice--"], [class*="pclayout--main-"], [class*="sequence-pc--"], [class*="utButtonStyle--toDoButton"], .itest-section, iframe[src*="uexercise.unipus.cn"]'。
5. 播放器 '.video-js, .video-box, .question-video-player' 存在：task_name 空 → True；否则 h1,h2,h3,h4,[class*="taskTypeName"],[class*="task-title"],[class*="taskTitle"] 任一 innerText/textContent 含 name，或 document.title 含 name。

### 5.2 _click_publish_task_by_name(tab_name, matching_indices: set, home_url, timeout=3.0, name_occurrence=0) -> bool (12884-12939)

最多 2 轮：rows = find_elements('[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]')（异常 → False）；遍历可见行，取 '[class*="taskTypeName"], [class*="nodeTypeName"]' 文本 == tab_name 的第 name_occurrence 个（0 基）；未找到 → wait(0.8) 后下一轮；dom_index not in matching_indices → "    任务所在章节与扫描结果不一致，跳过"，False（绝不回退点其他同名任务）；依次对 (name_elem, row) 归一化 target=_self 并 execute_script("arguments[0].click();")；点击后 _wait_task_page_opened(home_url, timeout, task_name) 成功 → True；否则返回 clicked（已点击未打开交给调用方继续等）。

_normalize_task_link_target(driver, element) (12854-12882)：找 ancestor-or-self::a[@href][1] 或 'a[href]'；target 非空且 lower != '_self' → setAttribute('target','_self')。

## 6. Tab 内容累积处理 _process_tab_with_accumulation（UnipusAI_Helper.py:13800-13879）

签名：`_process_tab_with_accumulation(self, tab_name: str, l1_idx: int, l2_idx: int) -> bool`。

1. _should_stop → False。
2. tab_key = f"{tab_name}|{l1_idx}|{l2_idx}"；video_handler.clear_preprocessed_played()（若有）、set_active_tab(tab_key)（若有）。
3. 若 _is_publish_page() → 打印 "    检测到新版 ipublish 播放器，跳过旧版音视频预处理"，直接 _process_current_tab_content(ai_client.current_chapter_id or "unknown", tab_name, l1_idx, l2_idx)。
4. 若 _is_skipped_record_only_page()（skip_record_mode != 'off' 且 parse_all 成功、非 incomplete、非空且全部 should_skip_record_question）→ 同上直接进入内容处理。
5. 官方答案优先：_answer_api_reset_tab()；official_covers = _answer_api_covers_current_page()；若 official_covers 或 not _ai_available()：official_covers 且页面有视频/音频 → 打印 "    本页客观题已命中官方答案，跳过音视频转写与 AI 预取"；有视频 → _preprocess_video_if_needed(tab_name, l1_idx, l2_idx, skip_transcription=True) 失败 → False；stop → False；返回 _process_current_tab_content(..., api_prepared=True)。
6. AI 路径：skip_asr = _skip_transcription(tab_name)；prepared = _prepare_media_prefetch(skip_asr) → (questions, candidates, directions, signature) 或 None；定义 on_transcript(transcript) 闭包：transcript 空或 stop → 返回；prepared 为 None 则 _prepare_media_prefetch(False) 重试；prefetch_holder['answer'] = _start_answer_prefetch(candidates, directions)。
7. _preprocess_video_if_needed(..., skip_transcription=skip_asr, on_transcript=on_transcript) 失败 → False；stop → False；_preprocess_audio_if_needed(...) 失败 → False；stop → False。
8. current_passage = _extract_passage()；非空 → ai_client.add_passage_if_new(current_passage)。
9. 返回 _process_current_tab_content(..., prefetch=prefetch_holder.get('answer'), prefetch_signature=signature, api_prepared=True)。

_prepare_media_prefetch(skip_asr) (13881-13910)：页面无音视频 → None；parse_all 异常/incomplete → None（打印 f"    预取解析题目失败: {err[:60]}"）；含 RECORD/ORAL_ALOUD/MY_VOICE_TEXT 任一 → None；candidates = 排除 {VIDEO, AUDIO, VOCABULARY_FLASHCARD, SELF_CHECK, DISCUSSION_BOARD, RECORD, ORAL_ALOUD, MY_VOICE_TEXT}；空 → None；存在 FILL_IN/BANKED_CLOZE 且 len(inputs)>8 且非 is_expression_bank_question → None；signature = _generate_questions_signature(questions)；返回 (questions, candidates, directions, signature)。

_start_answer_prefetch(questions, directions) (13912-13919)：prompt = prompt_builder.build(...) 空 → None；shot = _question_screenshot(questions)；打印 f"    后台预取答案（{n} 题，与视频播放并行）..."；AnswerPrefetch(ai_client, prompt, shot, stop_requested, require_image=_requires_image_context(questions))。

AnswerPrefetch（UnipusAI_Helper.py:11630-11668）：字段 client, materials=tuple((m['role'], m['content']) for material_messages), prompt, screenshot, require_image, stop_requested, answer=None, error=None, started=time.monotonic(), _done Event；守护线程调 client.ask(prompt, stop_requested, screenshot, remember=False, require_image)；done → _done.is_set()；elapsed → monotonic-started；wait(timeout) → _done.wait 后返回 answer。

## 7. 单 Tab 内容主循环 _process_current_tab_content（UnipusAI_Helper.py:14344-14825）

签名：`_process_current_tab_content(self, chapter_name: str, tab_name: str, l1_idx: int, l2_idx: int, prefetch: Optional[AnswerPrefetch] = None, prefetch_signature: str = "", api_prepared: bool = False) -> bool`。

1. _last_tab_outcome=''；_last_tab_upload_notes=[]；stop → False (14348-14351)。
2. direction_part = _generate_content_hash_from_direction()，为 "empty" → "no_direction"；content_hash = f"{chapter_name}|{tab_name}|{l1_idx}|{l2_idx}|{direction_part}"；打印 f"    内容标识: {md5(content_hash)[:16]}..."；content_hash in processed_hashes → "   【跳过】已处理过，跳过"，False (14352-14362)。
3. _is_publish_page() → success = _process_publish_content(tab_name)；成功则 processed_hashes.add；返回 (14364-14368)。新版流程见 §9。
4. not api_prepared → _answer_api_reset_tab() (14371-14372)。
5. 初始化 page_num=1, total_answered=0, total_record_skipped=0, last_questions_signature='', ready_retries=0 (14374-14378)。
6. while True (14380-14820)：
   - 6a. stop → "    已请求停止，当前任务提前结束"，False。
   - 6b. 非跳过录音页时：official_covers = _answer_api_covers_current_page()；official_covers 或无 AI → 有视频则 _preprocess_video_if_needed(skip_transcription=True)；否则 skip_asr=_skip_transcription(tab_name)，视频、音频预处理（失败 → False）(14385-14405)。
   - 6c. questions, directions = parser.parse_all()；parser.incomplete → "    本页有交互题未能解析，停止当前任务"，False (14406-14409)。
   - 6d. page_num==1 且无题 且 ready_retries<12 且 parser.non_answer_containers==0 且 'course-v2:' in current_url → 首次打印 "    正在等待播放器加载题目..."；ready_retries+=1；wait(0.5)；continue (14410-14418)。
   - 6e. _harvest_vocabulary()；_last_question_types |= {q.q_type}；打印 "\n    处理第 {page_num} 页题目..." 与 f"    找到 {n} 个可见题目" (14421-14424)。
   - 6f. current_signature = _generate_questions_signature(questions)；page_num>1 且与 last_questions_signature 相同 → "    题目内容与上次相同，无法确认翻页完成"，False (14426-14432)。
   - 6g. 特殊内容处理器循环 (14434-14476)：对每个 q，按 content_handlers 顺序找 can_handle(q)：
     - DISCUSSION_BOARD 且无 AI → "    讨论区发帖需要 AI 作答，但未配置 AI 接口，跳过该任务"，_last_tab_outcome='skipped_no_ai'，False。
     - VIDEO → handler.set_active_tab(f"{tab_name}|{l1_idx}|{l2_idx}")；打印 f"     使用 {HandlerClass} 处理"；handler.handle(q) 失败或 stop → False。
     - AUDIO → special_handled=True，break（跳出 handler 循环，继续下一题）。
     - 其他：special_handled=True；SELF_CHECK → self_check_handled=True；VOCABULARY_FLASHCARD → "    特殊内容处理完成"，processed_hashes.add，True；VIDEO → _find_next_question_button() 为空 → "    特殊内容处理完成"，add，True；否则 "    视频播放完成，检测到后续题目，继续翻页作答"，break；DISCUSSION_BOARD → "    讨论区已处理"，add，True。
   - 6h. normal_questions = 排除 {VOCABULARY_FLASHCARD, VIDEO, AUDIO, SELF_CHECK, DISCUSSION_BOARD}；skip_mode=_skip_record_mode()；record_questions = RECORD/ORAL_ALOUD；skipped_records = should_skip_record_question；active_records = 其余；有跳过 → total_record_skipped += n，打印 f"    本页 {n} 道跟读/录音题，已按配置（{mode}）自动跳过" 并从 normal_questions 移除 (14478-14495)。
   - 6i. total_questions = len(normal_questions)；all_self_submitting = active_records 非空 且 len==total_questions 且全部 is_self_submitting_record (14497-14503)。
   - 6j. 录音题 (14505-14565)：page_num==1 且词表空 且 _needs_vocabulary(active_records) → _harvest_from_vocabulary_tab()：None → False；True → 重新 parse_all（incomplete/stop → False）并重算 normal/record/skipped/active，prefetch=None。打印 f"    本页 {n} 道录音题，开始逐条录音..."；每题：RECORD 且 needs_speech_script → 无 AI → "    主观口语题需要 AI 写稿，但未配置 AI 接口，跳过该任务" skipped_no_ai False；script=_speaking_script_for(q, directions, item=(record_items or [{}])[0])；script 空且 speaking_intent != 'read' → continue；needs_tts = ORAL_ALOUD 或 (RECORD 且 (intent=='answer' 或 所有 item 的 url/text 均空))；needs_tts 且 TTS 未启用 → "    录音题需要语音合成，但 TTS 已关闭，跳过该题" continue；executor.execute(q, script) 成功 → record_answered+=1。打印 f"    录音题完成 {record_answered}/{n}"；未全部完成 → "    录音题未完成，停止当前页"，False。移除录音题；normal_questions 空 → total_answered += record_answered，打印 f"    本页成功填写 {record_answered}/{total_questions} 题"。
   - 6k. 普通题 (14567-14748)：success_count = record_answered。
     - 官方答案：official_answers = _answer_api_page_answers(normal_questions)；非 None → adjusted = accuracy_controller.apply_to_items(zip(questions, answers), enforce_submit_floor=False)；executor._exact_official_mode=True 期间逐题 execute(q, answer) 计数 filled_official（finally 复位 False）；全部命中 → f"    本页 {n} 题已使用官方答案填写，跳过 AI"，success_count+=n，normal_questions=[]，prefetch=None；否则 f"    官方答案仅写入 {filled}/{n} 题，本页改回 AI 流程"。
     - 仍需 AI：无 AI → "    本页未能通过官方答案完成且未配置 AI 接口，跳过该任务"，skipped_no_ai，False。dom_refreshed：_ensure_reading_context_for_ai() True → True；page_num==1 且词表空 且 _needs_vocabulary → _harvest_from_vocabulary_tab()（None → False；True → dom_refreshed）。dom_refreshed → 重新 parse_all（incomplete → "    本页有交互题未能解析，停止当前任务" False），normal_questions 排除 7 类（含 RECORD/ORAL_ALOUD），prefetch 非 None → "    上下文页面切换后，放弃预取答案"，prefetch=None。有视频 → _preprocess_video_if_needed(skip_transcription=False)；有音频 → _preprocess_audio_if_needed(...)；fallback_passage=_extract_passage() 非空 → ai_client.add_passage_if_new。
     - large_fills = FILL_IN/BANKED_CLOZE 且 len(inputs)>8 且非 expression_bank；逐题 _answer_chunked_fill(q, directions) 成功 → success_count+=1；从 normal_questions 移除。
     - used_prefetch = prefetch 非 None 且 page_num==1 且 current_signature==prefetch_signature 且 not _retry_hint 且 prefetch.materials == 当前 material_messages 的 (role,content) 元组；使用 → f"    等待播放期间的 AI 预取答案（已运行 {elapsed:.1f}s）..."，ai_response = prefetch.wait(timeout=180)；有 → f"    预取答案已就绪（总耗时 {elapsed:.1f}s）"，无 → "    预取未返回，改为同步请求"。
     - ai_response 为空：prompt = prompt_builder.build(normal_questions, directions) 或 ""；有 prompt 且 _retry_hint → prompt += "\n\n【平台答案解析】\n" + _retry_hint[:2000]；shot=_question_screenshot(normal_questions)；ai_response = ai_client.ask(prompt, stop_requested, screenshot=shot, require_image=_requires_image_context(normal_questions)) if normal_questions else None。
     - 有 ai_response：对每题取答案：SINGLE_CHOICE/LISTENING_CHOICE/VIDEO_CHOICE/MULTIPLE_CHOICE/VOCABULARY_TEST → _extract_single_answer(ai_response, q.number)；BANKED_CLOZE/FILL_IN/DROPDOWN_SELECT → 全文；SORTING 且 len(normal_questions)>1 → _extract_single_answer；否则全文。SORTING 有答案 → letters=[opt.letter]；order=executor._parse_sorting_order(ans, letters)；corrected=_reorder_sorting_by_transcript(q, order)；不同 → ans=' '.join(corrected)。prepared_items.append((q, ans or ""))。adjusted_answers = accuracy_controller.apply_to_items(prepared_items, enforce_submit_floor=False)。逐题 execute：ans 空 → f"    题目 {q.number} 无答案" 并记 failed；execute 失败记 failed；成功 success_count+=1。failed 非空 → repaired=_repair_questions(failed, directions)，success_count+=repaired，打印 f"    二次修正成功 {repaired}/{n} 题"。total_answered += success_count；打印 f"    本页成功填写 {success_count}/{total_questions} 题"；不等 → "    本页未完整填写，停止当前任务，请检查答案和选项状态"，False。
     - ai_response 为空且 normal_questions 非空 → "    AI 未返回答案，停止当前任务"，False。
     - normal_questions 为空（官方答案全覆盖）→ total_answered += success_count；打印同上；不等 → 同上 False。
   - 6l. 翻页 (14750-14781)：stop → False；self_check_handled 且无 normal_questions → _dismiss_known_info_overlays、_install_submit_network_hook、executor.submit() 且 _wait_for_submit_complete() 否则 False。next_btn = _find_next_question_button()；存在 → "    点击下一题..."；safe_click 失败 → "    点击下一题失败"，False；_wait_for_content_change(current_signature, timeout=30) 失败 → "    内容未变化，未确认翻页完成"，False；page_num+=1；page_num>50 → "    达到最大页数限制，停止"，False；continue。
   - 6m. 提交 (14783-14820)：total_questions → _dismiss_known_info_overlays + _install_submit_network_hook；executor.submit() 成功 → _wait_for_submit_complete() 失败时若 _last_tab_outcome != 'rate_limited' 置 'error'，返回 False；成功 → "    已自动提交"。submit 失败且 all_self_submitting → "    本页录音已逐条上传/评分，无需点击页面提交按钮"。submit 失败 → "    没找到可点击的提交按钮，请手动提交"，_last_tab_outcome='error'，False。无题且 not special_handled：total_record_skipped>0 且 total_answered==0 → "    本任务为跟读/录音任务，已按配置自动跳过"，'skipped_record'，False；total_record_skipped>0 且 total_answered>0 → "    本页跟读/录音题已按配置跳过，其余页面已完成"，break；parser.non_answer_containers>0 且 not incomplete 且 not _page_needs_answer() → "    该页无需作答（未检测到作答控件），跳过并继续"，'skipped'，False；否则 "    未确认有可处理内容，保留任务为未完成"，'error'，False。"    没有更多题目了"，break。
7. 循环正常结束：打印 f"    总共回答 {total_answered} 题"；_answer_api_report()；processed_hashes.add(content_hash)；_last_tab_outcome='done'；True (14821-14825)。

_wait_for_content_change(previous_signature, timeout=10) (18429-18449)：每 0.5s parse_all → _generate_questions_signature；签名变化且 != "empty" → 打印 f"         内容已变化: {prev[:8]}... -> {cur[:8]}..." True；超时 "         等待内容变化超时" False。

## 8. 提交确认与限流 _wait_for_submit_complete（UnipusAI_Helper.py:18292-18405）

签名：`_wait_for_submit_complete(self, timeout: int = 18, grading_timeout: int = 60) -> bool`。

1. 初始 stop_requested.wait(1.5) → False。start=time.time()；effective_timeout=timeout；resubmit_count=0；last_click_elapsed=0.0；grading_notified=False；grace_used=False。
2. while not stop：
   - elapsed >= effective_timeout：若未用 grace → _handle_confirm_dialog()：dialog_kind=='validation_error' → f"   提交被页面拦截（{text[:80]}），保留任务为未完成" False；否则 grace_used=True，effective_timeout=elapsed+8；info_overlay 且无网络请求(reqCount==0 且 inFlight==0) 且 resubmit_count<2 → "   已关闭提示遮罩，重新点击提交"，executor.submit() 成功 → resubmit_count+=1，last_click_elapsed=elapsed；continue。超时且 grace 已用 → break。
   - 常规：_last_dialog_kind=None；_last_dialog_text=''；_handle_confirm_dialog() True → validation_error → 同上 False；info_overlay 且无请求且 resubmit<2 → 重提交；continue。
   - submit_btn = _find_visible_submit_button()；None → rate_limit = _submit_rate_limit_code(driver)；有限流码 → _last_tab_outcome='rate_limited'，f"   平台限制提交频率（{code}），暂停批量任务并保留当前勾选" False；否则 "   提交按钮已消失，提交完成" True。
   - body 文本 lower 匹配 re.search(r'(?<!未)(?:提交成功|保存成功|已提交)|\b(?:successfully\s+(?:submitted|saved)|(?:submitted|saved)\s+successfully)\b', body) → "   检测到成功提示" True。
   - net_state = _read_submit_network_state(driver)；rateLimitCode in (600001, 600002, '600001', '600002') → _last_tab_outcome='rate_limited'，同上打印 False。
   - toast = _read_submit_progress_toast；grading_active = net_state.gradingPending 或 inFlight>0 或 toast 含 '正在提交'/'评测中'/'评分中'；active → effective_timeout = max(timeout, grading_timeout)（若更小），首次打印 f"   检测到平台提交/智能评测进行中，延长等待上限至 {effective_timeout}s..."，grading_notified=True。
   - 否则 reqCount==0 且 inFlight==0 且 not gradingPending 且 resubmit_count<2 且 (elapsed-last_click_elapsed)>=4.0 → f"   尚未检测到提交请求，尝试重新点击提交按钮（第 {resubmit_count+1}/2 次）"，submit() 成功 → resubmit_count+=1，last_click_elapsed=elapsed。
   - 异常吞掉。stop_requested.wait(0.5) → False。
3. 超时：f"   等待提交确认超时（{effective_timeout}s），保留任务为未完成"；diag = _describe_submit_timeout_state(driver, net_state) 非空 → f"   超时现场诊断: {diag}"；False。

_find_visible_submit_button() (18407-18427)：选择器顺序 '.submit-bar-pc--btn-1_Xvo', 'button.submit-btn', 'button[type="submit"]', '.question-common-course-page a.btn', '.question-common-course-page .btn', 'a.btn', '.btn'；首个 is_displayed() 且 AnswerExecutor._is_submit_button(elem) 的元素。

### 8.1 限流暂停规则汇总

- 限流码集合：HTTP 429、业务码 600001、600002（_submit_rate_limit_code 仅接受 (429, 600001, 600002)；_wait_for_submit_complete 接受 int 或 str 的 600001/600002）。
- 触发点：(1) _wait_for_submit_complete 发现提交按钮消失时读网络钩子 rateLimitCode；(2) 钩子 rateLimitCode 命中；(3) 新版 publish_executor 自身记录 last_rate_limit_code，由 _publish_process_next_group 返回 'rate_limited'。
- 效果：_last_tab_outcome='rate_limited' → 当前 tab status='todo'/'提交限流，待继续'/skip_reason='rate_limited'，批量 aborted=True 并 break，当前及后续勾选保持；批量结束时不回读平台目录进度（避免继续请求提交服务）。没有自动等待后重试；由用户稍后重新开始。

### 8.2 提交网络钩子（顶层函数）

_install_submit_network_hook(driver) (11758-11788)：注入 window.__unipusSubmitMonitor（幂等）并 reset()。state = {reqCount, inFlight, gradingPending, submitSucceeded, lastError, rateLimitCode}。isTarget(url) = /\/(?:submit|grade\/content)(?:[/?#]|$)/i。包装 fetch 与 XMLHttpRequest（open 记录 url，send 时 isTarget 则 reqCount++、inFlight++，loadend 时 inFlight-- 并 inspectResponse）。inspectResponse(url, status, bodyText)：
- status>=400 → lastError='HTTP '+status+' '+u.slice(-60)，gradingPending=false；status===429 → rateLimitCode=429，lastError='HTTP 429 提交频率受限'。
- isTarget 且 body 匹配 /["']?code["']?\s*:\s*["']?(600001|600002|429)/i → rateLimitCode=Number(...)，gradingPending=false，submitSucceeded=false，lastError=JS 模板串 "提交频率受限（${code}）"。
- isSubmit=/\/submit(?:[/?#]|$)/i：JSON 解析（可能双重 JSON 字符串）；code 有限 → 600001/600002/429 → rateLimitCode；ok = code===0 或 (code===200 且 success!==false)；gradingPending=false；submitSucceeded=ok；lastError=ok?'':JS 模板串 "提交失败（${code}）：${String(result.msg || result.message || '平台拒绝提交').slice(0, 160)}"。result.success===true → submitSucceeded=true。
- body 含 /icorrectId/i 或 /"GradeStatus":\s*0/ → gradingPending=true；/"GradeStatus":\s*1/ → false。
- /\/submit(?:[/?#]|$)/i 且 /"code"\s*:\s*0/ → submitSucceeded=true。
- /\/grade\/content/i 且 /"code"\s*:\s*10/ → gradingPending=true。

_read_submit_network_state(driver) (11891-11909)：返回 {reqCount, inFlight, gradingPending, submitSucceeded, lastError, rateLimitCode} 或 None（钩子不存在/异常）。

_submit_rate_limit_code(driver) (11912-11918)：state.rateLimitCode 转 int，属于 (429, 600001, 600002) 之一才返回，否则 None。

_read_submit_progress_toast(driver) (11921-11936)：可见 '.ant-message-notice, .ant-spin-text' 文本（空白归一）用 ' | ' 连接。

_describe_submit_timeout_state(driver, net_state) (11939-11970)：f"xhr(req={reqCount}, inFlight={inFlight}, grading={gradingPending})" + f"err={lastError}" + 可见按钮前 6 个 f"{text[:20]}[{className[:30]}]" + 可见弹窗 '[role="dialog"], .ant-modal, .ant-message-notice' 前 2 个 text[:60]，' | ' 连接。

_dismiss_known_info_overlays(driver) (11736-11755)：点击可见 '.system-info-cloud-ok-button', '.know-box .iKnow'，返回是否点击。

## 9. 新版 ipublish 播放器流程 _process_publish_content（UnipusAI_Helper.py:14836-14985）

签名：`_process_publish_content(self, task_name: str = '') -> bool`。

1. _last_tab_outcome=''；打印 "    检测到新版 ipublish 播放器（course-v3），启用专用适配流程"；_publish_diag_reset()；_publish_played_media_keys=set()；_publish_media_failed=False；_publish_scope_recoveries=0；_publish_empty_scope_revealed=False；publish_executor.dismiss_rules_popup() (14837-14844)。
2. _publish_prepare_scope(task_name) 失败 → False；再 dismiss_rules_popup() (14845-14848)。
3. api_ready = _answer_api_prepare(task_name)；若 _pending_reading_context：无 AI → 置 None；否则 provider 可用且所有 item 的 child_answers 均为 is_objective_answers → 置 None（不读原文）；否则 _ensure_reading_context_for_ai()（stop → False）(14850-14866)。
4. _publish_expand_task_content(max_steps=10, wait=0.2) 滚动预加载 (14869)。
5. quiz_result = _publish_process_quiz()；非 None → 直接返回 (14870-14872)。
6. videos = _publish_play_task_media()；None → False；有视频 → _last_question_types |= {VIDEO} (14873-14877)。
7. reading = _publish_read_task()；None → False (14878-14880)。
8. _publish_log_task_snapshot(task_name) (14882)。
9. 题组循环 (14884-14933)：handled/skipped/upload_skipped/record_skipped/ai_skipped/rejected=0，idle_reveals=0；while not stop：result = _publish_process_next_group()：
   - 'rate_limited' → _last_tab_outcome='rate_limited'，"    平台提交限流，保留当前任务勾选并暂停后续题组"，False。
   - 'error' → False。
   - 'answered' → handled+=1，idle_reveals=0；handled>=80 → "    已处理 80 个题目组，停止当前任务"，break。
   - 'skipped_upload' → upload_skipped+=1，_last_tab_outcome='needs_upload'，idle_reveals=0。
   - 'skipped_record' / 'skipped_no_ai' / 'skipped' / 'rejected' → 各自计数+1，idle_reveals=0。
   - 其他（无更多题组）：dismiss_rules_popup()；idle_reveals<25 且 _publish_reveal_more_groups() → idle_reveals+=1，continue；否则 break。
10. 补播 extra_media = _publish_play_task_media()；None → False；有 → videos += extra_media，_last_question_types |= {VIDEO} (14935-14942)。
11. 汇总打印：handled → f"    新版播放器共提交 {n} 个题目组"；record_skipped → f"    另有 {n} 个跟读/录音题目组已按配置自动跳过"；ai_skipped → f"    另有 {n} 个题目组需 AI 作答但未配置 AI 接口，已跳过"；rejected → f"    另有 {n} 个题目组因正确率不足 60% 被平台拒绝提交"；upload_skipped → f"    另有 {n} 个需手动上传附件的题目组，已跳过" 并把其他原因写入 _last_tab_upload_notes；skipped → f"    另有 {n} 个题目组题型暂不支持或未渲染，已跳过" + _publish_print_skip_diagnostics() (14944-14966)。
12. _answer_api_report()；判定 (14967-14985)：
    - ai_skipped 且无 skipped/upload/rejected → _last_tab_outcome='skipped_no_ai'，False。
    - record_skipped 且无 skipped/upload/rejected → 'skipped_record'，False。
    - 全部计数为 0：无视频且无阅读 → 打印 _publish_no_content_reason() + 诊断，False；否则 "    本任务正文已浏览，请以课程目录显示的进度为准"。
    - _publish_media_failed → "    有音视频节点未能播放，本任务保留未完成"，False。
    - 返回 (not stop) and not skipped and not upload_skipped and not rejected and not record_skipped and not ai_skipped。

常量：PUBLISH_READ_NODE_CSS (14987-14995) = '.editor-content [data-lexical-node-type="base-paragraph"], .editor-content [data-lexical-node-type="highlight-block"], .editor-content [data-lexical-node-type="collapsible-block"], .editor-content ul.editor-unordered-list > li, .editor-content ol.editor-ordered-list > li, .editor-content > ul:not(.editor-unordered-list), .editor-content > ol:not(.editor-ordered-list)'；PUBLISH_READ_SKIP_GROUP_TYPES = frozenset({'rich_text_read_group', 'discussion_group'}) (14997)；_PUBLISH_JINGDU_CLOSE_TEXTS = ('关闭精读模式', '退出精读') (14999)。

_is_publish_page() (14827-14834)：PublishPlayer.is_publish_page(driver)，异常 → False。

## 10. UCampusBot（UnipusAI_Helper.py:18452-18974）

### 10.1 构造 __init__(config_path='config.json', skip_check=False, driver_factory=None) (18454-18470)

1. config = Config.from_json(config_path)。
2. driver_factory 非 None 且不可调用 → TypeError('driver_factory must be callable')。
3. _load_runtime_dependencies()；browser = get_spec(config.browser)；_shutdown_event = threading.Event()；_background_threads=[]；driver=None。
4. not skip_check 且 driver_factory None → _ensure_environment()。
5. driver = _create_driver()；popup_watcher = PopupWatcher(driver)。

### 10.2 _ensure_environment (18472-18520)

EnvironmentChecker(browser.key).check_all() 通过 → 直接返回。失败且 GUI_MODE → 逐条打印 f" [环境检查] {issue}"，" [环境检查] GUI 模式：跳过交互式修复菜单，程序继续启动。"，" [环境检查] 详情见 logs/ 目录；FFmpeg 已内置，Edge 请自行安装。"，return。否则交互循环 show_fix_guide()：'1' auto_install_browser → exit(0)；'2' auto_install_ffmpeg 成功 → exit(0)；'3' add_ffmpeg_to_path 成功 → exit(0)；'4' manual_specify_path 非空 → _add_to_system_path(dirname) → exit(0)；'5' _show_detailed_help → exit(1)；'Q' → exit(1)；其他 "无效选项，请重新选择"。

### 10.3 浏览器启动 _start_browser(temp_dir, extra_args=()) (18564-18635)

参数：options_cls/webdriver_cls/service_cls = driver_api(browser)；binary_location = browser.detect_install_path()（若有）；'--disable-blink-features=AutomationControlled'；'--window-size=1600,1000'；excludeSwitches ["enable-automation"]；edge → prefs {'edge.sleeping_tabs.enabled': False}；MIC_BROWSER_ARGS = ('--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required')；KEEPALIVE_BROWSER_ARGS = ('--disable-background-timer-throttling', '--disable-backgrounding-occluded-windows', '--disable-renderer-backgrounding', '--disable-features=CalculateNativeWinOcclusion,IntensiveWakeUpThrottling,msSleepingTabs')；extra_args；COMPAT_BROWSER_ARGS = ('--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--disable-extensions') (18551-18562)。
user_data_dir = tempfile.mkdtemp(prefix='ucampus_', dir=temp_dir or None)，失败则无 dir 重试；'--user-data-dir=...'；temp_dir → '--disk-cache-dir={temp_dir}/{browser.profile_dir_name}'、'--crash-dumps-dir={temp_dir}'。win32 → service popen_kw creation_flags=CREATE_NEW_PROCESS_GROUP。NoSuchDriverException 且有 install_path → binary_location="" 重试一次。任何 BaseException → rmtree(user_data_dir) 并 raise。driver._unipus_profile_dir=user_data_dir；set_page_load_timeout(45)；set_script_timeout(60)；CDP Page.addScriptToEvaluateOnNewDocument "Object.defineProperty(navigator, 'webdriver', {get: () => false});"（失败则 quit_driver 并 raise）；CDP 注入 RECORD_MIC_BOOTSTRAP_JS（失败 logger.warning(f"录音注入脚本安装失败: {exc[:100]}")）；_apply_background_keepalive(driver)。

_apply_background_keepalive(driver) (18637-18647)：依次 CDP Emulation.setFocusEmulationEnabled {enabled:true}（"焦点保活"）、Page.setWebLifecycleState {state:'active'}（"活跃生命周期"）、Page.addScriptToEvaluateOnNewDocument {source: BACKGROUND_GUARD_JS}（"后台可见性守卫"）；异常 logger.debug(f"{label}设置跳过: {exc[:100]}")。

### 10.4 _create_driver (18649-18674)

有 _driver_factory → 直接调用。temp_dir = ensure_writable_temp_dir()；os.makedirs(BASE_DIR/logs/selenium_cache) 并 SE_CACHE_PATH setdefault。_start_browser(temp_dir)；NoSuchDriverException → 打印找不到 driver 提示并 raise；SessionNotCreatedException/WebDriverException → 打印 f" 启动 {name} 失败（{exc[:120]}），尝试兼容模式重试..."，_start_browser(temp_dir, extra_args=COMPAT_BROWSER_ARGS)；其他 Exception → f" 启动 {name} 超时（...），尝试兼容模式重试..." 同上。

### 10.5 start / request_shutdown / restart_browser (18676-18728)

start()：solver = AISolver(driver, config)；gui = NativeModernGUI(driver, solver, self, globals())；启动守护线程 popup-watcher（popup_watcher.run）与 ucampus-login（_background_login_flow）；gui.mainloop()；finally request_shutdown()；返回 True。
request_shutdown()：_shutdown_event.set()；popup_watcher.stop()。
restart_browser()：old=driver，driver=None；popup_watcher.stop()；守护线程 quit_driver(old) join 6s；仍存活且 service.process.poll() is None → win32: taskkill /PID pid /T /F（timeout 3，CREATE_NO_WINDOW），否则 process.terminate()；driver=_create_driver()；新 PopupWatcher 并启动线程；返回 driver。

### 10.6 登录 _background_login_flow / _login (18730-18829)

_background_login_flow：gui_log_queue.put(" 正在与 U校园 建立连接，请稍候...")；_login() 异常且未关闭 → logger.error(f"登录线程异常: {exc}")；成功且未关闭 → gui.after(0, gui.enable_scan_button)。

_login() -> bool：
1. login_url = config.url or DEFAULT_LOGIN_URL；driver.get(login_url)。
2. WebDriverWait(driver, 8) 等 #username 可点击。TimeoutException：若 current_url.startswith("https://ucloud.unipus.cn/") → WebDriverWait(driver, 45).until(_has_live_auth)，成功 authenticated=True；authenticated → username=None，gui_log_queue.put(" 检测到已有 U校园 登录会话，继续使用当前会话。")；否则 login_url != DEFAULT_LOGIN_URL → put(" 登录地址未显示账号表单，正在使用兼容登录入口...")，get(DEFAULT_LOGIN_URL)，WebDriverWait(driver, 120) 等 #username；否则 raise。
3. username 非 None：WebDriverWait(driver, 20) 等 #password；agreement = find_element(By.ID,'agreement')；_fill_login_input(username, config.username, '账号')；_fill_login_input(password, config.password, '密码')；未勾选 → WebDriverWait(driver, 20) 等 'label.usso-agreements-checkbox .usso-checkbox' 可点击并 click；再点可见 '.usso-modal-agreement .usso-btn-primary' 并 put(" 已确认服务协议与隐私政策")；login_btn = WebDriverWait(driver, 20) 等 '[id^="rc-tabs-"][id$="-panel-1"] form button' 可点击并 click；put(" 如果遇到验证码，请在弹出的浏览器中手动进行人机验证。")、put("【等待】正在智能轮询登录状态...")；WebDriverWait(driver, 120).until(current_url.startswith("https://ucloud.unipus.cn/"))。
4. anti_anti_cheat()。
5. 尝试点击 XPath '/html/body/div[3]/div/div[2]/div/div[2]/div/div/div/div[4]/button'（wait 5，忽略异常）；再点 '/html/body/div[4]/div/div/div/div[2]/div/div/div[4]/div[5]'（wait 5，忽略）。
6. put(" 登录验证握手成功！")；True。异常：_shutdown_event 已置 → False；否则 put(f" 登录执行流阻断: {msg[:50]}")，logger.error(f"详细错误: {msg}")，False。

_fill_login_input(element, value, label='输入框') -> bool (18882-18914)：先 JS 原型 setter 写 value 并派发 input/change；返回 el.value == value 则 True；否则 click + Ctrl+A + Delete + send_keys(value)，读回 value 校验；异常打印 f"  {label}键盘写入异常: {ExcName}" False；不等 → f"  {label}写入校验失败" False。

_has_live_auth(driver) (18916-18931)：cookie jwt 有值 → True；否则 localStorage '__token'.jwt 或 'PORTAL_STATE_PERSISTENT'.Authorization/tokenInfo.jwt 存在。

_home_ready(driver) (18933-18952)：host == 'ucloud.unipus.cn' 且 (#root-loading 不显示) 且 #root.innerText.trim().length > 20 且（legacy.jwt 或 portal jwt 或 cookie jwt 任一）。

anti_anti_cheat() (18954-18971)：legacy_token, configured_jwt = _parse_auth_token(config.token_full)；token_full 有值但 jwt 无效 → 打印 " 配置的 token_full 格式无效，改用本次登录会话"；WebDriverWait(driver, 45).until(_has_live_auth) 超时且无 configured_jwt → raise，有则 " 未检测到实时登录凭据，使用配置中的 token"；state=_sync_auth_state(...)；打印 f" 登录认证来源: {source}"；get(UCLOUD_HOME_URL)；WebDriverWait(driver, 45).until(_home_ready)；再次 _sync_auth_state。

_sync_auth_state(legacy_token, configured_jwt) -> {source, hasLegacy, hasPortal} (18831-18880)：JS：legacy=localStorage.__token(JSON)；portal=localStorage.PORTAL_STATE_PERSISTENT；liveJwt=legacy.jwt；portalJwt=portal.Authorization || portal.tokenInfo.jwt；existingJwt = liveJwt || portalJwt || cookieJwt || ''；jwt = existingJwt || configuredJwt；source = liveJwt?'legacy':portalJwt?'portal':cookieJwt?'cookie':configuredJwt?'configured':'none'；无 existing 且有 configuredLegacy → 解析为 legacy，jwt=legacy.jwt||jwt，source='configured-legacy'，写回 __token；jwt 存在：portalJwt 空则写 portal.Authorization/tokenInfo.jwt 并 setItem；cookieJwt 空则 document.cookie='jwt='+jwt+'; domain=.unipus.cn; path=/; Secure; SameSite=None'。

## 11. PopupWatcher（UnipusAI_Helper.py:18975-19062）

字段：driver，_stop_event = threading.Event()。stop() 置位。

run() (19005-19030)：while not stop：_click_known_buttons()；WebDriverException：_is_session_dead(e) → 未停止则 logger.warning(f"弹窗监控已停止，浏览器会话不可用: {e[:120]}") 并 break；已停止 → break；否则 logger.warning(f"弹窗监控瞬态异常，稍后重试: ...")，wait(3.0)，continue。其他 Exception：已停止 break；session dead → 同上 break；否则 print(f"操作失败: {msg[:50]}")，logger.warning(f"弹窗监控操作失败: {msg[:120]}")，wait(5.0)，continue。正常 → wait(1.5)。

_is_session_dead(exc) (18984-19003)：InvalidSessionIdException/ConnectionRefusedError → True；msg 含任一 'invalid session id','disconnected','not connected to devtools','chrome not reachable','unable to connect','connection refused','session deleted','max retries exceeded','failed to establish a new connection','newconnectionerror','connection aborted','remote end closed connection' → True；NoSuchWindowException 或含 'no such window','target window already closed','web view not found' → window_handles 为空 → True（异常也 True），有句柄 → False。

_click_known_buttons() (19032-19062)：JS 在 window 及所有 frame 中按序查找 '.know-box .iKnow', '.ant-modal-confirm-btns .ant-btn-primary', '.system-info-cloud-ok-button'，找到即依次派发 mouseover/mousedown/mouseup/click 再 .click()，返回 true。

## 12. __main__ 入口（UnipusAI_Helper.py:19064-19129）

打印 '*'*25 + "Unipus-Helper" + '*'*25；ensure_ffmpeg_on_path()；ensure_writable_temp_dir()；skip_check = '--skip-check' in argv；非 skip_check 打印三行提示；logger=setup_logging()；not is_config_ready() → 打印 " 首次启动：请在打开的设置页填写配置，保存后重新启动程序。"，run_setup_mode()，"配置已保存，请重新启动程序。"，exit(0)；config.json 不存在 → setup_first_run()，未配置 exit(0)；UCampusBot(config.json 路径, skip_check).start()；KeyboardInterrupt → " 正在关闭工作台与课程浏览器..."；Exception → f"\n 程序运行失败: {msg[:100]}"，logger.error，_gui_fatal，exit_code=1；finally：bot.request_shutdown()，gui.close() 或 quit_driver(bot.driver)。

## 13. AISolver 其余方法组规格（补充 §1–§12）

### 13.1 分块填空 _answer_chunked_fill（UnipusAI_Helper.py:13157-13260）

签名：`_answer_chunked_fill(self, q: Question, directions: str = "", chunk_size: int = 8) -> bool`。触发条件（§7 6k）：q.q_type ∈ {FILL_IN, BANKED_CLOZE} 且 len(q.inputs) > 8 且 not is_expression_bank_question(q)。

1. total=len(q.inputs)；0 → False。pending = [(start, min(start+8, total)) for start in range(0,total,8)]（FIFO）。打印 f"    空位较多（{total} 个），拆成每 {chunk_size} 空一批作答"。
2. corpus = q.text + " " + 所有 ai_client.material_messages 的 content；corpus_words = re.findall(r"[A-Za-z][A-Za-z'-]{2,}", corpus)。
3. 每批：stop → False；sub_blanks = q.banked_blanks[start:end] 的拷贝；对每个 hint 非空的 blank，candidates = corpus_words 中 lower().startswith(hint.lower()) 且 len(word)>len(hint) 的去重词，最多 8 个，写入 item['candidates']。
4. sub = Question(number/q.text/q_type/element/inputs[start:end]/banked_blanks=sub_blanks/banked_options/directions 复制)；prompt = prompt_builder.build([sub], directions)；空 → continue；prompt += f"\n本批只包含第 {start+1}-{end} 空，请按这些空号作答，格式：{start+1}. 答案 {start+2}. 答案 ..."；若 used_answers 非空且 directions 匹配 r'\b(?:only\s+once|once\s+only)\b'（re.I）→ 追加 "【已用答案】前面批次已填入：..." 提示。
5. response = ai_client.ask(prompt, stop_requested, screenshot=_question_screenshot([q]))。
6. 无 response：若 end-start > 2 → mid=(start+end)//2，打印 f"    第 {start+1}-{end} 空无答案，拆成两批重试"，pending 前插 [(start,mid),(mid,end)]；否则 retry_prompt = f"【填空】请只回答第 {start+1}-{end} 空，每空一个答案（可以是多词短语），格式：{start+1}. 答案\n{q.text[:1200]}" + 每空 f"\n空{index+1}: 提示 {hint or '无'}；前文 {context[-80:]}"，ask(retry_count=1)。仍无 → f"    第 {start+1}-{end} 空未拿到答案，跳过"，continue。
7. mapping = _parse_numbered_map(response)；每空 ans = mapping.get(global_no) or mapping.get(offset+1) or ""。
8. adjusted_answers, _ = accuracy_controller.apply_to_blank_list(chunk_answers, hints=chunk_hints, banked_options=q.banked_options, enforce_submit_floor=False)。
9. 逐空：ans 空 → 跳过；ans = executor._strip_given_prefix(hint, ans)；orig_clean = _strip_given_prefix(hint, orig_ans)；executor._fill_text_input_verified(inp, ans) 成功 → filled+=1，used_answers.append(orig_clean)；异常打印 f"    空{global_no} 写入失败: {exc[:50]}"。打印 f"    第 {start+1}-{end} 空已处理（累计 {filled}/{total}）"。
10. 返回 filled == total。

_parse_numbered_map(text) (13262-13279)：用 AnswerExecutor._NUMBERED_MAP_MARKER_RE 的所有匹配切片，value = text[match.end():next.start()].strip().strip(' .,;，。；')，非空 → result.setdefault(int(group(1)), value)。无结果 → 逐行 _NUMBERED_LINE_CLEAN_RE.sub('') 后按顺序 1..n 填入。

### 13.2 阅读上下文 / 词汇 / 口语稿（13281-13787）

- _load_reading_context_for_current_page (13281-13312)、_ensure_reading_context_for_ai (13355-13379)、_load_learning_inline (13380-13429)、_load_reading_context(directory_url, unit_idx=None, ...) (13430-13567)：切目录页读取 Unit 学习资料/教材原文并写入 ai_client 材料消息；仅当 _pending_reading_context 非 None 时调用；失败只返回 False 不抛。_unit_label_from_page (13313-13354) 用 re.match(r'(Unit\s*\d+)\s*(.*)', item, re.I) 和 re.sub(r'\W+','',..) 比对单元标题。
- _needs_vocabulary(questions) (13600-13607)：任一 q.needs_speech_script 或 q_type ∈ {FILL_IN, BANKED_CLOZE, TEXT} 且 blank_cjk_hints(q) → True。
- _harvest_from_vocabulary_tab() -> Optional[bool] (13609-13642)：stop → False；tabs=_get_level2_tabs()，<2 → False；找 title lower == 'vocabulary' 的 tab（无 → False）；当前激活 tab 不是 vocabulary 才继续；safe_click 词汇 tab 失败 → False；wait(2.5) 阻断 → None；_harvest_vocabulary()；切回原 tab 失败 → None；wait(2.0) 阻断 → None；True。
- _harvest_vocabulary() -> int (13643-13657)：execute_script(VOCAB_PAIRS_JS) 行列表 → vocab().add_rows(rows)，返回新增条数并打印 f"    词汇表更新 {n} 条（累计 {m} 条）"。
- _speaking_script_for(q, directions='', previous_score=None, item=None) -> str (13658-13729)：图片题 XPath "ancestor::div[contains(@class,'p-oral-personal-state')][1]//div[contains(@class,'oral-personal-state-sentence-container')]//img" 有图但 config.screenshot 关 → ""；limit = q.recording_limit_seconds or recording_limit_for_element(...)；classify = (q.speaking_intent == 'unknown')；prompt = prompt_builder.build_speaking_script(prompt_question, directions, target_seconds=speaking_script_target_seconds(limit, executor.RECORD_MAX_SECONDS * 0.85), classify, previous_score)；item 上下文非空且 != q.text → prompt += f"\n【本条题目上下文】{context[:800]}"；classify → prompt += f"\n【题目音频】{'有' if item.get('url') else '未发现'}"。ask(require_image=bool(images))。classify → parse_speaking_decision(response, speaking_text)；无 decision → ""；q.speaking_intent_was_unknown=True，q.speaking_intent=decision['mode']；'read' → ''。非 classify → _clean_speech_script；若与原文仅字母相同（re.sub(r'[^a-z]','',..)）→ ''。
- _clean_speech_script(text) (13745-13751)：strip；去三反引号 Markdown 围栏（正则 r'^三反引号[a-zA-Z]*\s*|\s*三反引号$'，源码里是字面量三个反引号）；去前缀 re.sub(r'^(口语稿|参考答案|Answer|Script)\s*[:：]\s*','',flags=re.I)；re.sub(r'[*_反引号#>]+',' ')（字符类含反引号）；空白归一。
- _review_speaking_for_record (13730-13743)：低分后重写脚本，返回 {'mode':'answer','script':...} / {'mode':'read','script':''} / None。
- _repair_questions(questions, directions) -> int (13753-13787)：prompt += 修正要求固定文案；选择/匹配/词汇类与多题排序用 _extract_single_answer，其余用全文；executor.execute 成功计数。

### 13.3 预取与排序校正（13881-13991）

- _prepare_media_prefetch(skip_asr=False) (13881-13910)：无视频/音频 → None；parse_all incomplete → None；含 RECORD/ORAL_ALOUD/MY_VOICE_TEXT → None；candidates = 排除 {VIDEO, AUDIO, VOCABULARY_FLASHCARD, SELF_CHECK, DISCUSSION_BOARD, RECORD, ORAL_ALOUD, MY_VOICE_TEXT}；空 → None；存在大填空（FILL_IN/BANKED_CLOZE 且 inputs>8 且非表达词库）→ None；返回 (questions, candidates, directions, signature)。
- _start_answer_prefetch (13912-13919)：prompt 空 → None；打印 f"    后台预取答案（{n} 题，与视频播放并行）..."；AnswerPrefetch(ai_client, prompt, shot, stop_requested, require_image)。
- _normalize_for_match (13929-13933)：lower，弯引号→'，re.sub(r'[^a-z0-9%$.\s-]',' ')，空白归一。
- _reorder_sorting_by_transcript(q, order) (13935-13959)：corpus = normalize(_material_corpus())；每选项文本在 corpus 中 find（>8 词时取前 8 词）；全部命中且位置互异 → 按位置排序；否则 _keyword_positions(corpus, q, order)（keyword_positions 顶层函数）；仍不齐 → 原 order。
- _material_corpus (13921-13927)：ai_client.material_messages 的 content 以 "\n" 连接。

### 13.4 官方答案接口封装（13992-14343）

- 类常量：ANSWER_API_SINGLE_CHOICE_TYPES={SINGLE_CHOICE,LISTENING_CHOICE,VIDEO_CHOICE,VOCABULARY_TEST}；ANSWER_API_FILL_TYPES={FILL_IN,BANKED_CLOZE,LISTENING_FILL_IN,DROPDOWN_SELECT}；ANSWER_API_SUPPORTED_TYPES=上述并集 ∪ {MULTIPLE_CHOICE,TRUE_FALSE,SORTING,LINK_MATCH,MATCHING,PARAGRAPH_MATCH,TEXT}；ANSWER_API_ITEM_KINDS={'choice','true_false','fill','dropdown','sorting','link_match','text'}。
- _answer_api_instance (13992-14001)：已有 self.answer_api 直接返回；config.answer_api_enabled（默认 True）为 False → None；否则懒加载 OfficialAnswerProvider(config, log=print)。
- _answer_api_provider (14003-14012)：instance 为 None、或 not enabled、或 not active、或 abandoned → None。
- _answer_api_url_candidates (14014-14028)：[driver.current_url] + ipublish 页 PublishPlayer.find_frame 的 src。
- _answer_api_prepare(task_label='') (14030-14050)：provider None/未启用 → False；stats['used']=stats['fallback']=0；provider.prepare(driver, candidates) 异常 → f"    官方答案接口准备失败：{exc[:80]}，继续使用 AI" False；ready → True；否则 reason 含 '未能从当前地址解析任务' 不打印，其他 f"    {task_label}：官方答案接口未命中（{reason}），继续使用 AI" False。
- _answer_api_choice_letter (14052-14066)：valid = 选项字母大写（无则 chr(65+i)）；compact = re.sub(r'^[\d\s.、):：\]]+','',text).upper() 直接等于 valid → 返回；re.search(r'(?<![A-Z])([A-Z])(?![A-Z])', compact) 命中 valid → 返回；选项文本 casefold 相等 → 字母；否则 ''。
- _answer_api_choice_letters (14068-14082)：去重收集；任一不在 valid → []。
- _answer_api_fill_answer (14084-14103)：count=answer_count or 1；count==1 → strip 后去 hint 前缀；len(values)!=count → ''；每值去 hint 前缀，空 → ''；sep = '. ' if value[0].isdigit() else '.'；f'{index+1}{sep}{value}' 以 "\n" 连接。
- _answer_api_link_answer (14105-14112)：每值 re.fullmatch(r'\s*\d*\s*[.\-:：)）]?\s*([A-Za-z])\s*', value) 不匹配 → ''；' '.join(f'{position}.{letter}')。
- _answer_api_letter_sequence_answer (14114-14128)：同上正则；count=answer_count or len(values)；不等 → ''；count==1 → 单字母；否则 ' '.join(f'{i}.{letter}')。
- _answer_api_question_answer (14130-14159)：单选类 → choice_letter(values[0])；MULTIPLE_CHOICE → ' '.join(letters)；TRUE_FALSE → 首个 PublishAnswerExecutor.normalize_true_false 非空；SORTING → 字母数==选项数且全合法 → ' '.join(upper)；LINK_MATCH → link_answer；MATCHING/PARAGRAPH_MATCH → letter_sequence；填空类/TEXT → fill_answer；其他 ''。
- _answer_api_question_slots (16161-16180)：SORTING → len(options) or 1；LINK_MATCH → right 侧 item 数；填空/匹配/文本类 → answer_count or len(inputs) or len(banked_blanks)；否则 1。
- _answer_api_convert(questions, values) (14182-14211)：values 长度 != 题数且 sum(slots)==len(values) → 按 slots 切片取每片首个 item（片内任一为空 → None）；否则 None；单题 slots>1 且 len(values[0])!=slots → None；任一转换结果为空 → None。
- _answer_api_align(provider, questions, group_index=None) (14213-14236)：counts = [slot_count]（等于题数）否则 [slot_count, q_count]；group_index 非 None → provider.answers_for(group_index, count)，否则 provider.peek_aligned(count)；convert 成功 → (index, converted)。
- _answer_api_reset_tab (14238-14242)：provider.reset()；_answer_api_tab_prepared=False。
- _answer_api_ensure_prepared (14244-14252)：未 active 且未 _answer_api_tab_prepared → 置 True 并 _answer_api_prepare('')；返回 _answer_api_provider()。
- _answer_api_covers_current_page (14254-14291)：仅预判：有活跃录音题/存在不支持题型/对齐失败 → False。
- _answer_api_page_answers (14293-14314)：不支持题型 → abandon('本页含接口未覆盖的题型')；对齐失败 → mark_fallback + abandon('本页题目无可用官方答案（主观题或结构不匹配）')；成功 → consume(index)。
- _answer_api_publish_answers(questions, group_index=None) (14316-14332)：不支持 → mark_fallback None；对齐失败 → mark_fallback None；成功 consume。
- _answer_api_report (14334-14343)：used 或 fallback > 0 → f"    官方答案接口：直接作答 {used} 个大题，回落 AI {fallback} 次"。

### 13.5 新版播放器：范围、题组调度、作答、测验（15045-17017）

**范围准备 _publish_prepare_scope(task_name='', timeout=45.0) (16375-16434)**：_publish_scope=None；deadline=now+45；retryable = task_name 非空且不以 'quick_current_page_' 开头；reason='未能进入任务内容'。循环直到 stop 或超时：route=当前 url；frame=PublishPlayer.find_frame；None → ValueError('无法定位内容 iframe')；anchor=unquote(urlsplit(frame.src).fragment)；PublishFrameContext 未进入 → ValueError('未能进入内容 iframe')；quick 模式 → scope=PublishTaskScope.capture_visible(driver) 且 scope.select(collect_groups()) 为空 → ValueError('当前可见题块尚未加载出题目组')；否则 scope=PublishTaskScope.capture(driver, anchor)；route 含 '/course-v3:' 且无 start_anchor → ValueError('新版任务没有明确的正文锚点')；task_name 与 scope.title 归一化（re.sub(r'\s+',' ') + casefold）不等 → ValueError(f'打开的任务“{scope.title}”与勾选的“{task_name}”不一致')；url 变化 → ValueError('任务仍在切换中')；成功 → 记录 _publish_scope/_publish_scope_url，打印 f"    作答范围：{scope.title or '当前独立题目页'}，到本任务末尾即停止" True。异常 → reason；anchor_missing = reason 含 ANCHOR_MISSING_REASONS=('找不到当前任务正文锚点',)；连续缺失 ≥15.0s 且 retryable 且未 reopened → reopened=True，打印 "    阅读器未渲染出任务锚点，改用新标签页重新打开..."，_publish_open_task_in_new_tab() 成功 → deadline=max(deadline, now+30)，wait(5.0)；wait(0.3)。超时 f"    无法确认当前任务范围：{reason}，停止当前任务" False。

_publish_recover_scope (16442-16459)：范围内 0 组时；_publish_scope_recoveries<2 → _expand_task_content(max_steps=10, wait=0.3)；重新 collect_groups + select。_publish_reveal_more_groups (16468-16492)：无组 → 首次 _expand_task_content(max_steps=4, wait=0.25)；有组 → 最后一组 scrollIntoView(block:'end')，wait(1.2)，组数增加 → True。

**_publish_process_next_group() -> str (16667-16768)**：dismiss_rules_popup；PublishFrameContext 未进入 → diag 'iframe_failed'，'error'；groups=collect_groups()；空 → diag 'no_groups'/'body_not_rendered'，打印原因，'done'；scoped=_publish_scoped_groups(groups) ValueError → 'error'；空 → _publish_recover_scope；范围外组记日志；collect_passages → ai_client.add_passage_if_new；遍历：kind ∈ ANSWER_API_ITEM_KINDS → answer_index+=1；'skip' → 日志 continue；'unknown' → diag；group_submitted → 日志 continue；key ∈ _publish_processed_groups → continue；'upload' → 打印 f"    需要手动上传附件的题目组: {type}"，加入已处理，'skipped_upload'；'ai_oral' → "    AI 口语对话需要在平台内完成"，'skipped'；'record' 且 should_skip_publish_group_fast(type, skip_mode) is True → f"    已按配置（{mode}）跳过跟读/录音题目组: {type}"，'skipped_record'；否则 pending=(state,key,answer_index) break。无 pending → 'done'。outcome = _publish_answer_group(...)：'submitted'→'answered'；'rejected'/'rate_limited'/'skipped_record'/'skipped_no_ai'/'skipped' 原样；其他（含 False）→ 'error'。

**_publish_answer_group(group, group_type, key, answer_index=None) (16770-17017)**：
1. 不在范围 → False；reveal_group 失败 → False；scrollIntoView(center)；sleep(0.4)；_wait_group_rendered(12s) 失败 → diag 'render_failed'，加入已处理，'skipped'。
2. questions = parse_group(group, group_type, 1)；空 → 'skipped'；len(questions) != len(_question_nodes(group)) → "    本组有小题未能解析，不提交" False。
3. 全部 should_skip_record_question → 'skipped_record'。
4. 全 RECORD：需口语稿且无 AI → 'skipped_no_ai'；_publish_prepare_media(group) 失败 → False；逐题 refresh/rebind/select（失败 → False）；publish_record_uploaded → filled+=1；needs_speech_script → oral_sentence_scoop_group 用固定翻译 prompt；否则 build_speaking_script(target_seconds=speaking_script_target_seconds(limit, 89.0), classify)；AI 无稿 → False；classify → parse_speaking_decision，无 → False；'answer' 且非 scoop → _clean_speech_script 且与原文相同 → ''；'answer' 无稿 → False；executor.execute(question, answer) 成功 → filled+=1。
5. 非全 RECORD：provider active 且未 abandoned → official=_answer_api_publish_answers(questions, answer_index)；有 → _prepare_media(skip_transcription=True)，apply_to_items(enforce_submit_floor=True)，_exact_official_mode=True 逐题 execute；无 → 无 AI → 'skipped_no_ai'；_prepare_media(False) 失败 → False；prompt=_publish_build_group_prompt；ai_response 空 → "    AI 未返回答案" False；prepared=_publish_prepare_answers；apply_to_items(enforce_submit_floor=True)；逐题 execute。
6. filled != len(questions) → "    本组未完整填写，不提交，停止当前任务以免留下半成品" False。
7. 提交：PublishPlayer.reset；dismiss_rules_popup；重新进入 iframe；relocated=find_group_by_key(key)；_wait_group_rendered(6s) 失败 → 'skipped'；不在范围 → False；button=find_submit_button；submitted_before=_publish_submitted_count()；group_index；executor.submit(group, timeout=30.0, resolver)：
   - 失败：last_rate_limit_code 或 _submit_rate_limit_code(driver) 命中 → _last_tab_outcome='rate_limited'，f"    平台限制提交频率（{code or '600001/600002'}），停止当前任务"，'rate_limited'；last_rejection → f"    平台拒绝提交（{rejection}），该组保持未提交状态并继续后面题目"，'rejected'；已批改数增加 → 视为成功；否则 _publish_confirm_graded_after_reload(group_index, key)；仍失败 → "    提交失败或未进入已批改状态" False。
8. 成功 → 加入 _publish_processed_groups，"    本组已提交"，'submitted'。

**_publish_prepare_media(group, skip_transcription=False) (17172-17211)**：wrappers = CSS '[data-lexical-node-type="insert-audio"], [data-lexical-node-type="insert-video"]'；无 media → "    音视频播放器未加载，不提交" False；play_material 失败 → "    未能确认音视频播放，不提交" False；skip_transcription → 下一个；视频先 _fetch_publish_subtitle_transcript（有 → add_video_transcript_if_new）；否则 url（视频 data-video-url / 音频 src）scheme ∉ {http,https} → "    未找到可下载的音视频材料，不提交" False；transcribe(url.split('#')[0], language='en') 空 → "    音视频转写失败，不提交" False。

**_publish_build_group_prompt (17266-17272)**：prompt_builder.build + _publish_fill_format_hint + (group_type=='fill_blanks_dropdown_group' 或 kind=='dropdown' → _publish_dropdown_options_prompt)。_publish_fill_format_hint (17244-17264)：填空/下拉题 <2 或总空 <2 → ''；否则固定文案 + f"小题{n} 的局部空号 1..{count} 对应整组空号 {off+1}..{off+count}"。_publish_dropdown_options_prompt (17213-17242)：每空 collect_dropdown_options，写入 banked_blanks/banked_options；文案 "\n【空位候选】每个空只能从下列候选中选择，尽量按原样（含大小写）作答：\n" + 行。

**_publish_prepare_answers (17274-17294)**：total_blanks = FILL_IN/DROPDOWN_SELECT 的 answer_count 之和；逐题 _publish_answer_text(q, resp, blank_offset, total_blanks)，FILL_IN 再 _normalize_fill_answer_capitalization；返回 [(q, answer or '')]，stop/出范围 → None。_publish_answer_text (17312-17327)：SINGLE/MULTIPLE/TRUE_FALSE/SORTING → _extract_single_answer；LINK_MATCH → re.findall(r'(?<![\d.])(\d{1,2})\s*[.\-:：)）]\s*([A-Za-z])(?![A-Za-z])') → ' '.join(f'{n}.{letter}')；FILL_IN/DROPDOWN → _sanitize_fill_answer；blank_offset 或 total>count → _shift_blank_answer。
- _sanitize_fill_answer (17336-17339)：_strip_trailing_ai_notes；re.sub(r'(?<=\d\.)\s*\(\s*\d+\s*\)',' ')；空白归一。
- _normalize_fill_answer_capitalization (17353-17359)：_parse_banked_answer(answer,count) → _capitalize_sentence_initial_answers → _format_numbered_blank_answers。
- _capitalize_sentence_initial_answers (17361-17383)：位置 0 或前缀末字符 ∈ _SENTENCE_END_PUNCT='.!?。！？' 且不匹配 _NON_SENTENCE_END_ABBREV_RE=r'(?:^|[\s(\["'“‘（,/、])(?:e\.g|i\.e|vs|cf|approx|vol|pp)\.$' → 首字母大写。
- _format_numbered_blank_answers (17341-17351)：跳过空值；sep = '. ' if text[0].isdigit() else '.'；' '.join(f'{i+1}{sep}{text}')。
- _shift_blank_answer(answer, offset, count, total) (17386-17391)：parse_count=max(offset+count,total)，取 [offset:offset+count] 重新编号。

**翻页/新标签**：_publish_advance_page (17393-17409)：_publish_click_next 后最多 20 次 ×0.5s 检查 url 或 body innerText 长度变化。_publish_click_next (17493-17511)：先 iframe 内后外壳层，点击后 sleep(2.5)。_publish_find_next_button (17513-17535)：keywords=('下一节','下一课','下一题','下一页','下一个','next')；blocked = PublishPlayer.SUBMITTED_KEYWORDS + ('提交','上一')；CSS 'button, a, [role="button"], div[class*="btn"], div[class*="next"]' 前 500 个可见可用元素，文本+aria-label+title lower 匹配。_publish_open_task_in_new_tab (17417-17452)：switch_to.new_window('tab') → _publish_rearm_new_tab（重新注入 webdriver 伪装、RECORD_MIC_BOOTSTRAP_JS、_apply_background_keepalive）→ get(url)；关闭旧标签（window.onbeforeunload=null）。

**单元测试 _publish_process_quiz() (16242-16374)**：CSS '[data-lexical-node-type="quiz-paper-link"]'；范围内且属于范围（_publish_quiz_link_belongs_to_scope）；0 → None；>1 → "    当前任务包含多个测试，请手动处理" False；无 AI → 'skipped_no_ai' False；点 '[class*="coverContainer"]'；等 '[class*="acknowledge_btn__"]' 或 'iframe[src*="/learner/testing/"]'（15s）；进入 iframe 等 '[data-ipublish-question-group-type]'（20s）；_wait_quiz_groups_rendered(6s)；body 含 '最终得分'/'再次作答' → True；遍历组：rich_text_read_group 收集段落；kind ∉ QUIZ_SUPPORTED_KINDS={'choice','true_false','fill','dropdown','text','sorting','link_match'} → f"    单元测试暂不支持题型: {type}" False；解析失败/已有答案（_publish_quiz_has_existing_answer）/填空 blank_count != len(inputs) → "    测试已有作答或题目解析失败，保留当前进度" False；translation_group 不带段落。逐组：ai_client.force_reset('单元测试题组')；add_passage_if_new；_prepare_media；prompt=_publish_build_group_prompt(kind)；ask；_publish_prepare_answers；apply_to_items(enforce_submit_floor=False)；逐题 _slide_carousel_to_group + execute（失败 → "    测试未完整填写，保留当前进度" False）。完成判定：body 含 '答题卡共计' → re.search(r'答题卡共计\s*(\d+)\s*题\s*(\d+)\s*/\s*(\d+)') 三数相等且非 0，否则 executed_count==total_questions。提交 XPath "//button[.//span[normalize-space(.)='提交']]" 或 "//span[normalize-space(.)='提交']" 点最后一个；_publish_confirm_and_wait_quiz_graded(frame, pre_submit_round, pre_submit_text=text)；_finalize_quiz_score_submit(frame) is False → "    单元测试已完成本轮判分，但最终「成绩提交」失败，请手动确认" False；"    单元测试已提交并生成成绩" True。异常 f"    单元测试处理失败: {type}: {exc[:100]}" False。

**常量**：PUBLISH_VOCAB_CONTEXT_HINTS=('vocabulary','vocab','pronounc','phonetic','word-audio','word_audio','audio-icon','speaker')；PUBLISH_MEDIA_MAX_PASSES=3；_SUBTITLE_SAFE_HOST_RE=r'^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+$'；_VTT_TIMING_RE=r'^(?:\d+:)?\d{1,2}:\d{2}[.,]\d{1,3}\s*-->\s*(?:\d+:)?\d{1,2}:\d{2}[.,]\d{1,3}(?:\s|$)'；_EN_LANG_RE=r'^(?:en|eng|english)(?:[-_][a-z0-9]+)*$'；_EN_LABEL_RE、_ZH_OR_BILINGUAL_RE、_VOCAB_SECTION_RE=r'vocabulary|glossary|words?\s*(?:and|&)\s*expressions?|new\s+words?|word\s*list|词汇|生词'、_LISTENING_SECTION_RE=r'listening|audio|dictation|speaking|read\s+aloud|shadowing|听力|跟读|听写'（均 re.I，15183-15187）；QUIZ_DROPDOWN_PLACEHOLDERS={'请选择','选择','select','choose','pleaseselect','pleasechoose','selectone','selectanoption','chooseone','chooseanoption'}。

### 13.6 老播放器辅助（17493-17910、18072-18291）

- solve_current_page(chapter_name='unknown') (17575-17619)：重置 _publish_processed_groups/_inline_learning_tried/_reading_ctx_tried/_pending_reading_context，accuracy_controller.reset()，ai_client.force_reset(f"{chapter}_quick_current_page_{ts}")；body 文本 lower 含 'collocation' 或 'from the texts' → _pending_reading_context={'mode':'current_page'}；调用 _process_current_tab_content(chapter, quick_tab_name, 0, 0)。
- _find_next_question_button (17621-17665)：选择器序列 '.next-question-btn:not(.disabled)', '.btn-next:not([disabled])', 'button.next:not(.disabled)', '.pagination-next:not(.disabled)', '.question-next:not(.disabled)', '.action.next:not(.disabled)', '.submit-bar-pc--btn-next:not(.disabled)', '.next-btn:not(.disabled)', '[class*="next"]:not(.disabled)', '.question-common-course-page a.btn', '.question-common-course-page .btn', 'a.btn', 'a[class*="btn"]'；可见可用且 text/aria-label 含 ['下一题','下一步','next','下一页','next question']；兜底遍历 'button, a' 排除含 submit/提交。
- _generate_content_hash_from_direction (17667-17681)：ipublish → md5(url)[:16]；否则 '.abs-direction','.layout-direction-container','.direction-container' 文本 md5[:16]；无 → "empty"。
- _generate_content_hash (17683-17708)：ipublish → md5(url)；'.abs-direction','.layout-direction-container','.discussion-title' 文本；否则前 3 题 f"{number}:{text[:30]}"；否则 body.text[:300]；异常 "empty"。
- _generate_questions_signature (17548-17573)：空 → "empty"；每题 f"{number}:{q_type.name}:{text 空白归一}:{'|'.join(opt.text[:30] for opt in options[:4])}:{page_progress}"（RECORD/ORAL_ALOUD 用 record_items 的 prompt|text；RECORD/VIDEO 取 '.comp-question-progress .percent' 的 style.width）；md5[:16]。
- _extract_single_answer(ai_response, n) (17537-17546)：_extract_answer_by_number；有 → 返回；整体匹配 NUMBER_PREFIX_PATTERN → ""；按行取第 n 行；否则 ""。
- _get_level1_tabs (17710-17726)：Selectors.LEVEL1_TABS，title 去重且 len<50，is_active = class 含 'activity'。_get_level2_tabs (17728-17754)：容器 '.pc-header-tasks-container','.pc-header-tasks-layout'，同规则。
- _extract_passage (17756-17776)：'.question-common-abs-material','.text-material-wrapper','.reading-passage','.passage-content'，无 video 子元素且 len(text)>200。
- _handle_confirm_dialog() (17778-17849)：JS 扫描可见 '[role="dialog"], .ant-modal, .ant-modal-confirm, [class*="modal"], [class*="dialog"]'（从后向前）：isValidationError=/还有.*没有作答|请完成后提交|请先作答|字数不足|不能少于|请先上传/；isInfoOverlay=/本单元学习时间|学习截止时间已过|是否必修/ 或含 '.system-info-cloud-ok-button'；点击 'system-info-cloud-ok-button' 或 /我知道了|确定|确认|ok/i 或第一个按钮 → {kind:'validation_error'|'info_overlay', text[:120]}；其他 → 跳过 /取消|cancel|关闭|close|返回/i，点 /确认提交|确认|确定|提交|我知道了|继续|ok|submit/i → {kind:'confirm'}；点击后 wait(1)；无 → False。
- _page_needs_answer (17851-17868)：ANSWER_WIDGET_SELECTORS(2799-2812+：'.question-common-abs-choice','.option-wrapper .option','.option-wrap','.banked-options','.fe-scoop','.question-common-abs-scoop','.comp-abs-input input','.question-inputbox','.question-common-abs-reply','.question-common-abs-textmatch .input-wrapper','.record-icon.button-record','.button-record','.p-oral-personal-state-flow-wrapper .button-start',...) 任一可见 → True。
- _skip_transcription(tab_name) (17880-17889)：title 含 SKIP_ASR_TITLE_KEYWORDS=('skill','技能') 之一 → retry=0.6 否则 0；最多 3 次：_page_needs_answer() → False；无 retry 或第 3 次 → break；sleep(retry)；True。
- _preprocess_audio_if_needed(tab_name, l1_idx, l2_idx, skip_transcription=None, on_transcript=None) (18072-18135)：stop → False；有视频 → True；skip 未定 → _skip_transcription；skip → "   该页不需要作答，跳过音频转写" True；有录音按钮或 AudioStrategy.is_audio_only_page → True；无音频 → True；urls = _extract_audio_urls_from_page()；空 → "   未找到有效音频URL，停止当前任务" False；_processed_audio_context 变化则清空 _processed_audio_tabs；pending = 未处理 url（去 # 片段）；逐个 transcribe(url, language='en')，空 → "   音频转写为空" False；add_audio_transcript_if_new；on_transcript('audio')。
- _has_audio_on_page (18137-18158)：audio 可见或有 src；或 '.audio-material-wrapper, .question-audio'；或 direction 文本含 ['listen','audio','hear','talk','conversation'] 且 _extract_audio_url_from_page 非空。
- _has_video_on_page / _preprocess_video_if_needed(tab_name, l1_idx, l2_idx, skip_transcription=None, on_transcript=None) (18182-18291)：视频存在时先播放并等待完成，skip_transcription 决定是否转写字幕/音频；转写失败 → False（同音频分支结构）。


## 14. unipus_helper 辅助模块：接口 / 事件 / 回调契约（unipus_helper/）

### 14.1 WorkbenchController（unipus_helper/workbench_controller.py，112-1446）

**职责**：GUI（QML / LayUI-WPF / Android）与 AISolver/UCampusBot 之间的唯一编排层；持有任务列表、选择集、学习时长计划（study plan）、日志环形缓冲、操作线程。Rust 中对应"应用服务层"（controller + 状态机 + 快照）。

**构造 `__init__(driver=None, solver=None, bot=None, app_globals=None)`（113-147）**：从 app_globals 取 logger、gui_log_queue（默认 queue.Queue()）、WebDriverWait、EC、By、NoSuchElementException、WebDriverHelper（118-119）。字段：_lock=RLock；_closed/_stop_requested=Event；_tasks=[]；_selected=set()；_logs=[]；_log_id=0；_ready=False；_operation=None；_worker=None；_study_plan=None；_study_paused=False；_study_submitting=False；_study_skip_requested=Event；_study_state_path=PROJECT_ROOT/study_session.json（无 PROJECT_ROOT 则 None，149-153）；_load_study_plan()；_status="正在登录"；_error=""；_exclude_ungraded=False；_completed=0；_total=0；_api_testing=False；(_api_status,_api_ok,_api_fail)=("未检测",False,False) 或 ("未配置 API",False,False)；_update={}；后台线程 "workbench-logs" 跑 _collect_logs。

**日志子系统**：
- log_level(message) (24-34)：casefold 后含 ("失败","异常","错误","阻断") 或匹配 `\b(error|exception|traceback|fatal)\b` → "error"；含 ("警告","重试","超时","跳过","待上传","手动上传","未找到","未能","没有找到","请手动") 或匹配 `(未|没有).{0,6}(完成|成功|提交|就绪)` 或 `\b(warning|warn|retry|timeout|skipped)\b` → "warning"；含 ("成功","完成","就绪","已提交") → "success"；其余 "info"。
- _collect_logs (442-450)：gui_log_queue.get(timeout=0.5)，strip 后为空或全部字符 ∈ {"=","*","-"," "} 的丢弃；否则 _add_log(message, log_level(message))。
- _add_log (434-440)：先 _redact；日志条目 {"id": 自增, "time": HH:MM:SS, "message", "level"}；只保留最近 500 条。
- _redact (426-432)：把 config.password/api_key/token_full/username 非空值替换为 "••••"。

**snapshot() -> dict (452-485)**（GUI 轮询唯一数据源）：{"version": APP_VERSION, "updateAvailable": bool(_update.available), "latestVersion", "updateUrl", "ready", "busy": _operation is not None, "operation", "status", "error", "excludeUngraded", "debug": bool(DEBUG_MODE), "tasks": [...], "logs", "account", "model": config.model or "未配置", "apiConfigured", "apiTesting", "apiStatus", "apiOk", "apiFail", "progress": {"completed","total"}, "study": _study_snapshot()}。
- tasks 每项：{"id", "title": l1_title or display, "unit": unit_label or "当前单元", "unitName": unit_name, "section": section or l2_title or "课程任务", "required": bool(is_compulsory), "scored": is_scored, "score", "score_abnormal": bool, "progress", "status" (默认 "unknown"), "statusText": status_text, "uploadNotes": list(upload_notes), "leaves": _leaf_summary.leaves or [], "leafSummary": _leaf_summary 去掉 leaves, "selected": id in _selected}。
- account (469)：username 长度 >7 → f"{username[:3]}••••{username[-4:]}"；非空 → "已连接账号"；空 → "未连接账号"。
- _study_snapshot (487-534)：plan 非法 → 全零默认 {available False, running False, paused False, submitting False, autoSubmit False, muteMedia True, canResume False, pendingSubmit False, current 0, segments 0, elapsedMs/totalMs/remainingMs 0, 文本 "0:00", taskTitle ""}；有 plan：index=clamp(current_index,0,len)；elapsed=Σ segments.elapsed_ms；total=total_ms；remaining=max(0, target_ms-elapsed_ms)；kind=="current" → canResume=ready；否则 canResume = ready 且 (course_key 为空或任一任务 course_key 相等) 且 index 之后的 task_key 全部可在 _tasks 中找到；available = segments 非空且 index<len；running = _operation ∈ {"study","study_resume"}；pendingSubmit = segment.submit_state=="pending"。
- _study_format_time(ms) (310-314)：seconds = ceil(ms/1000)；有小时 "H:MM:SS" 否则 "M:SS"。

**任务选择 API**（返回 {"ok": bool, "error": str}）：
- set_selection(ids, selected) (536-546)：_operation 非空 → "请先停止当前操作，再调整任务。"；ids 非字符串列表 → "任务选择无效。"；valid = 全部任务（取消选择时）或 selectable_task(t, _exclude_ungraded) 的任务；chosen = set(ids) & valid。
- select_tasks(mode, ids) (548-561)：mode ∈ {"all","required","pending","none"} 否则 "选择方式无效。"；_operation 非空 → "当前操作进行中。"；先从 _selected 去掉 scope 内全部，mode != none 时加入 scope 内满足 selectable_task 且 (mode==all 或 is_compulsory) 且 (mode != pending 或 status != "done") 的任务。
- set_exclude_ungraded(enabled) (563-570)：开启时从 _selected 移除 is_scored is False 的任务。

**start_action(action) (572-602)**：action ∈ {"scan","scan_unit","run","quick","study","study_resume"} 否则 "无法识别此操作。"；_closed 或 not _ready 或 _operation → "请等待登录或当前操作完成。"；run 且无选择 → "请先选择至少一项任务。"；study* 且无 plan 或 segments 为空 → "请先设置学习时长并选择任务。"；study_resume 且 current_index >= len(segments) → "学习时长计划已经完成，请清除后创建新计划。"；_operation = "study" if action.startswith("study") else action；_total = len(_selected)（run）/ len(segments)（study*）/ 0；_stop_requested.clear()；study* 时清 _study_skip_requested、_study_paused=False、_study_submitting=False；solver.clear_stop()；_status = "正在扫描"/"正在学习"/"正在处理"；启动线程 "course-operation" 跑 _run_operation(action)。

**_run_operation(action) (604-660)**：
- scan/scan_unit：tasks = scan_tasks(current_unit_only = action=="scan_unit")；stopped = _stop_requested.is_set() or solver._should_stop()；无任务且未停止 → RuntimeError("没有找到课程任务。请先在浏览器中打开课程目录，再重新扫描。")；有任务 → 重新编号 id=f"task-{index}"，_tasks=tasks，默认 _selected = is_compulsory 且 status!="done" 且 selectable_task 的任务；日志 "扫描完成，共发现 N 项任务。"（success）；停止 → "扫描已停止。"（warning）。
- study* → _run_study_plan()。
- run → solver.process_selected_tabs(selected, on_task_done=_task_done, on_task_skipped=_task_skipped, on_task_unconfirmed=_task_unconfirmed)。
- quick → solver.processed_hashes.clear()；solver.solve_current_page() 为 False 且未停止 → RuntimeError("当前页面未处理完成，请查看运行日志。")。
- 正常结束：_status = "已停止"（stopped）或 "就绪"；study* 时 _study_paused = stopped and plan；未停止且全部完成 → _study_plan=None；_study_submitting=False；_persist_study_plan()。
- 异常：_closed 时直接返回；日志 error；_status="需要检查"；_error=_redact(exc)[:250]；study* → _study_paused=True、_study_submitting=False、持久化。
- finally：_operation=None。

**回调契约（AISolver → Workbench）**：
- _task_done(task) (1313-1320)：task.status="done"；_selected.discard(id)；_completed+=1；日志 f"已完成：{l1_title}" + ("，得分 {score:g}"（session_score 为数值）或 "，本次未读到成绩"），success。
- _task_skipped(task) (1322-1333)：_selected.discard；_completed+=1；skip_reason "record" → "已跳过（跟读/录音任务，保留未完成）：…" warning；"upload" → "待你手动上传（助手无法完成，已取消勾选）：…" warning；"no_ai" → "已跳过（未配置 AI 接口，保留未完成）：…" warning；否则 "已跳过（无需作答）：…" info。
- _task_unconfirmed(task) (1335-1349)：status="unknown"，status_text="待确认"，重新加入 _selected；unverified_reason "stopped" → "已停止，未核对平台状态，已重新勾选"；"error" → "平台状态核对异常，已重新勾选"；否则 "平台未确认完成，已重新勾选"；日志 f"未确认完成（{detail}）：{l1_title}" warning。
- on_task_open(task, position, total) → 由学习时长 plan 注入 segment_opened（见下），返回 False 表示放弃该任务。

**AISolver/UCampusBot 被依赖的成员**（Rust 须提供）：solver.clear_stop()、solver._should_stop()、solver.request_stop()、solver.processed_hashes（可 clear）、solver.solve_current_page()、solver._task_page_has_marker(text)、solver.process_selected_tabs(tasks, on_task_done, on_task_skipped, on_task_unconfirmed, on_task_open=None, study_submit=False)、solver._last_tab_outcome、type(solver)(driver, config) 重建；bot.config.{username,password,api_key,base_url,model,token_full,update_check}、bot.restart_browser()、bot._login()、bot.request_shutdown()；app_globals 另需 PROJECT_ROOT、APP_VERSION、DEBUG_MODE、PublishPlayer(find_frame)。

**学习时长（study plan）**：
- 持久化 _persist_study_plan (203-221)：path=PROJECT_ROOT/study_session.json；plan 为 None → 删除文件；否则写 .tmp 后 os.replace（原子）；JSON 字段 {"version":1,"kind":"batch"|"current","minutes","total_ms","auto_submit","mute_media","current_url","current_title","course_key","current_index","segments":[{"task_key","title","target_ms","elapsed_ms",可选 "submit_state"∈{pending,done,failed,skipped},"skipped":true}]}。
- _load_study_plan (155-201)：segments 中无 task_key 的跳过；target_ms=max(1,int)；elapsed_ms=clamp(0..target_ms)；submit_state 仅接受 pending/done/failed/skipped；有 segments 才恢复；current_index=clamp(0..len)；total_ms=max(1,int)；minutes=max(1,int) 或 total_ms//60000；mute_media 缺省 True（仅 False 为假）；恢复后 _study_paused=True。
- _study_task_key(task) (224-234) = json.dumps([unit_label or unit_name, _unit_id or "index:"+_unit_idx, section or l2_title, l1_title or display, _name_occurrence], separators=(",",":"))。_study_course_key(task) (237-245)：_directory_url 匹配 `/resource-detail/([^/?#]+)` → "resource:"+g1；匹配 `[?&]courseResourceId=([^&#]+)` → "resource:"+g1；否则 url.rstrip("/")。
- _current_study_page_info (247-295)：JS 取 location.href 与首个可见标题（'h1, h2, [class*="taskTypeName"], [class*="task-title"], [class*="taskTitle"]'，否则 document.title）；页面需满足 solver._task_page_has_marker("") 或 PublishPlayer.find_frame(driver) 非空（有 _task_page_has_marker 时）；否则 querySelector('[data-question-id], [data-ipublish-question-group-type], .editor-content, .question-common-course-page, .layoutBody-container, .layout-reply-container, .question-common-abs-reply, .oral-study-sentence, .question-video-dub-pc, [class*="questions--question"], iframe[src*="uexercise.unipus.cn"]')；不满足 → None。
- create_study_plan(minutes, auto_submit=False, mute_media=True) (662-725)：minutes 非 int → "请输入有效的学习时长。"；不在 1..1440 → "学习时长需在 1–1440 分钟之间。"；_closed/未 ready/有操作 → "请等待登录或当前操作完成。"；已有未完成 plan → "已有学习时长进度，请先继续上次或清除进度。"；无选中 → "请先选择至少一项任务。"；选中任务 course_key 多于 1 个 → "所选任务来自不同课程，请只选择同一课程的任务。"。算法：total_ms=minutes*60000；minimum=45_000；maximum=720_000；unique=去重 task_key 保序；若 len(unique)>1 且 total_ms>=minimum 且 total_ms//len(unique)<minimum → count=clamp(total_ms//minimum,1,len(unique))，chosen_keys=[unique[min(len(unique)-1, (i*len(unique))//count)] for i in range(count)]；若 len(unique)>1 且 total_ms<minimum → [unique[0]]；否则全部。rounds=1；若 chosen_keys 且 total_ms/len(chosen_keys)>maximum → rounds=min(ceil(total_ms/(n*maximum)), max(1, 200//n))；order=chosen_keys*max(1,rounds)，截断到 200；weights=[max(0.2, 1+uniform(-0.18,0.18))]；targets=[max(1, round(total_ms*w/Σw))]；末项补差；再补 targets[0]；plan={"version":1,"minutes","total_ms","auto_submit","mute_media","course_key","current_index":0,"segments":[{"task_key","title","target_ms","elapsed_ms":0}]}；_study_paused=True；持久化；start_action("study")。
- create_current_study_plan(minutes, auto_submit, mute_media) (727-755)：同参数校验；page=_current_study_page_info() 为 None → "请先在浏览器中打开一个已加载的课程题目页。"；plan kind="current"，single segment task_key="__current_page__"，target_ms=total_ms，current_url/current_title。
- resume_study (757-765)：无 plan → "没有可以继续的学习时长进度。"；kind=="current" 且当前页 url != current_url → "请切回开始计时的题目页，再继续学习时长。"；start_action("study_resume")。pause_study(paused) (767-777)：_operation != "study" → "当前没有正在运行的学习时长。"；暂停时 _study_submitting → "正在作答提交，暂时不能暂停计时。"；日志 "学习时长已暂停。"/"学习时长已继续。"。skip_study_segment (779-786)：同样要求 _operation=="study"；_study_submitting → "正在作答提交，暂时不能跳过。"；置 _study_skip_requested。clear_study_plan (788-799)：_operation ∈ {"study","study_resume"} → "请先停止当前学习时长，再清除进度。"；无 plan → ok；否则置 None、持久化（删除文件）、日志 "已清除学习时长进度。"。
- _wait_study_page_ready(timeout=45.0) (801-833)：循环至 deadline：_stop_requested 或 _study_skip_requested → False；JS：body 存在且 readyState!="loading"、无 '[class*="unitTabScrollContainer"]'，且 selectors ['.layoutBody-container','.question-common-abs-question-container','.question-abs-question','.question-common-course-page','.oral-study-sentence','.p-oral-personal-state','[class*="question-container"]','[class*="playerContent"]','video','audio'] 任一可见或 body.innerText.trim().length>80 → True；每轮 _stop_requested.wait(0.25)；超时 RuntimeError("题目页面未就绪，学习时长已暂停并保留进度。")。
- _set_study_media_muted(muted) (835-901)：JS 递归（含同源 iframe）安装 MutationObserver 把 audio/video.muted=true 并保存原状态到 node.__unipusStudyAudioState，窗口级 win.__unipusStudyMediaMute；unmute 时断开观察器并恢复。_study_resume_media(mute) (903-932)：每个文档仅恢复第一个可播放的 video/audio（audio 需有 src），paused 则 play()。_study_keep_alive (934-953)：在视口中心派发 mousemove，并 scrollBy(0,1) 再 scrollTo(0,before)。
- _redistribute_study_time(segment_index, segment) (955-983) -> unspent_ms：segment.skipped=True，target_ms=elapsed；后续段按剩余(target-elapsed)权重分配 unspent（末段补差）；无后续段 → plan.total_ms -= unspent；current_index=segment_index+1；_completed 同步；持久化。
- _run_study_plan (985-1209)：kind=="current" → _run_current_study_segment；否则校验 course_key 一致（否则 "当前扫描的课程与学习时长进度不一致，请切回原课程并重新扫描。"）、后续 task_key 全部存在（否则 "学习时长进度中的课程任务未找到，请重新扫描课程目录后继续。"），异常时 _study_paused=True 并持久化。逐段：solver.process_selected_tabs([task], on_task_done, on_task_skipped, on_task_unconfirmed, on_task_open=segment_opened, study_submit=auto_submit)；finally 解除静音。segment_opened：等页面就绪（_study_skip_requested → 重新分配并 "已跳过当前学习时长分段，剩余时长已重新分配。" 返回 False；超时且未停止 → RuntimeError("题目页面未就绪，学习时长已暂停并保留进度。")）；pending 提交（submit_state=="pending"）→ 直接返回 auto_submit 并日志 "恢复挂满后的待提交任务，跳过重复计时。"；计时循环：每 0.25s，paused 则不累计；delta>30_000ms → 日志 "检测到页面或系统暂停，已跳过挂起时段。" 且 delta=0；每 5s 或到点持久化；keep_alive 间隔 uniform(45,90)s；到点 → elapsed=target；auto_submit → submit_state="pending"，否则 current_index+1、_completed+1；_status "学习时长完成" + (" · 正在作答提交")；日志 "已达到本段学习时长" + ("，开始作答并提交。" 或 "。")；返回 auto_submit。后处理：停止 → _study_paused=bool(plan) 持久化返回；skipped_by_user → continue；not opened or not timer_completed → RuntimeError("题目未能进入学习时长阶段，已暂停并保留进度。")；非 auto_submit → continue；task_skipped → submit_state="skipped"，current_index+1；task_unconfirmed → submit_state="pending"，_study_paused=True，RuntimeError("平台尚未确认本题提交完成，学习时长已暂停，可继续上次进度。")；not task_submitted：submit_state="pending"，_study_paused=True；solver._last_tab_outcome=="rate_limited" → RuntimeError("平台限制提交频率，学习时长已暂停并保留当前任务，请稍后继续。")，否则 RuntimeError("本题作答或提交未确认，学习时长已暂停并保留当前任务。")；成功 → submit_state="done"，current_index+1。
- _run_current_study_segment (1211-1311)：页面就绪（停止 → 返回；否则 "当前题目页尚未就绪，学习时长已暂停并保留进度。"）；url != current_url → "当前页面与学习时长进度不一致，请切回原题页后继续。"；静音+恢复播放；同上计时循环（期间 _current_study_url() 变化 → "当前题目页已变化，学习时长已暂停并保留进度。"）；到点后 auto_submit → solver.processed_hashes.clear()，solve_current_page() 失败 → submit_state="pending"，_study_paused=True，"当前页面作答或提交未确认，学习时长已暂停并保留进度。"；成功 submit_state="done"；finally 解除静音。

**其余**：check_for_update (323-335) → start_update_check(APP_VERSION, enabled=bool(config.update_check 默认 True), logger, on_result=_set_update_result)；_set_update_result 置 _update={available True, latestVersion, updateUrl}。test_api (337-350)/_api_request (352-375)/_probe_api (377-407)：POST base_url.rstrip("/")+"/chat/completions"，body {"model","messages":[{"role":"user","content":"ping"}],字段}，先 ("max_tokens",1)，HTTP 400 且 rejects_max_tokens_field(body) 则改 ("max_completion_tokens",16)；timeout 15s，读 64 字节，返回耗时 ms；HTTPError：is_region_blocked_error(403 + _REGION_BLOCKED_HINTS) → "当前网络/代理地区不受支持 · {code}"；401/403 → "API Key 无效 · {code}"；有摘要 → "接口异常 · {code}：{summary}"（MAX_API_ERROR_SUMMARY=160）；其他异常 → "接口连不上 · {类型名}"；成功 "接口正常 · %.1f s"。_PARAM_FIELD_HINTS (38-41)=("max_completion_tokens","unsupported parameter","not supported","unrecognized","unknown parameter","extra_forbidden")；_REGION_BLOCKED_HINTS (42-45)=("unsupported_country_region_territory","country, region, or territory not supported")；_MODEL_MISSING_HINTS (46-49)=("model_not_found","does not exist","not found","unknown model","invalid model","模型不存在")。stop() (1351-1358)：_stop_requested.set()，solver.request_stop()，有操作 → _status="正在停止"。restart_browser (1360-1409)：_operation="restart"；bot.restart_browser() 返回新 driver → solver=type(solver)(driver, config)；清 _tasks/_selected；bot._login() 失败 → "浏览器已重启，但重新登录没有完成。"；_ready=成功。close (1411-1446)：bot.request_shutdown()、stop()、join 日志线程 0.6s/工作线程 0.8s、后台 quit_driver 最多 6s，超时 taskkill /PID /T /F。

### 14.2 course_catalog 扫描规则（unipus_helper/course_catalog.py）

- describe_directory_page_state(driver) (13-52)：JS 返回 {url, title, ready_state, body_head(前 80 字), unit_count('[class*="unitTabScrollContainer"] > *'), task_count(可见 taskItem/nodeItem), spinning('.ant-spin-spinning, [aria-busy="true"]')}；异常回退 python 侧 url/title。
- TASK_ITEM_SELECTOR (214) = '[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]'。
- READ_TASKS_JS (216-247)：遍历全部任务项（跳过 getClientRects().length==0）；name = '[class*="taskTypeName"], [class*="nodeTypeName"]'；status = '[class*="nodePassStateTip"], [class*="taskPassStateTip"], [class*="PassStateTip"], [class*="passStateTip"]' 否则 '[class*="taskStateContainer"], [class*="nodeStateContainer"]'；compulsory = 存在 '[class*="taskRequireIcon"], [class*="nodeRequireIcon"]'；section = 祖先 ':scope > .ant-collapse-header' 文本（去掉 "必修|选修"）自顶向下用 " / " 连接；输出 {index, name, status, compulsory, section}。
- UNIT_LABEL_JS (249-254)：'[class*="unitName"], [class*="richName"], [class*="name-item"]' 的 title 或 innerText，否则 el.innerText，空白归一。UNIT_PANEL_NAME_JS (256-262)：可见且不在 unitTabScrollContainer 内的 '[class*="unitNameLabel"], [class*="unitName__"], [class*="unitTitle"]'。VISIBLE_STATUS_PENDING_JS (264-281)：有 spinner → True；无可见任务 → True；全部任务状态为占位（空或匹配 `^(已锁定|加载中\.{0,3}|loading\.{0,3}|locked)$`，i）→ True。
- _parse_unit_label(label) (347-356)：匹配 `unit\s*([0-9]+)`（I）→ ("Unit N", False)；匹配 `preview|intro|预备|预习|准备|starter|start\s*up`（I）→ (f"预备单元 · {text}", True)；不含数字 → (f"预备单元 · {text}", True)；否则 (text or "其他单元", False)。_is_placeholder_unit_label：无 [A-Za-z0-9\u4e00-\u9fff] → True。_resolve_unit_display (328-344)：label 非占位且不重复 → 原 display；否则取面板名：含 "unit N" → _parse_unit_label；含 `preview|intro|预备|预习|准备|starter|start\s*up|导学` → (面板名, True)。
- _status_key(text) (359-380)：含 ("进行中","学习中","作答中","未完成","部分完成","继续","未通过","未达标","重做","in progress","ongoing","incomplete","failed","not completed","uncompleted","unfinished","not finished","not passed") 或 `\bnot\s+(?:yet\s+)?(?:completed|finished|passed)\b` → "doing"；含 ("未开始","未学习","未做","待学习","待完成","待作答","not started","unstarted","to do","not done","undone") 或 `\bnot\s+(?:yet\s+)?done\b` → "todo"；含 ("已完成","完成","已通过","通过","满分","已提交","已达标") → "done"；不匹配 not…done 且匹配 `\b(?:completed|finished|passed|done)\b` → "done"；否则 "unknown"。判定顺序即优先级（doing > todo > done）。
- _player_directory_target(route) (291-304)：hostname 必须为 ucontent.unipus.cn；courseResourceId 取 query，否则 sourceCallBackUrl 的 query；非纯数字 → ('','')；fragment 匹配 `/courseware/([^/]+)` → (resource, unit_id)。
- select_course_unit(driver, target, stop_requested, timeout=12.0, stable_same_signature_sec=2.5, settle_timeout=0.0) (79-182)：stop 已置 → TimeoutException("单元切换已停止")；JS 状态 {active(aria-selected 或 class 含 tabactive|slideractive|[class*="sliderActive"] 或 `(?:^|[\s_-])(active|selected|current)(?:$|[\s_-])`), linked(有 aria-controls 面板), ready(面板可见 且 无 spinner 且 tasks>0), loading, taskCount, pendingStatus, signature(headers + tasks dataset/innerHTML)}；ready 条件：active 且 ready 且 (切换前已 active 或 linked 或 signature 变化 或 旧元素全部消失或 同一 signature 保持 >= 2.5s)；超时且非停止 → TimeoutException(f"切换Unit超时({timeout:g}s, active=…, ready=…, tasks=…)")；settle_timeout>0 且 pendingStatus → _wait_unit_statuses_settled(每 0.1s，stop 优先)。
- _scan_course_directory(current_unit_only) (382-541)：
  1. is_publish = solver._is_publish_page()；route = driver.current_url；resource, player_unit = _player_directory_target(route)；is_publish 且无 resource → ValueError('播放器地址缺少 courseResourceId，无法定位课程目录')；current_unit_only 且无 player_unit → ValueError('播放器地址缺少单元标识，无法确认当前单元')；is_publish 或 resource → 日志 '从播放器返回本教材课程目录，读取任务列表'，driver.get(f'https://ucloud.unipus.cn/app/cmgt/resource-detail/{resource}')。
  2. WebDriverWait 5s 等 '[class*="unitTabScrollContainer"]'；unit_tabs = ":scope > *"；日志 f"课程目录页，找到 N 个 Unit"。
  3. 每个 unit_tab：label（UNIT_LABEL_JS，异常回退 .text）；display/is_preview = _parse_unit_label；unit_id = id 属性匹配 `id-(.+)-tab`。
  4. active_info = 首个 _is_active_unit 的；current_unit_only 且 player_unit → 找 id == f'id-{player_unit}-tab'，否则 ValueError('课程目录中找不到播放器当前单元')；directory_url = current_url。
  5. collect_unit(info, click_tab)：stop → TimeoutException('扫描已停止')；click_tab → select_course_unit(..., settle_timeout=3.0)，异常（非停止）→ 日志 f"单元 {display} 未确认加载完成，跳过扫描" 并跳过该单元；否则 _wait_visible_statuses_settled(3.0)。duplicate_label = 同 label 的 Unit 数 >1；unit_display/is_preview = _resolve_unit_display。tasks = READ_TASKS_JS；elements = TASK_ITEM_SELECTOR 元素列表；每任务：name 为空跳过；element = elements[dom_index] 下 '[class*="taskTypeName"], [class*="nodeTypeName"]'（异常回退整个元素）；occurrence = 同名计数；追加 tab dict：{"l1_idx": len(tabs), "l2_idx": -1, "l1_title": name, "l2_title": section, "display": _format_task_display(...), "is_l2": False, "is_compulsory": compulsory, "unit_label", "unit_is_preview", "section", "status": _status_key, "status_text": 原文, "_element", "_unit_idx": info.index, "_unit_id", "_section_title", "_name_occurrence", "_directory_url"}；日志 f"单元 {display}：扫描到 N 个任务（候选元素 M 个，因 getClientRects()=0 跳过 K 个）"。
  6. current_unit_only → 只 collect active_info（click_tab = bool(player_unit)），否则遍历全部 unit_infos（click_tab=True），每轮检查 stop。
  7. 异常：stop → 日志 '课程目录扫描已停止' 返回 []；播放器场景 → '已从播放器跳转至课程目录页，但目录加载失败: …（请确认目录页就绪后重试）' 或 '播放器任务扫描失败: …'；logger.debug("课程目录扫描未命中: …")。
  8. tabs 非空且未停止 → _enrich_task_grading(tabs)。
- scan_tasks(current_unit_only=False) (187-212)：先 _scan_course_directory；有结果 → 日志 f"课程目录页发现 N 个任务"；否则非 current_unit_only 且未停止 → 遍历 solver._get_level1_tabs()：safe_click 失败跳过；sleep(1.2)；level2 = solver._get_level2_tabs()；无 level2 → 追加 {"l1_idx", "l2_idx": -1, "l1_title", "l2_title": "", "display": l1_title, "is_l2": False, "is_compulsory": True, "status": "unknown"}；有 → 每项 {"display": f"  - {title}", "is_l2": True, 其余同}；日志 f"章节内部页发现 N 个任务"。
- _format_task_display(compulsory, unit_name, section, name, status_text) (611-624)：prefix "[必修]"/"[选修]"；section 按 "/" 拆分去重保序以 " / " 连接，与 name 相同（忽略大小写）则置空；" · ".join([prefix, unit_name, section?, name]) + (f" · {status_text}" 若非空)。
- _enrich_task_grading(tabs) (543-608)：route.path 匹配 `^/app/cmgt/resource-detail/(\d+)/?$` 且 hostname ucloud.unipus.cn 且有 _unit_id → execute_async_script(READ_GRADING_JS, resource, unit_ids) → units；index=build_record_index，leaf_index=build_leaf_index，unit_names=build_unit_names；异常 → '学习记录计分标记读取失败，保留任务并标记为计分未知'。assign_task_records(tabs, index)；attach_task_leaves(tabs, leaf_index)；leaf_index 非空 → 日志 f'叶子映射：{有子任务点行数} 个任务行有子任务点，{空} 个无叶子，{未匹配} 个未匹配'。对 label 为 "预备单元 · " + 占位 且 unit_names 有该单元的 tab：API 名含 "unit N" → _parse_unit_label，否则 unit_label=API 名、unit_is_preview=匹配 preview|intro|预备|预习|准备|starter|start\s*up|导学。status_text 或 unit_label 变化 → 重算 display。display += f" · {grading_text(is_scored)}"；score 非空 → f" · 已有 {score_text(score)} 分"。日志 f'计分标记：计分 {n}，不计分 {u}，未知 {k}' + ('；未知任务不会被排除，请按需检查学习记录' 若 k>0)；有分数 → f'学习记录里已有 {g} 个任务带分数'；format_unlinked_study_record_warnings(find_unlinked_study_records(units, tabs, unit_names)) 逐条日志。

### 14.3 task_grading 计分/状态识别（unipus_helper/task_grading.py）

- READ_GRADING_JS (6-53)：仅 location.origin == 'https://ucloud.unipus.cn' 且 resource 为纯数字；jwt = localStorage.__token.jwt 或 PORTAL_STATE_PERSISTENT.Authorization 或 .tokenInfo.jwt；12s AbortController；GET /api/account/user/info（需 appUserId、ssoId），并发 GET /api/tla/learningDetail/studyRecord/unitTaskSituation?id=&nodeId=&appUserId=&ssoId=；响应须 code==1 且 success!==false 且 value 存在；value.list 需为数组；done({units:[{unit_id, tree}], failed})；任何失败 → failed=len(units)。
- 键：task_key(unit_id, section, name) (201-203) = (unit_id, tuple(_clean(part) for part in section.split("/") if _clean(part)), _clean(name))；_clean = 空白归一 + casefold。
- _is_leaf_node (64-68)：role ∈ {unit, section, node} → False；children 为非空列表 → False。
- _aggregate_leaf_children(children) (71-118)：全部为叶子才聚合；scored：任一 scoreTaskFlag True → True；全 False → False；否则 None。score：对 0<=score<=100 的数值子项，若 scoreTaskFlag True 且 taskQuesTotalScore>0 → 加权；weight_total>0 → round(加权均值,1)；否则有计分子项 → round(均值,1)；否则有分值 → round(均值,1)；否则 None。progress：全部 finishProgress 数值且 >=100 → 100；任一 >0 → avg=Σ/len(children)（分母为全部子项数），clamp 1..99 取整；任一 ==0 → 0；否则 None。
- build_unit_names (121-133)：tree 中 nodeId==unit_id 且 role=="unit" 的 name or caption。
- build_record_index (136-178)：visit 递归；name = caption + " " + name 去空白；有 children 且 role=="node" 且 name → container 候选（_aggregate_leaf_children）；无 children 且 role 非 {unit,section,node} 且 name → 叶子候选 {scored: bool 或 None, score: round(1) 且 0..100 否则 None, progress: int 或 None}；同键多条 → None（不采用）；容器键不与叶子键冲突时采用。
- build_leaf_index (216-254)：同键规则；值为容器下递归全部叶子 [{'nodeId', 'tabType', 'name'(name or caption), 'finishProgress'}]；重复键 → None。
- assign_task_records(tasks, index) (438-457)：task.is_scored/score/progress；status=="unknown" 且 progress 为 int：status_text 为空或匹配 `已锁定|加载中\.{0,3}|loading\.{0,3}|locked`（fullmatch, I）视为占位；progress>=100 → status="done"（占位则 status_text="已完成"）；progress>0 → status="doing"（占位则 "进行中"）。
- attach_task_leaves (424-429)：task._leaf_nodes = 叶子拷贝或 None。assign_task_scoring (432-435)：is_scored。grading_text (460-461)：True "计分"/False "不计分"/None "计分未知"。selectable_task(task, exclude_ungraded) (464-465)：not (exclude_ungraded and is_scored is False)。score_text = f"{score:g}"。
- 叶子完成：_leaf_complete = progress 数值且 >=100。summarize_leaf_completion(leaves, fresh_progress) (307-332) → {total, completed, pending:[{nodeId,tabType,name}], complete: bool(leaves) and not pending}（fresh_progress 为 {nodeId: progress} 覆盖）。summarize_automatable_completion (335-362)：只统计 leaf_is_automatable 的叶子，附 excluded[{nodeId,tabType,name,finishProgress,excludedReason}] 与 excludedCount；仅诊断展示用（注释实测 138 行：全叶子 138/138 一致，放宽口径 121/138）。leaf_is_automatable (277-284)：tabType ∈ NON_AUTOMATABLE_TAB_TYPES={'discussion'} → False；tabType=="task" 且 MANUAL_UPLOAD_TASK_PATTERN=`上传|附件|拍照` 命中 name → False。leaf_exclusion_reason：'讨论区需人工参与' / '需手动上传附件' / ''。leaf_detail_rows (365-396)：stateText 取值 '已完成' / '未完成：平台未返回进度' / f'未完成：{int(progress)}%' / f'未计入：{reason}' + '（已完成）'；progressText int 或 '—'；countedText '计入'/'未计入'。TAB_TYPE_TEXT={'text':'文本','task':'任务','video':'视频','discussion':'讨论','ut':'单元测试'}；leaf_type_text 默认 '未知'。STATUS_TEXT={'done':'已完成','doing':'进行中','todo':'未开始','unknown':'未知'}。
- find_unlinked_study_records(units, tasks, unit_names) (468-540)：仅 scanned_units（tasks 的 _unit_id 集合）；linked_keys 为任务键集合；visit 时节点键在 linked_keys → 整棵剪枝；叶子且 (scoreTaskFlag True 或 required True 或 isRequired True) 且 finishProgress <100（或非数值）→ 归入组 (unit_id, 顶层模块名)；按出现顺序输出 {unit_id, unit_name(unit_label or API 名 or id), module, count, items}。format_unlinked_study_record_warnings(groups, sample_limit=2) (543-556)：f"[警告] {unit_name} 学习记录中有 {count} 项「{module}」必修/计分任务未完成（{样本 或 样本 等}），「教程目录」中无对应入口，请前往对应模块（如手机端 App）单独完成"。

### 14.4 browser.py（1-165）

- DEFAULT_BROWSER="edge"；quit_driver(driver)：driver.quit() 后删除 driver._unipus_profile_dir（shutil.rmtree ignore_errors）。
- BrowserSpec(frozen dataclass)：key, display_name, profile_dir_name, windows_exe, windows_paths, macos_paths, which_names, installer_url, manual_install_hint, macos_package。supports_auto_install = installer_url 非空且 Windows。detect_install_path 顺序：注册表 App Paths（HKLM/HKCU `SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}`）→ 平台路径（expandvars，跳过含 % 的）→ shutil.which(which_names)。
- EDGE：profile_dir_name "edge_cache"，exe msedge.exe，windows_paths ['%PROGRAMFILES(X86)%\Microsoft\Edge\Application\msedge.exe','%PROGRAMFILES%\…','%PROGRAMW6432%\…','%LOCALAPPDATA%\…']，macos ['/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge','~/Applications/…']，which ('msedge','microsoft-edge','microsoft-edge-stable')，installer_url "https://go.microsoft.com/fwlink/?linkid=2108834&Channel=Stable&language=zh-cn"，hint ("https://www.microsoft.com/edge",)，macos_package "microsoft-edge"。CHROME：profile "chrome_cache"，exe chrome.exe，which ('google-chrome','google-chrome-stable','chrome')，installer_url None，hint ("https://www.google.com/chrome/",)。
- _ALIASES {"msedge":"edge","microsoft-edge":"edge","microsoft edge":"edge","google-chrome":"chrome","google chrome":"chrome"}；normalize_browser：strip.lower 命中 BROWSERS 或别名，否则（非空时打印 f" 未知的 browser 配置值 '{value}'，已回退到 {DEFAULT_BROWSER}"）回退 "edge"。get_spec → BROWSERS[key]。driver_api(spec)：chrome → (ChromeOptions, Chrome, ChromeService)；edge → (EdgeOptions, Edge, EdgeService)；其他 ValueError(f"未在 driver_api 中登记浏览器后端: {spec.key}")。

### 14.5 environment_checker.py（1-382）

- EnvironmentChecker(browser=DEFAULT_BROWSER)：issues=[], warnings=[], ffmpeg_path, ffprobe_path, browser=BrowserSpec。check_all (29-58)：_check_system → _check_browser → _check_ffmpeg；有 issues → 打印问题列表返回 False；仅 warnings → 返回 True；"环境检查通过！"。
- _check_system (60-67)：非 Windows/Darwin → warning f"非 Windows / macOS 系统，可能无法正常使用 {display_name}"。_check_browser (69-79)：detect_install_path 命中 → 打印；否则 issue f" 未检测到 {display_name} 浏览器"，不支持自动安装时追加 "   → 请手动安装：" + " / ".join(hint)。
- _check_ffmpeg (82-128)：先 ensure_ffmpeg_on_path()（内置 FFmpeg 注入 PATH）；shutil.which("ffmpeg") 命中 → ffprobe 优先 which("ffprobe") 否则同目录 ffprobe(.exe)；版本 = "ffmpeg -version" 首行第 3 段（超时 5s，失败 "未知版本"）；未命中则遍历 common_paths ['C:\ffmpeg\bin\ffmpeg.exe','C:\Program Files\ffmpeg\bin\ffmpeg.exe','C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe','%LOCALAPPDATA%\ffmpeg\bin\ffmpeg.exe','%USERPROFILE%\ffmpeg\bin\ffmpeg.exe','%SystemDrive%\ffmpeg\bin\ffmpeg.exe']，命中 → issue "  FFmpeg 已安装但未添加到系统环境变量 PATH"；都未命中 → issue " 未检测到 FFmpeg（语音识别需要）"。FFMPEG_DOWNLOAD_URL="https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip"。

### 14.6 Android 后端（android_driver / android_selenium / android_openai / android_audio / audio_recognizer / android_runtime）

- 分派规则：os.environ["UNIPUS_ANDROID"]=="1" 时 AISolver 相关代码改用 unipus_helper.android_selenium 的异常/By/WebDriverWait（见 course_catalog 57-60、83-88）；driver 为 AndroidWebDriver。
- AndroidWebDriver(bridge) (android_driver.py:444-462)：bridge 须可调用或有 callJson(json)；_command(op, **params) 发送 {"op": op, ...params}，响应须为 {"ok": bool, "value", "error":{name,message}}；ok False → 按 error.name 末段映射 _ERRORS（NoSuchElement/Stale/Timeout/InvalidSessionId/…/ElementNotInteractable/ElementClickIntercepted/UnsupportedCommand），未登记 → WebDriverException；桥异常 → WebDriverException("Android browser bridge call failed: "+类型名)。默认超时：implicit 0.0s、script 30.0s、page_load 60.0s；capabilities {"browserName":"android-webview","platformName":"Android","javascriptEnabled":True,"takesScreenshot":True}。元素序列化为 {"__unipus_element__": id, "frame"}；非有限浮点/非字符串键 → InvalidArgumentException。execute_async_script 包装为 Promise，超时抛 name='TimeoutException'。get(url) → op "navigate"；close → "close_window"；quit → "quit"；back 用 history.back。其余 op：evaluate/find/…（见 _FIND_JS、_SEND_KEYS_JS、_FRAME_PROBE_JS）。
- android_selenium：WebDriverException 族（11-74）；By = {ID:"id", XPATH:"xpath", LINK_TEXT:"link text", PARTIAL_LINK_TEXT:"partial link text", NAME:"name", TAG_NAME:"tag name", CLASS_NAME:"class name", CSS_SELECTOR:"css selector"}；Keys 使用 \ue000-\ue03d 私区码（RETURN \ue006、ENTER \ue007、TAB \ue004、ESC \ue00b…）；WebDriverWait(driver, timeout, poll_frequency=0.5) 默认忽略 NoSuchElementException，until/until_not 轮询至超时抛 TimeoutException；EC 提供 presence_of_element_located、presence_of_all_elements_located、visibility_of、visibility_of_element_located、element_to_be_clickable、invisibility_of_element_located、staleness_of、frame_to_be_available_and_switch_to_it；ActionChains(duration=250)。
- android_openai.OpenAI(api_key, base_url="https://api.openai.com/v1", timeout=60.0, max_retries=0) (145-169)：base_url 必须是 http(s) 根（无凭据/query/fragment）；max_retries 非 0 → NotImplementedError("Retries are managed by the application; use max_retries=0")；client.chat.completions.create(**kwargs)：不支持 stream=True；extra_body 合并；POST base_url+"/chat/completions"，头 Authorization Bearer、Content-Type、Accept、User-Agent "UnipusAI-Helper-Android"；响应上限 16 MiB；HTTPError → APIStatusError(message, status_code, body, headers)；超时 → APITimeoutError("API request timed out")；URLError/OSError → APIConnectionError("API connection failed: …")；非 JSON → APIResponseValidationError("API response was not valid UTF-8 JSON")；缺 choices/message → APIResponseValidationError；返回 _namespace(body)（属性访问，补 content None、finish_reason None、model、usage）。
- android_audio：synthesize(text, voice="", rate="+0%", max_seconds=110.0) (131-140) → op "tts_synthesize"（language "en-US", pitch 1.0, offlineOnly True, timeoutMs=clamp(maxSeconds*1000+10000, 30000, 120000)）返回 ("wav", PCM WAV bytes)；speak → "tts_speak"；prepare_model → "audio_prepare_model"（1800s）需 modelReady True；cancel 依次 "tts_stop"、"audio_cancel"（5s）；release → "audio_release"（10s）。AndroidWhisperModel.transcribe(audio_path, language="en", fp16=False) (204-212) → op "audio_transcribe"，inputPath 必须位于 UNIPUS_DATA_DIR 内。
- audio_recognizer.AudioTranscriber.transcribe(audio_url, language="en") -> str (82-119)：命中 _transcript_cache 直接返回；_ensure_local_model 失败 → ""；urllib 下载到临时 .mp3（timeout 30）；local_model.transcribe(path, language, fp16=False)["text"].strip()；非空缓存；URLError → "下载音频失败" ""；其他异常 → "识别失败" ""；finally 删除临时文件。
- android_runtime：DEFAULT_LOGIN_URL="https://ucloud.unipus.cn/home"；LEGACY_DEFAULT_LOGIN_URL="https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome"；DEFAULT_CONFIG (23-35) {"username":"","password":"","url":DEFAULT_LOGIN_URL,"api_key":"","base_url":"","model":"","token_full":"","temperature":0.3,"max_tokens":32768,"debug_mode":False,"record_score_threshold":70,"score_threshold":80,"target_accuracy":"100","browser":"chrome","theme_mode":"system","animations_enabled":True,"accent_color":"blue","palette_style":"tonalSpot","use_monet":True,"use_blur":True,"amoled_dark":False,"tts_engine":"android","skip_record_mode":"off","screenshot":False,"answer_api_enabled":True}；CAPABILITIES {"standalone":True,"requiresComputer":False,"browser":"android-webview","textAutomation":True,"localWhisper":False,"desktopFFmpeg":False,"recordingAutomation":False,"nativeFFmpeg":False,"speechSynthesis":False}。command(action, payload_json) (380-462) 动作：scan/scan_unit/run/quick（pending_restart 时拒绝）、stop（并 cancel 音频）、audio_status、prepare_audio_model、restart、select{ids|id,selected}、select_mode/all/none{ids,mode}、exclude_ungraded{enabled}、study_start/study_current{minutes 默认 30,auto_submit,mute_media 默认 True}、study_resume、study_pause{paused 默认 True}、study_skip、study_clear、test_api、mark_ready（busy 拒绝；需 _authenticated；未 ready 则 _start_popup_watcher + controller.enable_scan_button）；未知 → "无法识别此操作。"；异常 → _redact。save_config (465-489)：合并旧配置、_normalize_config、_write_config；非偏好字段变化 → restart_required，runtime.pending_restart 置位。

### 14.7 layui_wpf_host.py（HTTP 工作台桥，1-168）

- 本地 127.0.0.1:0 随机端口，token=secrets.token_urlsafe(32)；请求须带 Authorization: "Bearer "+token（compare_digest），否则 401 {"ok":false,"error":"未授权"}；body 上限 2 MiB（"请求内容过大"）。
- GET /state → controller.snapshot()（无 controller 时最小默认）；GET /settings → load_config()；其他 404。
- POST /settings：校验 username/password 非空（"请填写 U 校园用户名和密码"）；api_key/base_url/model 三者须同时有或全空（"如需启用 AI，请补全 API Key、API 地址和模型名称，或全部留空"）。
- POST 路由 → 控制器方法：/action{action}→start_action；/selection{ids,selected}→set_selection；/selection/mode{mode,ids}→select_tasks；/exclude-ungraded{enabled}→set_exclude_ungraded；/stop→stop；/restart-browser→restart_browser；/test-api→test_api；/study{minutes,autoSubmit,muteMedia}→create_study_plan；/study/current→create_current_study_plan；/study/resume→resume_study；/study/pause{paused}→pause_study；/study/skip→skip_study_segment；/study/clear→clear_study_plan；其他 404；ValueError/TypeError/JSONDecodeError → 400；其他 → 500（error 截 300）。
- launch(controller, setup)：启动 UnipusAI-Helper.UI.exe（或 dotnet run --project … --no-launch-profile），参数 --bridge http://127.0.0.1:port --token … [--setup]；env UNIPUS_DATA_DIR=PROJECT_ROOT。

### 14.8 native_ui.py（QML 桥，1-1208）

- DEFAULT_CONFIG (35-60)：url 为 LEGACY sso 地址，max_tokens 32768，temperature 0.3，record_score_threshold 70，score_threshold 80，target_accuracy 100（int），skip_record_mode "off"，debug_mode False，tts_engine "auto"，tts_voice ""，tts_proxy ""，browser "edge"，screenshot False，answer_api_enabled True，theme_mode "system"，animations_enabled True，ui_backend "qt"，update_check True。API_PROBE_TIMEOUT=10。
- NativeBridge (554-789)：QTimer 250ms 轮询 controller.snapshot()；槽 → 控制器：selectTask(id, chosen)→set_selection([id], chosen)；selectVisible(mode)→select_tasks(mode, 可见 taskId 列表)；toggleVisible→set_selection(可选行, 全选则取消)；clearSelection→select_tasks("none", 全部 id)；excludeUngraded(value)→set_exclude_ungraded；start(action)→start_action；startStudy/startCurrentStudy(minutes, auto_submit, mute_media)→create_study_plan/create_current_study_plan；resumeStudy、pauseStudy(paused)、skipStudySegment、clearStudyPlan、stop、restartBrowser、testApi；结果 ok False → notice=error 或 "操作未完成，请重试"；其余 refresh(force=True)。TaskListModel 角色、UiReloader（QML 热重载）与 ConfigEditor（API 探活 _chat_probe/_fetch_models）属 UI 层，不影响 AISolver 行为。


## 15. 测试验收清单（tests/，16 个文件）

移植规则：每条对应一个 Python 测试函数，Rust 侧应写成一个同名 test_ 单元测试并断言同样行为；"被测"为 Python 符号，Rust 用等价模块函数。夹具惯例：MagicMock 驱动 + object.__new__(AISolver) 构造裸对象 → Rust 对应 trait 化的 Driver / AiClient / Executor 接口 + 内存假实现；stdout 捕获断言 → Rust 对日志事件（§8 事件表）断言。

### 15.1 test_answer_api_ci.py（8 个，被测 unipus_helper/answer_api）
| 测试 | 行为点 |
|---|---|
| test_build_token_structure_and_signature | build_token(open_id, secret, now=1700000000.0) 生成三段 JWT：头 {"typ":"JWT","alg":"HS256"}，payload 含 open_id 与 iss=ISSUER，签名 = HMAC-SHA256(secret, "h.p")；无 open_id 时用 PLACEHOLDER_OPEN_ID；无效参数抛 AnswerApiError |
| test_parse_player_url_variants | parse_player_url：…#/course-v2:abc/courseware/n1 → (instance,"n1")；…/courseware/n100 → (instance,"n100")；query 带 course-v2 → ("course-v2:fromquery", node)；非法 URL 抛 ValueError |
| test_open_id_and_mask_helpers | open_id_from_token("Bearer <jwt>") 取 payload.openId，坏 token → None；read_open_id(driver) 读 cookie JWT，None driver → None；mask_open_id → "aaaa…"，空串 → "(空)" |
| test_decrypt_roundtrip_and_errors | decrypt_answers(cipher,"20261130") 与加密前 items 相等；坏密文抛 AnswerApiError |
| test_child_answers_flatten_and_objective_check | child_answers 展开 children.answers 为二维列表，坏 JSON → None；flatten_items 拍平；is_objective_answers 要求全部子项非空 |
| test_cache_put_get_corruption_disabled_and_clear | AnswerCache.put/get 命中含 items 与 publish_version；不同日期戳不命中；clear 删文件返回 True；缓存关闭时文件不存在且 clear 返回 False |
| test_fetch_answers_success_custom_host_and_error_handling | fetch_answers 成功 ok=True、flat 拍平、URL=host+ANSWER_PATH；业务码失败重试 1 次后 ok=False；鉴权失败不重试 |
| test_provider_lifecycle_open_id_priority_and_throttling | OfficialAnswerProvider.prepare 为 True 且 open_id_source="config"；重复 prepare 命中 cache（stats.cache_hits=1，requests 不增长）；cookie JWT 优先时 open_id_source="cookie" |

### 15.2 test_answer_parsing_and_config.py（27 个，被测 Config/AnswerExecutor/PromptBuilder/VocabularyStore/PublishAnswerExecutor/AISolver 官方答案对齐/图片上下文）
| 测试 | 行为点 |
|---|---|
| test_config_from_json_defaults_clamping_and_validation | Config.from_json：answer_api_timeout 默认 120.0、显式 5.0 保留；answer_api_enabled 默认 False；ai_configured 由 api_key/base_url/model 决定 |
| test_parse_auth_token_variants | _parse_auth_token 接受裸 JWT、"Bearer x"、JSON 字符串、dict（legacy 结构），统一返回 (None, jwt) 或 (legacy_obj, jwt) |
| test_parse_choice_letters | _parse_choice_letters("单选题: B.",ABCD) → ["B"]；"多选题：A, C、D" → ["A","C","D"]；越界 "E" → [] |
| test_parse_banked_answer_and_split_numbered_answers | _parse_banked_answer("1. alpha 2. beta 3. gamma",3) 三项；_split_numbered_answers 空位返回对应长度 |
| test_strip_trailing_ai_notes_in_fill_parsers | 10 空末尾附「注：……」行仍解析 10 项且末项 "optimistic"；2 空带注记亦然 |
| test_compact_numbered_answers_are_not_blank_markers | "1.24" 不被当空位号（_split_numbered_answers("1.24",1) → []）；"1.24 2.36" 同；_parse_banked_answer("3.14",1) → ["3.14"] |
| test_spaced_numbered_answers_keep_numeric_values | _split_numbered_answers("1. 24 2. 36",2) → ["24","36"] |
| test_resolve_dropdown_choice | _resolve_dropdown_choice("/z/",["/s/","/z/","/ɪz/"]) → ("/z/",1)；"A" → ("/s/",0)；"C. /ɪz/" → ("/ɪz/",2) |
| test_parse_matching_letters | _parse_matching_letters("1.A 2.C 3.B",3,ABCD) 正确映射 |
| test_match_to_option_inflections_and_phrases | _match_to_option 大小写不敏感；"Apple"→"apple"、"studies"→"study"、"stopped"→"stop" 允许词形；短语模式去冠词 |
| test_format_instructions_use_spaced_numbering | PromptBuilder._format_instructions 含 "1. 答案1"/"1. 答案内容"，不含 "1.答案" |
| test_dropdown_prompt_uses_spaced_numbering | 下拉题 prompt 使用带空格编号 |
| test_chunked_fill_prompt_uses_spaced_numbering | AISolver._answer_chunked_fill 的 ask 文本含 "格式：1. 答案 2. 答案 ..."，不含 "1.答案" |
| test_add_lookup_and_clear | VocabularyStore.add 去重（重复 False）；lookup("放弃；抛弃") 与 lookup("放弃") 均命中；clear 后为空 |
| test_normalize_true_false_standard_inputs | PublishAnswerExecutor.normalize_true_false 与 accuracy_control._normalize_tf 对 T/F/True/False/正确/错误 等价 |
| test_parse_link_and_sorting_orders | _parse_link_answer("1. B 2-A 3: C 9. A 1. C",3,3) 忽略越界与重复；_parse_sorting_order("1. D B A C") 与 "CBAD" 均还原；长度不符 → [] |
| test_capitalize_sentence_initial_answers_excludes_colons_semicolons_and_abbrevs | _capitalize_sentence_initial_answers 仅句号/问号/叹号后首词大写；冒号/分号后与缩写后不大写 |
| test_align_multi_blank_fill_and_dropdown | _answer_api_align 多空填空 → "1.alpha\n2.beta"，下拉 → "1.B\n2.A" |
| test_align_choice_sorting_and_link_match | 单选 → "C"，多选 → "A C"，排序 → "B A C"，连线对齐 |
| test_align_rejects_subjective_group_and_mismatched_counts | 主观题组或数量不匹配时 _answer_api_align 返回 None，_answer_api_convert 返回 None |
| test_issue92_digit_leading_official_and_decimal_listening_fill | 官方答案含 14.5 million / 9.6 million 等小数时不被当题号；记录值与官方一致 |
| test_issue92_preserves_decimals_and_times_in_cleaners | _clean_extracted_answer/_clean_direct_text_answer 保留 "14.5 million"、"9:30 a.m."、"16:9"、"0.75" |
| test_single_line_digit_leading_fill_reformatting_avoids_decimal_collision | _format_numbered/_shift_blank_answer 生成 "1.suggested playlist 2. 60% 3. 14.5 million 4.umbrella term" 并能移位为 "2. 13 billion" |
| test_required_image_filtering_short_side_and_unreadable_dims | _requires_image_context 仅在选项含图片且短边≥阈值且尺寸可读时 True |
| test_screenshot_false_non_choice_diagram_sends_plain_text_only_first_request | screenshot=False 且非选择题配图时首问纯文本、不调 execute_script/CDP，答案 "1. photosynthesis" |
| test_screenshot_true_non_choice_diagram_attaches_image_and_falls_back_on_rejection | screenshot=True 时附图（元素列表 [group_el,q_el]），被拒后回退纯文本二次请求（create 调 2 次） |
| test_single_execute_script_inspection_cache_reuse_and_cdp_union_elements | 同组多题只执行一次 inspect execute_script，缓存复用，不重复 find_elements |

### 15.3 test_core_modules.py（25 个，被测 task_grading/course_catalog/browser/workbench_controller/native_ui）
| 测试 | 行为点 |
|---|---|
| test_build_record_index_leaf_and_container_aggregation | build_record_index 叶子与容器聚合（scored/score/progress）正确；重复键 → None |
| test_build_unit_names_normalizes_whitespace | build_unit_names 多空格名归一为 "Unit 2 Culture" |
| test_assign_task_records_upgrades_placeholder_status_and_handles_duplicates | 赋 is_scored/score/progress；status "unknown" 且 progress≥100 → ("done","已完成")，>0 → ("doing","进行中")；非占位 status_text 不覆盖（"done","非占位"） |
| test_build_leaf_index_collects_nested_leaves_and_flags_duplicate_rows | build_leaf_index 递归收集嵌套叶子（含 finishProgress）；重复行 → None |
| test_summarize_leaf_completion_treats_missing_progress_as_incomplete | 缺 finishProgress 视为未完成；fresh_progress 覆盖后 complete=True |
| test_relaxed_caliber_can_confirm_row_and_records_excluded_leaves | summarize_automatable_completion 宽松口径 excluded 计数/nodeId 集合正确，非排除叶子 counted=True |
| test_listening_objective_task_is_not_manual_upload | leaf_is_automatable："听音频后选择"/"听力音频" True；含"上传/附件/拍照" False 且 reason='需手动上传附件' |
| test_attach_task_leaves_and_pending_text | attach_task_leaves 赋 _leaf_nodes（无叶子 → None）；摘要文本含 "text:g0" 与 "+4" |
| test_formatting_and_selectable_helpers | grading_text → "计分"/"不计分"/"计分未知"；score_text 80.0→"80"、85.5→"85.5"、None→"" |
| test_find_unlinked_study_records_reports_missing_compulsory_modules | 按 (unit_id, 顶层模块) 归组；unit_name 取 tab label；count/样本正确；格式化 1 条警告 |
| test_status_key_handles_negations_and_chinese_english | _status_key：进行中/未达标 → doing；not completed → doing；not done → todo；已完成/done → done |
| test_parse_unit_label | "Unit 3 Food"→("Unit 3",False)；"unit12"→("Unit 12",False)；"Preview"/"导学"→("预备单元 · X",True) |
| test_player_directory_target | ucontent 播放器 URL → ("20000980824","unit1")；sourceCallBackUrl 回退 → ("12345","u5") |
| test_format_task_display_deduplicates_sections | "Reading / Reading" 去重为 "Reading"；输出 "[必修] · Unit 1 · Reading · Task A · 已完成" |
| test_describe_directory_page_state_falls_back_when_script_fails | JS 异常回退 current_url/title；task_count=0；spinning=False |
| test_enrich_task_grading_logs_unlinked_compulsory_warnings | _enrich_task_grading 调记录接口并日志未关联必修警告 |
| test_normalize_browser_and_get_spec | "msedge"→"edge"；"Google Chrome"→"chrome"；未知/None → DEFAULT_BROWSER；get_spec 按 key |
| test_quit_driver_removes_profile_dir | quit_driver 调 quit 并删除 _unipus_profile_dir |
| test_log_level_classification | "任务执行失败：超时"/"Unhandled Exception occurred"→error；"请求超时，正在重试"/"未检测到提交按钮"→warning；"任务已完成"→success；"正在读取页面内容"→info |
| test_snapshot_exposes_leaf_details_and_summary | snapshot 任务含 leaves 列表与 leafSummary（无 leaves 键，basisText="平台行状态：进行中"） |
| test_workbench_controller_redact_and_unconfigured_api_probe | _redact 遮蔽 password/api_key/token_full/username；未配置 API 时 test_api → {"ok":True}，apiStatus="未配置 API" |
| test_config_bool_variants | config_bool：True/"yes"/1 真；"false"/"off"/"0" 假 |
| test_load_and_save_config_roundtrip | load_config 默认 browser="edge"；save 后 token_full/username/score_threshold=80 回读一致 |
| test_invalid_api_probe_reports_failure_and_retry_succeeds | _probe_api_worker 无效地址 → kind="probe", ok=False, status 含 "地址无效"；成功 → ok=True 含 "连接正常" |
| test_api_probe_and_models_worker_catch_unexpected_http_exceptions | 两 worker 捕获 http.client 异常，分别 "检测失败" / ids=[]、"拉取失败" |

### 15.4 test_issue141_fixes.py（5 个，被测 PublishQuestionParser/录音/截图）
| 测试 | 行为点 |
|---|---|
| test_multi_question_listening_choices_with_empty_stem_are_kept | 多题听力选项组空题干仍保留 2 题（number 1/2） |
| test_single_question_empty_stem_still_prefers_group_direction | 单题空题干取 group 方向文本作题干（'Listen and choose the best answer.'） |
| test_answer_record_recovers_when_question_element_goes_stale | 录音题元素 stale 时重定位并完成录音/上传 |
| test_multi_record_group_completes_all_subquestions_and_relocates_submit_group | 多录音子题全部执行（['q1','q2']），提交组重定位到 fresh_group，outcome='submitted' |
| test_skips_device_metrics_override_when_viewport_already_large_enough | 视口足够时只发 CDP 'Page.captureScreenshot'，不做 Emulation.setDeviceMetricsOverride |

### 15.5 test_issue152_fixes.py（17 个，被测 MainAsker/VideoHandler 弹窗分析/native_ui 探活/WorkbenchController 探活/谓词）
| 测试 | 行为点 |
|---|---|
| test_unsupported_max_tokens_field_switches_and_remembers_without_halving | max_tokens 字段不支持 → 改 max_completion_tokens（值 32768 不变）并记住，后续不再发 max_tokens |
| test_unsupported_temperature_is_omitted_and_remembered | temperature 不支持 → 后续省略 temperature（_omit_temperature=True），max_tokens 保留 |
| test_real_budget_limit_still_halves_on_both_field_names | 真实预算错误（"max output must be <= 16384"）在两种字段下都折半 32768→16384 并记住 |
| test_field_downgrade_runs_at_most_once_per_request | 字段降级每请求最多一次（create 调 2 次），仍失败返回 None |
| test_popup_analysis_switches_max_tokens_field | VideoHandler 弹窗分析切字段（2048），_popup_use_max_completion_tokens=True |
| test_popup_analysis_omits_temperature | 弹窗分析省略 temperature，_popup_omit_temperature=True |
| test_popup_failure_log_keeps_200_chars | 弹窗分析失败日志保留 200 字符细节 |
| test_chat_probe_retries_with_max_completion_tokens | native_ui._chat_probe 先 max_tokens=1，400 后 max_completion_tokens=16 |
| test_http_error_status_does_not_mistake_param_rejection_for_missing_model | 参数拒绝 → "接口异常（HTTP 400）"，不报 "模型名不存在" |
| test_http_error_status_reports_region_block_and_auth | 403 地区 → "当前网络/代理地区不受支持（HTTP 403）"；401 → "API Key 无效"；404 → "接口地址错误"；500 → "接口异常（HTTP 500）" |
| test_http_error_status_appends_compact_server_message | 500 带 message → "接口异常（HTTP 500）：upstream timeout" |
| test_api_request_retries_with_max_completion_tokens | WorkbenchController._api_request 同样 1 → 16 |
| test_probe_api_reports_region_block_and_server_summary | 403 → "当前网络/代理地区不受支持 · 403"，apiFail=True；摘要截到 MAX_API_ERROR_SUMMARY |
| test_probe_api_keeps_plain_auth_failure_message | 401 → "API Key 无效 · 401" |
| test_param_predicates_separate_field_and_budget_rejections | _rejects_max_tokens_field 只认字段拒绝；_rejects_budget_value 只认预算；_rejects_temperature_field 同理 |
| test_error_summary_prefers_json_message | _ai_error_summary 优先 body.error.message，超长截到 MAX_AI_ERROR_SUMMARY |
| test_region_blocked_text_not_triggered_by_other_403 | _is_region_blocked_text 仅匹配地区关键词，"invalid api key" 为 False |

### 15.6 test_issue75_fixes.py（9 个，被测 输入辅助/视频去重）
| 测试 | 行为点 |
|---|---|
| test_ensure_focused_uses_instant_scroll_and_js_fallback | ensure_focused：click → behavior:'auto' 滚动（无 'smooth'）→ .focus() JS 回退 |
| test_clear_input_verified_falls_back_to_ctrl_a_and_js_setter | clear_input：clear() → Ctrl+A+Backspace → JS setter（第 3 参数 ""） |
| test_simulate_typing_uses_fast_js_for_long_text_and_keys_for_short_text | 长文本 JS 直写，短文本 send_keys 返回 'hello' |
| test_fill_text_avoids_smooth_scroll_and_logs_diagnostics_on_mismatch | 失败日志含 "当前长度=5"、"期望长度=N"、"maxlength=1000"；滚动无 'smooth' |
| test_input_value_matches_normalizes_crlf | \r\n 归一为 \n 后比较 |
| test_preprocess_plus_handle_plays_only_once_for_skip_and_transcribe_modes | 预处理 + handle 同一视频只播一次（"跳过重复播放"），skip/transcribe 两模式均如此 |
| test_cross_tab_isolation_and_accumulation_entry_clears_stale_marker | 跨 tab 隔离；_process_tab_with_accumulation 入口清陈旧 marker |
| test_blob_url_change_matches_via_video_element_or_tab_key | blob: URL 变化通过 video 元素或 tab key 匹配，仍只播一次 |
| test_object_new_video_handler_handle_is_safe | object.__new__(VideoHandler).handle 缺字段不崩（播放一次） |

### 15.7 test_issue82_fixes.py（9 个，被测 safe_find_element/银行填空/视频页接续/下一步）
| 测试 | 行为点 |
|---|---|
| test_safe_find_element_defaults_to_immediate_lookup_without_wait | 默认立即查找不等待 |
| test_safe_find_element_skips_hidden_and_returns_none_immediately_on_miss | 跳过隐藏元素；未命中立即 None |
| test_parser_splits_10_banked_cloze_blocks_and_aligns_official_answers | 10 个银行填空块 → 10 道 SINGLE_CHOICE，选项 A..O（15 个），官方答案对齐 ["N","H","L","E","A","G","B","C","J","F"] |
| test_parser_respects_stop_requested | stop 置位时 parse → []，_parse_single → None |
| test_video_and_discussion_strategies_reject_banked_cloze_block | VideoStrategy/DiscussionBoardStrategy.can_parse 对银行填空块 False |
| test_find_containers_ignores_video_box_when_enclosing_layout_container_has_fe_scoop | 含 fe-scoop 的布局容器内的视频框不单独成容器 |
| test_video_page_with_next_button_continues_to_questions_and_submits | 视频页有"下一步"→ 继续答题并 submit（execute+submit 各一次） |
| test_standalone_video_page_without_next_button_still_completes_early | 纯视频页无下一步 → 提前完成不 submit |
| test_find_next_question_button_recognizes_xiayibu | _find_next_question_button 识别 <a>下一步 |

### 15.8 test_pr83_answer_api_hardening.py（14 个，被测 answer_api 主机校验/依赖/缓存/Provider）
| 测试 | 行为点 |
|---|---|
| test_allows_default_and_custom_https_hosts | validate_answer_host 接受默认与自定义 https 主机（去尾斜杠） |
| test_optional_restrict_to_unipus | restrict_to_unipus=True 仅 unipus 域名通过，其余 ValueError |
| test_rejects_unsafe_host_inputs | 空串、http、含凭据/路径/query 的 URL → ValueError |
| test_custom_host_and_secret_succeeds | 自定义主机+secret 成功，flat=["A","B"]，请求 1 次，verify 标志 False |
| test_missing_requests_without_session_raises_answer_api_error_offline | requests 缺失且无 session → AnswerApiDependencyError（AnswerApiError 子类） |
| test_missing_pycryptodome_sets_explicit_flag_via_exception_subclass | 解密依赖缺失 → ok=False 且 missing_dependency=True |
| test_decrypt_rejects_bad_aes_block_length | 坏 AES 块长 → AnswerApiError |
| test_urllib_session_closes_http_error_handle | urllib session 在 HTTPError 时关闭句柄 |
| test_redirect_3xx_is_rejected_without_retry | 302 → ok=False code=302，不重试 |
| test_put_only_prunes_strictly_older_date_stamps | 只删严格早于当前日期戳的记录（同日 00:01 不删、前日 23:59 删、跨日 00:00 保留） |
| test_remaining_preserves_flat_contract_and_remaining_items_counts_groups | provider.remaining 按空位、remaining_items 按题组，消费后 5→4、2→1 |
| test_peek_aligned_respects_lookahead_including_subjective_item | peek_aligned(2, lookahead=1) → (2, [[],[]])；lookahead=0 → None |
| test_answers_for_does_not_steal_next_objective_group_for_subjective_group | 主观组返回 None，客观组返回 (1, [["foo"],["bar"]]) |
| test_prepare_custom_host_and_describe_distinguishes_disabled_vs_missing_dep | 关闭 → "官方答案接口已关闭"；自定义主机 prepare True；依赖缺失 enabled=False 且 describe 含 "已停用" |

### 15.9 test_pr84_parser_executor_fixes.py（26 个，被测 _normalize_tf/选中 class/select_course_unit/_parse_matching_letters/PublishFrameContext/VocabularyStore/各 Handler）
| 测试 | 行为点 |
|---|---|
| test_preserves_newlines_and_tabs_and_parses_labeled_multiline | _normalize_tf 保留换行/制表，识别 "答案：T"、"Answer: False"、"It is\ttrue"、"It is\tnot\ttrue" |
| test_leading_answer_takes_precedence_over_parenthetical_note | 首词优先于括注："True (not false)"→T，"错误（并非正确）"→F |
| test_negation_and_invisible_zero_width_chars | "不正确"/"并非正确" → F；零宽字符不影响 |
| test_sele_active_without_include_active_still_matches_sele | "strongItem_seleActive__abc" 含 sele 即选中 |
| test_standalone_select_token_and_negations | 独立 "select" token 匹配；否定形式不匹配 |
| test_active_only_matches_when_enabled | "active" 仅 include_active=True 时选中 |
| test_non_dict_state_resets_stability_and_returns_false | select_course_unit 遇非 dict 状态重置稳定性计时并 False |
| test_compact_colon_ideographic_and_answer_prefix_formats | _parse_matching_letters 支持 "1:A"、"1：A"、"答案 1-A" 等格式 |
| test_rejects_english_article_and_prose_false_positives | 拒绝英文冠词/散文误判 |
| test_per_driver_isolation_and_nested_reentry | PublishFrameContext 按 driver 隔离嵌套深度（d1=1，d2=0，再入 d1=2） |
| test_currently_in_iframe_returns_false_on_driver_exception | _currently_in_iframe 在 driver JS 异常时 False |
| test_direct_enter_updates_depth_so_following_with_preserves_iframe | 直接 enter 后深度 1，后续 with 内 2，退出 0 |
| test_rejection_message_preserves_outer_nested_iframe_depth | 拒绝消息场景外层嵌套深度保持 2→1→0 |
| test_vocabulary_store_matches_polysemous_gloss_but_ignores_single_char | 多义词释义命中 "abandon"，单字 "的" 不命中 |
| test_dropdown_placeholder_does_not_filter_real_verbs_select_or_choose | 下拉占位过滤不误删 "select"/"choose" 真选项 |
| test_discussion_board_stale_textarea_falls_through_to_query_selector | textarea stale 时回退 querySelector 仍判定成功 |
| test_discussion_board_returns_false_when_textarea_missing | 无 textarea → handle False |
| test_vocabulary_test_strategy_regex_and_selected_class | VocabularyTestStrategy 解析 "A. apple" 为 1 选项，"option-unselected" → is_selected False |
| test_my_voice_text_strategy_collects_body_without_driver_dot_text | MyVoiceTextStrategy 收集本地与页面正文材料，不依赖 driver.text |
| test_vocabulary_flashcard_parse_accepts_directions_kwarg | parse(directions="Read aloud") 写入 q.directions |
| test_match_to_option_handles_empty_and_single_char_options_safely | 空白/空选项 → None；"apples" 对 ["","apple"] → "apples" |
| test_self_check_js_fallback_clicks_only_once | SelfCheckHandler 只用 execute_script("arguments[0].click();")，不用 dispatchEvent |
| test_fill_in_strategy_visible_helper_and_text_input_rows_guard | _is_element_visible 隐藏 → False；TextInputStrategy.can_parse 无行 → False |
| test_oral_personal_state_without_url_is_subjective_not_follow_aloud | oral_personal_state 无 URL → is_follow_aloud_question False |
| test_accuracy_controller_link_match_ignores_non_dict_entries | AccuracyController 对 link_match 忽略非 dict 条目 |
| test_config_editor_qml_uses_sequences_list_for_standard_key | ConfigEditor.qml 用 sequences: [StandardKey.Save]/[StandardKey.Close]（UI 层，Rust 可跳过或改为键序列断言） |

### 15.10 test_publish_anchor_retry.py（13 个，被测 AISolver 锚点重试 / _publish_open_task_in_new_tab）
| 测试 | 行为点 |
|---|---|
| test_anchor_missing_under_15_seconds_does_not_reopen | 锚点缺失累计 <15s 不重开（reopen 0 次） |
| test_sustained_anchor_missing_reopens_once_after_15_seconds | 持续缺失 ≥15s 重开一次 |
| test_non_anchor_error_resets_anchor_missing_timer | 非锚点错误重置计时器（累计 >15s 也不重开） |
| test_quick_current_page_never_reopens | 任务名以 "quick_current_page_" 开头永不重开 |
| test_deterministic_anchor_errors_never_reopen | '没有当前任务锚点'/'新版任务没有明确的正文锚点' 永不重开 |
| test_reopen_recovers_and_captures_scope | 重开成功后捕获 PublishTaskScope 并记 _publish_scope/_publish_scope_url |
| test_empty_task_name_never_reopens | 空任务名永不重开 |
| test_non_whitelisted_anchor_error_does_not_reopen | 非白名单锚点错误不重开 |
| test_all_whitelisted_anchor_errors_trigger_reopen | ANCHOR_MISSING_REASONS 每个标记均触发重开 1 次 |
| test_not_retried_when_reopen_fails | 重开失败不再重试（仍 1 次） |
| test_reopen_rearms_scripts_before_get_and_closes_old_tab | _publish_open_task_in_new_tab：先重注入脚本再 get；关旧标签；CDP 含 Emulation.setFocusEmulationEnabled 与 Page.setWebLifecycleState |
| test_failed_get_closes_blank_tab_and_restores_old_tab | get 失败 → 关新标签、切回旧标签（旧标签未关、handles 不含新标签、无 CDP） |
| test_invalid_url_does_not_open_tab | chrome:// 类 URL 不开新标签（handles 不变，cdp=[]） |

### 15.11 test_publish_media_scope.py（7 个，被测 publish 媒体遍历与范围恢复）
| 测试 | 行为点 |
|---|---|
| test_all_video_nodes_are_played_and_only_vocab_audio_skipped | 全部 insert-video 与普通音频播放（3 视频+2 音频=5），仅词汇容器内音频跳过（日志 1 次），_publish_media_failed=False |
| test_video_near_end_without_ended_is_not_reported_complete | 接近末尾但 ended=False 不算完成，_publish_media_failed=True，无 "：播放完成" |
| test_rejected_play_is_retried_and_still_played | 自动播放被拒后重试仍播放（日志 "自动播放被拒绝" + "播放完成"） |
| test_publish_try_play_binds_ended_listener_and_poll_reads_uc_ended | _publish_try_play 绑定 addEventListener("ended"…__ucEnded)，轮询读 __ucEnded |
| test_lazy_cover_fallback_ignores_preexisting_out_of_wrapper_video | 懒加载封面回退忽略 wrapper 外既有 video |
| test_zero_scoped_groups_rechecks_after_scrolling | 范围内 0 组时滚动后重查（_publish_expand_task_content 1 次，日志 "重新确定后范围 1/1"） |
| test_process_next_group_does_not_misjudge_empty_scope | _publish_process_next_group 空范围不误判 no_groups，调用 _publish_recover_scope 1 次，返回 'done' |


### 15.12 test_publish_quiz.py（40 个，被测 PromptBuilder 方向判断 / publish 答题组 / 已答检测 / quiz 流程）
| 测试 | 行为点 |
|---|---|
| test_chinese_to_english_translation_prompt | 中→英题 prompt 含 '翻译成英文' 与 '不要保留中文原文或题号' |
| test_english_to_chinese_ignores_into_english_in_stem | 题干含 "into English" 但方向为英→中时 prompt 含 '翻译成中文'，不含 '翻译成英文' |
| test_non_translation_question_with_into_english_is_not_misclassified | 非翻译题含 "into English" → prompt 含 '如果不是翻译题，那么只用英文回答'，不含 '翻译题：' |
| test_generic_translation_direction_falls_back_by_cjk_presence | 泛化翻译方向按题干是否含 CJK 回退：英文题 → '翻译成中文'，中文题 → '请按题目指示完成翻译' |
| test_multi_item_translation_keeps_numbering_instruction | 多小题翻译保留 '请按题号分别编号输出'，不含 '不要保留中文原文或题号' |
| test_first_question_slices_multi_question_blank_response | _prepare_answers 对首题多空回答切片：prepared == [(q1,'1.Practice'),(q2,'1.patience 2.focus')] |
| test_publish_answer_group_passes_total_blanks_for_first_question | _publish_answer_group 把首题总空数传给 prompt；结果 outcome == 'submitted' |
| test_detects_selected_options_and_inputs | _publish_quiz_has_existing_answer：已选选项 True，空题 False，已填输入框 True |
| test_dropdown_placeholders_do_not_false_positive_and_select_is_checked | 下拉占位（'请选择','请选择...','Please select','Select one','--- Choose ---'）不算已答；真实选中算已答 |
| test_link_match_detects_existing_edges | 连线题已有 edge → 已答；无 edge → 未答 |
| test_quiz_skips_early_when_ai_unavailable | _ai_available() 为 False → _process_publish_content 返回 False，_last_tab_outcome == 'skipped_no_ai'，不点击 |
| test_mixed_quiz_passages_scoping_and_submission | 混合题型按范围限定材料；下拉 prompt 含 'alpha / beta'；最终提交成功 |
| test_prescan_rejects_unsupported_and_mismatched_fill_without_ai_calls | 预扫描遇到不支持题型或空数不匹配 → 返回 False，不调用 ai_client.ask 与 publish_executor.execute |
| test_link_match_with_multiple_nodes_does_not_fail_node_count_check | 多节点连线不因节点数检查失败；execute 以 (q_link, '1.A') 调用一次 |
| test_scope_select_dynamically_computes_lazy_heading_upper_bound | 范围选择 JS 含 '!end && start && !blockOnly' 与 "querySelectorAll('h1,h2,h3,h4,h5,h6')"，按 execute_script 返回 [True, False] 动态计算懒加载标题上界 |
| test_process_quiz_blocks_quiz_link_owned_by_next_heading | 题组连线属于下一标题时阻断：返回 None、不点击、不调 ask |
| test_link_match_polls_edge_growth_without_unnecessary_retry | LINK_ONCE_JS 含 "getAttribute('data-id') || '') === id"、不含 scrollIntoView；轮询 edge 增长不重试（wait 调 3 次，drag 1 次） |
| test_link_match_same_direction_retry_and_logs_every_attempt_exception | 同方向重试：drag 两次 ('p1','o1')，每次异常都写入 'RuntimeError' 日志 |
| test_link_match_returns_false_when_all_attempts_produce_no_edge | LINK_MAX_ATTEMPTS 次均无 edge → False；不反向拖 ('o1','p1')；日志含 '未生成连线（ok）' |
| test_link_match_aborts_polling_when_stop_requested | stop_requested 中止轮询 → False，只 drag 1 次，wait 调 1 次 |
| test_no_groups_reports_final_hint | 无题组 → result 'done'，_publish_diag['no_groups'] 为 True，_publish_no_content_reason 含 '没有任何题组' |
| test_parse_empty_reports_final_hint | 解析 0 题 → result 'skipped'，_publish_diag['parse_empty']，原因含 '解析出 0 道题' |
| test_carousel_mini_quiz_slides_offscreen_group_and_finalizes_score_submit | 轮播离屏题组：element_text 回退可见文本节点；next 只点 1 次；点击序列 [cover, submit_btn, score_submit_btn] |
| test_element_text_fallback_skips_hidden_subtrees | element_text 回退 JS 跳过 hidden / aria-hidden / display==='none' 子树（含 'cur.parentElement'） |
| test_carousel_slide_breaks_early_when_left_unchanged | 轮播左移位置不变时提前停止，next 只点 1 次 |
| test_quiz_result_text_narrowing_and_pre_submit_distractors_keep_confirm_dialog | _is_quiz_result_text 对 '最终得分：100','本轮得分 80','本次成绩: 90.5','共答对 4 题','答对 3/5','正确率：85%' 为 True，对干扰文本为 False；预提交干扰文本不吞确认框（仍点击 parent_confirm） |
| test_pre_submit_history_and_requirement_text_wait_for_delayed_confirm_and_detect_change | '上轮得分 85' / '本次测验要求正确率 60%' 不算已评分；等待延迟出现的确认框（wait 2 次）后点击；点击后 graded 判定 False |
| test_quiz_answer_card_progress_path_complete_and_incomplete | 答题卡进度 '答题卡共计 2 题 1 / 2' → 不完整 False；'2 / 2' → True；confirm 只点 1 次 |
| test_finalize_quiz_score_submit_states_and_failure_returns_false | _finalize_quiz_score_submit：frame None → None；失败 → False 且不打印 '单元测试已提交并生成成绩'，日志含 '成绩提交'；confirm 失败 → False |
| test_vtt_subtitle_extraction_and_glossary_inline_audio_skip | VTT 字幕抽取；词汇页内联音频跳过（played 0）；非词汇页播放 1 次；不请求网络；add_video_transcript_if_new 调 1 次 |
| test_subtitle_multitrack_prefers_english_and_rejects_untrusted_hosts | 多轨道字幕优先英文；仅信任 _SUBTITLE_SAFE_HOST_RE 匹配主机（static.unipus.cn），其它主机拒绝且不执行 async script |
| test_subtitle_fetch_failure_logs_diagnostic_and_prepare_media_transcribes_once | 字幕获取失败日志含 '官方字幕获取失败' 与主机名；prepare_media 只转录 1 次并 add_video_transcript_if_new 1 次 |
| test_play_one_media_audio_ingests_once_and_popup_pauses_auto_resume | 插入音频（is_video=False）只 _ingest_publish_media_transcript 1 次；弹窗暂停后自动恢复播放 |
| test_play_one_media_waits_near_end_until_ended_true | 距末尾 ≤ 0.15s 但 ended=False 时继续等待（进度轮询 5 次、wait 4 次），不提前返回、不 pause() |
| test_non_vocab_page_inline_audio_not_skipped_while_structural_vocab_is_skipped | 非词汇听力页 8 个 span[insert-audio] 全部播放；结构化词汇页跳过只播 1 次 |
| test_publish_complete_jingdu_mode_opens_and_verifies_close | 精读模式打开 JS 先匹配 'button, [role="button"]' 再 'div, span'；verify 参数 ('verify', 0) |
| test_publish_complete_jingdu_mode_fallback_icon_close_verified | 图标回退关闭 ('find_fallback', 1) 后 verify ('verify', 1)；日志含 '已点击「打开精读模式」完成精读课文' |
| test_publish_complete_jingdu_mode_returns_none_when_close_not_verified | 遮罩关闭未确认 → 返回 None，不再处理第二个题组；日志 '[Warning]' + '未能确认精读遮罩已关闭' |
| test_publish_process_content_aborts_before_question_groups_when_jingdu_close_fails | 精读关闭失败时 _publish_process_content 在题组处理前中止：只点击 jingdu_btn，with 上下文 enter/exit 各 1 次 |
| test_publish_read_task_selects_collapsible_block_and_list_nodes | 朗读任务选中折叠块 + ul/ol 节点（total 4），滚动序列 [collapsible, ul_node, ol_node]，不调用 find_elements |

### 15.13 test_task_safety.py（100 个，7 个名字在 TaskCompletionTests 内重复定义，去重后 93 条；被测 _process_current_tab_content / 批处理 / 叶子核对 / 提交确认 / 材料预处理 / 视频播放 / 单元切换 / 任务页打开）
**TaskCompletionTests（39，去重后 32）**
| 测试 | 行为点 |
|---|---|
| test_failed_submit_stays_retryable | executor.submit 失败 → _process_current_tab_content False 且不记 processed_hashes；下次成功 → True 且记录 |
| test_unconfirmed_submit_is_not_complete | _wait_for_submit_complete False → 结果 False，不记 hash |
| test_failed_page_change_is_not_complete | 翻页失败（无论是否已点击）→ False，不记 hash，不调 submit |
| test_failed_special_handlers_are_not_complete | DISCUSSION_BOARD / VIDEO / VOCABULARY_FLASH 专用处理器失败 → False，不记 hash |
| test_empty_page_is_not_complete | 解析 0 题 → False |
| test_delayed_v2_first_page_is_retried_before_answering | course-v2 首屏延迟：stop_requested.wait(0.5) 1 次后重试并成功，submit 1 次 |
| test_video_dubbing_uses_original_media_and_passes_the_cue_to_the_mic | 配音题 needs_speech_script=False；_record_one_item 下载原音（_download_record_audio 1 次），不调用 _speech_audio |
| test_incomplete_parse_prevents_answering_and_submission | parser.incomplete=True → False，不调 ask 与 submit |
| test_submit_confirmation_success_and_timeout | _wait_for_submit_complete 超时 False，成功 True |
| test_submit_confirmation_checks_full_body_and_ignores_submitted_labels | 完成判定扫全文；_is_submit_button 对已提交标签文本返回 False |
| test_confirmation_dialog_is_handled_before_completion_check | _handle_confirm_dialog 先于完成检查调用（调用 2 次：True 后 False） |
| test_failure_messages_do_not_confirm_submission | 'Unsuccessful. Not submitted.' / '未提交成功' / '未保存成功' 不算提交确认 |
| test_self_submitting_record_pages_complete_without_submit_button | 自提交录音页无提交按钮也完成：outcome 'done'，记 hash |
| test_display_only_sample_page_is_classified_as_skipped | 仅示例页：questions []、incomplete False、non_answer_containers 1，结果 False |
| test_batch_continues_after_skipped_and_failed_tasks_and_unchecks_sample | 批处理跳过/失败后继续，_process_selected_tab 调 3 次，跳过任务取消勾选 |
| test_batch_aborts_on_fatal_driver_session_error | 致命 driver 会话错误中止批处理（只调 1 次）并记 ERROR 日志 |
| test_workbench_task_skipped_unchecks_without_marking_done | WorkbenchController：任务 skipped → 从 _selected 移除，_completed 不加 |
| test_workbench_task_unconfirmed_uses_reason_specific_log | 未确认任务按 reason 记录原因特定日志（stopped → '已停止'），不含 '叶子进度未全部达标'，status 'todo' |
| test_batch_marks_only_platform_confirmed_tasks_done | 只有平台确认的任务记 done；未确认 status 'unknown' / '待确认' |
| test_tab_failure_status_maps_needs_upload | _last_tab_outcome 'needs_upload' → _tab_failure_status 'needs_upload' |
| test_batch_marks_upload_task_as_needs_upload_and_lists_it | 上传任务 status 'needs_upload' / '待上传'，skip_reason 'upload'，upload_notes 含 '1 个跟读/录音题目组已按配置跳过' |
| test_workbench_task_skipped_upload_unchecks_and_logs | 上传任务取消勾选并记录含 '待你手动上传' 的日志（定义 2 次） |
| test_leaf_verdicts_use_fresh_platform_progress_and_keep_no_leaf_path | 叶子判定用平台 finishProgress=100 确认，无叶子路径保持 True |
| test_leaf_verdicts_fall_back_to_scan_snapshot_when_platform_unreadable | 平台进度不可读时回退扫描快照 |
| test_leaf_verdicts_prefer_platform_row_status | 优先平台行状态：rowStatusText '已完成' → confirmed，'进行中' → 不确认 |
| test_relaxed_caliber_does_not_confirm_when_platform_still_in_progress | 宽松口径下平台 '进行中' 仍不确认；automatableComplete True，excludedCount 1，basisText '平台行状态：进行中' |
| test_leaf_verdicts_platform_status_wins_when_leaves_empty | 叶子为空时以平台行为准：basis 'platform'，rowStatusText '进行中'，不确认 |
| test_stop_before_platform_check_marks_all_unconfirmed | 平台核对前已停止 → 全部 unconfirmed，status 'unknown' |
| test_exception_in_platform_check_marks_all_unconfirmed | 平台核对抛 RuntimeError → 全部 unconfirmed，status 'unknown' |
| test_workbench_task_unconfirmed_marks_unknown_and_keeps_selection | 未确认任务 status 'unknown' / '待确认'，仍留在 _selected，_completed 不加 |
| test_high_scores_use_existing_retry_thresholds | _score_is_abnormal：97 分不异常；等于阈值不异常；阈值-1 异常 |

**QuestionIntegrityTests（8）**
| 测试 | 行为点 |
|---|---|
| test_every_text_and_listening_input_must_be_filled | TEXT / LISTENING_FILL_IN 多输入框须全部填充才返回 True |
| test_missing_answers_do_not_complete_multi_input_question | 答案数少于输入框数 → False |
| test_every_dropdown_blank_must_be_selected | 多下拉须全部选中才 True |
| test_missing_dropdown_answer_prevents_selection | 下拉答案缺失 → False，不执行 JS |
| test_dropdown_verification_error_is_not_success | 下拉校验异常 → False |
| test_dropdown_dom_text_alone_does_not_confirm_selection | 仅 DOM 文本相等不确认选中；_force_select_by_js 按期望返回 |
| test_unparsed_interactive_container_marks_page_incomplete | 未识别的交互容器 → parser.incomplete True |
| test_parse_exception_preserves_incomplete_state | parse 抛异常 → []、incomplete True、记 ERROR |

**MaterialTests（8）**
| 测试 | 行为点 |
|---|---|
| test_empty_audio_is_retried_and_never_starts_prefetch | 空白转录返回 False、不启动预取、不记 _processed_audio_tabs；非空后 True |
| test_failed_media_blocks_answering_in_both_entry_paths | _preprocess_video/_audio 失败 → 不进入 _process_current_tab_content、不调 ask |
| test_whitespace_transcripts_are_not_cached_or_prefetched | 纯空白转录不缓存、不预取、不写 material_messages |
| test_video_material_is_restored_after_reset_without_replaying | reset 后恢复视频材料且不重播 |
| test_video_transcript_is_injected_before_prefetch | 预取通知回调时 material_messages 已含视频转录 |
| test_empty_video_transcript_is_retried | 空视频转录 False 且不记 tab；非空后 True |
| test_failed_playback_is_not_cached_as_completed | 播放失败不记入 _processed_video_tabs / _skipped_video_tabs |
| test_reading_cache_expires_with_ai_context | _load_reading_context 命中缓存不 switch_to.new_window；上下文重置后重新打开 |

**VideoPlaybackTests（8）**
| 测试 | 行为点 |
|---|---|
| test_missing_video_returns_failure | 找不到 video 元素 → _play_video False |
| test_only_ended_playback_returns_success | 仅 ended=True 视为播放完成 |
| test_handle_propagates_playback_result | VideoHandler.handle 传播播放结果 |
| test_popup_handling_pause_extends_video_timeout | 弹窗处理期间延长视频等待超时（320s 仍成功） |
| test_stalled_video_auto_resumes_when_no_popup | 无弹窗时卡住视频自动 _resume_video_if_paused |
| test_popup_monitor_resumes_video_and_clears_handling_flag | 弹窗监视恢复视频并清 _handling_popup |
| test_popup_ai_uses_configured_model_budget_and_exact_letter | 弹窗分析用配置模型（deepseek-reasoner）、max_tokens ≥ 512、精确返回字母 'C' |
| test_popup_ai_handles_none_content_from_reasoning_model | reasoning 模型 content=None 时仍返回 'B' |

**LoginTests（1）/ PublishImageTests（2）**
| 测试 | 行为点 |
|---|---|
| test_failed_login_input_never_prints_credentials | _fill_login_input 失败时输出不含新旧密码明文 |
| test_publish_choice_passes_required_image | _publish_answer_group 单选配图 ask(screenshot=b'image', require_image=True) |
| test_required_image_unavailable_prevents_api_request | require_image 但无截图 → ask 返回 None，不发请求 |

**UnitSelectionTests（12）**
| 测试 | 行为点 |
|---|---|
| test_inactive_or_stale_task_panel_blocks_unit_selection | 面板未激活/未就绪/签名陈旧 → select_course_unit 抛 TimeoutException |
| test_confirmed_unit_panel_can_be_used | 面板激活且已关联或签名更新 → 可用 |
| test_delayed_unit_panel_waits_until_content_changes | 延迟面板等到内容变化才通过谓词 |
| test_stopped_unit_selection_never_clicks | 已停止 → TimeoutException 且不执行点击 JS |
| test_failed_unit_switch_never_opens_same_named_task | 单元切换失败 → 'skipped'，不调用 _process_tab_with_accumulation |
| test_context_is_reset_before_reading_materials_are_loaded | 阅读材料加载前重置 AI 上下文，material_messages 含 passage，结果 'done' |
| test_section_mismatch_blocks_same_named_task | 小节不匹配同名任务 → 'skipped' |
| test_task_page_not_opened_after_click_reloads_and_retries_once | 页面未打开 → reload 后重试 1 次（timeouts [12.0, 8.0]，driver.get 3 次），结果 'done' |
| test_task_click_not_found_skips_without_reload | 点击目标不存在 → 'skipped'，不 reload（get 1 次），不调 _wait_task_page_opened |
| test_current_locked_task_never_opens_player | 当前任务锁定 → 'error'，不打开播放器 |
| test_process_selected_tab_passes_settle_timeout_and_waits_for_placeholder_locked_status | select_course_unit 收到 settle_timeout>0 并等待占位锁定状态 |
| test_scan_does_not_label_old_tasks_as_locked_unit | _scan_course_directory 返回 [] 且 execute_script 调 2 次，不把旧任务标为锁定单元 |

**PublishTaskNavigationTests（15）**
| 测试 | 行为点 |
|---|---|
| test_click_normalizes_blank_target_before_clicking | anchor.target '_blank' → '_self' 后再点击（先归一后点击） |
| test_click_returns_true_when_page_has_not_opened_yet | 点击成功但页面尚未打开 → 返回 True，_wait_task_page_opened 调 2 次 |
| test_wait_task_page_opened_detects_same_tab_navigation | 同标签导航（URL 变化 + 标记）判为已打开 |
| test_wait_task_page_opened_detects_legacy_v2_content | 旧版 ucontent v2 内容页判为已打开 |
| test_wait_task_page_opened_detects_hash_route_change_with_content | hash 路由变化且有内容 → True |
| test_wait_task_page_opened_rejects_hash_route_without_content | hash 路由变化但无内容 → False |
| test_wait_task_page_opened_rejects_hidden_or_wrong_route_legacy_content | 隐藏或错误路由的旧版内容 → False |
| test_wait_task_page_opened_returns_false_on_unchanged_directory | URL 未变且仍是目录页 → False |
| test_wait_task_page_opened_detects_player_frame | 检测到播放器 iframe → True |
| test_wait_task_page_opened_returns_false_on_login_redirect | 跳转 SSO 登录页 → False |
| test_wait_task_page_opened_detects_task_name_marker | 标题含目标任务名的播放器页 → True |
| test_wait_task_page_opened_returns_false_on_intro_video_page | 仅课程介绍视频的过渡页 → False |
| test_task_page_marker_rejects_bare_media_and_body_text | TASK_PAGE_MARKER_JS 不含 "document.querySelector('audio, video')"，含 '.video-js' 与 'data-question-id' |
| test_task_page_marker_recognizes_course_v2_containers | TASK_PAGE_MARKER_JS 含 '.question-common-course-page'、'.pc-heade…' 等 course-v2 容器选择器 |
| test_wait_task_page_opened_accepts_hash_route_change_with_marker | hash 路由变化 + 标记 → True |

**Issue73ReliabilityTests（7）**
| 测试 | 行为点 |
|---|---|
| test_directory_reload_recovers_from_spa_timeout | 目录 SPA 超时后 reload 恢复（driver.get 3 次），结果 'done' |
| test_unit_switch_error_log_strips_stacktrace_and_includes_page_state | 单元切换异常日志不含 'GetHandleVerifier'，含 'TimeoutException' 与 '正在加载菜单…' |
| test_select_course_unit_handles_identical_signature_after_settle | 同签名在 settle 后可接受（计时 t=2.0 重启） |
| test_my_voice_upload_waits_until_uploading_finishes_or_toast_succeeds | _wait_my_voice_upload_ready 等待 '.media-status-done' / '.media-status-uploading'，toast 成功或超时 |
| test_submit_wait_extends_timeout_during_icorrect_grading_without_resubmit | iCorrect 评分中延长等待（timeout 18 → grading_timeout 60），不重复 submit |
| test_submit_wait_retries_submit_after_info_overlay_dismissed_and_aborts_on_validation_error | 信息遮罩关闭后重试 submit 1 次；校验错误中止不 submit |
| test_confirm_dialog_scoped_to_modals_and_supports_submit_button | 确认框 JS 限定 '[role="dialog"]'，含 '确认提交'，支持提交按钮；_last_dialog_kind == 'confirm' |

### 15.14 test_qml_smoke.py（4 个，PySide6/QML 层）
| 测试 | 行为点 | Rust 移植 |
|---|---|---|
| test_all_python_sources_compile_cleanly | UnipusAI_Helper.py 与 unipus_helper/*.py 全部 py_compile 通过 | 改为 cargo check / cargo build 成功 |
| test_all_qml_files_compile_without_errors | 所有 .qml 用 QQmlEngine 编译无错误、组件 Ready | 若保留 QML（qmetaobject）则等价测试；否则记为不适用 |
| test_platform_theme_survives_replacement_qml_engine | 替换引擎后 PlatformInfo 单例仍暴露 dark/themeId | 同上 |
| test_ui_reloader_blocks_reload_while_config_open_or_task_running | 配置窗口打开或任务运行中禁止重载，status 含 '配置窗口' / '任务运行中' | 对 UI 重载门禁做纯逻辑测试 |

### 15.15 test_update_check.py（12 个，被测 unipus_helper/update_check）
| 测试 | 行为点 |
|---|---|
| test_numeric_segments_compare_correctly | compare_versions("3.9.20","3.9.9") > 0；"3.9.9","3.9.20" < 0；"3.9.20" 与 "v3.9.20" 相等 |
| test_extract_app_version_from_source | 从 'APP_VERSION = "3.9.20"' 提取 "3.9.20"；单引号亦可；无版本 → "" |
| test_new_version_detected_from_releases | releases tag v3.9.21 > 3.9.20 → result version "3.9.21"，source "releases"，message 含 "git pull" |
| test_same_version_is_not_an_update | 相同版本 → None |
| test_userscript_release_uses_desktop_main_version | tag 为 userscript-v* 时改用 main 分支源码版本 (source "main") |
| test_falls_back_to_main_raw_when_releases_fail | releases 失败回退 raw main（调用顺序 releases → main），version "3.9.21" |
| test_remote_parse_failure_is_silent | 404 与解析失败 → None，仅 debug 日志 |
| test_empty_body_reports_temporarily_unavailable | 两响应均空 → None，记录 UNAVAILABLE_MESSAGE |
| test_malformed_json_reports_temporarily_unavailable | 坏 JSON → None，记录 UNAVAILABLE_MESSAGE |
| test_timeout_is_silent | 超时 → None，超时参数 5s，debug 日志 |
| test_disabled_sends_no_request | enabled=False → None、不建线程、不发请求 |
| test_background_check_notifies_once | 后台检查完成回调 1 次，version "3.9.21" |

### 15.16 test_workbench_study.py（5 个，被测 WorkbenchController.create_current_study_plan/resume_study/持久化）
| 测试 | 行为点 |
|---|---|
| test_current_page_plan_records_page_and_submit_option | create_current_study_plan(7, auto_submit=True) → plan.kind 'current'，记录 current_url，auto_submit True |
| test_resume_requires_the_original_current_page | 续跑要求当前标签 URL 等于 plan.current_url，否则抛 "切回原题页"，不调 solve_current_page |
| test_current_page_plan_restores_after_restart | study_session.json 持久化；重启后 kind/current_url/segments[0].submit_state 'pending' 恢复，可续跑 |
| test_pending_current_page_submission_resumes_without_recounting_time | submit_state 'pending' 的当前页直接 solve_current_page 1 次，不重新计时，index 0→1，state 'done' |
| test_unconfirmed_current_page_submission_stays_pending | solve_current_page False → 抛 "未确认"，index 仍 0，state 仍 'pending'，_study_paused True |


## 16. AISolver 方法分组与 Rust 拆模块建议

### 16.1 方法分组地图（UnipusAI_Helper.py 11973–18451，约 190 个方法）
| 组 | 行号范围 | 代表方法 | 职责 | 建议归属 |
|---|---|---|---|---|
| G0 初始化/派生判定 | 11982–12150 | `__init__`、`_skip_record_mode`、`_accuracy_controller`、`_ai_available`、`_score_is_abnormal`、`_read_task_score`、`_read_leaf_progress_from_platform` | 字段装配、模式开关、阈值判定 | `solver::config` / `solver::state` |
| G1 停止/致命错误 | 12099–12150 | `_is_fatal_driver_error`、`_is_window_closed_error`、`_is_driver_timeout_error`、`_ensure_active_window`、`_should_stop` | 异常分类 → 可重试/中止 | `solver::stop`（StopToken + 错误分类枚举） |
| G2 批处理主循环 | 12152–12442 | `process_selected_tabs`、`_tab_failure_status` | 遍历 tab、调用 G5、汇总状态、平台核对、回写工作台 | `solver::batch` |
| G3 平台进度核对 | 12444–12725 | `_apply_leaf_completion`、`_leaf_verdicts`、`_leaf_summary_payload`、`_read_row_statuses_from_platform` | 判定叶子/任务是否真正完成 | `grading::verdict`（纯函数） |
| G4 任务页打开/点击 | 12727–12939 | `_wait_task_page_opened`、`_click_publish_task_by_name`、`TASK_PAGE_MARKER_JS` | 目录 → 任务页导航与识别 | `navigation::task_page` |
| G5 单任务编排 | 12941–13155 | `_process_selected_tab` | 单元切换 → 上下文重置 → 入口分发（publish/legacy） | `solver::task` |
| G6 分块填空 | 13157–13279 | `_answer_chunked_fill`、`_parse_numbered_map` | 多空题分块请求与编号映射 | `answer::chunked` |
| G7 阅读上下文 | 13281–13585 | `_load_reading_context` 等 | 目录/正文材料收集、缓存过期 | `material::reading` |
| G8 词汇/口语稿 | 13586–13787 | `_needs_vocabulary`、`_harvest_vocabulary`、`_speaking_script_for`、`_review_speaking_for_record`、`_clean_speech_script`、`_repair_questions` | 词汇表采集、跟读脚本生成与修正 | `material::vocab` / `answer::speaking` |
| G9 累积入口/预取 | 13788–13991 | `_process_tab_with_accumulation`、`_prepare_media_prefetch`、`_start_answer_prefetch`、`_reorder_sorting_by_transcript`、`AnswerPrefetch`(11630) | 累积上下文、后台预答、排序重排 | `solver::pipeline` / `answer::prefetch`（异步任务） |
| G10 官方答案接口 | 13992–14343 | `_answer_api_*`、`ANSWER_API_*` | 官方答案取用、对齐、缓存 | `answer::official` |
| G11 逐页处理主循环 | 14344–14825 | `_process_current_tab_content` | 预处理 → 解析 → 作答 → 翻页 → 提交 → 确认 → 记 hash | `solver::page_loop` |
| G12 publish 子流程 | 14827–17536 | `_process_publish_content`、`_publish_prepare_scope`、`_publish_process_next_group`、`_publish_answer_group`、`_publish_process_quiz`、`_publish_prepare_media`、`_publish_play_one_media`、`_publish_advance_page`、`_publish_open_task_in_new_tab` | 新版 ipublish 任务全部交互 | `publish::*`（scope / groups / quiz / media / nav） |
| G13 hash/对话框/音视频预处理 | 17537–18291 | `_generate_content_hash`、`_handle_confirm_dialog`、`_preprocess_audio_if_needed`、`_preprocess_video_if_needed`、`_has_audio_on_page` | 页面指纹、确认框、材料预处理 | `material::av` / `page::hash` / `dialog` |
| G14 提交确认 | 18292–18451 | `_wait_for_submit_complete`、`_find_visible_submit_button` | 提交、等待、遮罩、iCorrect 评分、重试 | `submit::confirm` |

UCampusBot（18452–18974）独立为 `bot.rs`（登录/驱动装配）；PopupWatcher（18975–19062）独立为 `popup.rs`（后台线程 + 回调）。

### 16.2 主循环状态机（供 Rust 用 enum + 状态转移实现）
`mermaid
stateDiagram-v2
  [*] --> Login: start()
  Login --> CourseLoop: 登录成功 (UCampusBot.login)
  Login --> [*]: 登录失败/窗口关闭
  CourseLoop --> UnitScan: 选中课程 tab
  UnitScan --> TaskFilter: _scan_course_directory 返回任务列表
  TaskFilter --> PerTask: 过滤已完成/不可自动化/上传类 (leaf_is_automatable)
  PerTask --> OpenTask: 切换单元 select_course_unit
  OpenTask --> Preprocess: _wait_task_page_opened == True
  OpenTask --> PerTask: 打开失败 → reload 重试 1 次 → 'skipped'
  Preprocess --> Parse: 音视频转录非空
  Preprocess --> PerTask: 转录空白/播放失败 → False (可重试)
  Parse --> Answer: questions 非空且 !incomplete
  Parse --> PerTask: 空页/incomplete → False 不提交
  Answer --> Submit: executor.execute 全部成功
  Submit --> Confirm: submit 返回 True
  Confirm --> Hash: _wait_for_submit_complete True 或自提交页
  Confirm --> Submit: 遮罩关闭重试 1 次
  Confirm --> PerTask: 失败文案/超时 → False 不记 hash
  Hash --> NextPage: 有下一页 → 回到 Parse
  Hash --> PerTask: 无下一页 → _last_tab_outcome 'done'
  PerTask --> LeafCheck: 批处理末尾 _leaf_verdicts
  LeafCheck --> CourseLoop: done/unknown/needs_upload 写回 tab dict
  CourseLoop --> [*]: stop_requested / 致命 driver 错误
`

### 16.3 Rust 模块边界与 trait 契约
- `trait Driver`：execute_script(js, args) -> Value、find_elements/selector 查找、current_url、switch_to、window_handles、get(url)。测试用内存假实现（对应 MagicMock 驱动）。
- `trait AiClient`：ask(prompt, screenshot: Option<&[u8]>, require_image) -> Option<String>、add_video_transcript_if_new、reset_material（对应 `reset_material`/上下文重置）。
- `trait AnswerExecutor`：execute(question, answer) -> bool、submit() -> bool；专用策略（Video/DiscussionBoard/VocabularyTest/MyVoice…）用 Strategy 枚举而非 trait 对象。
- `trait EventSink`：log(level, msg) + 事件枚举（§8 事件表），替代 print/gui_log_queue。
- `StopToken`：`AtomicBool` + `Condvar` 替代 `threading.Event`；`wait(timeout)` 语义保真（§15.13 delayed_v2 用例）。
- 纯函数模块（无 IO，优先移植、易测）：`grading::verdict`（G3）、`answer::parse`（_parse_* / _split_numbered_answers / _capitalize_*）、`publish::anchor_retry`（§15.10）、`update_check`、`answer::official`（G10）。
- 状态保真：tab dict（§3.3 契约）用 `#[derive(Serialize, Deserialize)] struct TabItem`；study_session.json 对应 `solver::study` 的持久化结构（§14.1 / §15.16）。

### 16.4 规则速查（详见前文）
- 停止/续跑：见 §3.4、§8.4；未确认提交的任务保持 'todo'/'unknown'，不写 done（§15.13）。
- 限流/暂停：见 §8.3（429/5xx 退避、弹窗暂停、视频暂停延长超时）。
- 日志事件：见 §8.5 事件表与 §14.2 日志分级（error/warning/success/info）。
- 锚点重试：累计缺失 ≥ 15s 重开 1 次，白名单 ANCHOR_MISSING_REASONS（§15.10、§13.6）。
