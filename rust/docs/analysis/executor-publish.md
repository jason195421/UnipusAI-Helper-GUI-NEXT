# 答案执行器 / 发布流程 / 内容处理器 —— Rust 重写实现规格

> 来源：UnipusAI_Helper.py 第 5862–11970 行（AnswerExecutor、PublishPlayer 及发布链路、ContentHandler 系列、AnswerPrefetch、提交/目录工具函数）。
> 行号格式统一为 UnipusAI_Helper.py:行号；正则与 JS 均为源码**逐字**摘录（Python 原始字符串去掉 r''/rf'' 外壳；rf'' 中的 {name} 已展开为对应字面量，表中用「」包裹行内代码）。

## 0. 范围、约定与外部依赖

### 0.1 范围
| 区块 | 行号 |
|---|---|
| AnswerExecutor | 5862–8197 |
| PublishPlayer | 8202–8282 |
| _get/_set_publish_iframe_depth | 8285–8311 |
| PublishFrameContext | 8314–8372 |
| PublishTaskScope | 8375–8492 |
| PublishQuestionParser | 8495–9214 |
| PublishAnswerExecutor | 9217–10339 |
| ContentHandler(ABC) | 10342–10350 |
| DiscussionBoardHandler | 10353–10640 |
| AudioHandler | 10643–10704 |
| SelfCheckHandler | 10707–10763 |
| VideoHandler | 10766–11508 |
| FlashcardHandler | 11511–11589 |
| PAGE_SCORE_JS | 11592–11627 |
| AnswerPrefetch | 11630–11668 |
| _format_webdriver_error | 11671–11690 |
| _wait_for_unit_container | 11693–11733 |
| _dismiss_known_info_overlays | 11736–11755 |
| _install_submit_network_hook | 11758–11888 |
| _read_submit_network_state | 11891–11909 |
| _submit_rate_limit_code | 11912–11918 |
| _read_submit_progress_toast | 11921–11936 |
| _describe_submit_timeout_state | 11939–11970 |

### 0.2 外部依赖（本范围外定义，Rust 需另行规格）
- 数据结构：QuestionType(Enum, 507)、Option(534)、Question(542)。本文用到 Question 字段：q_type、number、text、element、options、inputs、banked_blanks、banked_options、is_phrase_mode、group、record_items、speaking_intent、recording_limit_seconds、question_id、group_key、directions、link_items、blank_count、is_evaluation、_record_scores(动态)。Option 字段：letter、text、element、is_selected。
- WebDriverHelper(968)：safe_click(driver, el)、simulate_typing(driver, el, text)、ensure_focused(driver, el, retries)、clear_input_verified(driver, el)、set_value_via_js(driver, el, value, dispatch_blur)、_is_element_focused(driver, el)、LONG_TEXT_JS_THRESHOLD。
- Selectors.SUBMIT_BUTTON(929)：CSS 选择器列表。
- TTSEngine(3431)：synthesize(text, max_seconds) → (fmt, bytes)；enabled；last_error。
- JS 常量（外部）：RECORD_MIC_JS、ORAL_ALOUD_STATE_JS、VOCAB_CARD_JS、VOCAB_NEXT_JS、RECORD_ROW_STATE_JS。
- 函数（外部）：find_record_buttons(driver, root) → List<WebElement>、record_button_selectors() → List[str]、is_expression_bank_question(q) → bool、infer_speaking_intent(text)、recording_limit_for_element(driver, el, text)、_is_selected_css_classes(classes, include_sele_token, include_active, include_select_token)、_normalize_tf_answer(answer)、describe_directory_page_state(driver) → dict、CJK_CHAR_PATTERN、DEBUG_MODE、OpenAICompatibleClient、AudioTranscriber、_chat_request_kwargs、_ai_error_text、_rejects_max_tokens_field、_rejects_temperature_field。

### 0.3 Rust 映射约定
- WebElement → 不透明句柄（可 stale，对应 StaleElementReferenceException 需用 Result 表达）。
- threading.Event → CancellationToken；stop_requested.is_set() → token.is_cancelled()；stop_requested.wait(t) → 阻塞至多 t 秒并返回 bool（true=被取消）；无 stop_event 时 time.sleep(t)。
- time.sleep(s) → std::thread::sleep(Duration::from_secs_f32(s))。
- driver.execute_script(js, args...) / execute_async_script 同名。
- getattr(self,'x',default) 的动态属性在 Rust 中改为显式字段并带默认值（见各节）。
- print 日志文本在 Rust 中保留为 info!/debug! 日志字符串（前缀 \t 仅是人读格式）。

---

## 1. AnswerExecutor（UnipusAI_Helper.py:5862–8197）

### 1.1 类常量与正则（5864–5880）
| 名称 | 值（逐字） | 行 |
|---|---|---|
| ANSWER_LABEL_PATTERN | 「(?:My voice文字作答\|简答题\|选词/选择填空\|填空题\|答案\|选词填空\|翻译\|Answer)」 | 5864 |
| NUMBER_PREFIX_PATTERN | 「(?:空\s*)?\d+\s*(?:\.(?!\d)\|:(?!\d)\|[、：\)\]])\|Blank\s*\d+\s*(?:\.(?!\d)\|:(?!\d)\|[、：\)\]])」——顶层为两分支交替、**无外层括号**；在 1.10 的拼接里会按「…或 Blank…」解释 | 5865 |
| _TOKEN_RE | 「(?<![\d.])(?:(?:空\|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)\|\.(?=\d+\.\d)\|:(?!\d)\|[、：\)\]])」，flags=IGNORECASE，捕获组 1=题号 | 5867–5869 |
| _LINE_TOKEN_RE | 「^[ \t]*(?:(?:空\|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)\|\.(?=\d)\|:(?!\d)\|[、：\)\]])」，flags=IGNORECASE+MULTILINE | 5870–5873 |
| _TRAILING_VALUE_RE | 「[\s,，;；]+$」 | 5874 |
| _NUMBERED_MAP_MARKER_RE | 「(?:^|[\s,;，；])(?:空\s*)?(\d{1,2})\s*(?:\.(?!\d)\|\.(?=\d+\.\d)\|:(?!\d)\|[、：)）])」（本范围内未被引用） | 5875–5877 |
| _NUMBERED_LINE_CLEAN_RE | 「^\s*(?:空\s*)?\d{1,2}\s*(?:\.(?!\d)\|:(?!\d)\|[、：)）])\s*」（本范围内未被引用） | 5878–5880 |

### 1.2 构造（5882–5887）
「__init__(self, driver, tts: Option<TTSEngine> = None, stop_requested: Option<Event> = None)」
- self.driver = driver；self.tts = tts；self.stop_requested = stop_requested 或新建 Event。
- self.speech_review_callback = None（类型：可调用 (q, item, score) → Option<{mode, script}>）。
- self.record_score_threshold = RECORD_MIN_SCORE = 60。
- 隐式动态属性（Rust 显式字段，默认值）：_exact_official_mode: bool = false；_oral_stop_after: f64 = 0.0；last_rate_limit_code: Option<i64> = None（仅 PublishAnswerExecutor）；last_rejection: String = ""（同上）。

### 1.3 分发 execute（5889–5910）
「execute(&self, q: &Question, answer: &str) -> bool」按 q.q_type 查表，未命中 → _fill_unknown（恒 false，7576–7577）。
| QuestionType | 处理函数 |
|---|---|
| SINGLE_CHOICE、LISTENING_CHOICE、VIDEO_CHOICE、VOCABULARY_TEST | _fill_single_choice |
| MULTIPLE_CHOICE | _fill_multiple_choice |
| SORTING | _fill_sorting |
| BANKED_CLOZE | _fill_banked_cloze |
| DROPDOWN_SELECT | _fill_dropdown_select |
| TEXT、MY_VOICE_TEXT | _fill_text |
| LISTENING_FILL_IN | _fill_listening_fill_in |
| MATCHING | _fill_matching |
| PARAGRAPH_MATCH | _fill_paragraph_match |
| RECORD | _answer_record |
| ORAL_ALOUD | _answer_oral_aloud |

### 1.4 单选 _fill_single_choice（5912–5941）
1. valid_letters = [opt.letter 或 chr(65+idx)]。
2. letters = _parse_choice_letters(answer, valid_letters)；为空 → letters = _letters_from_option_text(answer, q)，非空打印「答案不是字母，已按选项原文反查: {letters}」。
3. len(letters) != 1 → 打印「单选题需要一个有效选项，收到: {answer}」，return false。
4. 遍历 q.options：opt.letter.upper() == answer_letter.upper() → return safe_click(opt.element)。
5. 未命中：idx = ord(upper) - ord('A')；0<=idx<len(options) → return safe_click(options[idx].element)。异常吞掉。
6. return false。

### 1.5 多选 _fill_multiple_choice（5943–5958）
1. letters = _parse_choice_letters(answer, [opt.letter…])；为空则 _letters_from_option_text 兜底（同 1.4）。
2. 为空 → false。
3. 对每个 opt：should_select = opt.letter.upper() ∈ letters；若 opt.is_selected != should_select → safe_click(opt.element) 失败 return false；成功后 opt.is_selected = should_select。
4. return true。

### 1.6 排序题（5960–6154）
#### 1.6.1 _fill_sorting（5960–5975）
order = _parse_sorting_order(answer, [opt.letter…])；为空 → false。依次尝试 _apply_sorting_by_react → _apply_sorting_by_drag → _apply_sorting_by_js，任一 true 即返回 true；全部失败 false。

#### 1.6.2 _parse_sorting_order(answer, valid_letters) → List[str]（5977–6003）
```text
valid = [大写非空字母]; valid_set = set(valid); valid 为空 → []
m = fullmatch(r'\s*\d+\s*[.、:：)\]]\s*([A-Z][A-Z\s,，、;；>→-]*)\s*', answer.upper())
  → 命中则 answer = group(1)
numbered = findall(r'\d+\s*[.、)\]]\s*([A-Z])\b', answer.upper())
candidates = numbered 非空 ? numbered : findall(r'\b([A-Z])\b', answer.upper())
if len(candidates) < len(valid):
    compact = findall(r'[A-Z]+', answer.upper())
    for chunk in compact:
        letters = [c for c in chunk if c ∈ valid_set]
        if len(letters) >= len(valid): candidates = letters; break
order = 去重保序过滤(c ∈ valid_set 且 c ∉ order)
return order if len(order)==len(valid) else []
```

#### 1.6.3 _get_sorting_items（6005–6023）
elems = q.element.find_elements(CSS 「.sequence-reply-view-item-text」)。对每个 elem：
- text = elem.text.strip()；letter=""；尝试 spans = elem.find_elements(TAG 「span」)，有则 letter = spans[0].text.strip().replace('.','').replace(')','').upper()。
- letter 为空 → m = match(r'^([A-Z])[\s.、)]*', text)，命中 letter=group(1).upper()。
- letter 非空 → items.push({letter, element: elem})。
_current_sorting_order = [item.letter…]（6025–6026）。

#### 1.6.4 _apply_sorting_by_react（6028–6073）— JS 原文
```js
        const root = arguments[0];
        const order = arguments[1];
        const wrapper = root.matches('.sortable-list-wrapper, .sequence-view')
            ? root
            : root.querySelector('.sortable-list-wrapper') || root.querySelector('.sequence-view');
        if (!wrapper) return false;
        const fiberKey = Object.keys(wrapper).find(k => k.startsWith('__reactFiber$'));
        if (!fiberKey) return false;

        let fiber = wrapper[fiberKey];
        let sortable = null;
        let component = null;
        for (let depth = 0; depth < 12 && fiber; depth++, fiber = fiber.return) {
            const props = fiber.memoizedProps;
            const state = fiber.memoizedState;
            if (!sortable && props && typeof props.onSortEnd === 'function') sortable = fiber;
            if (!component && state && Array.isArray(state.options)) component = fiber;
            if (sortable && component) break;
        }
        if (!sortable || !component) return false;

        const currentOptions = () => (
            (component.stateNode && component.stateNode.state && component.stateNode.state.options)
            || component.memoizedState.options
            || []
        );
        let options = currentOptions();
        if (!order.every(letter => options.some(opt => opt.value === letter))) return false;

        for (let i = 0; i < order.length; i++) {
            options = currentOptions();
            const from = options.findIndex(opt => opt.value === order[i]);
            if (from >= 0 && from !== i) sortable.memoizedProps.onSortEnd({oldIndex: from, newIndex: i});
        }
        return true;
```
调用 execute_script(js, q.element, order)；返回 false → false；异常打印「React 排序失败: {e[:60]}」→ false。成功后 sleep(0.4)，return _current_sorting_order(q) == order。

#### 1.6.5 _apply_sorting_by_drag（6075–6098）
```text
for (target_index, target_letter) in enumerate(order):
    items = _get_sorting_items(q); current_order = [letters]
    if current_order == order: return true
    if target_index >= len(items) or current_order[target_index] == target_letter: continue
    source = items 中 letter==target_letter 的 element；target = items[target_index].element；任一缺失 → false
    execute_script("arguments[0].scrollIntoView({block: 'center'});", source); sleep(0.2)
    ActionChains.click_and_hold(source).pause(0.2).move_to_element(target).pause(0.2).release().perform(); sleep(0.5)
return _current_sorting_order(q) == order   (整体 try，异常打印「拖拽排序失败: {e[:60]}」→ false)
```

#### 1.6.6 _apply_sorting_by_js（6100–6154）— JS 原文
```js
        const root = arguments[0];
        const order = arguments[1];
        const wrapper = root.querySelector('.sortable-list-wrapper') || root.querySelector('.sequence-view');
        if (!wrapper) return false;

        const children = Array.from(wrapper.children);
        const pairs = [];
        for (let i = 0; i < children.length; i++) {
            const node = children[i];
            if (!node.classList.contains('sequence-reply-view-item-text')) continue;
            const letterText = (node.querySelector('span')?.textContent || node.textContent || '').trim();
            const letter = (letterText.match(/[A-Z]/) || [''])[0];
            const numberNode = i > 0 && children[i - 1].classList.contains('sortable-list-question-no')
                ? children[i - 1]
                : null;
            if (letter) pairs.push({ letter, numberNode, itemNode: node });
        }

        const byLetter = new Map(pairs.map(pair => [pair.letter, pair]));
        if (!order.every(letter => byLetter.has(letter))) return false;

        order.forEach((letter, index) => {
            const pair = byLetter.get(letter);
            if (pair.numberNode) {
                const strong = pair.numberNode.querySelector('strong');
                if (strong) strong.textContent = String(index + 1);
                wrapper.appendChild(pair.numberNode);
            }
            wrapper.appendChild(pair.itemNode);
        });

        ['input', 'change', 'mouseup', 'drop', 'dragend', 'sortupdate'].forEach(type => {
            wrapper.dispatchEvent(new Event(type, { bubbles: true }));
        });

        const reactKey = Object.keys(wrapper).find(key => key.startsWith('__reactProps$'));
        if (reactKey) {
            const props = wrapper[reactKey];
            if (props && typeof props.onChange === 'function') props.onChange(order);
            if (props && typeof props.onSortEnd === 'function') props.onSortEnd({ oldIndex: 0, newIndex: 0 });
        }

        return Array.from(wrapper.querySelectorAll('.sequence-reply-view-item-text'))
            .map(node => ((node.querySelector('span')?.textContent || node.textContent || '').match(/[A-Z]/) || [''])[0])
            .join('') === order.join('');
```
调用 execute_script(js, q.element, order)；sleep(0.5)；return bool(result) && _current_sorting_order(q)==order。异常打印「JS排序失败: {e[:60]}」→ false。

### 1.7 选词填空 _fill_banked_cloze（6156–6197）
1. words = _parse_banked_answer(answer, len(q.banked_blanks))；is_phrase_mode = q.is_phrase_mode。
2. success_count=0；for i,(blank,word) in zip(banked_blanks, words)：
   - 仅当 blank['input'] 且 word 非空：
   - clean_word = word.strip() → _strip_given_prefix(blank.get('hint',''), clean_word)。
   - 若 not _exact_official_mode：matched = _match_to_option(clean_word, q.banked_options, is_phrase_mode, allow_rewrite = !is_expression_bank_question(q))；matched 非空 → clean_word = matched。
   - execute_script("arguments[0].scrollIntoView({block: 'center', inline: 'nearest', behavior: 'auto'});", blank['input'])；sleep(0.05)。
   - _fill_text_input_verified(blank['input'], clean_word) 失败 → 打印「空{i+1}: 写入后校验失败，跳过该空」，continue；成功 success_count+=1。
   - 单空异常：打印「填空 {i+1} 失败:{e[:50]}」，logger.error。
3. return bool(banked_blanks) && success_count == len(banked_blanks)。

### 1.8 _match_to_option(answer, options, is_phrase_mode, allow_rewrite=True) → Option<String>（6199–6257）
```text
answer 为空或 options 为空 → None
answer_lower = answer.lower().strip()；为空 → None
valid_options = [非空字符串选项]；为空 → None
精确匹配：opt.lower().strip()==answer_lower → return (not allow_rewrite) ? answer : opt
短语模式(is_phrase_mode):
    for opt: opt_lower=opt.lower().strip()
        若含 '...' 或 '…' 或 '_':
            parts = split(r'\.\.\.|…|_') 去空 strip
            for part: len(part)>=2 且 (answer_lower.startswith(part[:3]) or part.startswith(answer_lower[:3])) → return answer
            continue
        若 answer_lower in opt_lower 且 len(answer_lower)>=4: not allow_rewrite → continue；否则 return opt
        若 opt_lower in answer_lower → return answer
单词模式:
    for opt: opt_lower; len<2 → continue
        若 answer_lower.startswith(opt_lower[:3]):
            若 answer_lower ∈ {opt_lower+'s', +'es', +'d', +'ed', +'ing', opt_lower[:-1]+'ies', opt_lower[:-1]+'ied', opt_lower[:-1]+'ing', opt_lower+opt_lower[-1]+'ed', opt_lower+opt_lower[-1]+'ing'} → return answer
        若 len(answer_lower)>=2 且 opt_lower.startswith(answer_lower[:3]):
            若 opt_lower ∈ {answer_lower+'s', +'es', +'d', +'ed', +'ing'} → return opt
return None
```

### 1.9 填空 _fill_fill_in（6259–6285）
1. answers = _parse_banked_answer(answer, len(q.inputs))。
2. for i, inp in enumerate(q.inputs)：ans = answers[i] 或 ""。
   - ans 非空：hint = (i<len(banked_blanks)) ? banked_blanks[i].hint or '' : ''；stripped = _strip_given_prefix(hint, ans)；若变化打印「空{i+1}: 去掉已给出的「{hint}」-> {stripped}」，ans=stripped；_fill_text_input_verified(inp, ans) 成功 success_count+=1，失败打印「空{i+1}: 写入后校验失败」。
   - ans 为空：打印「空{i+1}: (空)」。
3. 若 q.inputs 非空且 success_count < len(inputs) → 打印「只填写 {success}/{len} 个空，不提交」。
4. return bool(inputs) && success_count == len(inputs)。

_strip_given_prefix(hint, answer)（6287–6295，static）：text=answer.strip()，prefix=hint.strip()；任一为空 → text；len(text)>len(prefix) 且 text[:len(prefix)].lower()==prefix.lower() → text[len(prefix):].lstrip()；否则 text。

### 1.10 答案文本解析（6297–6342、7676–7816）
#### 1.10.1 _extract_answer_by_number(answer, question_number) → str（6297–6320，classmethod）
```text
answer = _normalize_answer_labels(answer)
label_prefix = rf'(?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?'
number_prefix = _number_prefix_pattern(question_number)
next_prefix  = rf'(?<![$\w])(?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})'
pattern = rf'(?<![$\w]){label_prefix}{number_prefix}\s*(.+?)(?=\s*{next_prefix}\s*|$)'
m = search(pattern, answer, DOTALL) → 命中 return _clean_extracted_answer(group(1))
按行兜底：lines = 非空 strip 行；对每行 clean = sub(rf'^(?:{LABEL}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})\s*', '', line, I).strip()
    clean 非空 且 不以数字开头 且 match(rf'^(?:{LABEL}\s*[：:]\s*)?{number_prefix}', line, I) → return _clean_extracted_answer(clean)
return ""
```
#### 1.10.2 _normalize_answer_labels（6322–6329）
re.sub(rf'(?<!^)(?<![$\w])\s+((?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN}))', r'\n\1', answer.strip(), flags=I) —— 把「空白后紧跟标签/题号」替换为换行+该串。

#### 1.10.3 _clean_extracted_answer（6331–6338）
依次 strip 并去掉：开头 rf'^{ANSWER_LABEL_PATTERN}\s*[：:]\s*'；开头 rf'^(?:{NUMBER_PREFIX_PATTERN})\s*'；结尾 rf'\s*{ANSWER_LABEL_PATTERN}\s*[：:]\s*$'；flags=I。

#### 1.10.4 _number_prefix_pattern(n)（6340–6342）
rf'(?:(?:空\s*)?{n}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])|Blank\s*{n}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]]))'

#### 1.10.5 尾注剥离（7676–7716）
| 常量 | 正则（逐字；表格内 \| 代表 |） | 行 |
|---|---|---|
| _TRAILING_NOTE_LINE_RE | \r?\n(?:[ \t]*\r?\n)*(?:[ \t]*[-—_*]{3,}[ \t]*\r?\n(?:[ \t]*\r?\n)*)?[ \t]*(?:>[ \t]*)?(?:[-*•][ \t]+)?(?:[\(\[（【][ \t]*)?(?:\*{1,2}\|_{1,2})?(?:(?:注\|注意\|说明\|备注\|附注\|提示\|补充说明\|补充\|温馨提示\|notes?\|ps)(?:\*{1,2}\|_{1,2})?[ \t]*[:：]\|p\.s\.(?:\*{1,2}\|_{1,2})?(?:[ \t]*[:：]\|[ \t]+))，IGNORECASE | 7676–7684 |
| _TRAILING_INLINE_NOTE_RE | [ \t]*(?:（(?:注\|注意\|说明\|备注\|附注\|提示)\s*[：:][^）]*）\|\((?:注\|注意\|说明\|备注\|附注\|提示\|notes?)\s*[：:][^)]*\))\s*$，IGNORECASE | 7685–7689 |
| _HAS_NUMBERED_ANSWER_RE | (?:^|[\s：:])(?:(?:空\|Blank)\s*)?\d{1,2}\s*(?:\.(?!\d)\|:(?!\d)\|[、：\)\]])，IGNORECASE | 7690–7693 |
| _NEXT_NUMBERED_LINE_RE | \r?\n[ \t]*(?:(?:空\|Blank)\s*)?\d{1,2}\s*(?:\.(?!\d)\|:(?!\d)\|[、：\)\]])，IGNORECASE | 7694–7697 |

_strip_trailing_ai_notes(answer)（7699–7716）：
```text
text = answer.strip(); 空 → ''
for m in _TRAILING_NOTE_LINE_RE.finditer(text):
    before = text[:m.start()]; before.strip() 为空 → continue
    after = text[m.end():]
    若 before 中无 _HAS_NUMBERED_ANSWER_RE 且 after 中有 _NEXT_NUMBERED_LINE_RE → continue（说明行在编号答案之前）
    text = before.rstrip(); break
inline = _TRAILING_INLINE_NOTE_RE.sub('', text).rstrip()
return inline if inline else text
```

#### 1.10.6 _split_numbered_answers(answer, expected_count) → List[str]（7718–7766，static）
```text
text = _strip_trailing_ai_notes(answer)
text = sub(rf'^{ANSWER_LABEL_PATTERN}\s*[：:]\s*', '', text.strip(), I)
token 元组 = (题号, start, end, unambiguous: bool)
_collect(tokens, require_unambiguous=False):
    tokens 空 → []
    chosen={}; cursor=0
    for n in 1..=expected_count:
        candidates = [t for t in tokens if t.n==n and t.start>=cursor]
        无候选 → []
        chosen[n]=candidates[0]; cursor=candidates[0].end
    require_unambiguous 且 所有 chosen[n].unambiguous 均为 false → []
    for n: start=chosen[n].end; end = (n<expected_count)? chosen[n+1].start : len(text)
        value = _TRAILING_VALUE_RE.sub('', text[start:end].strip()); value 空 → []
        result.push(value)
tokens = [(int(g1), start, end, True) for _TOKEN_RE.finditer(text)]
result = _collect(tokens); 非空 → return result
line_tokens = [(int(g1), start, end, not is_ambiguous_dot) for _LINE_TOKEN_RE.finditer(text)]
   is_ambiguous_dot = m[0].rstrip().endswith('.') 且 after[:1].isdigit() 且 not match(r'\d+\.\d', after)
return _collect(line_tokens, require_unambiguous=True)
```

#### 1.10.7 _parse_banked_answer(answer, expected_count) → List[str]（7768–7816，static）
```text
result = ['']*expected_count
answer = _strip_trailing_ai_notes(answer); answer = _normalize_answer_labels(answer)
answer = sub(rf'^{ANSWER_LABEL_PATTERN}\s*[：:]\s*', '', answer.strip(), I)
numbered = _split_numbered_answers(answer, expected_count); 非空 → return numbered
label_prefix = rf'(?:{LABEL}\s*[：:]\s*)?'; next_prefix = rf'(?<![$\w])(?:{LABEL}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})'
matched_any=False
for i in 1..=expected_count:
    number_prefix = _number_prefix_pattern(i)
    pattern = rf'{label_prefix}{number_prefix}\s*(.*?)(?=\s*{next_prefix}\s*|$)'
    m = search(pattern, answer, DOTALL)
    命中: clean = _clean_extracted_answer(g1).replace('\n',' '); result[i-1]=clean; matched_any=True
matched_any → return result
降级切分：lines=非空行；对每行 clean = sub(rf'^(?:{LABEL}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})\s*', '', line, I).strip()
    clean 非空 且 not fullmatch(r'^\d+$', clean) → content_lines.push(_clean_extracted_answer(clean))
for i, content in enumerate(content_lines[:expected_count]): result[i]=content
return result
```


### 1.11 文本题 _fill_text（7164–7219）
1. q.inputs 为空 → false。expected_count = len(inputs)。
2. **单输入框**（expected_count==1）：
   - ans = _extract_answer_by_number(answer, q.number)；若为空且 q_type==TEXT：direct = _clean_direct_text_answer(answer)，len(direct) > len(ans) → ans = direct。
   - 仍为空 → answers = _parse_banked_answer(answer, 1)，ans = answers[0] 或 ""。
3. **多输入框**：answers = _parse_banked_answer(answer, expected_count)；for idx,(inp,ans) in enumerate(zip(inputs,answers),1)：ans 空 → 打印「题{idx}: (空)」continue；否则打印「题{idx}: {ans[:60]}...」，scrollIntoView({block:'center', inline:'nearest', behavior:'auto'})，sleep(0.05)，_fill_text_input_verified 成功则 success_count+=1，失败打印「题{idx}: 写入后校验失败」。return len(answers)==expected_count && success_count==expected_count。
4. 单框续：若 q_type==MY_VOICE_TEXT → ans = _limit_text_answer(ans, 500)。打印「题{q.number}: {ans[:60]}...」或「(空)」。
5. ans 非空：scrollIntoView(同上)，sleep(0.05)；_fill_text_input_verified 失败 → false；MY_VOICE_TEXT → 需 _upload_my_voice_answer_file(q, ans) 成功；return true。ans 为空 → false。

### 1.12 _fill_text_input_verified(inp, ans) → bool（7221–7273）与 _input_value_matches（7275–7282）
```text
WebDriverHelper.simulate_typing(driver, inp, ans); sleep(0.15)
if _input_value_matches(inp, ans): return true
if len(ans) > WebDriverHelper.LONG_TEXT_JS_THRESHOLD:
    try: ensure_focused(driver, inp, retries=2); clear_input_verified(driver, inp); inp.send_keys(ans)
         execute_script("dispatchEvent input/change/blur 各一次 (bubbles)", inp); sleep(0.2)
         if matches: return true
    except: pass
    打印「长文本输入未匹配，重试 JS 同步值」
    try: set_value_via_js(driver, inp, ans, dispatch_blur=True); sleep(0.25); if matches: return true
    except: pass
else:
    打印「输入框为受控组件，使用 JS 同步值」
    try: set_value_via_js(driver, inp, ans, dispatch_blur=True); sleep(0.25); if matches: return true
    except: pass
打印诊断「文本写入校验失败: 当前长度={len(current)}, 期望长度={len(ans)}, maxlength={maxlength 或 '无'}, 已聚焦={focused}」
return false
```
长文本分支 JS（7232–7236）：
```js
arguments[0].dispatchEvent(new Event('input', {bubbles: true}));
arguments[0].dispatchEvent(new Event('change', {bubbles: true}));
arguments[0].dispatchEvent(new Event('blur', {bubbles: true}));
```
_input_value_matches(inp, ans)（static）：current = (inp.value 或 '').replace('\r\n','\n')；expected = ans 同样归一化；return current.strip() == expected.strip()；异常 → false。

### 1.13 My voice 附件上传（7284–7378）
_upload_my_voice_answer_file(q, answer) → bool（7284–7304）：
1. _my_voice_has_uploaded_file(q) 为 true → 打印「My voice 已存在上传文件，跳过自动上传」，return true。
2. file_input = q.element.find_element(CSS 「.question-multi-file-upload input[type="file"]」)；file_path = _create_my_voice_pdf(answer)。
3. JS 把 file_input 置为可见：style.display='block'; visibility='visible'; opacity=1; width='1px'; height='1px'。
4. file_input.send_keys(file_path)；打印「My voice 已上传附件: {basename}」；return _wait_my_voice_upload_ready(q)。
5. 异常 → 打印「My voice 附件上传失败: {e[:80]}」→ false。

_my_voice_has_uploaded_file(q)（7306–7311）：media_list = q.element.find_element(CSS 「.question-multi-file-upload .media-list」)；return bool(media_list 子元素) or bool(media_list.text.strip())；异常 → false。

_my_voice_upload_status(q) → dict（7313–7352）JS 原文：
```js
                const container = arguments[0];
                const clean = t => (t || '').replace(/\s+/g, ' ').trim();
                const vis = el => !!el && !!el.getClientRects().length;
                const root = (container && container.querySelector('.question-multi-file-upload')) || container;
                const mediaList = root && root.querySelector('.media-list');
                const items = mediaList ? [...mediaList.children].filter(el => vis(el) || clean(el.innerText)) : [];
                const mediaText = clean(mediaList && mediaList.innerText);
                const hasItem = items.length > 0 || !!mediaText;
                const doneItems = mediaList ? mediaList.querySelectorAll('.media-status-done').length : 0;
                const uploadingEls = mediaList ? [...mediaList.querySelectorAll(
                    '.media-status-uploading, .ant-progress, .ant-spin-spinning, [class*="progress"]'
                )].filter(vis) : [];
                const uploading = uploadingEls.length > 0 || (
                    doneItems === 0 && /上传中|uploading|\b\d{1,3}%/i.test(mediaText)
                );
                const toasts = [...document.querySelectorAll('.ant-message-notice')].filter(vis).map(el => clean(el.innerText)).join(' ');
                const modals = [...document.querySelectorAll('[role="dialog"], .ant-modal')].filter(vis).map(el => clean(el.innerText)).join(' ');
                const feedback = (toasts + ' ' + modals).trim();
                return {
                    has_item: hasItem,
                    uploading: uploading,
                    toast_success: /上传成功/.test(toasts) || (doneItems > 0 && !uploading),
                    toast_fail: /上传失败/.test(feedback),
                    fallback: false
                };
```
返回非 dict 或异常 → 兜底 {has_item: _my_voice_has_uploaded_file(q), uploading:false, toast_success:false, toast_fail:false, fallback:true}。

_wait_my_voice_upload_ready(q, timeout=20) → bool（7354–7378）：
```text
start=monotonic(); ready_since=None; last_status={}
while monotonic()-start < timeout:
    status = _my_voice_upload_status(q); last_status=status
    status.toast_fail → 打印「My voice 附件上传失败」→ false
    if status.has_item and not status.uploading:
        if status.toast_success or status.fallback: sleep(0.4); return true
        now=monotonic(); ready_since 为 None → ready_since=now
                               elif now-ready_since >= 1.5 → return true
    else: ready_since=None
    sleep(0.4)
打印「My voice 附件上传超时（{timeout}s，has_item=…，uploading=…），停止提交以避免漏传」→ false
```

### 1.14 _create_my_voice_pdf(answer) → 路径（7380–7422）与 _wrap_pdf_text（7424–7439）
- 文件名 unipus_my_voice_{int(time.time())}.pdf，目录 tempfile.gettempdir()。
- lines = _wrap_pdf_text(answer, 82)[:24]；为空 → ["My voice answer"]。
- 文本操作序列起始：["BT", "/F1 12 Tf", "72 760 Td", "16 TL"]；每行 escaped = line.replace("\\","\\\\").replace("(", "\\(").replace(")", "\\)")，追加 f"({escaped}) Tj" 与 "T*"；最后 "ET"。
- stream = "\n".join(text_ops).encode("latin-1", errors="replace")。
- 对象（按序号 1..5）：
  1. << /Type /Catalog /Pages 2 0 R >>
  2. << /Type /Pages /Kids [3 0 R] /Count 1 >>
  3. << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>
  4. << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>
  5. << /Length {len(stream)} >>\nstream\n{stream}\nendstream
- content 以 "%PDF-1.4\n" 开头；offsets=[0]；每个对象前记录 len(content)，再写 "{idx} 0 obj\n" + obj + "\nendobj\n"。
- xref_offset=len(content)；写 "xref\n0 {n+1}\n"、"0000000000 65535 f \n"，然后每个 offsets[1:] 写 f"{offset:010d} 00000 n \n"。
- trailer：f"trailer\n<< /Size {n+1} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"。
- 以二进制写入并返回路径。
- _wrap_pdf_text(text, width)：words = re.sub(r'\s+',' ',text).strip().split(' ')；贪心按 "len(current)+1+len(word) <= width" 合并；返回行列表。

### 1.15 文本清理（7441–7457）
- _clean_direct_text_answer(answer)（static）：去掉 ^(My voice文字作答|简答题|答案|Answer)[：:]\s*（IGNORECASE），再去掉 ^\d+\s*(?:\.(?!\d)|[、)\]])\s*，strip。
- _limit_text_answer(answer, max_chars)（static）：re.sub(r'\s+',' ',answer).strip()；len<=max → 原样；clipped = answer[:max].rstrip()；sentence_end = max(rfind('.'), rfind('!'), rfind('?'))；若 sentence_end >= max*0.6 → clipped[:sentence_end+1]；否则 clipped。

### 1.16 匹配题（7459–7574）
#### 1.16.1 _fill_matching（7459–7482）
total = len(q.inputs) or len(q.banked_blanks)；letters_pool = [opt.letter.upper()] 或 list("ABCDEF")；letters = _parse_matching_letters(answer, total, letters_pool)；空 → 打印「匹配题没有解析出字母: {answer[:80]}」→ false。对每个 idx, inp in enumerate(inputs)：letter = letters[idx] 或 ""；空则 continue；scrollIntoView({block:'center'})；sleep(0.1)；_fill_text_input_verified(inp, letter) 成功 success+=1，失败打印「空{idx+1}: 写入 {letter} 失败」。return success==total or (success>0 and success==len(inputs))。

#### 1.16.2 _fill_paragraph_match（7484–7507）
total 同上；pool = [str(x).upper() for x in q.banked_options] 或 list("ABCDEFGHIJKLMNO")；letters = _parse_paragraph_letters(answer, total, pool)；not any(letters) → 打印「段落匹配没有解析出字母: …」→ false。逐空写入同 1.16.1（无兜底），return success==total。

#### 1.16.3 _parse_paragraph_letters(answer, total, pool)（7509–7523，static）
```text
text = answer.upper(); valid=set(pool); found={}
for num, letter in findall(r'(?:^|[\s,;，；])(\d{1,2})\s*[.、:：)）=\-]?\s*([A-Z])(?![A-Z])', text):
    idx=int(num)-1; 0<=idx<total 且 letter∈valid → found.setdefault(idx, letter)
found 非空 → [found.get(i,"") for i in range(total)]
seq = [c for c in findall(r'(?<![A-Z])([A-Z])(?![A-Z])', text) if c∈valid]
return (seq + [""]*total)[:total]
```

#### 1.16.4 _parse_matching_letters(answer, total, pool)（7525–7574，static）
```text
valid = {大写非空 pool 字母} 或 set("ABCDEFGH")
numbered={}
for m in finditer(r'(?:^|[\s,;，；、])(\d{1,2})\s*[.、:：)）=\-]\s*([A-Za-z])(?=$|[\s,.;:：，；、)）\]\n（(])', raw):
    idx=int(g1)-1; letter=g2; up=letter.upper()
    0<=idx<total 且 up∈valid:
        tail = raw[m.end():m.end()+24]
        若 letter=='a' 且 match(r'[ \t]+[a-z]{2,}', tail) → continue   # 排除英文冠词
        numbered.setdefault(idx, up)
numbered 非空 → [numbered.get(i,"") for i in range(total)]
seq=[]
for line in raw.splitlines():
    cleaned = sub(r'^(?:答案|参考答案|Answer|Answers|Result)\s*[：:]\s*', '', line.strip(), I).strip()
    空 → continue
    fullmatch(r'[A-Z]{2,}') 且全部∈valid → seq.extend(cleaned); continue
    fullmatch(r'[a-z]{2,}') 且 len==total 且全部大写∈valid → seq.extend(cleaned.upper()); continue
    含 [A-Za-z]{2,} → continue
    for ch in findall(r'(?<![A-Za-z])([A-Za-z])(?![A-Za-z])', cleaned): up∈valid → seq.append(up)
len(seq)>=total → seq=seq[:total]
return seq 或 []
```

### 1.17 下拉题 _fill_dropdown_select（7851–8032）
_resolve_dropdown_choice(ans, blank) → (display_text, option_index)（7818–7849，static）：
```text
text=ans.strip(); options=[str(opt).strip() for opt in blank.options 非空]
for index,opt: opt==text → (opt, index)
letter=''; body=''
fullmatch(r'[A-Za-z]', text) → letter=text.upper()
否则 m=match(r'^([A-Za-z])\s*[.、:：)）]\s*(.+)
, text) → letter=g1.upper(); body=g2.strip()
body 非空: for index,opt: opt.casefold()==body.casefold() → (opt,index)
letter 非空: index=ord(letter)-ord('A'); 0<=index<len(options) → (options[index], index)；否则 (body or '', index)
return (text, -1)
```
_fill_dropdown_select 主流程：
1. answers = _parse_banked_answer(answer, len(banked_blanks))；若 banked_blanks 为空、或 len 不符、或任一 answer.strip() 为空 → false。
2. for i,(blank,ans)：ans 空 continue；(expected, option_index) = _resolve_dropdown_choice(ans, blank)；select_wrapper = blank['element']；scrollIntoView({block:'center', behavior:'smooth'})；sleep(0.5)。
3. trigger = select_wrapper.find_element(CSS 「.ant-dropdown-trigger, .ant-select-selector, [role="combobox"]」)，NoSuchElement → trigger = select_wrapper。
4. ActionChains.move_to_element(trigger).click().perform()；sleep(0.8)。
5. 找菜单：最多 5 次，WebDriverWait(2).until(presence_of_element_located(CSS 「.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu, .ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item, [role="listbox"], [class*="dropdown"] li」))，is_displayed 则 break；每次后 sleep(0.3)。未找到 → 打印「下拉菜单未出现，尝试备选方案」，display_value = expected 或 (option_index<0 ? ans : "")，_force_select_by_js 成功则 success_count+=1；continue。
6. target_text = expected 或 (option_index<0 ? ans : "")。候选选择器元组：('.ant-dropdown-menu-item', '.ant-select-item-option', '[role="option"], .ant-select-item-option, .ant-dropdown-menu-item, li[class*="option"]')。_pick_matching_option：对可见候选项取 (text, title 属性)，先精确相等（lower）再子串包含，返回首个。命中 → _click_option_element（ActionChains.click → el.click() → JS click 三级回退），option_clicked=true。
7. 未点击且 option_index>=0：在 dropdown_menu 的「自身或最近 dropdown/listbox 祖先」范围内（找不到则全 driver）收集可见 '[role="option"], .ant-select-item-option, .ant-dropdown-menu-item, li[class*="option"]'；0<=index<len → ActionChains.click，option_clicked=true；否则打印「选项序号 {index+1} 超出菜单范围」。
8. option_clicked：sleep(0.5)；answer_text_elem = select_wrapper.find_element(CSS 「.user-answer-text, .ant-select-selection-item」)；displayed_text = 其 text.strip()；verify_text = expected 或 clicked_label 或 (option_index<0 ? ans : "")；verify_text.lower() in displayed_text.lower() → 打印「验证成功…」success_count+=1；否则打印「视觉反馈异常…」并调用 _sync_react_state(select_wrapper, verify_text or ans)（不计成功）。
9. 未点击 → 打印「未找到选项 '{ans}'」，display_value 同上，_force_select_by_js 成功则 success_count+=1。
10. 单空异常打印「处理空{i+1}失败: {e[:50]}」continue。
11. return success_count == len(banked_blanks)。

_force_select_by_js(select_wrapper, value) → bool（8123–8171）JS 原文：
```js
            var wrapper = arguments[0];
            var value = arguments[1];

            var trigger = wrapper.querySelector('.ant-dropdown-trigger, .ant-select-selector, [role="combobox"]') || wrapper;
            if (!trigger) return false;
            var events = ['mousedown', 'focus', 'click', 'input', 'change', 'blur'];

            events.forEach(function(eventType) {
                var event = new Event(eventType, { bubbles: true, cancelable: true });
                trigger.dispatchEvent(event);
            });

            var textElem = wrapper.querySelector('.user-answer-text');
            if (textElem) {
                textElem.innerHTML = '<p>' + value + '</p>';
                textElem.textContent = value;
            }

            trigger.classList.remove('empty');
            trigger.classList.add('selected');

            var reactKey = Object.keys(trigger).find(k => k.startsWith('__react'));
            if (reactKey) {
                var fiber = trigger[reactKey];
                while (fiber) {
                   if (fiber.memoizedProps && fiber.memoizedProps.onChange) {
                       fiber.memoizedProps.onChange(value);
                       return 'react_onChange_triggered';
                }
                fiber = fiber.return || fiber._debugOwner;
            }
        }

        return false;
```
返回：result=='react_onChange_triggered' 且 value.lower() in (.user-answer-text).text.lower()；sleep(0.3)；异常 → 打印「JS强制设置失败: {e[:50]}」→ false。

_sync_react_state(select_wrapper, value) → bool（8173–8197）JS 原文：
```js
            var wrapper = arguments[0];
            var value = arguments[1];

            wrapper.setAttribute('data-selected-value', value);

            var hiddenInput = wrapper.querySelector('input[type="hidden"]');
            if (hiddenInput) {
                hiddenInput.value = value;
                hiddenInput.dispatchEvent(new Event('change', { bubbles: true }));
            }

            if (!window.__formData) window.__formData = {};
            var scoopIndex = wrapper.closest('[data-scoop-index]')?.getAttribute('data-scoop-index');
            if (scoopIndex) {
                window.__formData[scoopIndex] = value;
            }

            return true;
```
异常 → false。

### 1.18 听力填空 _fill_listening_fill_in（8034–8062）
1. answers = _parse_banked_answer(answer, len(inputs))；inputs 为空、或 len(banked_blanks)!=len(inputs)、或 len(answers)!=len(inputs) → false。
2. for i,(blank_info, ans)：ans 非空且 blank_info['input'] 非空：original_ans=ans；
   - _exact_official_mode 为 true：ans = re.sub(r'\s+',' ',ans).strip()；hint = blank_info.hint or ''；hint 非空 → ans = _strip_given_prefix(hint, ans)。
   - 否则 ans = _normalize_listening_blank_answer(blank_info, ans)。
   - 变化打印「空{i+1}: {original} -> {ans}」否则「空{i+1}: {ans}」；_fill_text_input_verified 成功 success_count+=1，失败打印「空{i+1}: 写入后校验失败」。
3. return success_count == len(inputs)。

_normalize_listening_blank_answer(blank_info, answer)（8064–8088）：
```text
ans = _clean_extracted_answer(answer); ans = re.sub(r'\s+',' ',ans).strip()
left = blank_info.left_context.lower(); right = blank_info.right_context.lower()
若 search(r"\b(to|for|at|in|on)\s*$", left): prep=g1; ans = sub(rf"^{prep}\s+", "", ans, I).strip()
若 right.startswith("at ") 或 "at the ": ans = sub(r"\s+at\s+.+$", "", ans, I).strip()
若 right.startswith("in ") 或 "in the ": ans = sub(r"\s+in\s+.+$", "", ans, I).strip()
若 len(ans.split()) > 8:
    for connector in [' at ', ' in ', ' to ', ' and ']: connector in ans.lower() → ans = split(connector, ans, I)[0].strip(); break
若 _listening_left_expects_ing(left): ans = _to_present_participle_phrase(ans)
return ans
```
_listening_left_expects_ing(left)（8090–8093）：bool(re.search(r"\b(?:i'm|we're|you're|they're|he's|she's|is|are|am)\s*$", left.strip().lower()))。
_to_present_participle_phrase(answer)（8095–8121）：replacements = {go:going, have:having, get:getting, meet:meeting, visit:visiting, watch:watching, see:seeing, start:starting}；m=match(r"^([A-Za-z]+)\b(.*)$", answer.strip())，无 → 原样；verb 以 ing 结尾 → 原样；verb.lower() ∈ replacements → 替换（保留首字母大小写）+rest；否则原样。


### 1.19 录音题（RECORD）（6344–7162）
#### 1.19.1 常量（6344–6348、6393–6394）
| 名称 | 值 | 行 |
|---|---|---|
| RECORD_LEAD_PAD | 0.8 | 6344 |
| RECORD_RETRY_PAD | 1.3 | 6345 |
| RECORD_MIN_SCORE | 60 | 6346 |
| RECORD_MAX_SECONDS | 105.0 | 6347 |
| RECORD_AUDIO_CACHE | 类级 Map<String, Vec<u8>>，进程内共享；写入前若 len>=64 则整体 clear | 6348、7140–7141 |
| ORAL_ALOUD_COUNTDOWN | 130（本范围内未被引用） | 6393 |
| ORAL_ALOUD_TIMEOUT | 420 | 6394 |

录音题返回的分数写入 q._record_scores[idx]（dict，6789 行起多处 setattr），Rust 需在 Question 上增加 score_by_row: HashMap<usize, Option<f64>>。

#### 1.19.2 _answer_record(q, answer="") → bool（6350–6391）
1. items = q.record_items 副本；空 → false。
2. items[0].role_play 为真 → return _answer_role_play(q)。
3. items[0].vocab 为真 → return _answer_vocabulary_read_aloud(q)。
4. _dismiss_record_popup()；probe = execute_async_script(RECORD_MIC_JS, "", RECORD_LEAD_PAD, 0)；probe 为空或 !probe.ok → 打印「录音注入初始化失败: {probe}」→ false。
5. texts = _record_speech_texts(q, answer)。
6. items[0].timed_start → 打印「限时自主口语：等待页面开始录音后注入回答」，return _record_one_item(q, 0, texts)。
7. 所有 item 的 url 均为空 → 打印「录音题没有原声，用 TTS 朗读页面原文」。
8. for idx in 0..len(items)：try _record_one_item(q, idx, texts)；异常打印「第 {idx+1} 条录音失败: {e[:80]}」。
9. missing = [i | !_row_done(q,i)]；非空 → 打印「有 {n} 条没有录制结果，补录: {[i+1…]}」，对每个 missing 再 _record_one_item（异常仅 log）。
10. done = 完成行数；打印「录音题完成 {done}/{len} 条」；return done == len(items)。

#### 1.19.3 朗读题 _answer_oral_aloud(q, answer="")（6396–6429）
1. stop → false。item = record_items[0] 或 {}；text = item.text.strip() 或 _record_reading_text(q)；空 → false。
2. !tts.enabled → 打印「朗读题需要 TTS，TTS 已关闭，跳过」→ false。
3. state = execute_script(ORAL_ALOUD_STATE_JS) 或 {}；state.score.strip() 非空 → 打印已有得分，return true。
4. data = _speech_audio(text, RECORD_MAX_SECONDS)；空 → false。
5. probe = execute_async_script(RECORD_MIC_JS, b64(data), RECORD_LEAD_PAD, RECORD_MAX_SECONDS)；!ok → false。
6. _oral_stop_after = float(probe.dur 或 0) + 1.0；打印「朗读题：开始强制流程（约 4 分钟）」。
7. _oral_aloud_start(q) 失败 → false。
8. score = _wait_oral_aloud(q)；None → 打印「朗读题等待超时，没有拿到分数」→ false；否则打印得分，return true。

_oral_aloud_start(q)（6431–6453）：state=ORAL_ALOUD_STATE_JS；label=state.btn.strip()；state.recording 或 (label 非空且 != 'start') → true。button = q.element.find(CSS 「.p-oral-aloud-button .button-start」)，失败再 driver.find(同)，仍失败 → 打印「找不到朗读题的 start 按钮」→ false。scrollIntoView({block:'center'})；sleep(0.3)；button.click()；异常打印「点击 start 失败: {e[:60]}」→ false。

_wait_oral_aloud(q) → Option<f64>（6455–6493）：
```text
start=now; active_start=None; stopped=False
while now-start < 420:
    stop → None
    state = ORAL_ALOUD_STATE_JS（异常 → {}）
    raw = state.score.strip()
    raw 非空 → return float(raw)（ValueError → 0.0）
    label = (state.timer 或 state.btn 或 '').strip(); m = search(r'(\d{1,2}):(\d{2})', label)
    active = m 存在且 (int(m1)>0 或 int(m2)>0)
    active:
        active_start 为 None → active_start=now
        stop_after = _oral_stop_after
        !stopped 且 stop_after 且 now-active_start >= stop_after:
            stopped=True; 点击 CSS 「.record-icon.button-record」（先 q.element.find，失败 driver.find），用 execute_script('arguments[0].click()')；打印「朗读录音结束，点击停止」
    sleep(2)
return None
```

#### 1.19.4 词汇跟读 _answer_vocabulary_read_aloud(q)（6495–6562）
1. stop → false。total = int(record_items[0].vocab_total 或 0)；<=0 → false。
2. 打印「词汇跟读：共 {total} 张卡片，使用页面原声逐张跟读（不调用 AI）」；_dismiss_record_popup()；probe = async(RECORD_MIC_JS, "", LEAD_PAD, 0)；!ok → false。
3. current = VOCAB_CARD_JS(q.element)；int(current.index) != 1 → execute_script(VOCAB_NEXT_JS, q.element, True) 为假 → 打印「无法返回第一张词汇卡片，停止」→ false。异常 → false。
4. done=0；for index in 1..=total：
   - info = _wait_vocab_card(q, index)；空 → 打印「第 {index} 张卡片尚未就绪，停止」；break。
   - word = info.word.strip()；ok = _record_vocab_card(q, info)。
   - !ok 且 !stop：打印重试；wait(0.5) 未取消 → retry_info=_wait_vocab_card；若 retry_info.recording → _stop_vocab_recording_if_active → 再 _wait_vocab_card；若 retry_info 且 !recording → ok=_record_vocab_card(q, retry_info)，info=retry_info。
   - 打印「词汇跟读 [{index}/{total}] {word} -> OK/失败」；!ok 或 stop → break；done+=1。
   - index==total：若 int(info.slideCount)>total → execute_script(VOCAB_NEXT_JS, q.element)，wait(1.5)；break。
   - moved = execute_script(VOCAB_NEXT_JS, q.element)（异常 → ''）；空 → 打印「找不到下一张卡片的切换方式，停止」；break。
5. 打印「词汇跟读完成 {done}/{total} 张」；return done==total && !stop。

_stop_vocab_recording_if_active(q, info=None)（6564–6585）：current = info 或 VOCAB_CARD_JS(q.element)（异常→None）；!recording → current。buttons=_vocab_record_buttons(q)；非空 → safe_click(buttons[0])。循环 12 次：wait(0.25) 取消 → None；latest=VOCAB_CARD_JS（异常→None）；latest 且 !recording → latest。return current。

_wait_vocab_card(q, index)（6587–6601）：循环 24 次：stop → None；info=VOCAB_CARD_JS(q.element)；满足 int(index)==index 且 word.strip() 非空 且 hasButton 且 _vocab_record_buttons(q) 非空 → return info；异常忽略；wait(0.25) 取消 → None。return None。

_vocab_record_buttons(q)（6603–6608）：slide = q.element.find(CSS 「.swiper-slide-active」)；return find_record_buttons(driver, slide)；异常 → []。

_wait_vocab_upload(q, baseline, timeout=30.0) → bool（6610–6629）：previous=set(baseline.recordings)；循环 max(1,int(timeout*4)) 次：stop→false；info=VOCAB_CARD_JS；info.index!=baseline.index 或 info.word!=baseline.word → false；uploaded = 任一 recordings 中 src 以 http:// 或 https:// 开头且不在 previous；uploaded 且 !recording → true；wait(0.25)。return false。

_record_vocab_card(q, info) → bool（6631–6683）：
```text
stop → false
word = info.word.strip(); url = (info.audio 或 '').split('#')[0].strip(); duration = float(info.duration) or 1.2
data = url ? _download_record_audio(url) : _speech_audio(word, 0)；空 → 打印「{word}: 原声下载失败/TTS 生成失败」→ false
state = async(RECORD_MIC_JS, b64(data), LEAD_PAD, 0)；!ok → false
clip = float(state.dur) or (duration + LEAD_PAD)
baseline = VOCAB_CARD_JS(q.element)；baseline.index!=info.index 或 baseline.word!=word → false
buttons = _vocab_record_buttons(q)；空 → false；button=buttons[0]；scrollIntoView({block:'center'})
wait(0.2) 取消 → false；safe_click(button) 失败 → false
interrupted = wait(clip + 0.8)；buttons = _vocab_record_buttons；空或 safe_click(buttons[0]) 失败 → false
interrupted 或 stop → false
return _wait_vocab_upload(q, baseline)
```

#### 1.19.5 行/按钮/状态辅助（6685–6787）
- _record_row(item)：row_index 非 int 或 <0 → None；rows = driver.find_all(CSS 「.oral-study-sentence」)，空则 「.question-video-dub-pc .question-common-abs-reply > .item」；异常→None；越界→None；rows[row_index]。
- _record_button(q, idx=0)：buttons = find_record_buttons(driver, q.element)；len(buttons)==len(items) 且 idx<len → buttons[idx]；row=_record_row(items[idx] 或 {})；row 非空 → row_buttons=find_record_buttons(driver,row)；非空 → row_buttons[0]；否则 buttons[idx] 或 None。
- _row_state(q, idx) → Option<dict>：execute_script(RECORD_ROW_STATE_JS, q.element, idx, record_button_selectors())；异常 → row=_record_row(items[idx])，None→None；execute_script(RECORD_ROW_STATE_JS, row, 0, selectors)；异常→None。返回字段：score、replay、recorded、blob、uploaded、stop。
- _row_recorded(state, baseline=None)（static，6728–6749）：
```text
!state → false
if state.score is not None:
    !baseline → true
    state.score != baseline.score → true
    state.replay 且 state.replay != baseline.replay → true
    baseline.score is None 且 state.score is not None → true
if baseline 且 state.replay != baseline.replay → true
if state.recorded: !baseline → true
if baseline: return (state.blob or 0) > (baseline.blob or 0) or (state.uploaded or 0) > (baseline.uploaded or 0)
return bool(state.recorded)
```
- _row_done(q, idx) = _row_recorded(_row_state(q, idx) 或 {})。
- _record_reading_text(q)：parts=[item.text.strip()]；joined=' '.join(非空).strip()；非空 → joined[:600]；否则 q.text 逐行 strip，取含 re.search(r'[A-Za-z]{3}') 且 !CJK_CHAR_PATTERN.search 的行，' '.join()[:600]。
- _record_speech_texts(q, answer) → List[str]：count=len(items)；<=0→[]；speaking_intent=='answer'：text=answer.strip()；return (text 且 count>1) ? _split_speech(text,count) : [text]*count。否则 text = answer.strip() 或 _record_reading_text(q)；texts 同上；return [item.text.strip() 或 texts[idx]]。
- _split_speech(text, count)（static）：sentences=[s.strip() for s in re.split(r'(?<=[.!?])\s+', text) 非空]；<=1 → [text]+['']*(count-1)；size=max(1, ceil(len/count))；chunks=[' '.join(sentences[i:i+size]) 每 size 段] 过滤空；补 '' 至 count；chunks[:count]。
- _tts()：tts 为 None → 新建 TTSEngine()。
- _speech_audio(text, idx) → Option<bytes>：text 空 → 打印「第 {idx+1} 条: 没有可朗读的稿件」→ None；(fmt,data)=engine.synthesize(text, RECORD_MAX_SECONDS)；data 空 → 打印「TTS 合成失败（{engine.last_error 或 '未知原因'}）」→ None；打印「TTS 生成 {fmt} 音频 {len} 字节」。

#### 1.19.6 单条录音 _record_one_item(q, idx, texts=None) → bool（6807–6966）
```text
items = q.record_items; idx>=len → false; item=items[idx]
original_url = item.url.strip()
url = (speaking_intent=='answer') ? '' : original_url
video_cue = item.video_cue
text: intent=='answer' → texts[idx] 或 ''
      否则 → (texts[idx] 或 '') or item.text.strip()
intent=='answer' 且 text 空 → 打印「第 {idx+1} 条: 自主回答稿为空，不朗读题干」→ false
intent=='read' 且 !(url 或 text.strip()) → 打印「…没有样音或可朗读原文」→ false
baseline = _row_state(q,idx) 或 {}
last_state=None; attempts = item.timed_start ? 1 : 2
for attempt in 0..attempts:
    pad = attempt==0 ? LEAD_PAD : RETRY_PAD
    baseline = _row_state(q,idx) 或 {}
    source_url = intent=='answer' ? '' : url
    source_url 非空: data=_download_record_audio(source_url)；空 → 打印「参考音频下载失败」→ false；max_dur=0.0
    否则: data=_speech_audio(text, idx)；空 → false
          limit=q.recording_limit_seconds
          max_dur = (limit 且 intent=='answer') ? clamp(float(limit)-pad-1.0, 1.0, MAX_SECONDS) : MAX_SECONDS
    state = async(RECORD_MIC_JS, b64(data), pad, max_dur[, video_cue])
    !state.ok → 打印「音频注入失败」→ false
    clip = float(state.dur) or (float(item.duration) or 0 + pad)

    -- 限时口语分支 (item.timed_start) --
    start_button = q.element.find(CSS 「.p-oral-personal-state-flow-wrapper .button-start」)；失败 → false
    !(_row_state(q,idx) 或 {}).stop → safe_click(start_button) 失败 → false
    limit = float(q.recording_limit_seconds 或 90.0)
    deadline = monotonic + clamp(limit+15, 30.0, 120.0)
    while monotonic<deadline 且 !stop: current=_row_state; current.stop → break; wait(0.25) 取消 → false
    循环自然结束(未 break) → 打印「等待限时口语进入录音状态超时」→ false
    打印；wait(clip+0.5) 取消 → false
    current=_row_state；current.stop → stop_button=_record_button(q,idx)；None 或 safe_click 失败 → false
    timeout = clamp(clip*1.2, 30.0, 120.0)
    last_state = _wait_record_finish(q, idx, timeout, baseline)
    last_state 且 _row_recorded(last_state, baseline) → 记录分数、打印「限时口语完成…」、return true
    return false

    -- 普通分支 --
    button=_record_button(q,idx)；None → 打印「录音按钮已消失」→ false
    scrollIntoView({block:'center'}); sleep(0.3)
    safe_click(button) 失败 → false
    stop_event.wait(clip+1.0) 取消 → false（无 stop_event 时 sleep(clip+1.0)）
    stop_button=_record_button(q,idx)；None 或 safe_click 失败 → 打印「点击停止失败」（继续）
    timeout = clamp(clip*1.2, 30.0, 120.0)
    last_state = _wait_record_finish(q, idx, timeout, baseline)
    score = (last_state 或 {}).score
    score is None:
        last_state 且 _row_recorded(last_state, baseline) → 记录 None、打印「已录制（…未返回分数）」→ return true
        打印「未拿到录制结果（可能录音未被识别）」
    否则:
        打印「得分 {score}」；记录分数；threshold=float(record_score_threshold 或 60)（TypeError/ValueError→60.0）
        float(score) >= threshold → return true
        attempt==0 且 intent=='answer':
            callback=speech_review_callback；可调用 → decision=callback(q,item,float(score))（异常→None）
            decision.mode=='answer' 且 decision.script → text=script.strip(); url=''
            否则 decision.mode=='read' → q.speaking_intent='read'; text=(item.text 或 item.prompt 或 q.text).strip(); url=original_url
            否则 → 打印「低分后未能生成可用回答稿，保留未完成」→ return false
    sleep(0.6)
    last_state is None → break
循环结束：
!last_state 或 !_row_recorded(last_state, baseline) → false
score=last_state.score; None → true
threshold 同上；return float(score) >= threshold
```

_wait_record_score(q, idx, timeout=20.0)（6968–6970）：state=_wait_record_finish(q, idx, timeout)；state ? state.score : None。

_wait_record_finish(q, idx, timeout=25.0, baseline=None) → Option<dict>（6972–7000）：
```text
deadline=now+timeout; extra_stops=0; saw_score_clear = baseline.score is None
while now<deadline:
    state=_row_state(q,idx)
    state:
        state.score is None → saw_score_clear=True
        new_score = state.score is not None 且 (saw_score_clear 或 state.score!=baseline.score 或 state.replay!=baseline.replay)
        new_score 或 _row_recorded(state, baseline) → return state
    state 且 state.stop 且 extra_stops<2:
        extra_stops+=1; button=_record_button(q,idx)；非空 → safe_click；打印「检测到仍在录音，补一次停止点击」
        sleep(1.5); continue
    sleep(0.5)
return None
```

#### 1.19.7 角色扮演 _answer_role_play(q) → bool（7002–7122）
1. _dismiss_record_popup()；roles = q.element 中可见的 CSS 「.role-list label.label」；非空且 safe_click(roles[0]) 失败 → false。
2. WebDriverWait(10).until(存在可见 「.role-reply .record-seat, .role-play-quiz .record-seat, .record-seat」)。
3. 读取台词 JS（7012–7031）：
```js
                const row = arguments[0].querySelector('.role-reply .list-item-review') ||
                    arguments[0].querySelector('.role-play-quiz .list-item-review');
                if (!row) return null;
                let fiber = row[Object.keys(row).find(k => k.startsWith('__reactFiber'))];
                while (fiber && !(fiber.memoizedProps || {}).question) fiber = fiber.return;
                const question = fiber && fiber.memoizedProps.question;
                const selected = arguments[0].querySelector(
                    '.role-reply .score:not(.hide), .role-play-quiz .score:not(.hide)');
                const role = selected && selected.closest('.list-item-review').querySelector('.role');
                if (!question || !role) return null;
                const children = question.children || [];
                const roleName = value => typeof value === 'string'
                    ? value.trim()
                    : String(value && (value.name || value.label || value.title) || '').trim();
                const selectedRole = (role.textContent || '').replace(/\s+/g, ' ').trim();
                return {lines: children.filter(x => roleName(x.role) === selectedRole)
                    .map(x => ({url: (x.contents || []).find(c => c.type === 1 && c.path)?.path || ''})),
                    seconds: children.reduce((s, x) => s + ((x.config || {}).recordTime || 0) / 1000, 0)};
```
   info 为空或 info.lines 为空 → 打印「无法读取角色台词」→ false。
4. 对每条 line：data=_download_record_audio(line.url.split('#')[0])；空 → 打印「角色台词缺少参考音频」→ false；clips.push(b64(data))。
5. 预加载台词音频 JS（7042–7059）：
```js
                const done = arguments[arguments.length - 1], api = window.__ucRec;
                if (!api) { done(false); return; }
                (async () => {
                    const queue = [];
                    for (const b64 of arguments[0]) {
                        const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0));
                        queue.push(await api.ctxOf().decodeAudioData(bytes.buffer));
                    }
                    api.rolePlayStream = api.stream;
                    api.rolePlayQueue = queue;
                    api.stream = function () {
                        api.buf = api.rolePlayQueue.shift() || null;
                        return api.rolePlayStream();
                    };
                    done(true);
                })().catch(() => done(false));
```
   prepared 为假 → 打印「角色台词音频初始化失败」→ false。
6. seats = q.element 中 「.role-reply .record-seat, .role-play-quiz .record-seat, .record-seat」；seat = 首个可见；无 → false。
7. record_icon：依次尝试 seat.find(CSS 「:scope > svg」)、「svg」，取首个非空；有 → safe_click(record_icon[0])；未点击 → safe_click(seat)；仍未点击 → false；started=true。
8. deadline = now + max(90, min(600, info.seconds*2 + 60))。循环（now<deadline 且 !stop）：执行状态 JS（7088–7097）：
```js
                        const root = arguments[0], api = window.__ucRec;
                        const rows = [...root.querySelectorAll('.role-reply .list-item-review, .role-play-quiz .list-item-review')];
                        const scores = [...root.querySelectorAll('.role-reply .score:not(.hide), .role-play-quiz .score:not(.hide)')];
                        const audio = root.querySelector('.role-reply audio') || root.querySelector('.role-play-quiz audio');
                        return {left: api.rolePlayQueue.length,
                            scores: scores.map(x => x.textContent.trim()),
                            finished: rows.length && rows[rows.length - 1].classList.contains('active') &&
                                (!audio || audio.paused || audio.ended)};
```
   当 left==0 且 scores.len==clips.len 且 所有 scores 非空 且 finished → 打印「角色扮演录音完成，得分: …」；started=false；return true。每次 wait(0.5)。
9. 超时打印「角色扮演录音未完成」→ false。
10. finally：started 时点击 「.role-reply .pre-page-btn」首个；然后执行还原 JS（7111–7119）：
```js
                    const api = window.__ucRec;
                    if (api && api.rolePlayStream) {
                        api.stream = api.rolePlayStream;
                        delete api.rolePlayStream;
                        delete api.rolePlayQueue;
                        api.buf = null;
                    }
```
11. 整体 except → 打印「角色扮演处理失败: {e[:100]}」→ false。

#### 1.19.8 _download_record_audio(url) → Option<bytes>（7124–7146）
url 空 → None；RECORD_AUDIO_CACHE 命中 → 返回。HTTP GET，头：User-Agent = 「Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36」，Referer = 「https://ucontent.unipus.cn/」，timeout=20s。data 非空 → 缓存（>=64 先 clear）。异常打印「参考音频下载失败: {e[:80]}」→ None。

#### 1.19.9 _dismiss_record_popup()（7148–7162）
执行 JS：对选择器 ['.system-info-cloud-ok-button', '.know-box .iKnow', '.ant-modal-close', '.ant-modal-confirm-btns .ant-btn-primary'] 逐个 document.querySelector 并 click（存在即点）；sleep(0.4)；异常忽略。

### 1.20 提交按钮识别与 submit()（7579–7648）
_button_text(el)（static）：text = el.text 或 aria-label 或 ''；return re.sub(r'\s+','',text).lower()。
_is_navigation_button(el)：text 含任一 ['上一题','下一题','上一页','下一页','prev','previous','next','nextquestion']。
_is_submit_button(el)：
```text
text = _button_text(el)
_is_navigation_button → false
text 含任一 ['已提交','已完成','提交成功','保存成功','submitted'] → false
text 含任一 ['提交','确认提交','完成','submit','done','finish'] → true
tag_name=='button' 且 type=='submit' → true
否则 false
```
submit() → bool（7602–7648）：
1. priority_selectors = ['.submit-bar-pc--btn-1_Xvo', 'button[type="submit"]', 'button.submit-btn', '.question-common-course-page a.btn', '.question-common-course-page .btn', 'a.btn']；对每个选择器 find_all，首个 is_displayed 且 is_enabled 且 _is_submit_button 的按钮 → return safe_click(btn)。选择器异常则 continue。
2. 再遍历 Selectors.SUBMIT_BUTTON，同上。
3. 文本兜底 JS（7630–7641）：
```js
                const clean = t => (t || '').replace(/\s+/g, '');
                const cands = [...document.querySelectorAll('button, a, div, span')];
                for (const el of cands) {
                  if (!el.getClientRects().length) continue;
                  const text = clean(el.innerText);
                  if (text !== '提交' && text !== '交卷' && text !== '确认提交') continue;
                  if (el.querySelector('button, a, div')) continue;
                  return el;
                }
                return null;
```
   命中 → 打印「通过文本兜底点击提交按钮」→ return safe_click(el)。
4. return false。

### 1.21 选择题字母解析（7650–7674）
_parse_choice_letters(answer, valid_letters) → List[str]（classmethod）：
```text
answer = sub(r'^\s*(?:单选题|多选题)\s*[：:]\s*', '', answer)
answer = _clean_extracted_answer(answer).rstrip('.。').upper()
not fullmatch(r'[A-Z][A-Z\s,，、/;&+]*', answer) → []
letters = 去重保序 findall(r'[A-Z]', answer)
valid = {大写 valid_letters}
return (set(letters) ⊆ valid) ? letters : []
```
_letters_from_option_text(answer, question) → List[str]（static）：lowered = answer.strip().lower()；对每个 opt：body = opt.text.strip().lower()；len(body)<6 → 跳过；body = re.sub(r'\s+',' ',body)；body[:40] in re.sub(r'\s+',' ',lowered) → hits.push(opt.letter.upper())；返回去重保序。


---

## 2. 新版发布播放器链路（UnipusAI_Helper.py:8202–10339）

### 2.1 PublishPlayer（8202–8282）
| 常量 | 值 | 行 |
|---|---|---|
| FRAME_CSS | ('iframe#ipublish-pc-book-easy-iframe', 'iframe[id*="ipublish"][id*="iframe"]', 'iframe[src*="ipub.unipus.cn"]') | 8204–8208 |
| SHELL_HOST_HINT | 'ucontent.unipus.cn' | 8209 |
| SHELL_PATH_HINT | 'publishpc_default' | 8210 |
| GROUP_CSS | '[data-ipublish-question-group-type]' | 8212 |
| QUESTION_CSS | '[data-question-id]' | 8213 |
| SUBMIT_CSS | '[data-ipublish-event-type="question-submit"]' | 8214 |
| SUBMITTED_KEYWORDS | ('重新作答', '已提交', '查看答案', '已批改') | 8216 |

- reset(driver)：_set_publish_iframe_depth(driver, 0)；driver.switch_to.default_content()（异常忽略）。（8219–8224）
- find_frame(driver) → Option<WebElement>：先 reset；按 FRAME_CSS 顺序 find_elements，首个非空列表的 [0]；全空 → None。（8227–8236）
- has_content_frame(driver) = find_frame 非空。（8239–8240）
- is_publish_page(driver) → bool：url 同时含 SHELL_HOST_HINT 与 SHELL_PATH_HINT → true；否则 frame=find_frame，None→false；switch_to.frame(frame) 后，存在 GROUP_CSS 元素或 SUBMIT_CSS 元素 → true（finally reset）；异常 → reset，false。（8243–8263）
- button_text(el) → str：text = el.text，空则 innerText，再空则 textContent；return re.sub(r'\s+', '', text)。（8266–8282）

### 2.2 iframe 深度登记（8285–8311）
- _PUBLISH_IFRAME_DEPTHS: WeakKeyDictionary<driver, int>；_PUBLISH_IFRAME_DEPTH_FALLBACK: Dict<id(driver), int>（driver 不可弱引用时的兜底）。
- _get_publish_iframe_depth(driver) → int：None→0；弱字典取值 int()；TypeError → fallback[id(driver)] 或 0。
- _set_publish_iframe_depth(driver, value)：None → 返回；depth = max(0, int(value))；depth==0 → 删除键，否则写入。弱字典 TypeError 时操作 fallback 字典。
- Rust：改为 driver 实例字段 publish_iframe_depth: u32（每个 Session/标签页独立），语义等价。

### 2.3 PublishFrameContext（8314–8372）—— iframe 进入/退出上下文
字段：driver、entered: bool=false、_nested: bool=false。
- _currently_in_iframe(driver)：execute_script("return window !== window.top;") is True；异常→false。
- __enter__：
  1. depth = 当前深度；若 depth>0 且已在 iframe 中 → 深度=depth+1，_nested=true，entered=true，返回 self（**不切换 frame**）。
  2. 否则深度归零，entered = self.enter()，返回 self。
- __exit__：
  1. depth = 当前深度。
  2. _nested → 深度=max(0,depth-1)，返回（不切 frame）。
  3. entered → new_depth=max(0,depth-1)；写入；new_depth==0 → PublishPlayer.reset。
  4. 未 entered 且 depth==0 → PublishPlayer.reset。
- enter() → bool：若已在 iframe → entered=true，深度=max(1,旧)，true。否则最多 3 次：frame=find_frame（**每次 reset 回顶层**）；None → false；switch_to.frame(frame) 成功 → entered=true，深度=max(1,旧)，true；异常 sleep(0.5)。3 次均失败 → false。

### 2.4 PublishTaskScope（8375–8492）
```text
@dataclass(frozen=True)
class PublishTaskScope:
    document_url: str
    start_anchor: str = ''
    end_anchor: str = ''
    title: str = ''
    block_only: bool = False
```
#### capture_visible(driver)（8385–8421）— JS 原文
```js
            const selector = '[data-lexical-node-type="question-block"]';
            const blocks = [...document.querySelectorAll(selector + ', [data-ipublish-question-group-type]')]
                .filter(el => el.matches(selector) || !el.closest(selector));
            const candidates = blocks.map(el => {
                const r = el.getBoundingClientRect();
                let top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
                let left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
                for (let p = el.parentElement; p; p = p.parentElement) {
                    const style = getComputedStyle(p), box = p.getBoundingClientRect();
                    if (/auto|scroll|hidden|clip/.test(style.overflowY)) {
                        top = Math.max(top, box.top); bottom = Math.min(bottom, box.bottom);
                    }
                    if (/auto|scroll|hidden|clip/.test(style.overflowX)) {
                        left = Math.max(left, box.left); right = Math.min(right, box.right);
                    }
                }
                const anchor = el.dataset.lexicalNodeAnchor || el.id;
                const visible = el.getClientRects().length && right > left && bottom > top;
                return {el, anchor, height: visible ? bottom - top : 0};
            }).filter(item => item.anchor && item.height > 0)
              .sort((a, b) => b.height - a.height);
            if (!candidates.length) return {error: '当前视口没有题目，请先滚动到需要处理的题块'};
            const {el, anchor} = candidates[0];
            const root = el.closest('.editor-content') || document.body;
            const headings = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].filter(head =>
                !head.closest('[data-ipublish-question-group-type]') &&
                (head.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING));
            const heading = headings[headings.length - 1];
            return {document_url: location.href.split('#')[0], start_anchor: anchor,
                    title: heading ? (heading.innerText || heading.textContent || '').trim() : '当前题块',
                    block_only: true};
```
返回 dict 为空或含 error → ValueError(error 或「无法定位当前可见题块」)；否则 cls(**state)。

#### capture(driver, anchor='')（8424–8457）— JS 原文
```js
            const anchor = arguments[0] || decodeURIComponent(location.hash.slice(1));
            const url = location.href.split('#')[0];
            const find = id => document.getElementById(id) ||
                [...document.querySelectorAll('[data-lexical-node-anchor]')]
                    .find(el => el.dataset.lexicalNodeAnchor === id);
            if (!anchor) {
                if (document.querySelector('[data-lexical-node-type="heading"], [data-marker-id*="#"]'))
                    return {error: '没有当前任务锚点'};
                return {document_url: url};
            }
            const start = find(anchor);
            if (!start) return {error: '找不到当前任务正文锚点: ' + anchor};
            const title = (start.innerText || start.textContent || '').trim();
            if (!/^H[1-6]$/.test(start.tagName)) {
                if (start.matches('[data-lexical-node-type="question-block"], ' +
                                  '[data-ipublish-question-group-type]'))
                    return {document_url: url, start_anchor: anchor, title, block_only: true};
                return {error: '当前任务锚点不是可识别的章节标题或题块'};
            }
            const root = start.closest('.editor-content') || document.body;
            const rank = Number(start.tagName.slice(1));
            const end = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(el =>
                !el.closest('[data-ipublish-question-group-type]') &&
                Number(el.tagName.slice(1)) <= rank &&
                (start.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING));
            const endAnchor = end && (end.dataset.lexicalNodeAnchor || end.id);
            if (end && !endAnchor) return {error: '下一任务标题缺少定位锚点'};
            return {document_url: url, start_anchor: anchor, end_anchor: endAnchor || '', title};
```
参数 anchor；返回为空或含 error → ValueError(error 或「无法读取当前任务范围」)。

#### select(driver, groups) → List<dict>（8459–8492）— JS 原文
```js
            const [url, startId, endId, blockOnly, groups] = arguments;
            const find = id => document.getElementById(id) ||
                [...document.querySelectorAll('[data-lexical-node-anchor]')]
                    .find(el => el.dataset.lexicalNodeAnchor === id);
            if (location.href.split('#')[0] !== url) return null;
            const start = startId ? find(startId) : null;
            let end = endId ? find(endId) : null;
            if ((startId && !start) || (endId && !end)) return null;
            // 若捕获范围时下一同级/上级标题尚未懒加载（endId 为空），选择时动态补算上界，防止跨节误触（如 Vocabulary 越界到 Unit test）
            if (!end && start && !blockOnly && /^H[1-6]$/.test(start.tagName)) {
                const root = start.closest('.editor-content') || document.body;
                const rank = Number(start.tagName.slice(1));
                end = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(el =>
                    !el.closest('[data-ipublish-question-group-type]') &&
                    Number(el.tagName.slice(1)) <= rank &&
                    (start.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING)) || null;
            }
            if (end && !(start.compareDocumentPosition(end) & Node.DOCUMENT_POSITION_FOLLOWING))
                return null;
            return groups.map(group => {
                if (!group.isConnected) return false;
                if (!start) return true;
                if (blockOnly) return start === group || start.contains(group);
                return (start === group || start.contains(group) ||
                    !!(start.compareDocumentPosition(group) & Node.DOCUMENT_POSITION_FOLLOWING)) &&
                    (!end || !!(group.compareDocumentPosition(end) & Node.DOCUMENT_POSITION_FOLLOWING));
            });
```
参数 (self.document_url, start_anchor, end_anchor, block_only, [g['element']…])；返回 None → ValueError('当前任务文档或边界已变化，停止作答以免越界')；否则 zip 过滤 included。

### 2.5 PublishQuestionParser（8495–9214）
#### 2.5.1 常量（8497–8537）
| 名称 | 值 | 行 |
|---|---|---|
| GROUP_KINDS | single_choice_group/multiple_choice_group/multi_choice_group/evaluation_group→choice；true_false_group→true_false；fill_blanks_group/fill_blanks_choice_group→fill；fill_blanks_dropdown_group→dropdown；short_answer_group/translation_group/writing_group→text；multi_media_upload_group→upload；ai_oral_practice_group→ai_oral；rich_text_read_group/discussion_group→skip；text_match_group→link_match；oral_personal_state_group/oral_sentence_scoop_group/vocabulary_group→record；sequence_group→sorting | 8497–8518 |
| QUESTION_TYPE_KINDS | single_choice/multiple_choice/evaluation→choice；true_false→true_false；fill_blanks/fill_blanks_choice→fill；fill_blanks_dropdown→dropdown；short_answer/translation/writing→text；oral_personal_state/oral_sentence_scoop→record | 8520–8533 |
| CHOICE_HEADER_SKIP | 'strongListView' | 8534 |
| EXPLANATION_PLACEHOLDERS | ('请输入',) | 8535 |
| TITLE_NOISE_WORDS | ('自动判题', 'AI判题', 'AI 判题', '计分', '已提交', '重新作答', '提交') | 8536 |
| TRUE_FALSE_LABELS | {'T': ('T','TRUE','正确'), 'F': ('F','FALSE','错误')} | 8537 |
| LINK_NODE_WAIT_SECONDS | 12.0 | 9089 |

字段：driver、unsupported: List[str]=[]、passages: List[str]=[]、missing_group_type_count: int=0、missing_group_type_sample: dict={}、missing_group_type_logged: bool=false。（8539–8546）
classify_group(t) = GROUP_KINDS.get(t.strip(), 'unknown')。

#### 2.5.2 collect_groups（8552–8595）
find_elements(GROUP_CSS) 异常→[]。对每个 element：group_type = data-ipublish-question-group-type strip；为空 → missing_type+=1，若尚无样例且未记录过 → 样例 {class: class[:80], text: element_text(el,40)}，continue；visible = is_displayed（异常 false）；push {element, type, group_type, kind: classify_group, visible}。结束后写回 missing_group_type_count/sample；missing_type>0 且未记录过 → 打印「[采集] collect_groups 跳过 {n} 个缺 data-ipublish-question-group-type 的容器（样例 class=… 文本=…）」并置 logged。

#### 2.5.3 提交按钮与组键（8597–8628）
- submit_button(group)：group 内 SUBMIT_CSS 列表，首个 is_displayed；否则 buttons[0]；无 → None。
- group_submitted(group) = submit_button 存在且 button_text 含任一 SUBMITTED_KEYWORDS。
- group_key(group)：group_id = id 属性；group_type；question_ids = 各 _question_nodes 的 data-question-id；无 id 且无 qid → f'{group_type}:{element_text(group,120)}'；否则 f'{group_type}:{group_id}:{",".join(ids)}'。

#### 2.5.4 文本抽取（8630–8742）
- clean_text(text, limit=4000)：re.sub(r'[ \t]+',' ') → re.sub(r'\n{3,}','\n\n') → strip()[:limit]（limit=None 不截断）。
- element_text(el, limit=4000)：el.text 非空白直接用；否则 JS：
```js
                    const el = arguments[0];
                    if (!el) return "";
                    if (el.innerText && el.innerText.trim()) return el.innerText;
                    const isHidden = node => {
                        if (!node || node.nodeType !== 1) return false;
                        if (node.hasAttribute('hidden')) return true;
                        if (String(node.getAttribute('aria-hidden') || '').toLowerCase() === 'true') return true;
                        const tag = (node.tagName || '').toUpperCase();
                        if (tag === 'SCRIPT' || tag === 'STYLE') return true;
                        if (node.style && node.style.display === 'none') return true;
                        try {
                            const cs = window.getComputedStyle ? window.getComputedStyle(node) : null;
                            if (cs && cs.display === 'none') return true;
                        } catch (e) {}
                        return false;
                    };
                    for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
                        if (isHidden(cur)) return "";
                    }
                    const parts = [];
                    const walk = node => {
                        if (!node) return;
                        if (node.nodeType === 3) {
                            if (node.nodeValue) parts.push(node.nodeValue);
                            return;
                        }
                        if (node.nodeType !== 1 || isHidden(node)) return;
                        for (const child of node.childNodes) walk(child);
                    };
                    walk(el);
                    return parts.join('');
```
  最后 clean_text(text, limit)。
- _stem_text(node, skip_class='')：contents = node 内 '.editor-content' 列表；跳过祖先含 class "q-answer-and-analysis" 的；skip_class 非空时跳过祖先含该 class 的；text=element_text(content, None)，非空且未出现 → parts。有 parts → clean_text('\n\n'.join(parts), None)；否则 _fallback_text(node)。
- _fallback_text(node) = _dom_text(node, limit=None)。
- _dom_text(node, numbered=False, limit=4000) — JS 原文：
```js
        var node = arguments[0];
        if (!node) { return ""; }
        var clone = node.cloneNode(true);
        if (arguments[1]) {
            clone.querySelectorAll('span[data-dig-empty-id]').forEach((blank, i) => {
                blank.replaceWith(document.createTextNode('(' + (i + 1) + ')'));
            });
        }
        var drop = '[class*="options"], [class*="ListView"], [class*="shortAnswerWrap"], ' +
                   'textarea, input, button, [data-ipublish-event-type], ' +
                   '[class*="answerPreview"], [class*="upload"], [class*="title-content"], ' +
                   '[data-option-value], [class*="answerContent"], audio, video, ' +
                   'script, style, [aria-hidden="true"]';
        clone.querySelectorAll(drop).forEach(function (el) { el.remove(); });
        function text(el) {
            if (el.nodeType === Node.TEXT_NODE) return el.textContent;
            if (el.nodeType !== Node.ELEMENT_NODE) return '';
            if (el.tagName === 'BR') return '\\n';
            const children = Array.from(el.childNodes).map(text).join('');
            if (/^(TD|TH)$/.test(el.tagName)) return children.trim() + '\\t';
            if (/^(P|DIV|H[1-6]|LI|TR|TABLE|UL|OL|BLOCKQUOTE)$/.test(el.tagName))
                return '\\n' + children + '\\n';
            return children;
        }
        return text(clone);
```
  Python 后处理：text = re.sub(r'\t[ \t]*\n', '\n', text).replace('\t', ' | ')；clean_text(text, limit)。

#### 2.5.5 组题干 group_direction（8744–8805）
1. titles = group 内 '[class*="title-content"], [class*="titleContent"]'，取首个 element_text(…,300) 非空。
2. 去掉 TITLE_NOISE_WORDS；re.sub(r'得分[：:]\s*\d+(?:\.\d+)?\s*分','')；re.sub(r'小题\s*\d+','')；re.sub(r'^\s*\d+\s*分\s*


,'')；re.sub(r'\s+',' ').strip()。
3. introductions JS：group 内 '.editor-content' 中不在 [data-question-id] 内且 closest group 即本组的 innerText 非空列表。
4. preceding = _preceding_direction(group)：从 group 所在 question-block 的 previousElementSibling 向前遍历（最多收集 12 个、跳过 anchor 占位/空段落累计>8 即停），type ∈ {base-paragraph, paragraph, highlight-block, table, list} 或标签 ∈ {P,TABLE,UL,OL,BLOCKQUOTE} 才收集，遇含题组的块或非正文块停止；各块 _dom_text(limit=12000) 以 '\n\n' 连接。
5. parts = dict.fromkeys 去重保序 [preceding, title, *introductions]（非空）；clean_text('\n'.join(parts), 12000)。

#### 2.5.6 题目节点与类型（8807–8838）
- _question_nodes(group)：group 内 QUESTION_CSS；跳过带 data-option-value 的；跳过有祖先 [data-question-id][not(@data-option-value)] 的（嵌套子题）。
- _question_type(node)：node 内 '[data-ipublish-question-type]' 子元素首个非空值；否则 node 自身属性。

#### 2.5.7 parse_group 分发（8840–8869）
kind = classify_group(group_type)，unknown → _kind_from_questions（按题节点 QUESTION_TYPE_KINDS 首个命中，否则 'unknown'）。choice→_parse_choices；true_false→_parse_true_false；fill→_parse_fill_blanks(dropdown=False)；dropdown→_parse_fill_blanks(dropdown=True)；text→_parse_text；link_match→_parse_link_match；record→_parse_record(group,start_number,group_type)；sorting→_parse_sequence；kind!='skip'（即 unknown/ai_oral/upload）→ unsupported.append(group_type)；返回 []。
collect_passages(groups)：type=='rich_text_read_group' 且 _dom_text(None) 长度>=80 → 收入 passages。

#### 2.5.8 选择题 _parse_choices（8882–8905）
multiple = 'multiple' in group_type or 'multi_choice' in group_type。每节点：text=_stem_text(node, skip_class='strongListView')；无 text 且节点唯一 → group_direction；options=_choice_options(node)，空→跳过；text 仍空 → f'Question {start_number+len(questions)}'；Question(number=start_number+len(questions), text, q_type=MULTIPLE_CHOICE if multiple else SINGLE_CHOICE, element=node, options, group, is_evaluation=(group_type=='evaluation_group' 或 _question_type(node)=='evaluation'))。

_choice_options(node)（8976–9018）：
- evaluation：radios = '[role="radio"][aria-posinset]'；labels = '[class*="q-rates_title__"]'；每 radio：value=aria-posinset；若 len(labels)==2 且 index∈{0,len-1} → value += f' ({labels[0 或 1] 文本})'；Option(letter=chr(65+i), text=value, element=radio, is_selected=aria-checked=='true')。
- 普通：rows = '[class*="strongListView"]'；letter_element = row 内 '[class*="strongItem"]'（无则跳过）；letter = element_text(letter_element,8).strip().strip('.、):：')；option_text = row 内首个非空 '.editor-content'；letter 空 → chr(65+len(options))；classes = letter_element.class + ' ' + row.class；Option(letter.upper(), option_text, letter_element, _is_selected_css_classes(classes, include_sele_token=True))。

#### 2.5.9 判断题（9020–9064）
_parse_true_false：text=_stem_text(node, skip_class='answer_shortAnswerWrap')；options=_true_false_options(node)；任一空→跳过；Question(TRUE_FALSE)。
_true_false_options：rows = 'div[class*="answer_option"]'；label = element_text(row,12).strip().upper()；匹配 TRUE_FALSE_LABELS 得 letter（无→跳过；重复 letter→跳过）；Option(letter, 'True'/'False', row, _is_selected_css_classes(row.class, include_active=True, include_select_token=True))。

#### 2.5.10 填空/下拉 _parse_fill_blanks（9066–9087）
nodes = _question_nodes(group) 或 [group]。每节点：text = _numbered_stem_text(node) 或 _stem_text(node)（空→跳过）；Question(number, text, q_type=DROPDOWN_SELECT if dropdown else FILL_IN, element=node, inputs=_blank_inputs(node), banked_options=_banked_options(node), group, blank_count=len(node 内 'span[data-dig-empty-id]'))。
- _numbered_stem_text = _dom_text(node, numbered=True, limit=None)。
- _blank_inputs（9165–9183）：各 'span[data-dig-empty-id]' 内 'input' 汇总；若 inputs 非空且 len(inputs)>=len(blanks) → 返回；否则 all_inputs = 'input[class*="answer_answerInput"]'，返回 all_inputs 或 inputs。
- _banked_options（9185–9198）：'[data-option-value]' 的属性值去重保序。
- _answer_textareas（9200–9214）：node 内 'textarea'；排除 placeholder ∈ EXPLANATION_PLACEHOLDERS；无剩余 → 全部 areas。

#### 2.5.11 录音组 _parse_record（8907–8962）
g_key=group_key；nodes；direction=group_direction。每节点：buttons = '[class*="i-record_record-wave-wrapper"], [class*="result_re-record-wrapper"], [class*="i-oral-reply_oral-base-re-record-wrapper"]'；text=_stem_text(node)；vocabulary_group 时 text = '[class*="q-oral-vocabulary-content_word-text"]' 首个文本；text 空且节点唯一 → direction；无 buttons 或无 text → 跳过。samples = '[class*="answer_sample-audio-wrapper"] audio'（vocabulary_group 用 '[class*="q-oral-vocabulary-content_media"] audio'）；url = samples[0].src；qid=data-question-id。intent=infer_speaking_intent(direction)；规则：oral_personal_state_group 且 None→'answer'；vocabulary_group 且 None→'read'；oral_sentence_scoop_group→None；其余 None→'read' if (url or text) else 'unknown'。Question(RECORD, element=node, group, question_id=qid, group_key=g_key, directions=direction, speaking_intent=intent, recording_limit_seconds=recording_limit_for_element(driver,node,direction), record_items=[{url, element:buttons[0], text: ('' if group_type∈(oral_sentence_scoop_group, oral_personal_state_group) 且无 url else text), sample, group_type, question_id, group_key}])。

#### 2.5.12 排序组 _parse_sequence（8964–8974）
rows = '[data-optionid][data-index]'，空→跳过；Question(SORTING, text=group_direction, element=node, group, options=[Option(chr(65+i), _stem_text(row), row)])。

#### 2.5.13 连线匹配 _parse_link_match（9105–9146）
LINK_NODES_JS：
```js
    const group = arguments[0];
    const nodes = [...group.querySelectorAll('.react-flow__node')];
    return nodes.map((node, index) => {
      const handle = node.querySelector('.react-flow__handle');
      return {
        i: index,
        id: node.getAttribute('data-id') || '',
        side: handle ? (handle.getAttribute('data-handlepos') || '') : '',
        text: (node.innerText || '').replace(/\s+/g, ' ').trim(),
      };
    });
```
_link_nodes(group)：deadline=now+12.0；循环：raw=JS 结果（异常→None）；nodes=其中 dict 项；全部 text 非空 → 返回；超时 → 返回当前 nodes；sleep(0.8)。
_parse_link_match：prompts=side=='right'；options=side=='left'；任一空 → unsupported.append('text_match_group') → []。prompt_lines = [f'{i+1}. {_link_label(text, True)}']；单个 Question(LINK_MATCH, number=start_number, text='\n'.join(prompt_lines), element=group, options=[Option(chr(65+i), _link_label(text, False), None)], group, directions=group_direction, link_items=nodes)。
_link_label(text, number)：pattern = number ? r'^\s*\d{1,2}\s*[.、:：)）]\s+' : r'^\s*[A-Za-z]\s*[.、:：)）]\s+'；re.sub 后 strip。

#### 2.5.14 文本组 _parse_text（9148–9163）
text = _fallback_text(node) 或 _stem_text(node)；areas=_answer_textareas(node)；任一空→跳过；Question(TEXT, element=node, inputs=areas, group)。


### 2.6 PublishAnswerExecutor(extends AnswerExecutor)（9217–10339）
常量：RULE_POPUP_TEXTS=('我知道了','知道了','确定')；类属性 last_rejection=''；REJECTION_HINTS=('正确率未达到','正确率不足','正确率未达','未达到60%','未达到 60%')。LINK_EDGE_WAIT_SECONDS=1.5；LINK_EDGE_POLL_INTERVAL=0.15；LINK_RETRY_DELAY_SECONDS=0.25；LINK_MAX_ATTEMPTS=2。DROPDOWN_POPUP_CSS=('[class*="digEmptySelectView_dropdownContent"], [class*="digEmptySelectView_dropdown"]')。_DROPDOWN_PLACEHOLDER_CHROME=frozenset({'请选择','请选择...','请选择…','请作答','点击选择','please select','please choose','select one','choose one','select an option','choose an option','click to select','...','…','-','--'})。构造：super().__init__(driver, tts, stop_requested)。（9219–9223、9621–9625、9892–9893、10019–10024）

#### 2.6.1 execute 分发（9502–9509）
TRUE_FALSE→_fill_true_false；DROPDOWN_SELECT→_fill_publish_dropdown；LINK_MATCH→_fill_link_match；其余→super().execute。

#### 2.6.2 评分单选 _fill_single_choice（9225–9238）
若 q.options 非空且 q.element 内存在 '[data-ipublish-question-type="evaluation"]'：letters=_parse_choice_letters(answer, [opt.letter])；len!=1→false；index=首个 opt.letter==letters[0] 的下标；selected=各 opt aria-checked=='true'；若 selected[index] 且 (index 是末位 或 !selected[index+1]) → true；safe_click(options[index]) 失败→false；重新读 selected；return 同条件。否则 super()._fill_single_choice。

#### 2.6.3 play_material(media, timeout=20.0)（9240–9270）
JS 置 currentTime=0、muted=true、play()（catch 忽略），返回 start=currentTime。循环至 timeout 且未 stop：读 {time,ended,error}；elapsed=time-start；elapsed>=3 或 (ended 且 elapsed>0) → true；error 或 wait(0.25) 取消 → break。finally pause()。异常打印「材料播放失败: {e[:80]}」。返回 false。

#### 2.6.4 _resolve_record_element(q, force=False)（9272–9310）
!force 且 q.element 非空 → q.element。items=q.record_items；qid=(q.question_id 或 items[0].question_id).strip()；空→q.element。selector=f'[data-question-id="{qid 反斜杠/双引号转义}"]'。候选：q.group 内 → 空 then driver 全局。每个候选：有 data-option-value → 跳过；q.element=candidate；JS 取 closest('[data-ipublish-question-group-type]') 赋 q.group（非空时）；返回 candidate。无 → q.element。

#### 2.6.5 _answer_record(q, answer="")（9312–9424）
```text
item=q.record_items[0]; q.speaking_intent None 且 item.group_type=='oral_personal_state_group' → 'answer'
url=item.url.strip(); intent=='answer' → url=''
sample=item.sample
url 且 sample 且 !play_material(sample):
    fresh=_resolve_record_element(q, force=True); sample_sel = vocabulary_group ? '[class*="q-oral-vocabulary-content_media"] audio' : '[class*="answer_sample-audio-wrapper"] audio'
    fresh 非空 → samples=find(fresh, sample_sel); 非空 → item.sample=samples[0]; retried=play_material(samples[0])
    !retried → 打印「样音播放失败」→ false
data = url ? _download_record_audio(url)
        : text = intent=='read' ? item.text.strip()
                           : (answer.strip() if intent=='answer' else '') 或 item.text 或 answer 或 _record_reading_text(q)
          intent=='read' 且 text 空 → 打印「跟读题缺少样音和原文…」→ false
          data=_speech_audio(text, 0)
!data 或 stop → false
started=false
try:
    prep=3; for attempt in 0..2: root=_resolve_record_element(q, force=attempt>0); prep=JS(读 '[class*="i-record-count-down_title-wrapper"]' 文本 match /准备时长(\d{2}):(\d{2})/ → 分*60+秒，否则 3); StaleElement → attempt>0 则 raise；break
    prep=clamp(prep, 0, 30); max_record_seconds=RECORD_MAX_SECONDS
    intent=='answer' 且 q.recording_limit_seconds → max_record_seconds=max(1.0, min(MAX, limit - prep - LEAD_PAD - 1.0))
    state=async(RECORD_MIC_JS, b64(data), prep+LEAD_PAD, max_record_seconds); !ok 或 !dur → 打印「录音注入初始化失败」→ false
    before=_publish_record_state(q); !_click_publish_record(q) → false; started=true
    deadline=now+prep+15; while now<deadline 且 !stop: current=_publish_record_state(q); current.calls>before.calls → break; wait(0.25) 取消 → break; else(未 break) current={}
    !current 或 current.calls<=before.calls → 打印「录音器未启动，停止本题」→ false
    wait(state.dur + 1.0) 取消 → false
    !_click_publish_record(q) → false; started=false
    deadline=now+max(30, min(120, state.dur)); previous=set(before.uploaded)
    while now<deadline 且 !stop: current=_publish_record_state(q); set(current.uploaded)-previous 非空 → 打印「录音已上传」→ true; wait(0.5) 取消 → break
    打印「未能确认录音上传完成，不提交」
except: 打印「录音失败: {e[:80]}」
finally: started → try _click_publish_record(q)
return false
```
读准备时长 JS（9360–9368）：
```js
                        const boxes = arguments[0].querySelectorAll('[class*="i-record-count-down_title-wrapper"]');
                        for (const box of boxes) {
                            const text = (box.innerText || '').replace(/\s/g, '');
                            const match = text.match(/准备时长(\d{2}):(\d{2})/);
                            if (match) return Number(match[1]) * 60 + Number(match[2]);
                        }
                        return 3;
```
_click_publish_record(q)（9426–9440）：2 次 attempt，root=_resolve_record_element(q, force=attempt>0)；None→false；buttons = '[class*="i-record_record-wave-wrapper"], [class*="result_re-record-wrapper"], [class*="i-oral-reply_oral-base-re-record-wrapper"]'；return buttons 非空 且 safe_click(buttons[0])；Stale → attempt>0 则 raise。
_publish_record_state(q) → dict（9442–9463）JS：
```js
                    const root = arguments[0];
                    return {
                        calls: (window.__ucRec && window.__ucRec.calls) || 0,
                        uploaded: Array.from(root.querySelectorAll('audio[src]'))
                            .filter(audio => !audio.closest('[class*="answer_sample-audio-wrapper"], ' +
                                '[class*="sample-audio"], [class*="q-oral-vocabulary-content_media"], ' +
                                '[data-lexical-node-type="insert-audio"]'))
                            .map(audio => audio.getAttribute('src') || '')
                            .filter(src => /^https?:/i.test(src))
                    };
```
  同样 2 次 Stale 重试。publish_record_uploaded(q)=bool(state.uploaded)。（9465–9466）

#### 2.6.6 reveal_group(group, stop_requested=None)（9468–9500）
向上收集所有 '[data-lexical-node-type="collapsible-content"]' 祖先（unshift 使外层在前）。每个：stop→false；head JS：若 content 可见（无 hidden、display!=none、contentVisibility!=hidden）→ null；否则返回同级 '[data-lexical-node-type="collapsible-head"], summary' 首个。head 非空 → safe_click 失败→false；WebDriverWait(2).until(content 可见)。全部处理 → true；异常 → false。

#### 2.6.7 _fill_sorting（9511–9558）
selector='[data-optionid][data-index]'；q.element 无此元素 → super()._fill_sorting。order=_parse_sorting_order(answer,[opt.letter])；空→false。ids={letter: opt.element.data-optionid}；expected=[ids[l] for l in order]。for target in 0..len(expected)：stop→false；rows=当前；current=[data-optionid]；current==expected→true；option_id 不在 current→false；position=current.index(id)；position==target→continue；row=rows[position]；scrollIntoView q.element；execute_async_script 拖拽 JS（下）；wait(0.2)。最后 return 当前 id 序列==expected。
拖拽 JS（9534–9555）：
```js
                const row = arguments[0], target = arguments[1], done = arguments[2];
                const handle = row.querySelector('[class*="q-drag_dragBox"]');
                if (!handle) { done(false); return; }
                const a = handle.getBoundingClientRect(), b = target.getBoundingClientRect();
                const x = a.left + a.width / 2, y = a.top + a.height / 2;
                const end = b.top + b.height / 2;
                const fire = (node, type, yy, buttons = 1) => node.dispatchEvent(
                    new MouseEvent(type, {view: window, bubbles: true, cancelable: true,
                        clientX: x, clientY: yy, button: 0, buttons}));
                fire(handle, 'mousedown', y);
                setTimeout(() => {
                    fire(document, 'mousemove', y - 12);
                    setTimeout(() => {
                        fire(document, 'mousemove', end);
                        setTimeout(() => {
                            fire(document, 'mouseup', end, 0);
                            done(true);
                        }, 250);
                    }, 150);
                }, 150);
```

#### 2.6.8 _fill_fill_in / _fill_text（9560–9569）
- _fill_fill_in：q.blank_count 非空且 != len(inputs) → 打印「空位与输入框数量不一致，不填写该题」→ false；否则 _fill_required_inputs(inputs, _parse_banked_answer(answer, len(inputs)))。
- _fill_text：len(inputs)<=1 → super()._fill_text；否则 _fill_required_inputs。
- _fill_required_inputs(inputs, answers)：inputs 空 或 数量不等 或 任一 answer 为空 → 打印「答案不完整，不填写该题」→ false；逐个打印「空{index}: {answer[:80]}」，_fill_text_input_verified 失败→false；true。（9747–9756）
- _fill_text_input_verified(inp, ans)：scrollIntoView({block:'center', inline:'nearest'})；sleep(0.2)；2 次 _type_by_keyboard 成功即 true；打印「真实键盘输入失败，不提交该题目组」→ false。（9758–9770）
- _type_by_keyboard(inp, ans)：focus()；sleep(0.2)；send_keys(CTRL,'a')；send_keys(DELETE)；current=value；send_keys(BACKSPACE)×len(current)；send_keys(ans)；send_keys(TAB)；sleep(0.2)；return _input_value_matches；异常→false。（9772–9786）

#### 2.6.9 判断题 _fill_true_false（9788–9801）
letter=_normalize_tf_answer(answer)；空→打印「判断题答案无法识别: …」→ false；遍历 options，letter 匹配 → 打印「选择 {letter}（{text}）」→ return safe_click(element)；false。

#### 2.6.10 下拉 _fill_publish_dropdown（9803–9870）
- _dropdown_blanks = q.element 内 'span[data-dig-empty-id]'。空→_fill_fill_in。answers=_parse_banked_answer(answer, len(blanks))；数量不等或任一空 → 打印「下拉填空答案不完整，不填写该题」→ false。逐 blank：_select_dropdown_value 成功 filled+=1。filled<len → 打印「下拉填空仅选中 {filled}/{len} 个」→ false；true。
- _select_dropdown_value(blank, value)：trigger=_dropdown_trigger(blank)；非空且 _select_trigger_option 成功 → true。然后遍历 blank 内 'input, textarea, select'：select→_select_native_option 成功即 true；readonly∈{true,readonly} 或 disabled=='true' → 跳过；其余加入 optional_inputs。对 optional_inputs 逐个 _fill_text_input_verified 成功即 true。safe_click(trigger 或 blank) 失败→false；sleep(0.6)；_click_dropdown_option(value) 成功→true；再试 optional_inputs；最后 ActionChains.send_keys('\ue00c')（ESC）忽略异常；false。
- _dropdown_trigger(blank)（static）：选择器顺序 ('[class*="selectTrigger"]','[class*="digEmptySelectView"]','[role="combobox"]','[class*="select"]')；首个 is_displayed 的元素；None。
- _visible_dropdown_popup()：driver 内 DROPDOWN_POPUP_CSS；is_displayed 且 rect.height>10 → 元素。
- _nearest_dropdown_trigger(popup)：'[class*="selectTrigger"], [role="combobox"]' 可见者中，|rect.x-popup.x|+|rect.y-popup.y| 最小者。
- _wait_dropdown_popup(timeout=1.6)：轮询 _visible_dropdown_popup，sleep(0.12)。
- _dropdown_chevron(trigger)：'[class*="close-icon"], [class*="icon"]' 首个。
- _js_mouse_click(el)：依次 dispatch pointerdown/mousedown/pointerup/mouseup/click（MouseEvent，bubbles、cancelable、view=window）。
- _close_visible_dropdowns(max_rounds=4)：每轮 popup 为 None→返回；trigger=_nearest_dropdown_trigger；None→返回；DEBUG 打印；ActionChains.move_to(trigger).pause(0.15).click()（异常→safe_click）；sleep(0.55)；popup 消失→返回；_js_mouse_click(trigger)（异常→返回）；sleep(0.55)。
- _open_dropdown(trigger)：先 _close_visible_dropdowns；targets=[trigger, chevron?]；每个 target：scrollIntoView；sleep(0.2)；三种策略 actionchains(move.pause(0.2).click) / native(click) / js-events(_js_mouse_click)；每种后 _wait_dropdown_popup(1.3) 非空 → true。全部失败→false。
- _dropdown_options_from_popup：popup 内 '[class*="optionItem"]' 可见项；text=re.sub(r'\s+',' ',item.text).strip()；0<len<=160 且 不在 _DROPDOWN_PLACEHOLDER_CHROME 且未重复 → 收集。
- collect_dropdown_options(blank)：trigger None→[]；popup None→_open_dropdown 失败→[]；options=_dropdown_options_from_popup；_close_visible_dropdowns；options[:20]。
- _select_trigger_option(trigger, value)：target=re.sub(r'\s+','',value).lower()；空→false；current=button_text(trigger) 同处理；相等→true。_open_dropdown 失败→false；popup None→false；items='[class*="optionItem"]' 可见项中 button_text 同处理==target 首个；无匹配→_close_visible_dropdowns→false。ActionChains.move.pause(0.15).click（异常→safe_click）；sleep(0.5)；updated=button_text(trigger)；!clicked 或 updated!=target → _js_mouse_click(chosen)；sleep(0.5)；重读 updated。_close_visible_dropdowns；return clicked && updated==target。
- _select_native_option(select, value)：select 内 option 中 button_text 去空白小写==target → option.click() → true；false。
- _click_dropdown_option(value)：选择器 ('[role="option"]','.ant-select-item-option','[class*="option"]','[class*="OptionItem"]','li')；每个前 300 个可见元素中 button_text==target → safe_click 成功即 true。

#### 2.6.11 连线匹配 _fill_link_match（9684–9745）
LINK_STUB_JS（9571–9581）：
```js
    if (!window.__unipusLinkStub) {
      window.__unipusLinkStub = true;
      const noop = function () { return false; };
      ['setPointerCapture', 'releasePointerCapture'].forEach((name) => {
        try { Element.prototype[name] = noop; } catch (e) {}
      });
      try { Element.prototype.hasPointerCapture = function () { return true; }; } catch (e) {}
    }
    return true;
```
LINK_ONCE_JS（9583–9619）：
```js
    const group = arguments[0];
    const sourceId = String(arguments[1] || '');
    const targetId = String(arguments[2] || '');
    const steps = 12;
    const allNodes = [...group.querySelectorAll('.react-flow__node')];
    const nodeOf = (id) => allNodes.find((n) => (n.getAttribute('data-id') || '') === id);
    const sourceNode = nodeOf(sourceId);
    const targetNode = nodeOf(targetId);
    if (!sourceNode || !targetNode) return 'no-node';
    const sourceHandle = sourceNode.querySelector('.react-flow__handle');
    const targetHandle = targetNode.querySelector('.react-flow__handle');
    if (!sourceHandle || !targetHandle) return 'no-handle';
    const centerOf = (el) => {
      const box = el.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    };
    const from = centerOf(sourceHandle);
    const to = centerOf(targetHandle);
    const fire = (el, type, point, buttons) => {
      el.dispatchEvent(new MouseEvent(type, {
        bubbles: true, cancelable: true, composed: true,
        clientX: point.x, clientY: point.y,
        button: 0, buttons: buttons, view: window,
      }));
    };
    fire(sourceHandle, 'mousedown', from, 1);
    for (let step = 1; step <= steps; step++) {
      fire(sourceHandle, 'mousemove', {
        x: from.x + (to.x - from.x) * step / steps,
        y: from.y + (to.y - from.y) * step / steps,
      }, 1);
    }
    fire(targetHandle, 'mousemove', to, 1);
    fire(targetHandle, 'mouseup', to, 0);
    return 'ok';
```
LINK_EDGES_JS = "return arguments[0].querySelectorAll('.react-flow__edge').length;"。
- _link_stub()：执行 LINK_STUB_JS，异常忽略。
- _link_edge_count(group)=int(JS) 或 0。
- _wait_link_delay(seconds)：<=0 → stop.is_set()；有 stop_event → wait(seconds)；否则 sleep，false。
- _wait_link_edge_growth(group, before, timeout=1.5, interval=0.15) → (now, stopped)：now>before → (now,false)；timeout<=0 或 interval<=0 → (now,false)；deadline；max_polls=max(1,int((timeout+interval-1e-9)//interval))；每轮 remaining<=0 → break；wait(min(interval,remaining)) 取消 → (now,true)；重算 now>before → (now,false)。
- _parse_link_answer(answer, prompt_count, option_count)（static）：for number,letter in findall(r'(\d+)\s*[.\-:：)）]?\s*([A-Za-z])', answer)：index=int-1；position=ord(upper)-65；越界→跳过；index 重复→跳过；push (index, upper)。
- _fill_link_match(q, answer)：group=q.group 或 q.element；prompts=link_items side=='right'；options=side=='left'；任一空 → 打印「连线匹配：画布节点不完整，跳过」→ false。letter_to_item={chr(65+i): item}。pairs=_parse_link_answer(answer, len(prompts), len(options))；空→打印「…未能从回答里解析出配对，跳过」→ false。scrollIntoView group（忽略异常）。_link_stub()。before=edge_count。for index,letter in pairs：stop→false；source=prompts[index]；target=letter_to_item[letter]；无→continue；source_id/target_id 任一空→continue；result='error'；now=before；for link_attempt in 0..LINK_MAX_ATTEMPTS：stop→false；JS 异常 → result=f'error:{type}'，打印；否则 result=='ok' → (now,stopped)=_wait_link_edge_growth(group, before)，stopped→false，now>before→break；非 ok → 打印「…第 {n}/2 次未完成拖拽（{result}）」；非最后一次 → _wait_link_delay(0.25) 取消→false。result=='ok' 且 now>before → linked+=1，before=now；否则打印「…未生成连线」。after=edge_count；打印「连上 {linked} 组，画布共 {after} 条连线（提示 {len(prompts)} 条）」；return after>=len(prompts)。

#### 2.6.12 提交与限流识别（10181–10291）
- find_submit_button(group)：group None→None；SUBMIT_CSS 首个可见，否则 buttons[0]，None。
- button_is_submitted(button)=button_text 含任一 SUBMITTED_KEYWORDS。
- rejection_message() → str：JS：
```js
        const hints = arguments[0];
        const out = [];
        for (const el of document.querySelectorAll('body *')) {
            if (el.children.length > 2) continue;
            const t = (el.innerText || '').trim();
            if (!t || t.length > 120) continue;
            if (!hints.some(h => t.indexOf(h) >= 0)) continue;
            const r = el.getBoundingClientRect();
            if (!r.width || !r.height) continue;
            out.push(t.replace(/\\s+/g, ' ').slice(0, 120));
            if (out.length >= 2) break;
        }
        return out;
```
  在当前 frame 执行；为空 → in_content=(window!==top)；PublishPlayer.reset；再执行；finally：若 in_content 且 PublishFrameContext(driver).enter() 且 prev_depth>1 → _set_publish_iframe_depth(prev_depth)。返回 ' | '.join(messages)。
- submit(group=None, timeout=20.0, resolver=None) → bool：last_rejection=''；last_rate_limit_code=None；group None→false；button=find_submit_button；None→打印「未找到该题目组的提交按钮」→ false；button_is_submitted→true；打印「点击「提交」...」；_install_submit_network_hook(driver)；safe_click 失败→打印「点击提交按钮失败」→ false；return wait_graded(group, timeout, resolver)。
- wait_graded(group, timeout=20.0, resolver=None) → bool：deadline=now+timeout；current=group。循环 now<deadline：
  1. rate_limit=_submit_rate_limit_code(driver)；非空 → last_rate_limit_code=code；last_rejection=f'平台限制提交频率（{code}）'；打印；return false。
  2. resolver 非空：PublishFrameContext(driver).enter()；fresh=resolver()；非 None → current=fresh（异常忽略）。
  3. button=find_submit_button(current)；非空且已提交 → true；current 内 '[class*="answerPreview"]' 非空 → true。StaleElement → current=group；其他异常忽略。
  4. rejection=rejection_message()；非空 → last_rejection；打印「平台拒绝提交：…」→ false。
  5. sleep(0.5)。
  超时打印「提交后未检测到已批改状态，请人工确认」→ false。
- dismiss_rules_popup(max_candidates=400) → bool：PublishPlayer.reset；JS：
```js
        const labels = arguments[0], limit = arguments[1];
        const visible = el => {
            const rect = el.getBoundingClientRect(), style = getComputedStyle(el);
            return rect.width > 0 && rect.height > 0 &&
                style.display !== 'none' && style.visibility !== 'hidden';
        };
        const textOf = el => (el.innerText || '').replace(/\s+/g, '');
        const selectors = ['.ipublish-modal', '[role="dialog"]', '[class*="modal"], [class*="dialog"]'];
        for (const selector of selectors) {
            for (const modal of [...document.querySelectorAll(selector)].slice(0, limit)) {
                if (!visible(modal) || !textOf(modal).includes('单元学习规则')) continue;
                if (arguments[2]) return true;
                for (const css of ['button, [role="button"], [class*="btn"]', 'a, span, div']) {
                    const buttons = [...modal.querySelectorAll(css)].slice(0, limit);
                    for (const button of buttons) {
                        if (visible(button) && !button.disabled && labels.includes(textOf(button))) {
                            return button;
                        }
                    }
                }
            }
        }
        return arguments[2] ? false : null;
```
  参数 (RULE_POPUP_TEXTS, max_candidates, False) 取 button；None→false；异常→false。ActionChains.move.click（异常→safe_click 失败→false）。WebDriverWait(2, poll=0.1).until(JS 第三参 True 返回 false)（异常→false）。打印「已关闭「本单元学习规则」弹窗」；true。


---

## 3. 内容处理器 ContentHandler 系列（UnipusAI_Helper.py:10342–11589）

### 3.1 ContentHandler 抽象（10342–10350）
trait ContentHandler { fn can_handle(&self, q: &Question) -> bool; fn handle(&self, q: &Question) -> bool; }

### 3.2 DiscussionBoardHandler（10353–10640）
构造：driver、ai_client: Option<OpenAICompatibleClient>、stop_requested（None→新建）、_publish_attempts: HashMap<String, {route: String, count_before: Option<i32>, confirmed: bool}>。
can_handle = q.q_type == DISCUSSION_BOARD。

handle(q) → bool（10364–10473）状态机：
1. textarea = _find_textarea(timeout=10.0)；None → 打印「讨论板未找到输入框」→ false。
2. scope = _board_scope(textarea)；route = driver.current_url；board_key = _board_key(scope, route)。
3. 若 _publish_attempts[board_key] 已存在：previous.confirmed |= _posted_successfully(scope, previous.count_before, textarea)；confirmed → 打印「讨论板本页已确认发布，跳过重复发帖」→ true；否则打印「讨论板上次发布尚未确认，保留未完成并避免重复发帖」→ false。（**幂等：同一页面只尝试一次**）
4. topic = _topic_text()；打印「讨论板发帖：{topic[:60]}」；body = _compose(topic)；空 → 打印「讨论板内容生成失败」→ false。
5. before_count = _comment_count(scope)。textarea.click(); textarea.clear()（异常忽略）。
6. 写入 JS（10400–10407）：
```js
                const el = arguments[0], value = arguments[1];
                el.focus();
                const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value');
                if (desc && desc.set) { desc.set.call(el, value); } else { el.value = value; }
                el.dispatchEvent(new Event('input', {bubbles: true}));
                return el.value;
```
   异常打印「讨论板写入失败: {e[:50]}」；未 filled → textarea.send_keys(body)。然后 SPACE + BACKSPACE 各一次（触发校验）。
7. stop.wait(0.6) 取消 → false。submit = _find_submit(scope)；None → 打印「讨论板未找到发布按钮」→ false。
8. enabled_deadline = now+2.0；循环按钮未启用且未到期：wait(0.1) 取消→false；重找 submit，None→false。仍未启用 → 打印「讨论板发布按钮仍未启用，保留未完成」→ false。
9. route != driver.current_url 或 textarea 已断连 → 打印「讨论板页面已变化，取消发帖」→ false。
10. 记录 attempt{route,count_before,confirmed:false}；clicked = safe_click(submit)；失败 → JS 点击（scrollIntoView center + mousedown/mouseup/click），再失败 → 移除 attempt，false。
11. confirm_deadline = now+10.0；循环：route 变化或 textarea 断连 → break；_posted_successfully → confirmed=true，break；wait(0.2)。
12. confirmed → 打印「讨论板已发布」→ true；否则打印「讨论板发布后未检测到评论，可能被限流或需要人机验证」→ false。

辅助：
- _board_scope(textarea)（10475–10483）：JS 返回 textarea.closest('.discussion-course-page-sdk, .discussion-view') || closest('.layout-container, .layoutBody-container') || document.body；异常 None。
- _board_key(scope, route)（10485–10496）：JS：id = scope 内 '[id^="uai-bbs-"]' 的 id；title = '.discussion-title, .ds-discussion-title' 的 innerText/textContent strip 后 [:120]；返回 id + '\u0000' + title；Python 拼接 route + '\u0000' + key。
- _comment_count(scope)（10498–10509）：取 '.discussion-cloud-recordList-title' 文本，否则 scope 全文；re.search(r'全部评论\s*[（(]\s*(\d+)\s*条?\s*[）)]', text) → int；None。
- _posted_successfully(scope, before_count, textarea)（10511–10545）：after=_comment_count；after>before → true。textarea：value.trim() 为空 → true；JS 异常（已 detach）时按选择器列表 ['.discussion-view .ds-discussion-bottom textarea', '.discussion-course-page-sdk .ds-discussion-bottom textarea', '.ds-discussion-bottom textarea', 'textarea[placeholder*="评论"]', '.ds-discussion-reply textarea'] 找首个有 getClientRects 的 textarea，其 value 为空 → true。false。
- _find_textarea(scope=None, timeout=0.0)（10547–10561）：选择器 ('.ds-discussion-bottom textarea', 'textarea[placeholder*="评论"]', '.ds-discussion-reply textarea')；循环直到 deadline：首个 is_displayed 且 isConnected 的；wait(0.2) 取消→break。None。
- _find_submit(scope)（10563–10577）：选择器 ('button.submit-btn', '.btns-submit button', '.ds-discussion-bottom-btns button', '.ds-discussion-bottom button', 'button.ant-btn-default', 'button, a.btn')；text 去空白后小写含 ('发布','发表','提交','回复','发送','submit','post') 任一且 is_displayed。
- _button_enabled(button)（10579–10593）：JS：!button.disabled && !hasAttribute('disabled') && aria-disabled!='true' && !/disabled/i.test(className)；异常 → 属性兜底 disabled 为空且 class 不含 disabled。
- _is_connected(el) = JS arguments[0].isConnected。
- _topic_text()（10602–10627）JS：clean=空白折叠；push '.layout-direction-container' 文本；遍历 '.component-htmlview, p, .question-common-abs-scoop'，跳过 closest('.ds-discussion-bottom, [class*="recordList"], [class*="comment"], .layout-sidebar')，长度<15 或 >400 跳过，含「全部评论」「我来评论」跳过，去重，最多 3 条。Python：'\n'.join()[:1200]；len>10 返回，否则 ""。
- _compose(topic)（10629–10640）：ai_client 且 topic 非空 → prompt = "【讨论题】{topic}\n\n请用英文写一段 60-90 词、观点明确的讨论回复（3 个要点，可举例），直接输出正文，不要标题、不要编号、不要解释。"；answer = ai_client.ask(prompt, retry_count=2, stop_requested)；返回 re.sub(r'^[\s"“”]+|[\s"“”]+




,'',answer).strip()[:1200]；异常打印「讨论板生成失败: …」；""。

### 3.3 AudioHandler（10643–10704）
can_handle = q_type==AUDIO。handle：audios = q.element 内 <audio>；空→false。对每个 audio（1-based）：
1. stop → false；打印「播放第 {i}/{n} 段音频，等待完整播放...」。
2. 播放 JS：
```js
                    const audio = arguments[0];
                    audio.loop = false;
                    audio.playbackRate = 1;
                    audio.currentTime = 0;
                    audio.__ucampusPlayError = '';
                    const playing = audio.play();
                    if (playing && playing.catch) playing.catch(error => {
                        audio.__ucampusPlayError = String(error);
                    });
```
3. 轮询（每 0.25s）：state JS 返回 {time: currentTime||0, ended, error: !!audio.error || !!__ucampusPlayError}；error → 打印「音频播放失败，保留任务以便重试」→ false；ended 且 time>0 → 打印「第 {i} 段音频已完整播放（{time:.1f}s）」→ break；time 增长则更新 progress_at；now-progress_at>30 → 打印「音频加载或播放停滞，保留任务以便重试」→ false。
4. finally pause()。
返回 !stop。完成判定：所有 audio.ended==true。

### 3.4 SelfCheckHandler（10707–10763）
can_handle = q_type==SELF_CHECK。handle：
1. 打印「处理 Self-check 词汇勾选表...」；row_count = q.element 内 'tbody tr.ant-table-row:not(.category-name)' 数。
2. 对每个 row_index：**每次重新查询 rows**（避免 stale）；word = row 内 '.content-text' 文本；got_it_cell = 'td:nth-child(2)'；icon = cell 内 '.anticon'；icon_class、aria_label。
3. icon_class 不含 'anticon-border' 且 aria_label != 'border' → 已勾选，跳过。
4. scrollIntoView center；wait(0.1)；safe_click(icon) → clicked+=1，打印「勾选: {word}」；失败 → JS click，打印「JS勾选: …」；wait(0.1)。
5. 异常打印「勾选失败: {e[:50]}」continue。
6. 打印「Self-check 完成，共勾选 {clicked} 项」；**恒返回 true**（只要未被 stop）。

### 3.5 VideoHandler（10766–11508）
#### 3.5.1 字段与构造（10768–10795）
driver、config、stop_requested；popup_monitor_thread: Option<JoinHandle>；stop_monitoring: Event（新）；transcriber = AudioTranscriber()；ai_ready = config.api_key/base_url/model 三者 strip 后均非空；_analyzer_client = ai_ready ? OpenAICompatibleClient(config) : None；_popup_use_max_completion_tokens=false；_popup_omit_temperature=false；video_transcript=""；current_video_url=""；skip_transcription=false；_transcript_lock: Mutex；_handling_popup: Event；_preprocessed_video_marker: Option<{video_key, video_url, tab_key, video_element}>；_active_tab_key=""。
- _normalize_video_url(url) = url.strip().split('#')[0]。
- set_active_tab(k)、clear_preprocessed_played()。
- mark_preprocessed_played(video_key, video_url, tab_key, video_element) 存 marker（url 归一化）。
- _consume_preprocessed_played() → bool：无 marker → false；取出并清空。tab 双方非空且不同 → false。info=_get_video_info()；marker_url==当前 url → true；marker_el==当前 el → true；tab 相同 → true；false。
- analyzer_client 属性：_analyzer_client 的 .client。

#### 3.5.2 入口（10858–10917）
- _play_video_and_handle_popups(on_transcript=None)：stop→false；video_info=_get_video_info()，空→打印「未找到视频元素」→false。url 变化 → 清空 transcript。无 transcript 且 !skip_transcription → _transcribe_video(url, duration)。stop→false。on_transcript 非空 → 调用（异常打印「预取答案启动失败」）。清 stop_monitoring/_handling_popup；启动 _monitor_popup_questions 线程（daemon）。completed=_play_video(duration)；completed 且 !stop → 打印「视频播放完成」→ true；false。finally：stop_monitoring.set()；join(1s)。
- can_handle = q_type==VIDEO。
- handle(q)：_consume_preprocessed_played() → 打印「视频已在预处理阶段播放完成，跳过重复播放」→ true；_check_video_completed() → 打印「视频已标记为完成，跳过」→ true；打印「视频页面，开始处理...」→ _play_video_and_handle_popups()。
- _get_video_info()（10919–10939）：driver.find(TAG video)；url=src，空则遍历 <source> src；duration=JS arguments[0].duration；返回 {url, duration: duration||0, element}；异常 None。
- _transcribe_video(url, duration)（10941–10960）：空 url→""；打印「开始识别视频音频（时长: {int(duration)}秒）...」；transcriber.transcribe(url, language="en")；非空打印前 200 字符；异常打印「音频识别失败」→ ""。
- ensure_transcript(video_url="")（10962–10978）：url=参数或 current_video_url，空则 _get_video_info；归一化；锁内：url!=current 归一化 → 清空；有缓存返回；current=url；打印「补做视频转写...」；video_transcript=_transcribe_video(url, 0)。
- _check_video_completed()（11497–11508）：存在 '.video-completed', '.watched', '.finished', '[class*="completed"]', '[class*="finished"]' 任一 → true。

#### 3.5.3 _play_video(duration)（10980–11011）
find video；duration>0 → 打印「【播放】开始播放视频（{int(duration)} 秒，2 倍速）...」；JS：playbackRate=2.0; muted=true; play()；_wait_for_video_complete(video, duration)。异常打印「视频播放失败」→false。finally：stop 且 video 非空 → pause()。

#### 3.5.4 _wait_for_video_complete(video, duration)（11409–11495）
STALL_ABORT_SECONDS=90.0。
```text
max_wait = (duration>0) ? duration/2+30 : 60; start=now; last_progress=0; last_current=None
stall_since=None; hard_stall_since=start; popup_paused_total=0.0; max_popup_wait=300.0; popup_pause_start=None
loop:
    now=now()
    if _handling_popup.is_set():
        popup_pause_start 首次=now
        if popup_paused_total + (now-popup_pause_start) < max_popup_wait:
            stop 或 stop_monitoring → break; wait(0.5) 取消 → break; continue
    elif popup_pause_start 非空:
        popup_paused_total += min(now-popup_pause_start, max(0, max_popup_wait-popup_paused_total))
        popup_pause_start=None; stall_since=now; hard_stall_since=now
    if now-start-popup_paused_total >= max_wait: break
    stop 或 stop_monitoring → break
    state = JS {current: v.currentTime, ended: !!v.ended, duration: Number.isFinite(v.duration)?v.duration:0}
    非 dict → break
    ended → 打印「视频播放完成」→ return true
    duration<=0 且 detected>0 → duration=detected; max_wait=duration/2+30
    current 变化 → last_current=current; stall_since=now; hard_stall_since=now
    否则:
        非 popup 且 now-hard_stall_since >= 90 → 打印「视频播放连续停滞超过 90 秒，提前结束当前任务（已保留勾选）」→ return false
        stall_since 非空 且 now-stall_since>=3:
            非 popup 时: popup=_find_popup_question(); 无可见 popup 且 _resume_video_if_paused(video) → 打印「检测到视频已暂停，已尝试恢复播放」
            stall_since=now
    elapsed=int(now-start-popup_paused_total); elapsed-last_progress>=5 → 打印「播放进度: {int(current)}/{int(duration)} 秒」; last_progress=elapsed
    wait(0.5) 取消 → break
return false
```
完成判定：ended==true；超时 max_wait 或停滞 90s → false。

#### 3.5.5 弹窗监视 _monitor_popup_questions（11013–11076）
check_interval=0.5；processed_popups: HashSet<String>。循环 until stop_monitoring 或 stop：
1. popup=_find_popup_question()；可见：popup_id=_get_popup_id；已处理 → wait(0.5)；continue。打印「[监视器]  检测到新弹窗题目！」；_handling_popup.set()。
2. question_data=_parse_popup_question(popup)；空 → 打印「未能解析题目」continue。
3. options 非空且无 transcript → ensure_transcript()。有 transcript → _intelligent_select_answer；否则 _random_select，打印「随机选择: {answer}」。
4. stop/stop_monitoring → break。success=_click_option(popup, answer)；成功 → 打印「已选择」；processed.add；wait(0.5)；_click_submit_if_exists(popup)；wait(1.0)；无剩余可见弹窗且 _resume_video_if_paused() → 打印「弹窗处理后已恢复视频播放」。失败打印「点击失败」。finally _handling_popup.clear()。
5. 异常吞掉；stop_monitoring.wait(check_interval)。打印「[监视器] 已停止」。

- _find_popup_question()（11078–11097）：选择器 ('.video-box .popupBox .questionReplyBox', '.popupBox .question-common-abs-choice', '.questionReplyBox .question-common-abs-choice', '.video-popup .question-common-abs-choice', '.popupBox:has(.option)')；首个 is_displayed 且内部 '.option, .option-wrap .option' 数>=2 的元素。
- _get_popup_id(popup) = md5(popup.text[:200]).hexdigest()[:16]；异常 → str(time.time())。
- _parse_popup_question(popup)（11106–11172）：title 取 ('.ques-title', '.question-title', '.title', '.question-stem') 首个非空；option_elems = '.option.isNotReview, .option-wrap .option, .choice-option'；每项：letter 取 ('.caption', '.index', '.option-label', '.choice-label') 首个非空，strip 并去掉 '.' ')' 后大写；空则 chr(65+i)；content 取 ('.content', '.option-content', '.text', '.choice-text') 首个非空，否则 opt_elem.text。无 options → None；返回 {question, options:[{letter,text,element}]}。
- _extract_popup_answer(answer_text, valid_letters)（11175–11192，static）：valid 大写；空→None；text 大写 strip；cleaned=re.sub(r'^[\s*`"\'()（）\[\]【】]+|[\s*`"\'()（）\[\]【】.。,:：!！]+




,'',text)；cleaned∈valid → cleaned；模式1 r'(?:答案|选项|选择|CORRECT\s+ANSWER|FINAL\s+ANSWER|ANSWER)\s*(?:IS|为|是)?\s*[:：]?\s*[\(\[（【*]?\s*([A-H])\b'，模式2 r'\b([A-H])\b'；各自 findall 过滤 valid，非空返回**最后一个**；None。
- _intelligent_select_answer(question_data)（11194–11257）：analyzer_client None → _keyword_match。configured_model=config.model 或 'kimi-k2-turbo-preview'；temp=config.temperature 或 0.1；max=int(config.max_tokens 或 2048)，异常 2048；popup_max_tokens = configured_max>0 ? min(max(configured_max,512),2048) : 1024。messages=[system 「你是视频理解助手。根据视频内容选择最正确的答案，只返回选项字母，不要解释。」, user prompt]。降级循环：_rejects_max_tokens_field(err) → _popup_use_max_completion_tokens=true 重试；_rejects_temperature_field → _popup_omit_temperature=true 重试；否则 raise。answer_text=response.choices[0].message.content 大写 strip；letter=_extract_popup_answer；有 → 打印「AI选择」；否则/异常 → _keyword_match。
- _build_analysis_prompt(question, options)：transcript[:2000]；模板「【视频内容】\n{transcript}\n\n【问题】\n{question}\n\n【选项】\n{letter}. {text}…\n\n【任务】\n根据视频内容，选择最正确的答案。只返回选项字母（如：A 或 B），不要任何解释。\n\n答案：」。
- _keyword_match(question, options)（11281–11309）：score = transcript.count(opt_text)*2 + 每个长度>3 的词在 transcript 中 +1 + (question 含 opt 前 3 个词中任一 → +3)；取首个最高分；无 → options[0].letter 或 "A"。
- _random_select(question_data)：random.choice(options).letter；空 → "C"。
- _click_option(popup, answer)（11318–11371）：option_elems = '.option.isNotReview, .option-wrap .option'；按 letter 匹配（('.caption','.index','.option-label')）→ scrollIntoView smooth；sleep(0.2)；click（异常→JS click）→ true。无匹配 → idx=ord(answer)-65 索引点击。false。
- _click_submit_if_exists(popup)（11373–11389）：('.submit-btn', '.confirm-btn', '.ok-btn', 'button[type="submit"]', '.popup-submit', '.questionReplyBox .submit') 首个可见 → click → 打印「已提交」→ true。
- _resume_video_if_paused(video=None)（11391–11405）JS：
```js
                const v = arguments[0];
                if (!v || v.ended || !v.paused) return false;
                v.playbackRate = 2.0;
                v.muted = true;
                const p = v.play();
                if (p && typeof p.catch === 'function') p.catch(() => {});
                return true;
```

### 3.6 FlashcardHandler（11511–11589）
can_handle = q_type==VOCABULARY_FLASHCARD。handle：
1. 打印「处理单词闪卡...」；max_cards=100；wait(2) 取消 → false。
2. 循环 max_cards：stop → false；next_btn=_find_next_button()；None → 打印「未找到下一个按钮，可能已完成（已点击{clicked}个）」break；!is_displayed 或 !is_enabled → 打印「按钮不可用，完成」break；存在 '.action.next.disabled' → break。
3. scrollIntoView smooth；wait(0.5)；click（异常→JS click）；clicked+=1；wait(0.5)；current_word = XPATH '//*[@id="question-vocabulary-base-id"]/div/div[2]/div' 文本，打印「 学习{word}」。
4. 异常打印「处理闪卡失败」+ logger.error；wait(1) 取消→false；continue。
5. 打印「单词闪卡完成，共 {clicked} 个」；return true。
- _find_next_button()（11570–11589）：('.vocActions .next', '.action.next', '.next-btn', '.vocabulary-actions .next', 'button.next', '.flashcard-next', '[class*="next"]:not([class*="disabled"])') 首个 is_displayed。
完成判定：找不到可用「下一个」按钮或按钮禁用，或点击满 100 张。


---

## 4. 评分抽取、答案预取与提交/目录工具（UnipusAI_Helper.py:11592–11970）

### 4.1 PAGE_SCORE_JS（11592–11627）— 整页分数抽取
```js
    const clean = t => (t || '').replace(/\s+/g, ' ').trim();
    const visible = e => {
        if (!e || !e.getClientRects().length) return false;
        const style = window.getComputedStyle ? window.getComputedStyle(e) : null;
        return !style || (style.visibility !== 'hidden' && style.visibility !== 'collapse');
    };
    const ignoreSel = 'nav, header, script, style, [class*="slider-menu"], [class*="pc-menu"], '
                    + '[class*="break-crumb"], [class*="breadcrumb"], [class*="pc-header"]';
    const texts = [];
    if (document.body) {
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = walker.nextNode())) {
            const parent = node.parentElement;
            if (!parent || !visible(parent) || parent.closest(ignoreSel)) continue;
            const t = (node.nodeValue || '').trim();
            if (t) texts.push(t);
        }
    }
    const body = clean(texts.join(' '));

    const summary = body.match(/(?:最终得分|本次得分|得分|成绩|分数|总分)\s*[:：]?\s*(\d{1,3}(?:\.\d+)?)(?:\s*分)?(?![\u4e00-\u9fffA-Za-z0-9.])/)
                 || body.match(/(?<![\d.])(\d{1,3}(?:\.\d+)?)\s*分(?![\u4e00-\u9fffA-Za-z0-9])/);
    if (summary) return parseFloat(summary[1]);
    const scores = [];
    for (const el of document.querySelectorAll('.score_layout')) {
        if (!visible(el)) continue;
        const hit = clean(el.innerText).match(/(\d{1,3}(?:\.\d+)?)/);
        if (hit) scores.push(parseFloat(hit[1]));
    }
    if (!scores.length) return null;
    if (scores.length === 1) return scores[0];

    return Math.round(scores.reduce((a, b) => a + b, 0) / scores.length * 10) / 10;
```
返回：优先级 1) 正文「最终得分|本次得分|得分|成绩|分数|总分」后 1–3 位数字（可带小数），后面不得紧跟中文/字母/数字/点；2) 任意 1–3 位数字后跟「分」（前面不能是数字或点，后面不能是中文/字母/数字）；3) 所有可见 .score_layout 的首个数字：0 个→null，1 个→该值，多个→平均值四舍五入到 0.1。

### 4.2 AnswerPrefetch（11630–11668）— 并发预取
```text
class AnswerPrefetch:
    __init__(client, prompt, screenshot: Option<bytes>, stop_requested, require_image=False):
        materials = tuple((m['role'], m['content']) for m in client.material_messages)  # 构造时快照
        started = monotonic(); _done = Event(); answer=None; error=None
        _thread = Thread(daemon=True, target=_run).start()
    _run():
        try: answer = client.ask(prompt, stop_requested, screenshot, remember=False, require_image)
        except Exception as exc: error = exc
        finally: _done.set()
    done → _done.is_set(); elapsed → monotonic()-started
    wait(timeout) → Option<str>: _done.wait(timeout); return answer
```
Rust：结构体 {materials: Vec<(Role, String)>, prompt, screenshot: Option<Vec<u8>>, require_image, stop: CancellationToken, answer: Mutex<Option<String>>, error: Mutex<Option<anyhow::Error>>, started: Instant, done: AtomicBool} + JoinHandle；wait(timeout) → Option<String>。注意 client.ask 的 remember=False（不写入对话记忆）。

### 4.3 _format_webdriver_error(exc, driver=None) → str（11671–11690）
raw = str(exc) 在 'Stacktrace:' 处截断并 strip；逐行去掉前缀 ^(?:Message:\s*)+ 后 strip，非空行以空格连接为 detail；base = detail ? f"{type_name}: {detail}" : type_name。driver None → base。否则 state = describe_directory_page_state(driver)（非 dict → {}）；parts=[base]；body_head 非空 → 追加 f"页面={body_head.strip()[:50]}"；url 非空 → 追加 f"url={url.strip()[:100]}"；' | '.join(parts)。

### 4.4 _wait_for_unit_container(driver, course_home_url, stop_requested=None, max_attempts=3, per_attempt_timeout=18) → WebElement（11693–11733）
```text
for attempt in 1..=max_attempts:
    stop → raise TimeoutException('单元切换已停止')
    attempt>1 且 course_home_url 非空: driver.get(course_home_url); wait(1.0) 取消 → raise 同上
    try:
        container = WebDriverWait(driver, per_attempt_timeout).until(presence_of [class*="unitTabScrollContainer"])
        children = container.find_elements(':scope > *')
        若 children 为空: 最多 10 次 {stop→raise; wait(0.3)(无 stop 时 sleep 0.3); children 重查; 非空 break}
        children 非空(或非 list) → return container
        raise TimeoutException('unitTabScrollContainer 已出现但 Unit 列表为空')
    except TimeoutException:
        stop → raise
        state = describe_directory_page_state(driver); last_summary = (body_head 或 title 或 url 或 '未知状态')[:60]
        attempt<max_attempts → 打印「课程目录未加载完成（第 {attempt}/{max} 次，页面状态: {summary}），重新加载目录页...」
raise TimeoutException(f"课程目录加载超时（已尝试 {max_attempts} 次，页面状态: {last_summary}）")
```

### 4.5 _dismiss_known_info_overlays(driver) → bool（11736–11755）
driver None → false。JS：
```js
            const vis = el => !!el && !!el.getClientRects().length;
            let hit = false;
            for (const sel of ['.system-info-cloud-ok-button', '.know-box .iKnow']) {
                for (const btn of document.querySelectorAll(sel)) {
                    if (vis(btn)) {
                        btn.click();
                        hit = true;
                    }
                }
            }
            return hit;
```
返回 clicked===true；异常 false。

### 4.6 提交网络钩子（提交限流识别核心）（11758–11918）
#### 4.6.1 _install_submit_network_hook(driver)（11758–11888）
driver None → 返回；执行以下 JS；异常静默。
```js
            const isTarget = url => /\/(?:submit|grade\/content)(?:[/?#]|$)/i.test(String(url || ''));
            if (!window.__unipusSubmitMonitor) {
                const state = {
                    reqCount: 0,
                    inFlight: 0,
                    gradingPending: false,
                    submitSucceeded: false,
                    lastError: '',
                    rateLimitCode: 0,
                    reset() {
                        this.reqCount = 0;
                        this.inFlight = 0;
                        this.gradingPending = false;
                        this.submitSucceeded = false;
                        this.lastError = '';
                        this.rateLimitCode = 0;
                    }
                };
                const inspectResponse = (url, status, bodyText) => {
                    const u = String(url || '');
                    const txt = String(bodyText || '');
                    if (status >= 400) {
                        state.lastError = 'HTTP ' + status + ' ' + u.slice(-60);
                        state.gradingPending = false;
                        if (status === 429) {
                            state.rateLimitCode = 429;
                            state.lastError = 'HTTP 429 提交频率受限';
                            return;
                        }
                    }
                    const isSubmit = /\/submit(?:[/?#]|$)/i.test(u);
                    if (isTarget(u)) {
                        const rate = /["']?code["']?\s*:\s*["']?(600001|600002|429)/i.exec(txt);
                        if (rate) {
                            state.rateLimitCode = Number(rate[1]);
                            state.gradingPending = false;
                            state.submitSucceeded = false;
                            state.lastError = `提交频率受限（${rate[1]}）`;
                            return;
                        }
                    }
                    if (isSubmit) {
                        try {
                            let result = JSON.parse(txt);
                            if (typeof result === 'string') result = JSON.parse(result);
                            const code = Number(result && result.code);
                            if (Number.isFinite(code)) {
                                if (code === 600001 || code === 600002 || code === 429) state.rateLimitCode = code;
                                const ok = code === 0 || code === 200 && result.success !== false;
                                state.gradingPending = false;
                                state.submitSucceeded = ok;
                                state.lastError = ok ? '' : `提交失败（${code}）：${String(result.msg || result.message || '平台拒绝提交').slice(0, 160)}`;
                                return;
                            }
                            if (result && result.success === true) {
                                state.gradingPending = false;
                                state.submitSucceeded = true;
                                state.lastError = '';
                                return;
                            }
                        } catch (_) {}
                    }
                    if (/icorrectId/i.test(txt) || /\\?"GradeStatus\\?":\s*0/.test(txt)) {
                        state.gradingPending = true;
                        return;
                    }
                    if (/\\?"GradeStatus\\?":\s*1/.test(txt)) {
                        state.gradingPending = false;
                        return;
                    }
                    if (/\/submit(?:[/?#]|$)/i.test(u) && /"code"\s*:\s*0/.test(txt)) {
                        state.gradingPending = false;
                        state.submitSucceeded = true;
                        return;
                    }
                    if (/\/grade\/content/i.test(u) && /"code"\s*:\s*10/.test(txt)) {
                        state.gradingPending = true;
                    }
                };
                if (typeof window.fetch === 'function') {
                    const origFetch = window.fetch;
                    window.fetch = function(...args) {
                        const raw = args[0];
                        const url = String((raw && raw.url) || raw || '');
                        if (!isTarget(url)) return origFetch.apply(this, args);
                        state.reqCount += 1;
                        state.inFlight += 1;
                        return origFetch.apply(this, args).then(res => {
                            try {
                                res.clone().text().then(txt => {
                                    inspectResponse(url, res.status, txt);
                                }).catch(() => {});
                            } catch (_) {}
                            state.inFlight = Math.max(0, state.inFlight - 1);
                            return res;
                        }, err => {
                            state.inFlight = Math.max(0, state.inFlight - 1);
                            state.lastError = String((err && err.message) || err || 'fetch error').slice(0, 80);
                            throw err;
                        });
                    };
                }
                const origOpen = XMLHttpRequest.prototype.open;
                const origSend = XMLHttpRequest.prototype.send;
                XMLHttpRequest.prototype.open = function(method, url) {
                    this.__unipusHookUrl = String(url || '');
                    return origOpen.apply(this, arguments);
                };
                XMLHttpRequest.prototype.send = function() {
                    const url = this.__unipusHookUrl || '';
                    if (isTarget(url)) {
                        state.reqCount += 1;
                        state.inFlight += 1;
                        this.addEventListener('loadend', () => {
                            state.inFlight = Math.max(0, state.inFlight - 1);
                            inspectResponse(url, this.status, this.responseText);
                        });
                    }
                    return origSend.apply(this, arguments);
                };
                window.__unipusSubmitMonitor = state;
            }
            window.__unipusSubmitMonitor.reset();
```
状态机要点（Rust 可用 CDP 网络域等价实现，或在页面注入同脚本后轮询）：
- 目标 URL 正则：/(?:submit|grade\/content)(?:[/?#]|$)/i；/submit(?:[/?#]|$)/i。
- 限流识别顺序：HTTP 429 → rateLimitCode=429；目标响应体匹配 ["']?code["']?\s*:\s*["']?(600001|600002|429) → rateLimitCode=该值、submitSucceeded=false、lastError=「提交频率受限（{code}）」；JSON 解析 code∈{600001,600002,429} → rateLimitCode。
- 成功判定：/submit 响应 JSON code==0 或 (code==200 且 success!==false) → submitSucceeded；或 success===true；或 /submit 且文本含 "code":0。
- 批改中判定（gradingPending）：文本含 icorrectId 或 "GradeStatus":0；/grade/content 且 "code":10。"GradeStatus":1 → gradingPending=false。
- fetch 挂钩仅对目标 URL 计数；XHR 通过 open 记录 URL、send 时挂 loadend。
- 每次调用 _install_submit_network_hook 都执行 reset()（即便钩子已存在）。

#### 4.6.2 _read_submit_network_state(driver) → Option<dict>（11891–11909）
JS 返回 {reqCount:Number, inFlight:Number, gradingPending:bool, submitSucceeded:bool, lastError:String, rateLimitCode:Number}；window.__unipusSubmitMonitor 不存在 → null；非 dict → None；异常 None。

#### 4.6.3 _submit_rate_limit_code(driver) → Option<i64>（11912–11918）
code = int(state.rateLimitCode 或 0)（TypeError/ValueError → None）；code∈{429, 600001, 600002} → Some(code)；否则 None。

### 4.7 _read_submit_progress_toast / _describe_submit_timeout_state（11921–11970）
- _read_submit_progress_toast(driver) → str：JS 取可见 '.ant-message-notice, .ant-spin-text' 的 innerText（空白折叠）非空项以 ' | ' 连接；异常 ''。
- _describe_submit_timeout_state(driver, net_state=None) → str：parts=[]；net_state 为 dict → 追加 f"xhr(req={reqCount}, inFlight={inFlight}, grading={gradingPending})"；lastError 非空 → 追加 f"err={lastError}"。driver None → join。JS：btns = 可见 'button, a.btn, .btn' 前 6 个 → f"{text[:20]}[{className[:30]}]"；modals = 可见 '[role="dialog"], .ant-modal, .ant-message-notice' 前 2 个 innerText[:60]；btns 非空 → 追加 f"可见按钮={btns}"；modals 非空 → f"可见弹窗={modals}"；' | '.join(parts)。

---

## 5. Rust 实现要点汇总
1. **所有等待均为可取消的阻塞等待**；每个 sleep 后检查 stop；长流程（录音、视频、发帖确认）都要在中断时执行清理（pause 音视频、补点停止录音、还原 role-play 流）。
2. **录音注入**依赖外部 RECORD_MIC_JS（async script，参数 b64 音频 + 前置 pad + 最大时长，返回 {ok, dur}）；Rust 侧只需准备音频与参数并解析返回。
3. **提交限流**的唯一真相源是 window.__unipusSubmitMonitor；wait_graded 每轮先查 _submit_rate_limit_code。
4. **iframe**：PublishPlayer 的 frame 查找总是先回顶层再进入；PublishFrameContext 用深度计数处理嵌套；Rust 建议每标签页一个深度计数器。
5. **幂等/防重**：DiscussionBoardHandler 的 _publish_attempts；VideoHandler 的 _preprocessed_video_marker；弹窗 popup_id 去重。
6. 文档中所有 CSS/XPath/正则/JS 必须逐字实现；所有阈值（0.05/0.15/0.2/0.25/0.3/0.4/0.5/0.6/0.8/1.0/1.5/2.0/3.0/10/12/18/20/30/60/90/105/120/130/300/420/600/2048 等）见各节。






