# 题目解析策略（QuestionParser + Strategy）与提示词构造（PromptBuilder）实现规格

> 来源：UnipusAI_Helper.py（共 19134 行）。分析范围 1584–5862 行；为给出完整字段/常量定义，另引用了范围外的数据模型（507–601）、辅助函数与常量（604–1008、668–707、9144–9146）。
> 行号格式均为 UnipusAI_Helper.py:行号 或 UnipusAI_Helper.py:起-止。
> 标注【逐字】的字符串/正则是从源码原文复制，Rust 实现必须字节级一致（含前导空格、全角标点、句末换行）。
> 本文只描述"解析 + 构造提示词"层；答案如何落回页面由 AnswerExecutor（5862 行起，不在本文范围）负责。

---

## 0. 术语与总览

- **容器（container）**：一个 WebElement，页面上一道题（或一组题）的根节点。QuestionParser 先决定"本页有哪些容器"（§3.5 优先级链），再对每个容器按**固定顺序**询问 23 个策略的 `can_parse`，第一个返回 True 的策略用 `parse` 产出 Question。
- **directions**：题目的作答说明文本（"Directions"），由 `_extract_directions_from_page` 从页面读取（§3.4），作为 `Question.directions` 保存并注入提示词。
- **Question**：解析产物（§1.3）；PromptBuilder 只读 Question 的字段拼出提示词（§7）。
- **重要事实（回答任务问题 (d)）**：PromptBuilder 生成的提示词**不要求模型输出 JSON**。除"口语意图判断"（§7.8，唯一 JSON）外，所有题型的回复都是**按行编排的纯文本**（如 `A`、`1. AB`、`1. word1 2. word2 ...`、`B E A D C F`），格式要求原文见 §7.7。Rust 侧不要为客观题设计 JSON schema；回复解析沿用 AnswerExecutor 的行/编号解析规则（不在本文范围）。

---

## 1. 数据模型

### 1.1 QuestionType（UnipusAI_Helper.py:507-530）【逐字】
```python
class QuestionType(Enum):
    SINGLE_CHOICE = auto()
    MULTIPLE_CHOICE = auto()
    FILL_IN = auto()
    TEXT = auto()
    SORTING = auto()
    VOCABULARY_FLASHCARD = auto()
    BANKED_CLOZE = auto()
    VOCABULARY_TEST = auto()
    VIDEO = auto()
    AUDIO = auto()
    DISCUSSION_BOARD = auto()
    SELF_CHECK = auto()
    MY_VOICE_TEXT = auto()
    DROPDOWN_SELECT = auto()
    LISTENING_FILL_IN = auto()
    LISTENING_CHOICE = auto()
    VIDEO_CHOICE = auto()
    TRUE_FALSE = auto()
    MATCHING = auto()
    RECORD = auto()
    ORAL_ALOUD = auto()
    LINK_MATCH = auto()
    PARAGRAPH_MATCH = auto()
```
Rust 建议：`#[derive(Clone, Copy, PartialEq, Eq, Hash)] enum QuestionType`，顺序即上面顺序（`auto()` 从 1 起递增；仅 `q_type.name` 被打印，数值未被序列化）。
本范围内**没有任何策略**产出 `TRUE_FALSE` / `LINK_MATCH`（LINK_MATCH 由 PublishQuestionParser，8495 行起，产出；PromptBuilder 仍保留其模板 §7.6.1）。

### 1.2 Option（UnipusAI_Helper.py:533-538）【逐字】
```python
@dataclass
class Option:
    letter: str
    text: str
    element: Any
    is_selected: bool = False
```

### 1.3 Question（UnipusAI_Helper.py:541-561）【逐字】
```python
@dataclass
class Question:
    number: int
    text: str
    q_type: QuestionType
    element: Any
    options: List[Option] = field(default_factory=list)
    inputs: List[Any] = field(default_factory=list)
    banked_options: List[str] = field(default_factory=list)
    banked_blanks: List[Dict] = field(default_factory=list)
    directions: str = ""
    group: Any = None
    needs_upload: bool = False
    blank_count: int = 0
    record_items: List[Dict] = field(default_factory=list)
    link_items: List[Dict] = field(default_factory=list)
    is_evaluation: bool = False
    question_id: str = ""
    group_key: str = ""
    speaking_intent: Optional[str] = None
    recording_limit_seconds: Optional[float] = None
```

字段含义（Rust 对应类型）：
| 字段 | 类型 | 含义 |
|---|---|---|
| number | int | 题号；`_parse_single` 在策略未填时用容器序号补齐（2118-2119） |
| text | str | 送入提示词的题干/材料全文（多数策略在此拼接材料、全文、可选词等） |
| q_type | QuestionType | 题型 |
| element | WebElement | 容器根元素 |
| options | Vec<Option> | 选项（选择题/排序/匹配字母） |
| inputs | Vec<WebElement> | 作答输入控件（input/textarea），顺序即作答顺序 |
| banked_options | Vec<String> | 词库/选项池/可用字母列表 |
| banked_blanks | Vec<Dict> | 每个空的描述（不同题型字段不同，见 §4 各策略） |
| directions | str | 题目说明 |
| group / needs_upload / is_evaluation / question_id / group_key / link_items / blank_count | — | 本范围内仅 `blank_count`（DropdownSelect, §4.15）被本层写入；其余由其他模块使用 |
| record_items | Vec<Dict> | 录音题每个录音条目（§4.3/4.5/4.9） |
| speaking_intent | Option(str) | `"read" / "answer" / "unknown"`（RecordStrategy §4.9） |
| recording_limit_seconds | Option(f64) | 录音时长上限（秒）（§2.7） |

派生属性（UnipusAI_Helper.py:563-601）【逐字】：
```python
    @property
    def answer_count(self) -> int:
        return self.blank_count or len(self.inputs)

    def is_interactive(self) -> bool:
        if self.q_type in [QuestionType.VIDEO, QuestionType.AUDIO,
                           QuestionType.VOCABULARY_FLASHCARD,
                           QuestionType.DISCUSSION_BOARD,
                           QuestionType.RECORD,
                           QuestionType.ORAL_ALOUD,
                           QuestionType.SELF_CHECK]:
            return True
        return bool(self.options or self.inputs or self.banked_blanks)

    @property
    def is_phrase_mode(self) -> bool:
        if not self.banked_options:
            return False
        phrase_count = sum(1 for opt in self.banked_options if ' ' in opt.strip() or len(opt) > 15)
        return phrase_count / len(self.banked_options) > 0.3

    @property
    def needs_speech_script(self) -> bool:
        if self.speaking_intent in ("answer", "unknown"):
            return True
        items = self.record_items or []
        if not items:
            return False
        return any(not (item.get('url') or '').strip()
                   and not (item.get('text') or '').strip() for item in items)

    @property
    def is_self_submitting_record(self) -> bool:
        if self.q_type == QuestionType.ORAL_ALOUD:
            return True
        if self.q_type == QuestionType.RECORD:
            items = self.record_items or []
            return bool(items) and (bool(items[0].get('vocab')) or bool(items[0].get('role_play')))
        return False
```
注意 `is_phrase_mode`：`len(opt)` 是 Python 字符串长度（Unicode 码点数），Rust 用 `chars().count()`；阈值严格大于 0.3。

---

## 2. 模块级常量、正则与辅助函数

### 2.1 选择器常量

| 常量 | 值【逐字】 | 行号 |
|---|---|---|
| `VOCAB_READ_ALOUD_SELECTOR` | `'.vocabulary-wrapper'` | 2697 |
| `RECORD_BUTTON_SELECTOR` | `'.record-icon.button-record'` | 2782 |
| `RECORD_BUTTON_FALLBACKS` | `('.button-record', '.oral-record-btn', '.record-btn', '.record-button', '[class*="record"][class*="btn"]')` | 2784-2790 |
| `record_button_selectors()` | 返回 `(RECORD_BUTTON_SELECTOR,) + RECORD_BUTTON_FALLBACKS`（6 元组，按此顺序） | 2793-2794 |
| `SKIP_ASR_TITLE_KEYWORDS` | `('skill', '技能')`（本范围内未使用） | 2797 |
| `CLOZE_DROPDOWN_PLACEHOLDER` | `'点击选择'` | 734 |
| `DROPDOWN_TRIGGER_SELECTOR` | `('.scoop-select-wrapper, .ant-select, .ant-select-selector, .ant-dropdown-trigger, [role="combobox"], select')` | 735-738 |

`ANSWER_WIDGET_SELECTORS`（UnipusAI_Helper.py:2799-2822）【逐字，顺序即拼接顺序，用 `', '` join 后作为一个 CSS 选择器列表】：
```python
ANSWER_WIDGET_SELECTORS = (
    '.question-common-abs-choice',
    '.option-wrapper .option',
    '.option-wrap',
    '.banked-options',
    '.fe-scoop',
    '.question-common-abs-scoop',
    '.comp-abs-input input',
    '.question-inputbox',
    '.question-common-abs-reply',
    '.question-common-abs-textmatch .input-wrapper',
    '.record-icon.button-record',
    '.button-record',
    '.p-oral-personal-state-flow-wrapper .button-start',
    '.blank-item',
    '[class*="cloze"]',
    '[class*="fill-blank"]',
    'input[type="text"]',
    'input[type="radio"]',
    'input[type="checkbox"]',
    'textarea',
    'select',
    '[contenteditable="true"]',
)
```

`class Selectors`（UnipusAI_Helper.py:929-947）【逐字】：
```python
class Selectors:
    CHOICE_OPTIONS = [
        '.option.isNotReview',
        'div.option',
        '.MultipleChoice--checkbox-item-34A_-',
        'ul[class*="single-choice"] li label',
        '.option-wrap',
    ]
    OPTION_CAPTION = ['.caption', 'span[class*="index"]', '.MultipleChoice--checkbox-opt-2F4xY']
    OPTION_CONTENT = ['.component-htmlview.content', 'div.html-view[class*="content"]', '.html-view', '.content', 'p']
    QUESTION_TITLE = [
        '.ques-title',
        '.component-htmlview.ques-title',
        '.question-inputbox-header',
        '.component-htmlview',
        '.title',
        'p',
        '.question-stem',
    ]
```

### 2.2 WebDriverHelper.safe_find_element / safe_find_elements（UnipusAI_Helper.py:968-1008）
- `safe_find_element(driver, selectors: List[str], parent=None, timeout: float = 0)`：`timeout <= 0` 时按顺序遍历每个选择器，对 `parent`（为 None 则用 driver 全页）执行 `find_elements`，返回**第一个 `is_displayed()` 为 True 的元素**；所有选择器都没有可见元素 → None。`timeout > 0` 分支本范围内未使用。
- `safe_find_elements(driver, selectors: List[str], parent=None)`：按顺序遍历选择器，**第一个产生至少一个可见元素的选择器**的可见元素列表即返回；否则继续；全部为空 → `[]`。（注意：是"首个命中的选择器"，不是所有选择器的并集。）
- 任何异常都吞掉并继续下一个选择器。

### 2.3 QuestionParserStrategy._is_multiple_choice（UnipusAI_Helper.py:1586-1603）【逐字】
```python
    @staticmethod
    def _is_multiple_choice(container, directions: str = "") -> bool:
        class_name = (container.get_attribute('class') or '').lower()
        if 'multiplechoice' in class_name or 'multiple-choice' in class_name:
            return True
        if container.find_elements(By.CSS_SELECTOR,
                                   'input[type="checkbox"], [role="checkbox"], .multipleChoice, '
                                   '[class*="MultipleChoice"], [class*="multiple-choice"]'):
            return True
        instructions = ' '.join([directions, *[e.text for e in container.find_elements(By.CSS_SELECTOR, '.ques-title')]])
        if re.search(
                r'\b(?:choose|select)\s+(?:the\s+)?true\s+statements\b|'
                r'\bwhich\s+statements\s+are\s+true\b',
                instructions, re.IGNORECASE):
            return True
        return bool(re.search(
            r'多选|\b(?:choose|select|check|tick|mark)\s+(?:all|two|three|four|five|six|seven|eight|nine|ten|[2-9]|multiple|more than one)\b',
            instructions, re.IGNORECASE))
```
判定顺序：① 容器 class 含 `multiplechoice` 或 `multiple-choice`（小写比较）；② 容器内有 `input[type="checkbox"], [role="checkbox"], .multipleChoice, [class*="MultipleChoice"], [class*="multiple-choice"]` 任一元素；③ `instructions = directions + 所有 .ques-title 的文本`（空格连接），匹配正则 A 或正则 B。两个正则均 `re.IGNORECASE`，无 MULTILINE。

### 2.4 选项"已选中"判定（UnipusAI_Helper.py:2277-2325）
五个模块级正则【逐字】（均 `re.I`）：
```python
_SELECTED_NEGATED_CLASS_RE = re.compile(
    r'(?:^|[\s_-])(?:unselected|deselected|unselect|not[\s_-]?selected|non[\s_-]?selected|'
    r'inactive|unchecked|selectable|noselect)(?:$|[\s_-])',
    re.I,
)
_SELECTED_STRICT_CLASS_RE = re.compile(
    r'(?:^|[\s_-])(?:selected|is[\s_-]?selected|checked|is[\s_-]?checked)(?:$|[\s_-])',
    re.I,
)
_SELECTED_ACTIVE_CLASS_RE = re.compile(
    r'(?:^|[\s_-])(?:active|is[\s_-]?active)(?:$|[\s_-])',
    re.I,
)
_SELECTED_SELE_TOKEN_RE = re.compile(r'(?:^|[\s_-])sele(?:$|[\s_-])', re.I)
_SELECTED_SELECT_TOKEN_RE = re.compile(r'(?:^|[\s_-])select(?:$|[\s_-])', re.I)
_SELECTED_WIDGET_CLASS_RE = re.compile(
    r'(?:^|[\s_-])(?:ant|el|mui|rc|scoop|dropdown|wrapper|selector|menu|trigger|box|input|control|container|list)(?:$|[\s_-])',
    re.I,
)
```

`_is_selected_css_classes`（UnipusAI_Helper.py:2298-2325）【逐字】：
```python
def _is_selected_css_classes(classes: str, *, include_active: bool = False,
                             include_sele_token: bool = False,
                             include_select_token: bool = False) -> bool:
    """按 CSS 类名边界判断选项是否选中，避免把 unselected / selectable / not_selected 误判为已选。"""
    raw = str(classes or '').strip()
    if not raw:
        return False
    for token in raw.split():
        # 将 camelCase / CSS Module 哈希后缀拆分（如 strongItem_seleActive__abc -> strong item_sele active abc）
        parts = re.sub(r'([a-z0-9])([A-Z])', r'\1 \2', token).replace('__', ' ').lower()
        if _SELECTED_NEGATED_CLASS_RE.search(parts):
            continue
        if _SELECTED_STRICT_CLASS_RE.search(parts):
            return True
        if include_active and _SELECTED_ACTIVE_CLASS_RE.search(parts):
            return True
        if include_sele_token and _SELECTED_SELE_TOKEN_RE.search(parts):
            return True
        if (include_select_token or include_sele_token) \
                and _SELECTED_SELECT_TOKEN_RE.search(parts) \
                and not _SELECT_WIDGET_CLASS_RE.search(parts):
            semantic = token.split('__', 1)[0]
            semantic_parts = [
                p for p in re.split(r'[-_\s]+', re.sub(r'([a-z0-9])([A-Z])', r'\1 \2', semantic).lower()) if p
            ]
            if semantic_parts and semantic_parts[-1] == 'select':
                return True
    return False
```
本范围内唯一调用：`VocabularyTestStrategy._extract_options`（2410）调用 `_is_selected_css_classes(opt_elem.get_attribute('class') or '')`，三个 keyword 参数均为默认 False → 实际生效的只有：命中 NEGATED 则跳过该 token；命中 STRICT 则 True。Rust 实现：`split()` 为 Python 语义的任意空白切分（忽略连续空白）。

### 2.5 _is_element_visible（UnipusAI_Helper.py:2328-2348）【逐字】
```python
def _is_element_visible(driver, elem) -> bool:
    """跨 Python WebElement 与浏览器布局判断元素是否可见，避免直接调 JS 专属 getClientRects。"""
    try:
        if not elem.is_displayed():
            return False
    except Exception:
        return False
    if driver is None:
        return True
    try:
        has_box = driver.execute_script(
            "const el = arguments[0];"
            "if (!el || !el.getClientRects) return true;"
            "if (!el.getClientRects().length) return false;"
            "const r = el.getBoundingClientRect();"
            "return (r.width > 0 || r.height > 0);",
            elem,
        )
        return True if has_box is None else bool(has_box)
    except Exception:
        return True
```

### 2.6 find_record_buttons（UnipusAI_Helper.py:2825-2847）【逐字】
```python
def find_record_buttons(driver, scope=None) -> List[Any]:
    root = driver if scope is None else scope
    for selector in record_button_selectors():
        try:
            buttons = root.find_elements(By.CSS_SELECTOR, selector)
        except Exception:
            continue
        if not isinstance(buttons, (list, tuple)):
            continue
        usable = []
        for button in buttons:
            try:
                if not button.is_displayed():
                    continue
                size = button.size or {}
                if (size.get('width') or 0) > 180 or (size.get('height') or 0) > 180:
                    continue
            except Exception:
                continue
            usable.append(button)
        if usable:
            return usable
    return []
```
语义：按 §2.1 的 6 个选择器顺序，返回**第一个有"可见且宽高均 ≤ 180px"按钮的选择器**的全部可用按钮；全部为空 → `[]`。阈值 180（像素）。

### 2.7 录音时长上限（UnipusAI_Helper.py:2850-2864 / 636-667）
`recording_limit_for_element(driver, root, directions: str = '') -> Optional[float]`：执行 JS 收集 `root` 内 `.count-down-time, [class*="i-record-count-down_title-wrapper"]` 的文本（`innerText || textContent`，trim，过滤空，用换行 `'\n'` 连接）；异常则 `''`；返回 `parse_recording_limit_seconds(directions, timer_text)`。

`parse_recording_limit_seconds`（UnipusAI_Helper.py:636-667）【逐字】：
```python
def parse_recording_limit_seconds(directions: str = '', timer_text: str = '') -> Optional[float]:
    """读取题目明确给出的录音时长，不把准备时长误认作录音上限。"""
    for line in str(timer_text or '').splitlines():
        labeled = re.search(r'(?:录音时长|作答时长)\s*[:：]?\s*(\d{1,2}):([0-5]\d)', line)
        if labeled:
            seconds = int(labeled.group(1)) * 60 + int(labeled.group(2))
            if seconds > 0:
                return float(seconds)
        bare = re.fullmatch(r'\s*(\d{1,2}):([0-5]\d)\s*', line)
        if bare:
            seconds = int(bare.group(1)) * 60 + int(bare.group(2))
            if seconds > 0:
                return float(seconds)

    amount = r'(one|two|three|\d+(?:\.\d+)?)'
    unit = r'(minutes?|mins?|seconds?|secs?|分钟|分|秒)'
    text = str(directions or '')
    match = re.search(
        r'(?:no more than|up to|within|at most|limited to|(?:speak|talk|record) for|'
        r'不超过|至多|最多|限时|录音时长|作答时长)\s*[:：]?\s*' + amount +
        r'\s*' + unit + r'(?:内|以内)?',
        text, re.I)
    if not match:
        match = re.search(r'\b' + amount + r'\s*' +
                          r'(minutes?|mins?|seconds?|secs?)\s+to\s+(?:speak|talk|record)\b',
                          text, re.I)
    if not match:
        return None
    raw = match.group(1).lower()
    value = float(raw) if raw not in ('one', 'two', 'three') else {'one': 1, 'two': 2, 'three': 3}[raw]
    unit_text = match.group(2).lower()
    return value * (60 if unit_text.startswith(('m', '分')) else 1)
```
组合后的两条正则（用于 Rust 直接复制）：
1. `(?:no more than|up to|within|at most|limited to|(?:speak|talk|record) for|不超过|至多|最多|限时|录音时长|作答时长)\s*[:：]?\s*(one|two|three|\d+(?:\.\d+)?)\s*(minutes?|mins?|seconds?|secs?|分钟|分|秒)(?:内|以内)?`（`re.I`，search）
2. `\b(one|two|three|\d+(?:\.\d+)?)\s*(minutes?|mins?|seconds?|secs?)\s+to\s+(?:speak|talk|record)\b`（`re.I`，search）
单位换算：group(2) 以 `m` 或 `分` 开头 → ×60，否则 ×1。

### 2.8 口语意图：infer_speaking_intent（UnipusAI_Helper.py:608-633）【逐字】
```python
SPEAKING_READ_PATTERN = re.compile(
    r'\b(?:listen\s+(?:and|then)\s+repeat|(?:repeat|read)\s+after|repeat\s+the|'
    r'read(?:\s+[^.!?]{1,60})?\s+aloud|imitate|shadow\s+the|'
    r'practice\s+(?:the\s+)?pronunciation)\b|跟读|朗读|模仿发音', re.I)
SPEAKING_ANSWER_PATTERN = re.compile(
    r'\b(?:answer\s+(?:the\s+|these\s+|each\s+|following\s+)*(?:questions?|prompts?)|'
    r'respond\s+to|talk\s+(?:about|on)|(?:express|give|share)\s+your\s+'
    r'(?:opinions?|views?|ideas?|experiences?|thoughts?)|retell|describe\s+'
    r'(?:a|an|the|your|this)|introduce\s+yourself|in\s+your\s+own\s+words)\b|'
    r'回答问题|用自己的话|谈谈|复述|看图说话|表达观点', re.I)

def infer_speaking_intent(directions: str) -> Optional[str]:
    """按题目指令区分朗读与自主回答，双重匹配时交由 AI 判断。"""
    text = re.sub(r'\s+', ' ', str(directions or '')).strip()
    if not text:
        return None
    read = bool(SPEAKING_READ_PATTERN.search(text))
    answer = bool(SPEAKING_ANSWER_PATTERN.search(text))
    if read and answer:
        return 'unknown'
    if answer:
        return 'answer'
    if read:
        return 'read'
    return None
```

### 2.9 下拉触发器（UnipusAI_Helper.py:740-781）
`find_dropdown_triggers(driver, root)` 执行 `DROPDOWN_TRIGGER_JS`（JS 模板，`%s` 已用 `json.dumps` 填入 `DROPDOWN_TRIGGER_SELECTOR` 与 `'点击选择'`）：先用 TreeWalker 找文本包含 `点击选择` 的节点，向上最多 4 层（不越过 root）找匹配 `a,button,[role="button"],[role="combobox"],[class*="select"],[class*="dropdown"],[tabindex]` 的可见元素；若有结果即返回；否则返回 `root.querySelectorAll(DROPDOWN_TRIGGER_SELECTOR)` 中的可见元素。异常 → `[]`。
`has_visible_dropdown(driver, root) -> bool = bool(find_dropdown_triggers(driver, root))`（780-781）。

### 2.10 已给前缀：looks_like_given_prefix（UnipusAI_Helper.py:784-802）
`PREFIX_STOPWORDS`（784-793）= {a, an, the, and, or, of, to, in, on, at, for, with, by, as, is, are, was, were, be, been, being, that, this, these, those, it, its, their, his, her, our, your, my, from, into, about, than, then, so, but, if, when, while, can, will, would, should, could, may, might, must, have, has, had, do, does, did, not, no, more, most, very, also, such, which, who, whom, whose, there, here, we, you, they, he, she, i, per, all, any, some, each, every, both, other, same, own}（全部小写）。
```python
def looks_like_given_prefix(hint: str) -> bool:
    text = (hint or '').strip()
    if not text or len(text) > 5:
        return False
    if text.lower() in PREFIX_STOPWORDS:
        return False
    return bool(re.fullmatch(r"[A-Za-z][A-Za-z'\-]*", text))
```

### 2.11 中文括注提示（UnipusAI_Helper.py:604-605 / 805-824）
```python
CJK_HINT_PATTERN = re.compile(r'[（(]\s*([\u4e00-\u9fa5][^（）()]{0,40}?)\s*[）)]')
CJK_CHAR_PATTERN = re.compile(r'[\u4e00-\u9fa5]')

def extract_cjk_hints(text: str) -> List[str]:
    return [hint.strip() for hint in CJK_HINT_PATTERN.findall(text or '') if hint.strip()]

def blank_cjk_hints(q: "Question") -> List[str]:
    inputs = getattr(q, 'inputs', None) or []
    count = len(inputs)
    if count <= 0:
        return []

    aligned = []
    for blank in (getattr(q, 'banked_blanks', None) or [])[:count]:
        around = f"{blank.get('right_context') or ''} {blank.get('context') or ''}"
        found = extract_cjk_hints(around)
        aligned.append(found[0] if found else '')
    if len(aligned) == count and all(aligned):
        return aligned

    hints = extract_cjk_hints(getattr(q, 'text', '') or '')
    return hints if len(hints) == count else []
```

### 2.12 短语词库题：is_expression_bank_question（UnipusAI_Helper.py:709-732）
正则【逐字】：`EXPRESSION_BANK_PATTERN = re.compile(r'expressions?\s+given\s+below|fill\s+in\s+the\s+blanks\s+with\s+the\s+expressions', re.I)`；`EXPRESSION_FORM_PATTERN = re.compile(r'change\s+the\s+form', re.I)`；`EXPRESSION_ONCE_PATTERN = re.compile(r'each\s+expression|expressions?\s+can\s+be\s+used', re.I)`。
逻辑：`text = f"{q.directions}\n{q.text}"`；若 `EXPRESSION_BANK_PATTERN.search(text)` → True；否则 `EXPRESSION_FORM_PATTERN.search(text) and EXPRESSION_ONCE_PATTERN.search(text)`。

`EXPRESSION_BANK_HINTS`（UnipusAI_Helper.py:716-724）【逐字，7 项】：
```python
EXPRESSION_BANK_HINTS = [
    "【短语变形填空】请输出按句子语法变形后的完整表达，不要照抄词库原形。",
    "1. 不规则动词整体变化：dig up→dug up、take up→took up、come to the rescue→came to the rescue。",
    "2. 空格若缺助动词或 be 动词，要一并写进空里：will get away from、are equipped with（be 随主语变位）。",
    "3. take ... for granted 的 ... 要换成句子需要的宾语；put one's feet up 的 one's 要按主语换成 their / his / her。",
    "4. 词库里每个表达恰好用一次：不要重复、不要漏用；先通读全部句子做全局分配，再逐空给答案。",
    "5. 每个空可以包含多个单词，答案里不要带括号注释、词形解释或其它说明。",
    "6. 只有空位在句首时首字母才大写：At the heart of / Early on / In the course of；句中一律保持小写：distinguish / come up with / wrestled with / rather than / refrain from。平台大小写也计分。",
]
```

### 2.13 VocabularyStore（UnipusAI_Helper.py:841-915）— PromptBuilder 只依赖以下接口
- `__len__` = `len(rows)`；`MAX_PAIRS = 80`。
- `prompt_lines(limit: int = 40) -> List[str]`：对 `rows[:limit]` 每行输出 `f"     {zh} = {en}"`（前导 5 个空格，`zh = en`）。
- `lookup(hint) -> Optional[str]`：键 = `_normalize_vocab_key(hint)`（去括注、去标点、小写）；精确命中 `pairs[key]`；否则任一 `len(key) >= 2 and (key in candidate or candidate in key)` 的候选；否则取字符集合相似度（`_similarity`：相同 1.0，否则交集字符数 / 较大集合基数 × 0.9）最高者，阈值 `>= 0.84`。
- `_vocabulary_block` 仅当 `vocab_store` 非空（`len > 0`）时输出（§7.2）。

---

## 3. QuestionParser（UnipusAI_Helper.py:1614-2132）

### 3.1 构造与状态（1616-1645）
`__init__(self, driver, stop_requested: Optional[threading.Event] = None)`；状态：`incomplete: bool = False`、`non_answer_containers: int = 0`。
**策略分派顺序**（列表顺序即询问顺序，首个 `can_parse==True` 者胜出）【逐字】：
```python
        self.strategies: List[QuestionParserStrategy] = [
            RolePlayStrategy(),
            ParagraphMatchingStrategy(),
            VocabularyReadAloudStrategy(),
            OralAloudStrategy(),
            VideoDubStrategy(),
            VideoStrategy(),
            AudioStrategy(),
            DiscussionBoardStrategy(),
            RecordStrategy(),
            ChecklistStrategy(),
            SelfCheckStrategy(),
            SortingStrategy(),
            VocabularyFlashcardStrategy(),
            VocabularyTestStrategy(),
            DropdownSelectStrategy(),
            BankedClozeStrategy(),
            MatchingStrategy(),
            ListeningFillInStrategy(),
            StandardChoiceStrategy(),
            MyVoiceTextStrategy(),
            TextInputStrategy(),
            FillInStrategy(),
            GenericReplyStrategy(),
        ]
```
抽象基类 `QuestionParserStrategy`（1584-1611）：`can_parse(container, driver) -> bool`、`parse(container, driver, question_number: int, directions: str = "") -> Optional[Question]`，均为 abstractmethod。

### 3.2 parse_all / _parse_all_once（1733-1802）
- `parse_all() -> Tuple[List[Question], str]`：执行 `_parse_all_once`；若抛 `StaleElementReferenceException`，打印 `"     页面已更新，重新获取题目"` 后**重试一次**（再失败则向上抛）。
- `_parse_all_once`：
  1. `incomplete=False; non_answer_containers=0`。
  2. 若 `_is_discussion_board_page()`（§3.3）：打印 `"     检测到讨论板页面，交给发帖处理器"`；element = `find_element(By.TAG_NAME,'body')` 或 None；topic 依次尝试 `'.ds-discussion-title'`、`'.discussion-title'` 的 `text.strip()`（首个非空）；返回 `([Question(number=1, text=topic or "讨论区发帖", q_type=DISCUSSION_BOARD, element=element)], "")`。
  3. `containers = _find_containers()`（§3.5）；`directions = _extract_directions_from_page()`（§3.4）；打印 `f"     找到 {len(containers)} 个题目容器"`。
  4. 对 `idx, container in enumerate(containers, 1)`：
     - 若 `stop_requested` 已 set → 立即 `return [], directions`。
     - 容器 `not _is_really_visible` → 打印 `f"      容器 {idx} 不可见，跳过"`，continue。
     - `q = _parse_single(container, idx, directions)`：
       - `q` 为真且 `q.is_interactive()` → 加入结果，打印 `f"      题目 {idx}: {q.q_type.name} - {q.text[:50]}..."`；
       - `q` 为真但非交互 → 打印 `f"      题目 {idx} 非交互类型: {q.q_type.name}"`；`_has_answer_widgets(container)` 为真 → `incomplete=True`，否则 `non_answer_containers += 1`；
       - `q` 为 None → 打印 `f"      容器 {idx} 解析为None"`，同样按有无作答控件计入 `incomplete` / `non_answer_containers`。
     - 异常：`StaleElementReferenceException` 原样抛出；其他异常打印 `f"       解析容器 {idx} 失败:{error_msg[:50]}"`、logger.error(exc_info)，若 `_has_answer_widgets` → `incomplete=True`，continue。
  5. 返回 `(questions, directions)`。
- `_has_answer_widgets(container)`（1804-1808）：`selector = ', '.join(ANSWER_WIDGET_SELECTORS)`，容器内任一匹配元素 `is_displayed()` 为 True → True。
- `_is_really_visible(element)`（2083-2107）：`is_displayed()` 为 False → False；否则向上最多 3 代父节点（XPath `..`），每代执行 JS `return window.getComputedStyle(arguments[0]).display`，若为 `'none'` → False；Stale 异常上抛；其他异常 break；最终 True；外层异常（非 Stale）→ False。

### 3.3 _is_discussion_board_page（1810-1835）
强指标列表（任一存在即 +1）：`'.discussion-view', '.discussion-course-page-sdk', '.discussion-title', '.ds-discussion-title', '.ds-discussion-bottom-textArea-container', '.discussion-cloud-recordList', '.discussion-cloud-recordList-title'`；**得分 >= 2 → True**（打印 `f"     讨论板检测得分: {score}/{7}"`）；异常 → False。

### 3.4 _extract_directions_from_page（1703-1731）
依次尝试（返回首个成功的 `text.strip()`）：`".layout-direction-container .component-htmlview"` → `".abs-direction .content"` → `".direction-container"`；都失败 → `""`。

### 3.5 _find_containers（1837-2050）— 容器发现优先级链（命中即 return）
0. 讨论板页面 → `[]`（1838-1840）。
1. `'.question-common-abs-question-container .unipus-test-layout .question-abs-question'` 中 `_is_really_visible` 者；非空 → 返回（打印"新版作业混合题"）。(1842-1852)
2. `'.layoutBody-container'` 中 `is_displayed()` 且含 `'.role-play-wrapper'` 者。(1854-1858)
3. `VOCAB_READ_ALOUD_SELECTOR`（`.vocabulary-wrapper`）中 `is_displayed()` 者。(1860-1867)
4. `'.p-oral-aloud'` 中 displayed 且含 `'.p-oral-aloud-button'` 者。(1869-1877)
5. `'.question-video-dub-pc'` 中 displayed 者。(1879-1886)
6. 录音题容器 = `_find_record_containers()`（§3.7）∪ `'.p-oral-personal-state'`（displayed 且含 `'.p-oral-personal-state-flow-wrapper .button-start'`，去重）；非空 → 返回。(1888-1900)
7. 自评清单：`'.layoutBody-container'` 中 `'got it' in container.text.lower()` 且含 `'table, .ant-table-tbody'` 且含 `'.anticon-border, [aria-label="border"]'` 且 displayed。(1902-1916)
8. `_find_reading_question_containers()`（§3.6）非空 → 返回。(1918-1921)
9. 排序题：`'.question-common-abs-reply'` 中 displayed 且含 `'.sequence-view, .sortable-list-wrapper'`。(1923-1932)
10. 独立选择题：`choice_containers = '.question-common-abs-reply > .question-common-abs-choice, .question-common-abs-reply > .question-common-abs-banked-cloze'`；**若数量 >= 2**：取每个的父 `./parent::div[contains(@class, "question-common-abs-reply")]` 去重；父容器 >= 2 → 返回父容器列表，否则返回 `choice_containers` 本身。(1934-1955)（数量 < 2 则继续向下。）
11. 选词填空：`'.layoutBody-container.has-material.has-reply'` 中同时含 `'.option-wrapper .option'` 与 `'.fe-scoop, .comp-abs-input input'` 者。(1957-1970)
12. Self-check：`'.layoutBody-container'` 中含 `'.ticket-view table, .ant-table-tbody'` 且 `'got it' in container.text.lower()` 且 displayed。(1972-1984)
13. 纯视频：`WebDriverHelper.safe_find_elements(driver, ['.layoutBody-container:has(video)', '.question-video-point-read', '.video-box'])`；对每个容器取作用域 = XPath `ancestor-or-self::*[contains(@class, "layout-container") or contains(@class, "layoutBody-container")][1]`（失败则容器本身）；若作用域内**没有** `'.question-common-abs-choice, .question-common-abs-banked-cloze, .question-inputbox, .option, .fe-scoop, textarea, input[type="text"], .scoop-select-wrapper'` 任一元素 → 返回 `[container]`（打印"找到纯视频容器"）。(1986-2008)
14. `'.layout-container'`：含 `'.question-inputbox, .option, .fe-scoop, textarea'` 或 `'input[type="text"]'`（否则 `has_visible_dropdown(driver, c)`）且 displayed → 收集；非空 → 返回。(2010-2027)
15. `safe_find_elements(driver, ['.layoutBody-container', '.layout-reply-container', '.reply-wrap'])` 非空 → 返回。(2029-2035)
16. `'.question-common-abs-reply'` 中 displayed 且含 `'textarea, .fe-scoop input'` 者 → 返回。(2037-2048)
17. 否则 `[]`。(2050)

### 3.6 _find_reading_question_containers（1647-1701）
- `direction_text = text.lower()` of `".layout-direction-container .component-htmlview"`（首个，异常则 `""`）。
- `is_multi_question_type = any(kw in direction_text for kw in ['answer', 'question', 'according to', 'translate'])`；否则返回 `[]`。
- `body_selectors = ['.layoutBody-container.has-material.has-reply', '.layoutBody-container.has-reply']`；对每个 body：含 `.fe-scoop` → 跳过；含 `.option-wrapper, .banked-options` → 跳过；`reply_containers = body '.question-common-abs-reply'`，保留 `reply.is_displayed()` 且含 `.question-inputbox` 的；**若 >= 2 → 返回它们**。
- 全部不满足 → `[]`。

### 3.7 _find_record_containers（2052-2081）
- `buttons = find_record_buttons(driver)`（全页）；空 → `[]`。
- 对每个按钮依次找祖先（首个成功者）：`"ancestor::*[contains(@class,'oral-study-sentence')][1]"` → `"ancestor::div[contains(@class,'oral-paragraph-container')][1]"` → `"ancestor::div[contains(@class,'record-button-group')][1]"` → `"ancestor::div[contains(@class,'layoutBody-container')][1]"` → `"ancestor::div[contains(@class,'question-')][1]"`；找不到则跳过；按**元素身份**去重后返回。

### 3.8 _parse_single（2109-2132）
按 §3.1 顺序遍历策略：每次先检查 `stop_requested`（已 set → None）；`can_parse` 为真 → 打印 `f"      使用策略: {strategy.__class__.__name__}"`，调用 `parse(container, driver, number, directions)`；返回 Question 时：若 `number is None` 则 `number = 序号`，打印 `f"      解析成功: {q.q_type.name}"` 并**立即返回**（不再询问后续策略）；返回 None → 打印 `"      策略返回None"` 并继续下一个策略。异常：Stale 上抛；其他异常打印 `f"      策略 {name} 失败: {err[:50]} "` 并继续。全部失败 → 打印 `"      没有匹配的策略"`，返回 None。

---

## 4. 各策略规格（按分派顺序）

通用说明：
- "存在 X" 指 `container.find_elements(By.CSS_SELECTOR, X)` 非空（**不要求可见**，除非特别注明）。
- `find_element` 找不到抛 `NoSuchElementException`；被 `try/except` 包住的按"失败分支"处理。
- 文本字段 `.text` 为 Selenium 可见文本（innerText 语义）。

### 4.1 RolePlayStrategy（2135-2142）
- 识别：容器存在 `.role-play-wrapper`。
- 产出：`Question(number=n, text=directions or '角色扮演录音', q_type=RECORD, element=container, directions=directions, record_items=[{'role_play': True, 'text': '角色扮演'}])`。无 inputs/options；`speaking_intent=None`（后续由 `needs_speech_script`/`is_self_submitting_record` 处理）。

### 4.2 ParagraphMatchingStrategy（4731-4805）
- 常量：`REPLY_SELECTOR = '.question-common-abs-textmatch .input-wrapper'`；`INPUT_SELECTOR = '.question-common-abs-textmatch .input-wrapper input.textbox'`。
- 识别：`INPUT_SELECTOR` 元素数 **>= 2**。
- 解析：
  - `inputs` = 全部 INPUT_SELECTOR 元素。
  - `statements` = JS 对每个 `.question-common-abs-textmatch .input-wrapper` 取其 `.component-htmlview` 文本，`\s+→" "` 后 strip；若条数少于 inputs，用 `''` 补齐。
  - `material = _paragraph_material()`：作用域 = 容器内 `.layout-material-container` 或容器本身；标题 = `.component-htmlview > p`；`<ol>` 的直接 `<li>` 子元素依次编号 `"A. "、`"B. "…`；若结果为空则用 `scope.innerText`；返回 `{text, letters}`；Python 侧 `text = re.sub(r'\n{3,}', '\n\n', text).strip()`。
  - `text = material.text`；若 `directions` 非空：`text = '【题目要求】' + directions + '\n' + text`。
  - Question：`q_type=PARAGRAPH_MATCH, inputs, banked_options=letters, banked_blanks=[{'index': i, 'statement': s} …只取 statements[:len(inputs)]], directions`。

### 4.3 VocabularyReadAloudStrategy（3673-3721）
- 识别：容器存在 `.vocabulary-wrapper`，或存在 `.vocContainer .vocWord`。
- 解析：`info = execute_script(VOCAB_CARD_JS, container)`（JS 见 §6 表；异常 → `{}`）。
  - `word = (info.word or '').strip()`；`raw = info.audio or ''`；`url = raw.split('#')[0].strip()`。
  - `record_items=[{'index': 0, 'url': url, 'name': word or (info.name or ''), 'duration': float(info.duration or 0), 'text': word, 'lines': [], 'element': None, 'needs_tts': not url, 'vocab': True, 'vocab_total': int(info.total or 0), 'vocab_index': int(info.index or 0)}]`。
  - `text = word or '词汇跟读'`；若 `definition = (info.definition or '').strip()` 非空 → `text += '\n' + definition[:200]`；若 `directions` 非空 → `text = directions.strip() + '\n' + text`。
  - Question：`q_type=RECORD, text=text[:1200], record_items, directions`。

### 4.4 OralAloudStrategy（3724-3759）
- 识别：容器存在 `.p-oral-aloud-button`。
- 解析：依次在 `('.p-oral-aloud-sentence .component-htmlview', '.p-oral-aloud-content .component-htmlview', '.p-oral-aloud-sentence')` 的节点中找**首个 `len(text.strip()) > 40` 者**，`text = re.sub(r'\s+', ' ', value)`；找不到 → **None**。
- Question：`q_type=ORAL_ALOUD, record_items=[{'url': '', 'name': '', 'text': text, 'duration': 0.0}], directions`。

### 4.5 VideoDubStrategy（3956-4034）
- 常量：`CONTAINER_SELECTOR = '.question-video-dub-pc'`；`ROW_SELECTOR = '.question-common-abs-reply > .item'`。
- 识别：存在 `ROW_SELECTOR` **且** 存在 `'.ucomp-recorder .button-record, .record-button-group'`。
- 解析：
  - 容器内无 ROW_SELECTOR → `container = container.find_element('.question-video-dub-pc')`（失败 → None）。
  - `rows` = ROW_SELECTOR 元素；`cues` = JS（§6 表 VideoDub 行）对每行从 React fiber（`__reactFiber$` 键，向上最多 12 层）取 `memoizedProps.point` 的 `{start,end}`（要求均有限、`start>=0 and end>start`），视频 URL 来自 `video.currentSrc || video.src` 且必须匹配 `/^https?:/i`，否则整表为空。
  - 对每行 `idx`：`text = row '.component-htmlview' text.strip()`；空则跳过；`item = {'index': idx, 'text': text, 'name': text, 'url': '', 'duration': 0.0, 'needs_tts': True, 'element': row, 'row_index': idx}`；若有 cue：`item['url']=cue.url; item['video_cue']={'start','end'}; item['needs_tts']=False`。
  - 无 item → None。
  - `title = f"视频配音（共{len(items)}句）"`；`text = f"【题目要求】{directions}\\n\\n{title}" if directions else title`（**注意**：源码为非原始 f-string 中的 `\\n\\n`，即文本中是字面量反斜杠+n 两个字符，不是换行；行为等价需保留）。
  - Question：`q_type=RECORD, record_items=items, directions`（无 `speaking_intent`）。

### 4.6 VideoStrategy（4534-4573）
- 识别：`videos` = `<video>` 标签，否则 `'.video-js, .video-box, .question-video-player, video'`；无 → False。存在 `'.popupBox .question-common-abs-choice, .questionReplyBox .question-common-abs-choice'` → False。存在任一 `'.question-common-abs-choice:not(.popupBox *), .question-common-abs-banked-cloze:not(.popupBox *), .question-inputbox:not(.popupBox *), .option-wrap:not(.popupBox *), .fe-scoop'` 或 `'input[type="text"]:not(.ant-input)'` → False。否则 True。
- Question：`text="视频观看页面", q_type=VIDEO, element=container`（**不传 directions**）。

### 4.7 AudioStrategy（4502-4531）
- 常量 `ANSWER_SELECTOR = 'video, textarea, input:not([type="hidden"]), .fe-scoop, .question-common-abs-choice, .option, .option-wrap, .ant-radio-wrapper, .ant-checkbox-wrapper, .oral-paragraph-container, .oral-study-sentence'`。
- 识别：存在 ANSWER_SELECTOR 任一 → False；`find_record_buttons(driver, container)` 非空 → False；否则 `bool(container.find_elements('audio[src]:not([src=""]), audio source[src]'))`。
- Question：`text="音频听读页面", q_type=AUDIO, directions`。
- 类方法 `is_audio_only_page(driver)`：可见 `.layoutBody-container` 为空 → False；页面存在 `'.sequence-view, .sortable-list-wrapper, .question-common-abs-fill, .question-common-abs-choice, .question-common-abs-dropdown'` → False；所有可见容器都 `can_parse` → True。

### 4.8 DiscussionBoardStrategy（2145-2184）
- 识别：存在任一 `('.discussion-course-page-sdk', '.ds-discussion-reply', '.discussion-cloud-recordList-title')` **且** 不存在任一 `('.question-material-banked-cloze-reply', '.question-common-abs-banked-cloze', '.banked-options', '.fe-scoop[data-scoop-index]')`。
- Question：`text="讨论板页面（无需作答）", q_type=DISCUSSION_BOARD`。

### 4.9 RecordStrategy（3762-3953）
- 识别（任一）：容器存在 `RECORD_BUTTON_SELECTOR`（`.record-icon.button-record`）；或 `find_record_buttons(driver, container)` 非空；或存在 `'.p-oral-personal-state-flow-wrapper .button-start'`。
- 解析：
  1. `buttons = find_record_buttons(driver, container)`。
  2. `personal_state` = 容器内 `.p-oral-personal-state`；若为空且容器 class 含 `p-oral-personal-state` → `[container]`。`timed_start = bool(personal_state and 存在 '.p-oral-personal-state-flow-wrapper .button-start')`。
  3. **分支 A（定时开始、无录音按钮）** `not buttons and timed_start`：`prompt` = 依次在 `('.oral-personal-state-sentence-container .component-htmlview', '.oral-personal-state-oral-container .component-htmlview', '.oral-personal-state-sentence-container', '.oral-personal-state-oral-container')` 中首个非空 `text.strip()`；无 → None。`directions = directions or _page_directions(driver)`（JS：`'.layout-direction-container, .direction-content'` 文本以换行连接）。`limit = recording_limit_for_element(driver, container, directions)`。`item = {'index': 0, 'url': '', 'name': '', 'duration': 0.0, 'lines': [], 'element': None, 'text': '', 'prompt': prompt, 'timed_start': True}`。Question：`text=prompt[:1200], q_type=RECORD, record_items=[item], speaking_intent='answer', recording_limit_seconds=limit, directions`。
  4. **无按钮且非 timed_start → None。**
  5. **分支 B（有录音按钮）**：`metas = execute_script(RECORD_ITEMS_JS, container, buttons)`（§6 表；异常 → `[]`）。对 `idx, button`：
     - `meta = {'index': idx, 'url': '', 'name': '', 'duration': 0.0, 'lines': [], 'element': button}`。
     - 若 `idx < len(metas)`：`raw = info.raw or info.src`；`meta['url'] = raw.split('#')[0].strip()`；`re.search(r'name=([^&]*)', raw)` 命中 → `name = unquote(group1).strip()`；`re.search(r'duration=([0-9.]+)', raw)` 命中 → `duration = float(group1)`；`lines` = meta.lines 去空白后的字符串列表；`text`、`prompt` = 对应字段 strip；`row_index` = `int(info.rowIndex)`（失败 → -1；仅 >=0 时写入 `meta['row_index']`）；`name` 仍为空 → `(info.name or '').strip()`。
     - `name` 仍为空 → `(button.get_attribute('title') or '').strip()`。
     - `meta['needs_tts'] = not meta['url']`。
  6. 无 item → None。`text = _question_text(container, items, directions)`（见下）。
  7. `personal_prompt` = 存在 `'.oral-personal-state-sentence-container, .oral-personal-state-oral-container'`；`intent = 'answer' if personal_prompt else infer_speaking_intent(directions)`；若仍为 None：任一 item 有 `vocab` 或 `role_play` → `'read'`；否则任一 item 有 `url` 或 `text`（非空白）→ `'read'`；否则 `'unknown'`。
  8. Question：`q_type=RECORD, text, record_items=items, speaking_intent=intent, recording_limit_seconds=recording_limit_for_element(driver, container, directions), directions`。
- `_question_text(container, items, directions)`（3908-3953）：
  - `prompt_selectors = ('.oral-personal-state-sentence-container', '.component-htmlview', '.sentence-html-container', '.question-title', '.topic-title', '.layoutBody-title', '.direction-content')`。
  - 作用域 = `[container]` + 祖先 `"ancestor::div[contains(@class,'oral-personal-state-wrapper')][1]"`、`"ancestor::div[contains(@class,'question-abs-question')][1]"`（存在者）。对每个作用域依次：对每个选择器的每个节点，`value = text.strip()` 非空且未出现 → 加入 candidates；**该作用域得到任何候选即停止**。
  - 无候选 → `candidates=[container.text.strip()]`（若非空）。`directions` 非空 → `candidates.insert(0, directions.strip())`。
  - `joined = "\n".join(非空 candidates)`；非空 → `joined[:1200]`；否则 `items[0]['name']`（若有）；否则 `"录音题（跟读/自由作答）"`。

### 4.10 ChecklistStrategy（5135-5178）
- 识别：`'got it' in container.text.lower()` 且存在 `'table, .ant-table-tbody'` 且存在 `'.anticon-border, [aria-label="border"]'`。
- 解析：遍历 `tr.ant-table-row`（class 含 `category-name` 者跳过）；`text = row '.content-text' text.strip()`，`icon = row 'td:nth-child(2) .anticon'`，二者缺一则跳过；`rows.append({'word': text, 'element': icon})`。`rows` 为空 → **None**。
- Question：`text=f"自我评估清单（共{len(rows)}项，全部标记 Got it）", q_type=SELF_CHECK, banked_blanks=rows, directions`。

### 4.11 SelfCheckStrategy（2187-2222）
- 识别（三者同时）：① 存在 `'.ticket-view table, .ant-table-tbody'`；② `'got it' in container.text.lower()`；③ `direction_text`（driver 首个 `'.layout-direction-container, .abs-direction'` 的 `text.lower()`，异常 `""`）含任一 `('check in the box', "you've learned", 'you have learned', 'self-assessment', 'checklist')`。
- 解析：遍历 `tbody tr.ant-table-row:not(.category-name)`；`word = '.content-text' text.strip()`，`got_it_icon = 'td:nth-child(2) .anticon'`；两者都有 → `{'word': word, 'element': got_it_icon}`。**rows 为空仍返回 Question**。
- Question：`text=f"Self-check 词汇勾选（共{len(rows)}项）", q_type=SELF_CHECK, banked_blanks=rows, directions`。

### 4.12 SortingStrategy（2225-2274）
- 识别：存在 `'.sequence-view, .sortable-list-wrapper'`。
- 解析：`option_elements = '.sequence-reply-view-item-text'`；对 `idx, elem`（idx 计所有元素，含被跳过的）：`full_text = text.strip()`，空则跳过。`spans = elem 的 <span> 子孙`：若有，`letter = spans[0].text.strip().replace('.','').replace(')','').upper()`，`len(spans)>1` 时 `text = spans[1].text.strip()`。`letter` 为空 → `re.match(r'^([A-Z])[\s.、)]*(.+)$', full_text, re.DOTALL)` 命中则 `letter=group1.upper(), text=group2.strip()`；否则 `letter = chr(65 + idx)`。`options.append(Option(letter, text, element=elem))`。**`len(options) < 2 → None**。
- `question_text = "排序题：请根据材料出现顺序重新排列选项"`；`directions` 非空 → `f"{directions}\n{question_text}"`。
- Question：`q_type=SORTING, options, directions`。

### 4.13 VocabularyFlashcardStrategy（4576-4602）
- 识别：依次检查 `('.vocContainer', '.vocabulary-flashcard', '.flashcard-container', '.vocActions', '.vocabulary-actions')`；**首个存在**的指标下，若**不存在** `'.option-wrap, .question-common-abs-choice'` → True，否则继续看下一个指标（注意：不是 any-of 全部）。
- Question：`text="单词闪卡", q_type=VOCABULARY_FLASHCARD, directions`。

### 4.14 VocabularyTestStrategy（2351-2415）
- 识别：
  1. `_is_multiple_choice(container)` → False。
  2. `options = _extract_options(container, driver)`；`len < 2 → False`。
  3. `title_elem = safe_find_element(driver, Selectors.QUESTION_TITLE, container)`；None → False。
  4. `text = re.sub(r"^\d+[.、)\]]\s*", "", title.text.strip())`；`is_eng_word = re.match(r"^[a-zA-Z\-]+$", text) and 1 < len(text) <= 20`；`has_chinese = re.search(r"[\u4e00-\u9fff]", text)`。
  5. 选项文本：`has_eng_opts = any(re.search(r"[a-zA-Z]{3,}", t))`；`has_chi_opts = any(re.search(r"[\u4e00-\u9fff]", t))`。
  6. 返回 `(is_eng_word and has_chi_opts) or (has_chinese and has_eng_opts)`。
- 解析：`text = title.text.strip()`（**此处不去题号前缀**）；`options = _extract_options(...)`；Question：`q_type=VOCABULARY_TEST, text, options, directions`。
- `_extract_options(container, driver) -> List[Option]`（2391-2415，也被 StandardChoiceStrategy 复用）：
  - `option_elements = safe_find_elements(driver, Selectors.CHOICE_OPTIONS, container)`。
  - 每个选项：`letter` = `safe_find_element(driver, OPTION_CAPTION, opt_elem)` 文本 strip 后去掉 `.`、`)`、`、`；`text` = `safe_find_element(driver, OPTION_CONTENT, opt_elem)` 文本 strip，若无则 `re.sub(rf"^{re.escape(letter)}[.)、\s]*", "", opt_elem.text.strip())`；`is_selected = _is_selected_css_classes(class)`（§2.4）；`letter or text` 为真才加入。

### 4.15 DropdownSelectStrategy（4605-4728）
- 识别：存在 `DROPDOWN_TRIGGER_SELECTOR` 任一元素，或 `has_visible_dropdown(driver, container)`。
- 解析：
  - `select_elements = '.scoop-select-wrapper'`；为空则 `find_dropdown_triggers(driver, container)`。
  - 对第 `i` 个触发器：`context` = 作用域 `./ancestor::li[1] | ./ancestor::p[1]` 的克隆，把与触发器 `textContent.trim()` 相同的首个文本节点替换为 `' ____ '`，再 `re.sub(r'\s+', ' ', raw).strip()`；异常则 `./ancestor::p[1]` 的 `text.strip()`，再失败 `""`。
  - `options`：优先 `div[style*="visibility: hidden"]` 内全部 `<i>` 文本去重；失败则 `<select>` 的 `<option>` 文本，排除 `''` 与 `'点击选择'`；再失败 `[]`。
  - `blanks.append({'index': i, 'context': context, 'element': elem, 'options': options})`。
  - `text = QUESTION_TITLE 文本 or "下拉选择填空"`；`directions` 非空 → `text = directions + text`（**直接拼接，无分隔符**）。`material = _cloze_material(driver, container)`（克隆容器，把文本节点等于 `'点击选择'` 者替换为 `' ____ '`，`\s+→" "`）；非空 → `text += "\n【全文】" + material[:6000]`。
  - `banked_options = list(dict.fromkeys(所有 blanks 的 options 扁平化))`（去重保序）；为空且 `blanks` 非空 → `_peek_dropdown_options(driver, blanks[0]['element'])`（ActionChains 点击触发器，`sleep(0.5)`，收集可见 `'.ant-select-item-option, .ant-dropdown-menu-item, [role="option"], li[class*="option"]'` 文本，排除空/`'点击选择'`/重复，再 `Keys.ESCAPE`；异常 `[]`）。
  - Question：`q_type=DROPDOWN_SELECT, text, banked_blanks=blanks, banked_options, blank_count=len(blanks)`（**无 directions 字段**、无 inputs）。

### 4.16 BankedClozeStrategy（2418-2511）
- 识别：`has_options` = 存在 `'.option-wrapper .option, .option-wrapper .option-placeholder'` 或存在 `'.banked-options .option'`；`has_blanks` = 存在 `'.fe-scoop, .comp-abs-input input'`；两者同时。
- 解析：
  - `banked_options` 依次尝试：`.option-wrapper .option-placeholder` → `.option-wrapper .option` → `'.banked-options .option, [data-rbd-draggable-id^="options-"]'`；首个产生非空列表者生效；文本 strip、去重、保序。
  - `scoops = '.fe-scoop'`；对 `i, scoop`：`context` = 对 `./ancestor::p` 克隆并把其中 `input, textarea` 替换为文本 `' ____ '` 后的 `textContent.trim()`，再 `re.sub(r'\s+', ' ', context).strip()`；失败 → `scoop.text.strip()`，再失败 `""`。`input_box = scoop 内 <input>`（可 None，若找到则同时加入 `inputs`）。`banked_blanks.append({'index': i, 'context': context, 'input': input_box, 'element': scoop})`。
  - `material = FillInStrategy._page_material(container, limit=6000)`（§4.22）。
  - `text = f"选词填空（{len(banked_blanks)}个空）"`；`material` 非空 → `+= f"\n【全文】{material}"`；`banked_options` 非空 → `+= f"\n可选选项: {', '.join(banked_options)}"`。
  - Question：`q_type=BANKED_CLOZE, inputs, banked_options, banked_blanks, directions`。

### 4.17 MatchingStrategy（4808-5132）
- `MATCH_DIRECTION`【逐字】（`re.I`）：
  ```python
    MATCH_DIRECTION = re.compile(
        r'match\s+the\s+(?:people|persons?|speakers?|statements?|answers?)'
        r'|fill(?:ing)?\s+(?:in\s+)?the\s+blanks?\s+with\s+(?:the\s+)?(?:letters?\s+)?'
        r'(?:[A-Z]\s*[-–—~]\s*[A-Z])'
        r'|choose\s+the\s+correct\s+letter',
        re.I)
  ```
- 识别：`len('.fe-scoop input') >= 2` **且** `MATCH_DIRECTION.search(_page_direction(driver))`；`_page_direction` 依次取 `('.layout-direction-container .component-htmlview', '.layout-direction-container', '.abs-direction .content', '.abs-direction')` 首个非空 `text.strip()`。
- 解析：
  - `inputs = _sort_inputs('.fe-scoop input')`：按祖先 `./ancestor::span[contains(@class, "fe-scoop")][1]` 的 `int(data-scoop-index or 0)` 稳定升序（失败键 0）。
  - `segments = _container_segments(driver, container)`（JS：把容器文本按 `.fe-scoop` 切成 `[{text, idx}]`，`<input>` 元素跳过）。
  - `numbered` = 对每个 segment 文本（`\s+→" "` strip）若 `re.match(r'^\d{1,2}\s*[.、)]', text)` → `_clean_statement(text)`。
  - 对 `index, inp`：`hint = GenericReplyStrategy._hint_before(inp)`（§2.10 规则）；`statement = numbered[index] if len(numbered)==len(inputs) else _clean_statement(re.sub(r'\s+',' ', _text_before_blank(...)))`；为空 → `_clean_statement(re.sub(r'\s+',' ', _statement_for(inp)))`。`statements.append({'index', 'statement', 'hint', 'input'})`。
  - `letters = _option_letters(container)`：`td, .caption` 中 `re.fullmatch(r'[A-H]', text)` 去重排序；否则容器全文 `re.findall(r'\b([A-H])\b')` 去重排序且 >= 2；为空 → `[chr(65+i) for i in range(min(8, max(2, len(inputs))))]`。
  - `_clean_statement(s)`：strip；`re.sub(r'^(?:[A-H]\s*){2,}', '', s).strip()`；`re.split(r'(?=(?<!\d)\d{1,2}\s*[.、)]\s)', s)` 取非空 strip 后的**最后一段**；返回末尾 200 字符。
  - `text` 行：【逐字】`"【匹配题】把陈述与人物字母对应起来，每个空只填一个字母。"`；`directions` 非空 → `f"题目要求：{directions}"`；`f"可选字母：{' / '.join(letters)}"`；`"陈述："`；每条 `f"  {index + 1}. {statement}"`（两空格缩进）；`"\n"` 连接。
  - Question：`q_type=MATCHING, inputs, banked_blanks=statements, banked_options=letters, options=[Option(letter, "", None) for letter in letters], directions`。
- 其他静态方法（供 FillIn/GenericReply 复用）：`_text_before_blank(driver, container, inp, segments)`：取 inp 的 scoop index，返回 `idx==index` 的 segment `text.strip()`；`_leading_text(inp)`（JS，返回 `{leading, hint, trailing}`：leading = scoop 之前的兄弟文本（最多 12 个兄弟，遇含 `.fe-scoop` 或块级标签 P/DIV/TD/LI/TR/TABLE/SECTION 停止）；hint = leading 末尾的 `([A-Za-z]{1,4})`（原文末尾非空白时）并从 leading 中剔除；trailing = scoop 之后文本前 90 字符（最多 8 个兄弟））；`_statement_for(inp)`：依次 `('./ancestor::td[1]', './ancestor::p[1]', './ancestor::li[1]', './ancestor::div[1]')` 首个非空 `_node_text_without_input`（克隆去 `input, .fe-scoop`，`\s+→" "`；失败退回 `node.text`）。

### 4.18 ListeningFillInStrategy（4270-4378）
- 识别：`has_blanks = 存在 '.fe-scoop input'`；`has_option_pool = 存在 '.option-wrapper, .banked-options'`；`not has_blanks or has_option_pool → False`。然后 `direction = driver.find_element('.layout-direction-container, .abs-direction')` 的 `text.lower()`（异常 → False）；`has_media_hint = any(['listen','audio','hear','talk','conversation','watch','video','clip','view'])`；`has_fill_hint = any(['fill in','complete','blank','blanks'])`；返回两者同时。
- 解析：`inputs = '.fe-scoop input'`；`media_label = "视频填空题"` 若 `directions.lower()` 含任一 `['watch','video','clip','view']`，否则 `"听力填空题"`；`full_text = f"{media_label}（共{len(inputs)}个空）"`；`directions` 非空 → `f"【题目要求】{directions}\n\n{full_text}"`。对第 `i` 个 input：`scoop = ./ancestor::span[@class="fe-scoop"]`；`sentence = _extract_blank_sentence(scoop)`（首个非空 `text.strip()`：`./ancestor::td[1]` → `./ancestor::p[1]` → `./ancestor::div[1]`）；`(left, right) = _split_blank_context(sentence, i+1)`；`label = _extract_row_label(scoop, sentence)`（`./ancestor::tr[1]/*[self::td or self::th]`，<2 格 → `""`；`label = cells[0].text.strip()`，等于 sentence 则 `""`）。`banked_blanks.append({'index': i, 'sentence', 'label', 'left_context', 'right_context', 'input'})`。
- `_split_blank_context(sentence, n)`：`sentence` 空 → `("","")`。按顺序尝试 4 个模式（`re.search`）：`f'{n}\s*[）).、:：]'`、`f'{n}\s*[_—-]+'`、`f'{n}\s*[）).、:：]?\s*空\s*{n}?\s*[:：]?'`、`f'空\s*{n}\s*[:：]?'`；首个命中 → `(sentence[:start].strip(), sentence[end:].strip())`；否则 `re.search(f'(?<!\d){n}(?!\d)')` 命中 → 同上；否则 `(sentence, "")`。
- Question：`q_type=LISTENING_FILL_IN, inputs, banked_blanks, directions`。

### 4.19 StandardChoiceStrategy（2514-2593）
- 常量：`CHOICE_BLOCK_SELECTOR = '.question-common-abs-choice, .question-common-abs-banked-cloze'`。
- 识别：`cls = container class`。若 `tag_name == 'div'` 且 `cls` 含 `question-common-abs-choice` 或 `question-common-abs-banked-cloze` → `options = '.option-wrap .option, .option.isNotReview'`；否则 `choices = CHOICE_BLOCK_SELECTOR`：若存在且 **> 1 个 → False**；恰 1 个 → `options = choices[0] 内 '.option-wrap .option, .option.isNotReview'`；不存在 → `options = container 内同选择器`。返回 `len(options) >= 2`。
- 解析：`choice_container` = 容器本身（class 命中）或 `choices[0]` 或容器；`title = choice_container '.ques-title'`（NoSuchElement → `safe_find_element(QUESTION_TITLE)`）；`text = title.text.strip()`；`options = VocabularyTestStrategy()._extract_options(choice_container, driver)`。题型判定：`is_video = _is_video_choice_page`（directions 小写含任一 `['watch','video','clip']` 且含任一 `['choose','answer','decide','true or false','statements']`）；`is_listening = _is_listening_choice_page`（含任一 `['listen','audio','hear','conversation','passage','news']` 且含任一 `['choose','answer','best answer']`）；`is_multi = _is_multiple_choice(container, directions)`（§2.3）。directions 为空时两个 *_choice_page 都改用 driver 首个 `'.layout-direction-container, .abs-direction'` 文本。
  - `is_video and not is_multi → VIDEO_CHOICE`；`elif is_listening and not is_multi → LISTENING_CHOICE`；`else MULTIPLE_CHOICE if is_multi else SINGLE_CHOICE`。
- Question：`text, options, directions`。

### 4.20 MyVoiceTextStrategy（2596-2694）
- `TEXTAREA_SELECTORS = ['.question-multi-file-upload textarea.ant-input', '.question-multi-file-upload textarea', 'textarea[placeholder*="输入文字作答"]']`。
- 识别：`textarea = _find_textarea(container)`（按选择器顺序首个 `is_displayed()` 者）；无 → False。存在 `'.question-multi-file-upload, .unipus-upload'`，否则 False。`page_text = _collect_page_text(container, driver).lower()`（容器文本 + 换行 + body 文本，相同则不重复）；含任一 `['record', 'upload', 'introduction', 'my voice', '输入文字作答']` → True。
- 解析：`material_text = _extract_material_text`（容器内然后 driver，依次 `('.layout-material-container', '.question-common-abs-material', '.text-material-wrapper')` 首个非空）。`full_text = (f"【题目要求】{directions}\n\n" if directions) + (f"【任务材料】\n{material_text}\n\n" if material) + "请根据以上要求，直接写一段可粘贴到输入框的英文介绍，控制在500字符以内。"`。
- Question：`q_type=MY_VOICE_TEXT, inputs=[textarea], directions`。

### 4.21 TextInputStrategy（4037-4267）
- 常量：`WRITING_KEYWORDS = ['topic', 'topic sentence', 'outline', 'things to do', 'concluding sentence', 'more topics']`；`READING_MIN_LENGTH = 400`（本范围内未使用）。
- 识别 `can_parse`：
  1. `textareas = 'textarea.question-textarea-content, textarea.question-inputbox-input, textarea.scoopFill_textarea'`；无 → False。
  2. `is_single_reply = 'question-common-abs-reply' in container class`。若是：存在 `.question-inputbox` → True；存在 `'.question-common-abs-scoop, .fe-scoop'` → True；否则 False。
  3. 若存在 `.layout-material-container`：`material_text` = 其 `text.lower()`；若含任一 WRITING_KEYWORDS 且存在 `'.fe-scoop, .question-common-abs-scoop'` → True；若含任一 `['model','example','示例','例句']` → True。
  4. `direction_text` = driver `'.layout-direction-container .component-htmlview'` 文本小写，失败则 `safe_find_element(driver, ['.layout-direction-container .content', '.abs-direction .content'], container)` 文本小写。若非空：含任一 `['write','essay','composition','paragraph']` 且**不存在** `'.option-wrapper, .banked-options, .option-wrap'` 且存在 scoop → True；含任一 `['answer','question','according to']` 且存在 `.question-inputbox` 且不存在 scoop → True。
  5. `len(textareas) >= 2` 且存在 `.question-inputbox` 且不存在 scoop → True。
  6. `len(textareas) == 1`：`rows_num = int(rows 属性)`（None/非法 → 0）；`rows_num >= 5` 且存在 scoop → True。
  7. False。
- 解析 `parse`：
  - `effective_directions = directions`，为空则 driver `".layout-direction-container .component-htmlview"` 文本 strip。
  - `has_inputbox` = 存在 `.question-inputbox`；`has_scoop` = 存在 `'.fe-scoop, .question-common-abs-scoop'`。
  - `is_writing`：单回复容器：有 inputbox 无 scoop → False；有 scoop 无 inputbox → True；否则 → `_check_is_writing_by_material`。非单回复 → `_check_is_writing_by_material`（材料文本小写含任一 WRITING_KEYWORDS）。
  - `material_text = _extract_material_text`（容器 `.layout-material-container`，失败则 driver）。
  - 写作模式 items：对 `i, scoop` in `'.fe-scoop'`（`i 从 1 起）：`number = scoop '.question-number' text.strip()`；`textarea = scoop 'textarea.question-textarea-content'`；`placeholder = textarea placeholder or "写作"`；`{'index': i, 'words': f"题{number}: {placeholder}", 'input': textarea, 'question_text': placeholder}`（任一步失败跳过该 scoop）。
  - 非写作 items：`input_boxes = '.question-inputbox'`；对 `i, box` in `enumerate(input_boxes, question_number)`：`question_text = re.sub(rf'^\d+[\s.、)]+', '', box '.question-inputbox-header' text.strip())`；`textarea = box 'textarea'`；`{'index': i, 'words': question_text, 'input': textarea, 'question_text': question_text}`。
  - `items` 空 → None。
  - `full_text` = (`f"【题目要求】{effective_directions}\n\n"` if 非空) + (材料：写作 → `f"【写作提纲/材料】\n{material_text[:500]}\n\n"`，否则 `f"【阅读材料】\n{material_text[:6000]}\n\n"`) + `"【问题列表】\n"` + 每个 item 一行（写作：`f"{index}. {words}"`；否则 `f"{index}. {question_text}"`）。
  - 若 `is_single_reply and not is_writing and len(items) == 1` → `Question(number=item.index, text=full_text, q_type=TEXT, inputs=[item.input], banked_blanks=[item], directions=effective_directions)`；否则 `Question(number=question_number, inputs=[全部 item.input], banked_blanks=items, …)`。任何异常 → None。

### 4.22 FillInStrategy（4380-4499）
- `FILL_INPUTS = ['input.fill-blank--bc-input-DelG1', '.fe-scoop input:not([type="hidden"])', '.comp-abs-input input', '.blankinput', 'input[type="text"]']`。
- 识别：
  1. `scoops = '.fe-scoop input:not([type="hidden"])'`；`has_options = '.option-wrapper .option, .banked-options'`；`scoops and not has_options → True`。
  2. 存在 `.layout-material-container` → False；存在 `textarea.question-textarea-content` → False。
  3. `inputs = safe_find_elements(driver, FILL_INPUTS, container)`；`>= 2 → True`。
  4. `== 1`：`placeholder` 含 `word`（小写比较）或 `不少于` → False；否则 True。0 个 → False。
- 解析：`text = QUESTION_TITLE 文本 strip 后 re.sub(r"^\d+[.、)\]]\s*", "", …)`；`inputs` = 有 scoops 则 `MatchingStrategy._sort_inputs(scoops)`，否则 `safe_find_elements(FILL_INPUTS)`；用 `_is_element_visible`（§2.5）过滤；为空 → None。
  - `segments = _container_segments`；`given_initials = re.search(r'\b(?:first|initial)\s+letters?\b', directions, re.I)`。
  - 每个空：`context = _text_before_blank(...)` → `re.sub(r'\s+',' ',…)` strip；空 → `_statement_for(inp)`；取末尾 180 字符。`hint = _hint_before(inp)`；若 `given_initials`：`prefix = re.search(r'\b([A-Za-z]{1,4})$', context)` → `hint = prefix.group(1) if prefix else ''`。`{'index', 'context', 'right_context': (_leading_text(inp)['trailing'] or '').strip(), 'hint', 'input'}`。
  - `header = f"填空题（共{len(inputs)}个空）"`；`material = _page_material(container, inputs=inputs)`（JS：克隆 container.parent，把每个给定 input 所在 `.fe-scoop` 替换为文本 `'【空{i+1}】'`，移除其余 input/textarea/.fe-scoop，折叠空白；limit 6000）；非空 → `+= f"\n【题面/词库】{material}"`；有 scoops → `+= "\n按题面【空N】的编号逐空作答，每个输入框单独给出答案，不要把多个空合并为一个短语答案。"`；`directions` 非空 → `header = f"【题目要求】{directions}\n{header}"`。
  - Question：`q_type=FILL_IN, inputs, banked_blanks=blanks, directions`。

### 4.23 GenericReplyStrategy（5181-5283）— 兜底
- 识别：存在可见 `<textarea>`（`_textareas`）或存在 `.fe-scoop input`（排序后）。
- 解析：
  - 有 textarea：`material = _material_text(container, textareas[0])`（依次 `('.question-inputbox-header', '.layout-material-container', '.question-common-abs-material', '.text-material-wrapper')` 首个 `len(text) > 20`；否则容器文本前 2000 字符按行过滤：去空行、去 `re.fullmatch(r'[\d:：/\s]+', item)` 行、去含 `['倍速','Words & tips','Words &amp; tips','播放','暂停']` 任一的行，空格连接；`len > 20` 才返回）。`lines`：`directions` 非空 → `f"【题目要求】{directions}"`；`material` 非空 → `f"【原文/材料】{material}"`；`re.search(r'translat|翻译', directions, re.I)` → `"请把上面的原文完整翻译成中文，只输出译文。"`；否则 `re.search(r'summari|总结|概括|main idea|general idea', directions, re.I)` → `"请根据视频/音频内容用英文写 3-4 句总结，直接输出正文。"`。Question：`text="\n\n".join(lines) or "请完成本页作答", q_type=TEXT, inputs=textareas, directions`。
  - 否则 scoop inputs：`blanks = [{'index', 'context': _statement_for(inp), 'hint': _hint_before(inp), 'input'}]`；Question：`text=f"填空题（共{n}个空）", q_type=FILL_IN, inputs, banked_blanks, directions`。

---

## 5. TTSEngine（UnipusAI_Helper.py:3431-3670）

常量【逐字】：`EDGE_VOICE = "en-US-AriaNeural"`、`EDGE_FAILURE_LIMIT = 2`、`CACHE_LIMIT = 16`、`WORDS_PER_SECOND = 2.4`、`SAPI_RATE = 0`。

`__init__(engine: str = "auto", voice: str = "", proxy: str = "", rate: str = "+0%")`：`engine = (engine or "auto").strip().lower()`；`voice` strip；`proxy = (proxy or os.environ.get("UNIPUS_TTS_PROXY", "") or "").strip()`；`rate = rate or "+0%"`；`last_error = ""`；`_edge_failures = 0`；`_cache: Dict[str, (fmt, bytes)] = {}`。
`enabled`：`engine not in ("off", "none", "disable", "disabled")`。

`synthesize(text, max_seconds: float = 110.0) -> (fmt: str, bytes)`：
1. 未启用 → `last_error = "TTS 已在配置里关闭"`，返回 `("", b"")`。
2. `spoken = prepare_text(text, max_seconds)`；空 → `last_error = "没有可朗读的英文文本"`，返回空。
3. 缓存键 = `md5(f"{spoken}|{self.voice}|{self.rate}|{float(max_seconds)}")` hexdigest；命中 → 打印 `f"    TTS 复用缓存（{len(spoken.split())} 词）"` 并返回。
4. 按 `_engine_order()` 顺序尝试 `_run_engine(name, spoken, max_seconds)`；首个返回非空 data 者：若 `len(_cache) >= CACHE_LIMIT` 则先 `_cache.clear()`，存入，打印 `f"    TTS({name}) 合成 {词数} 词 / {len(data)} 字节"`，返回 `(fmt, data)`；失败则收集 `f"{name}: {last_error}"`。全部失败 → `last_error = "; ".join(非空 errors)`，返回 `("", b"")`。

`_engine_order()`：`os.environ.get('UNIPUS_ANDROID') == '1'` → `('android',)`；`engine in ("sapi","system","windows")` → `("sapi",)`；`engine == "edge"` → `("edge",)`；否则 `("edge", "sapi")`。
`_run_engine`：`android` → `unipus_helper.android_audio.synthesize(text, voice, rate, max_seconds)`（Android 专用，Rust 桌面版可视为不可用分支）；`edge` → `_synth_edge`；其他 → `_synth_sapi`。异常 → `last_error = f"{name} 合成异常: {str(exc)[:120]}"`，返回空。

`prepare_text(text, max_seconds=110.0) -> str`【逐字】：
```python
        raw = (text or '').replace('\r', '\n')
        raw = re.sub(r'^[ \t]*```[a-zA-Z]*[ \t]*$', '', raw, flags=re.M)
        raw = re.sub(r'```', ' ', raw)
        raw = re.sub(r'[*_`#>]+', ' ', raw)

        kept = []
        for line in raw.split('\n'):
            line = line.strip()
            if not line:
                continue
            if not re.search(r'[A-Za-z]{2}', line):
                continue
            line = re.sub(r'^[\s\-–—•\d]+[.、)）:：]\s*', '', line)
            kept.append(line)
        spoken = ' '.join(kept)
        spoken = re.sub(r'[（(][^）)]*[\u4e00-\u9fa5][^）)]*[）)]', ' ', spoken)
        spoken = re.sub(r'\s+', ' ', spoken).strip()
        if not spoken:
            return ""
        return self._trim_to_seconds(spoken, max_seconds)
```
（上面三处 ``` 处源码为三个连续反引号，即 Markdown 代码围栏字符；正则字符类 [*_`#>]+ 的中间为单个反引号。）

`_trim_to_seconds(text, max_seconds)`：`budget = int(max(15.0, float(max_seconds or 0)) * WORDS_PER_SECOND)`（即最少 36 词）；`words = text.split()`；`len(words) <= budget` → 原文；否则 `clipped = ' '.join(words[:budget])`，`end = max(rfind('. '), rfind('! '), rfind('? '))`，若 `end >= len(clipped) * 0.6` → `clipped = clipped[:end + 1]`；返回 `clipped.strip()`。

`_synth_edge(text)`：
- `_edge_failures >= EDGE_FAILURE_LIMIT(2)` → `last_error = "edge-tts 连续失败，本轮改用离线引擎"`，空。
- `import edge_tts` 失败 → `_edge_failures = 2`，`last_error = "未安装 edge-tts（pip install edge-tts 后自动启用）"`，空。
- `voice = self.voice or EDGE_VOICE`；临时文件 `tempdir/unipus_tts_{ms时间戳}_{100..999随机}.mp3`；`kwargs = {"rate": self.rate}`，有 proxy 则加 `"proxy"`；调用 `edge_tts.Communicate(text, voice, **kwargs).save(path)`（`TypeError` → 不带 kwargs 重试一次）；读文件；空 → `RuntimeError("edge-tts 返回空音频")`；成功 → `_edge_failures = 0`，返回 `("mp3", data)`；异常 → `_edge_failures += 1`，`last_error = f"edge-tts 合成失败: {str(exc)[:120]}"`；finally 删除临时文件。
- Rust 对应：调用 Microsoft Edge 在线 TTS（需自行实现 WebSocket 协议或作为可选依赖）；失败计数语义必须保留（连续 2 次失败后本次运行不再尝试 edge）。

`_synth_sapi(text)`：找 `powershell` 或 `pwsh`（`shutil.which`），无 → `last_error = "未找到 powershell，无法使用 Windows 语音合成"`。写 `tempdir/unipus_tts_{stamp}.txt`（UTF-8）；`wav = tempdir/unipus_tts_{stamp}.wav`；`script = SAPI_TTS_SCRIPT.replace('__RATE__', str(int(SAPI_RATE)))`；环境变量 `UNIPUS_TTS_TEXT/UNIPUS_TTS_OUT/UNIPUS_TTS_VOICE`；`subprocess.run([powershell, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script], capture_output=True, timeout=180, creationflags=0x08000000 on nt)`；返回码非 0 → `last_error = f"SAPI 失败: {stderr或stdout解码后.strip()[:160]}"`（解码顺序 utf-8 → mbcs → gbk → utf-8 ignore）；wav 为空 → `"SAPI 返回空音频"`；成功返回 `("wav", data)`；异常 → `f"SAPI 异常: {str(exc)[:120]}"`；finally 删除两个临时文件。

`SAPI_TTS_SCRIPT`（UnipusAI_Helper.py:3643-3670）【逐字】：
```powershell
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try { $synth.Rate = __RATE__ } catch { }
$installed = @($synth.GetInstalledVoices())

$candidates = New-Object System.Collections.ArrayList
if ($env:UNIPUS_TTS_VOICE) { [void]$candidates.Add($env:UNIPUS_TTS_VOICE) }
foreach ($item in $installed) {
  if ($item.Enabled -and $item.VoiceInfo.Culture.Name -like 'en*') {
    [void]$candidates.Add($item.VoiceInfo.Name)
  }
}
foreach ($item in $installed) {
  if ($item.Enabled) { [void]$candidates.Add($item.VoiceInfo.Name) }
}

foreach ($name in $candidates) {
  if (-not $name) { continue }
  try { $synth.SelectVoice($name); break } catch { }
}

$text = [System.IO.File]::ReadAllText($env:UNIPUS_TTS_TEXT, [System.Text.Encoding]::UTF8)
$synth.SetOutputToWaveFile($env:UNIPUS_TTS_OUT)
$synth.Speak($text)
$synth.Dispose()
```

---

## 6. 注入浏览器的 JS 常量清单（必须逐字内嵌，此处给出位置与返回结构）

| 常量 | 行号 | 用途 / 返回 |
|---|---|---|
| `VOCAB_CARD_JS` | 2699-2748 | 以容器（或 document）为根找 `.vocabulary-wrapper` → 当前 slide（`.swiper-slide-active` 或 `.swiper-vocabulary-slide`）。返回 `{word: '.vocWord .component-htmlview' 文本, definition: '.explanations' 文本, audio: audio 的 src 或 title, duration: 由 `/duration=([0-9.]+)/` 解析的 float, name: 由 `/name=([^&]*)` decodeURIComponent, index/total: '.progressBar .ratio span' 第 1/2 个 span 的整数, slideCount, hasButton, recording: 按钮 svg 有 `rect[fill="currentColor"]`, recordings: '.practice-recorder audio' 的 src 列表}`；无 wrapper/slide → `{}`。 |
| `VOCAB_NEXT_JS` | 2750-2780 | 翻到下一张词汇卡（或 reset 回第一张）：优先 `swiper` 实例 `slideNext(0)/slideTo(0,0)`，其次点击 `'.swiper-button-next, .action.next, [class*="vocNext"], [class*="next-btn"], [class*="nextBtn"]'`，最后 `window.vocSwiper/swiper/mySwiper`；返回 `'swiper' / 'button' / 'window.<key>' / ''`。 |
| `VOCAB_PAIRS_JS` | 2867-2918 | 从 `.record-button-wrap` 行与 `'.vocabulary-list li, .word-list li, .vocab-list li, .vocabulary-item, .word-item'` 提取 `[{en, zh}]`（en 含 ≥2 字母且无 CJK、≤80 字符；zh 含 CJK、≤40 字符；去重）。 |
| `RECORD_MIC_BOOTSTRAP_JS` | 2922-2989 | 安装 `window.__ucRec`：劫持 `navigator.mediaDevices.getUserMedia` 返回由缓冲音频（前置 `pad=0.8` 秒静音、尾部 0.25s 淡出）生成的媒体流；`getDisplayMedia` 返回静音流；`api.calls/dur/srcDur/maxDur` 记录状态。 |
| `BACKGROUND_GUARD_JS` | 2991-3167 | 后台保活：伪造 `document.hidden=false/visibilityState='visible'/hasFocus()=true`，拦截 `visibilitychange/blur`（capture 阶段 stopImmediatePropagation），`requestAnimationFrame` 80ms 未触发则回退 16ms 定时器（每 2s 探测一次原生恢复），包装 `AudioContext` 在 suspended 时自动 resume（≥200ms 间隔）。 |
| `RECORD_MIC_JS` | 3169-3211 | 参数 `(b64, pad=0.8, maxDur=0, range?)`：base64 解码 → `decodeAudioData`；有 range（start/end 秒）则裁剪（`end<=start` 或 `end > duration+0.05` → `{ok:false, err:'invalid video cue'}`）；写入 `api.buf/srcDur/dur`，返回 `{ok, dur, srcDur, sr, pad, maxDur, state}`；b64 为空则复用并返回 `{ok:true, …, reused:true}`。 |
| `RECORD_ITEMS_JS` | 3213-3301 | 参数 `(container, buttons)`；每个按钮返回 `{raw: 音频 src/data-src/title, name, text: '.sentence-html-container' 或 '.oral-personal-state-sentence-container' 单行文本, prompt: '.oral-personal-state-oral-container' 文本, lines: 行文本前 4 条（去掉 `(w)/(W)/(s)/(S)` 标记、时间戳行、"点击按钮"/"结束录音"）, src: '.question-audio.audio-origin' 的 title, rowIndex: 在全部 `.oral-study-sentence` 中的下标}`。 |
| VideoDub 内联 JS | 3980-3996 | 对每行从 React fiber（`__reactFiber$` 键，向上 <12 层）读 `memoizedProps.point` 的 `{start,end}`；video URL 须匹配 `/^https?:/i`，否则返回 `[]`。 |
| `RECORD_ROW_STATE_JS` | 3303-3393 | 参数 `(root, idx, selectors)`；返回某行 `{text: 分数文本, score: 首个数字(float 或 null), stop: 是否显示停止图标/React isRecording, wave, recorded: blob+uploaded>0, htmlLen, blob, uploaded, replay}`（供执行阶段，本层未调用）。 |
| `ORAL_ALOUD_STATE_JS` | 3394-3406 | 返回 `{score, btn, timer, recording, done}`（供执行阶段）。 |
| `RECORD_STATE_JS` | 3409-3428 | 返回 `{rows:[{score, wave, text≤80}], buttons, calls}`（供执行阶段）。 |

另：DropdownSelect 内联 JS（4614-4622、4661-4674）、ParagraphMatching 内联 JS（4743-4762、4773-4781）、BankedCloze 内联 JS（2463-2470）、FillIn `_page_material` JS（4482-4496）、Matching `_container_segments`（4953-4974）/`_leading_text`（5012-5043）等同样须逐字内嵌。

---

## 7. PromptBuilder（UnipusAI_Helper.py:5286-5859）

### 7.1 build(questions: List[Question], global_directions: str = "") -> str（5292-5343）
行列表按以下顺序拼接，最终 `'\n'.join(lines)`（lines 中空字符串形成空行）：
1. 若 `len(self.ai_client.accumulated_passages) > 1`（accumulated_passages 是 set，1343 行）：`f"【注意】本章节共有 {N} 份材料/音频转写，请根据问题判断使用哪份。"` + `""`。
2. `effective_directions = global_directions or (questions[0].directions if questions else "")`；非空 → `f"【题目指示】{effective_directions}"` + `""`。
3. `_vocabulary_block(questions)`（§7.2）。
4. 统计 `type_counts`；若含 `VOCABULARY_TEST` → `_vocabulary_test_hints()`；若含 `BANKED_CLOZE` → `_banked_cloze_hints()`。
5. `text_question_count = type_counts.get(TEXT, 0)`；**按 questions 原顺序**：`q.q_type == TEXT` → `_build_text(q, effective_directions, multi_text=text_question_count > 1)`；否则 `_get_builder_method(q.q_type)(q)`（§7.5 映射表；未映射题型 → `_build_unknown`）。
6. 若任一题 ∈ {SINGLE_CHOICE, MULTIPLE_CHOICE, LISTENING_CHOICE, VIDEO_CHOICE, TRUE_FALSE, SORTING, FILL_IN, LISTENING_FILL_IN} → 追加【逐字】`"【核对要求】作答前逐题回到材料原文核对：选择题排除与原文矛盾的选项；填空题逐空定位原句并抄写缺失词，不要添加修饰词，排序题按各选项在原文中首次出现的先后排列。"` + `""`。
7. `_format_instructions(type_counts)`（§7.7）。
- 注意：RECORD / ORAL_ALOUD / SELF_CHECK / DISCUSSION_BOARD 类型的题 `is_interactive()` 为真会被加入 questions；它们无 builder 映射 → 走 `_build_unknown`（输出题干 + 空 options）；VIDEO / VOCABULARY_FLASHCARD 映射为空列表（不产生任何行）。

### 7.2 _vocabulary_block（5345-5366）
- 前提：`vocab_store` 存在且 `len(vocab_store) > 0`，且 `_needs_vocabulary(questions)`：任一题 `q_type == RECORD` → True；或任一题 `q_type ∈ {FILL_IN, TEXT, BANKED_CLOZE, MY_VOICE_TEXT}` 且 `extract_cjk_hints(q.text)` 非空或 `CJK_CHAR_PATTERN.search(q.text)` → True。否则 `[]`。
- 输出行【逐字】：
  1. `"【Vocabulary 对照表（来自本单元 Vocabulary 页，填空/口语稿的用词以它为准）】"`
  2. `vocab_store.prompt_lines()`（默认 limit 40，每行 `f"     {zh} = {en}"`）
  3. `"【要求】中文括注的空位若在下表里出现，用词必须取自表里的英文写法，不要自己意译或换同义词。"`
  4. `"【词形】词形由你按句子语法判断——该用 -ing / -ed / 复数 / 首字母大写时就改，但词干必须与表里一致；改完要保证整句读起来通顺。"`
  5. `""`

### 7.3 _vocabulary_test_hints（5368-5375）【逐字，5 项】
```python
            "【重要提示】这是词汇测试题，包含以下类型：",
            "- 类型A（英文→中文）：题干是英文单词，选项是中文释义",
            "- 类型B（中文→英文）：题干是中文释义，选项是英文单词",
            "- 类型C（语境填空）：题干是英文句子，选项是单词填入",
            "请仔细分析每道题的具体类型，选择最准确的答案。\n"
```

### 7.4 _banked_cloze_hints（5377-5382）【逐字，3 项】
```python
            "【重要提示】这是选词填空题，请从给定的单词/短语列表中选择最合适的填入空白处。\n",
            "【格式要求】只需返回答案本身，不要添加括号注释、不要解释、不要变形说明！",
            "【词形】若 Directions 要求 Change the form where necessary，答案必须是变形后的形式，不是词库原样。"
```

### 7.5 题型 → 模板方法映射（_get_builder_method，5384-5405）
VOCABULARY_TEST→`_build_vocab_test`；BANKED_CLOZE→`_build_banked_cloze`；DROPDOWN_SELECT→`_build_dropdown_select`；SINGLE_CHOICE→`_build_single_choice`；MULTIPLE_CHOICE→`_build_multiple_choice`；TRUE_FALSE→`_build_true_false`；SORTING→`_build_sorting`；FILL_IN→`_build_fill_in`；TEXT→`_build_text`；MY_VOICE_TEXT→`_build_my_voice_text`；VIDEO / VOCABULARY_FLASHCARD→`[]`；LISTENING_FILL_IN→`_build_listening_fill_in`；LISTENING_CHOICE→`_build_listening_choice`；VIDEO_CHOICE→`_build_video_choice`；MATCHING→`_build_matching`；PARAGRAPH_MATCH→`_build_paragraph_match`；LINK_MATCH→`_build_link_match`；其余（RECORD、ORAL_ALOUD、SELF_CHECK、DISCUSSION_BOARD、AUDIO）→`_build_unknown`。

### 7.6 各题型模板（全部【逐字】；`{…}` 为 f-string 插值；缩进空格数按原样）

#### 7.6.1 _build_link_match（5407-5424）— LINK_MATCH
`prompts = [item for item in q.link_items if item.get('side') == 'right']`。
```python
            f"{q.number}. 【连线匹配】把每个提示和它对应的选项连起来",
            "   提示:",
            f"     {index + 1}. {label}",       # label = PublishQuestionParser._link_label(item.get('text', ''), number=True)
                                               #       = re.sub(r'^\s*\d{1,2}\s*[.、:：)）]\s+', '', text).strip()   (9144-9146)
            "   选项:",
            f"     {opt.letter}. {opt.text}",     # 遍历 q.options
            "   请判断每个提示对应哪个选项（同一选项不应重复使用），",
            f"   只返回 {{提示序号}}.{{选项字母}}，例如 1. D 2. C 3. A 4. B（共 {len(prompts)} 组）",
            "",
```
（双花括号为 f-string 转义，实际输出单花括号：`只返回 {提示序号}.{选项字母}，例如 …`。）

#### 7.6.2 _build_matching（5426-5441）— MATCHING
`letters = q.banked_options or [opt.letter for opt in q.options]`。
```python
            f"{q.number}. 【匹配题】把陈述和人物字母配对",
            "   本题的空里只需要填一个字母，不要写单词或句子。",
            f"   可选字母: {' / '.join(letters)}",
            f"   空{item['index'] + 1}: {item.get('statement', '')}",     # 遍历 q.banked_blanks
            "   请根据音频/视频转写判断每个人说了哪一句，",
            f"   只返回 {{空号}}.{{字母}}，例如 1. A 2. C（共 {len(q.banked_blanks)} 个空）",
            "   同一个字母可以在不同题里重复使用，但如果人数与陈述数相同则不要重复。",
            "",
```

#### 7.6.3 _build_paragraph_match（5443-5461）— PARAGRAPH_MATCH
`letters = q.banked_options or list("ABCDEFGHIJKLMNO")`。
```python
            f"{q.number}. 【段落信息匹配】阅读带字母的段落，判断每条陈述出自哪一段",
            f"   可选段落字母: {' '.join(letters)}",
            "   【阅读材料】",
            (q.text or "")[:12000],
            "",
            "   【陈述】",
            f"   {item['index'] + 1}. {item.get('statement', '')}",      # 遍历 q.banked_blanks
            "",
            "   要求：每条陈述只填一个段落字母，不要写单词或句子；同一个段落可以被多条陈述重复选用。",
            f"   只返回 空号.字母，例如 1. {letters[0]} 2. {letters[-1]}（共 {len(q.banked_blanks)} 个空）",
            "",
```

#### 7.6.4 _build_sorting（5463-5474）— SORTING
```python
            f"{q.number}. 【排序题】{q.text}",
            "   请先在材料/转写中定位每个选项的原句，再按原句首次出现的先后排序。",
            "   不要按常识、重要性或选项当前顺序排列。",
            f"   {opt.letter}. {opt.text}",                                # 遍历 q.options
            "",
            "   要求：只返回排序后的选项字母，格式如：B E A D C F",
            "",
```

#### 7.6.5 _build_video_choice（5476-5484）— VIDEO_CHOICE
```python
            f"{q.number}. 【视频选择题】{q.text}",
            "   请根据前面提供的视频转写内容选择最佳答案。",
            f"   {opt.letter}. {opt.text}",
            "",
```

#### 7.6.6 _build_listening_choice（5486-5494）— LISTENING_CHOICE
```python
            f"{q.number}. 【听力选择题】{q.text}",
            "   请结合前面提供的音频转写内容和题干、选项中的图片信息选择最佳答案。",
            f"   {opt.letter}. {opt.text}",
            "",
```

#### 7.6.7 _build_listening_fill_in（5496-5525）— LISTENING_FILL_IN
`media_label = "视频填空题" if any(kw in (q.directions or "").lower() for kw in ['watch', 'video', 'clip', 'view']) else "听力填空题"`。
```python
            f"{q.number}. 【{media_label}】",
            f"{q.text}",
            "",
            "【答题要求】",
            "1. 这是一个音频/视频理解题，请同时根据转写内容和每个空的左右上下文作答",
            "2. 答案优先照抄转写原文里的片段，取刚好能填进空的最短片段，保留原文的冠词、介词、数字和单位写法，不要同义改写或概括",
            "3. 每空只填写缺失部分，不要重复空格左边或右边已经出现的词",
            "4. 如果左边已有 be going to / I'm going to / we're 等结构，答案要能直接拼进原句并保持语法通顺",
            "5. 表格或列表题可参考行标题、列标题判断该空该填哪一类信息；同一个信息有几种说法时，选最具体、最贴合标题的那一种",
            "6. 答案形态要与空位一致：行标题本身已经表达的含义（如长度、宽度、时长）不要在答案里再写一遍；同一信息有形容词和名词两种写法时，选能直接嵌进整行的那一种",
            "7. 不要填整句，不要串用其他空的答案",
            ""
```
然后对每个 `q.banked_blanks` 的 `blank`：
```python
            f"   空{blank['index'] + 1}: {blank['sentence']}",
            f"      行标题: {blank['label']}",                       # 仅当 blank.get('label') 为真
            f"      左侧: {blank.get('left_context', '')}",         # 仅当 left_context 或 right_context 任一为真，以下两行同时输出
            f"      右侧: {blank.get('right_context', '')}",
            ""                                                      # 全部空输出完后追加一个空行
```

#### 7.6.8 _build_vocab_test（5527-5541）— VOCABULARY_TEST
`text_clean = re.sub(r"^\d+[.、)\]]\s*", "", q.text).strip()`；三选一提示：
- `re.match(r"^[a-zA-Z\-]+$", text_clean) and len(text_clean) <= 20` → `"   → 选择该英文单词的正确中文释义"`
- 否则 `re.search(r"[\u4e00-\u9fff]", text_clean)` → `"   → 选择该中文释义对应的正确英文表达"`
- 否则 `"_" in text_clean or len(text_clean) > 50` → `"   → 根据句子语境选择最合适的单词"`
- 都不满足则不加提示行。
```python
            f"{q.number}. 【词汇题】{q.text}",
            # （上面三选一的提示行）
            f"   {opt.letter}. {opt.text}",
            "",
```

#### 7.6.9 _build_banked_cloze（5543-5589）— BANKED_CLOZE
`is_phrase = q.is_phrase_mode`（§1.3）。`material`：取 `q.text` 中**首个以 `"【全文】"` 开头的行**去掉该前缀后 strip。
```python
            f"{q.number}. 【选词填空】请从以下选项中选择最合适的{'短语' if is_phrase else '单词'}填入空白处：",
            f"   可选{'短语' if is_phrase else '单词'}: {', '.join(q.banked_options)}",
            f"   全文: {material[:1800]}",                          # 仅当 material 非空
            "   注意：题干里的词库一般每个词只能用一次，且必须按语法改变词形。",
            f"   Directions: {q.directions.strip()[:400]}",          # 仅当 (q.directions or '').strip() 非空
            # 若 is_expression_bank_question(q)：追加 EXPRESSION_BANK_HINTS 的 7 行（§2.12，原样）
            # is_phrase 为真：
            "注意：这是短语填空！请填写完整短语（如 'in advance' 而不是 'advance'）。",
            "必要时需要改变短语的形式（如时态、单复数等）。",
            # is_phrase 为假：
            " 注意：必要时需要改变单词形式（如时态、单复数等）。",        # 注意行首有一个半角空格
            "",
            f"   空{i}: {context}",                                  # i 从 1 起；context = blank['context'][:400] + "..."（仅当长度 > 400），
                                                                   #          再 re.sub(r'<[^>]+>', '', context)
            "",
            "   要求：",
            # is_phrase 为真：
            "1. 必须填写完整短语（不要只填部分）",
            "2. 按顺序给出答案，格式：1. in advance 2. make the most of ...",
            # is_phrase 为假：
            "1. 按顺序给出答案，格式：1. word1 2. word2 ...",
            "",
```

#### 7.6.10 _build_single_choice（5591-5596）— SINGLE_CHOICE
```python
            f"{q.number}. 【单选】{q.text}",
            f" {opt.letter}. {opt.text}",                             # 注意行首只有一个半角空格（与多选不同）
            "",
```

#### 7.6.11 _build_multiple_choice（5598-5615）— MULTIPLE_CHOICE
`has_option_images`：对 `[q.element] + [opt.element for opt in q.options]` 中每个非空元素，若存在 `'img[src], img[data-src]'` → True（异常跳过）。
```python
            f"{q.number}. 【多选】{q.text}",
            "   （注意：本题有多个正确答案）",
            f"   {opt.letter}. {opt.text}",
            "   图片选项必须核对图片人物与听力中的说话者是否对应，包括 he/she；不能只因活动关键词出现在转写中就选该项。",   # 仅当 has_option_images
            "",
```

#### 7.6.12 _build_true_false（5617-5623）— TRUE_FALSE
```python
            f"{q.number}. 【判断】{q.text}",
            "   请根据材料/音频/视频内容判断正误，只回答 T（正确）或 F（错误）。",
            "",
```

#### 7.6.13 _build_fill_in（5625-5672）— FILL_IN
```python
            f"{q.number}. 【填空】{q.text}",
            f"   （共 {len(q.inputs)} 个空）",                         # 仅当 len(q.inputs) > 1
            # 若 is_expression_bank_question(q)：追加 EXPRESSION_BANK_HINTS（7 行）
            # 若 q.banked_options 非空：
            f"   可选词: {', '.join(q.banked_options)}",
            "   （只能从可选词中选择；必要时改变词形：单复数/时态/词性/派生词）",
            "   （若空位位于句子开头，首字母必须大写，否则会扣分）",
```
中文括注块：`cjk_hints = blank_cjk_hints(q)`（§2.11）；`vocab_hits = [f"     空{i + 1}: {hint} → {english}" …]`（仅当 `cjk_hints` 非空且 `vocab_store` 存在，`english = vocab_store.lookup(hint)` 非空）。
```python
            # vocab_hits 非空：
            "   中文括注对应 Vocabulary 里的原词（用词以它为准）:",
            f"     空{i + 1}: {hint} → {english}",                    # 遍历 vocab_hits
            "   （词形按句子语法自行判断：该用 -ing / -ed / 复数 / 首字母大写时就改，词干不要换词）",
            # 否则 cjk_hints 非空：
            "   中文括注提示:",
            f"     空{i + 1}: {hint}",                                 # 遍历 cjk_hints
            "   （答案是从本单元 Vocabulary 学过的英文表达，请用教材里的固定搭配）",
```
已给字母块：`hints = [b for b in q.banked_blanks if b.get('hint')]`（非空时）：
```python
            "   已给出的字母（题干已印在输入框外面，答案请给完整单词，程序会自动去掉这部分）:",
            "   优先使用上下文里 Learning 页出现的搭配词汇，不要换成同前缀的其它词；按当前句子语法调整单复数、时态等词形。",
            f"     空{item['index'] + 1}: 已给出 {item['hint']}",      # 若 item.get('candidates') 非空，再追加 f"；课文里以它开头的词: {', '.join(candidates)}"
```
上下文块：`contexts = [b for b in q.banked_blanks if b.get('context')]`（非空时）：
```python
            "   上下文（只给空位附近的一小段）:",
            f"     空{item['index'] + 1}: {item['context'][:140]}",   # 若 right = (item.get('right_context') or '').strip() 非空，再追加 f"  ___  {right[:80]}"
            "",
```
（`candidates` 字段在本范围内无任何策略写入，仅在别处填充。）

#### 7.6.14 _build_text（5674-5709）— TEXT
`combined_dir = f"{q.directions or ''}\n{directions or ''}"`；`dir_to_en = re.search(r'into\s+english|(?:翻?译[成为]|汉译|中译)英[文语]?', combined_dir, re.I)`；`dir_to_zh = re.search(r'into\s+chinese|(?:翻?译[成为]|英译)[中汉][文语]?', combined_dir, re.I)`。
`target_lang`：`dir_to_en and not dir_to_zh → 'en'`；`dir_to_zh and not dir_to_en → 'zh'`；否则依次：`re.search(r'(?:翻?译[成为]|汉译|中译)英[文语]?', q.text)` → `'en'`；`re.search(r'(?:翻?译[成为]|英译)[中汉][文语]?', q.text)` → `'zh'`；`re.search(r'translat|翻译', combined_dir, re.I)` → `'zh' if not CJK_CHAR_PATTERN.search(q_text) else 'generic'`；否则 `''`。
`multi_item = multi_text or len(q.inputs) > 1`。
```python
            f"{q.number}. 【简答题】{q.text}",
            f"   （共 {len(q.inputs)} 小题）",                          # 仅当 len(q.inputs) > 1
            # target_lang == 'en'：
            f"   （翻译题：把原文完整翻译成英文，只输出英文译文，{suffix}）",   # suffix = "请按题号分别编号输出" if multi_item else "不要保留中文原文或题号"
            # target_lang == 'zh'：
            f"   （翻译题：把原文完整翻译成中文，只输出中文译文，{suffix}）",   # suffix = "请按题号分别编号输出" if multi_item else "不要保留英文原文或题号"
            # target_lang == 'generic'：
            f"   （翻译题：请按题目指示完成翻译，只输出译文，{suffix}）",       # suffix = "请按题号分别编号输出" if multi_item else "不要保留原文或题号"
            # 其他：
            "   （请提供简洁准确的回答，如果不是翻译题，那么只用英文回答）",
            "",
```

#### 7.6.15 _build_my_voice_text（5711-5718）— MY_VOICE_TEXT
```python
            f"{q.number}. 【My voice文字作答】{q.text}",
            "   要求：只输出一段可直接填写到输入框的英文介绍。",
            "   限制：500字符以内，不要说明自己无法录音或上传。",
            "",
```

#### 7.6.16 _build_unknown（5760-5765）
```python
            f"{q.number}. 【题】{q.text}",
            f"   {opt.letter}. {opt.text}",
            "",
```

#### 7.6.17 _build_dropdown_select（5826-5859）— DROPDOWN_SELECT
分支 A（`q.banked_blanks` 为空）：
`total = q.answer_count or len(re.findall(r'\(\d+\)|\b\d{1,2}\)', q.text)) or 1`。
```python
            f"{q.number}. 【选择填空】{q.text}",
            f"   （共 {total} 个空，按空号 1..{total} 顺序作答）",
            f"   可选选项: {', '.join(q.banked_options)}",               # 仅当 q.banked_options 非空
            "   （只能从选项中选择；必要时按语法改变词形，句首记得大写）",   # 同上
            "   要求：按顺序给出答案，格式：1. 答案1 2. 答案2 ...",
            "",
```
分支 B（有 blanks）：
```python
            f"{q.number}. 【选择填空】请从选项中选择合适的词填入空白处：",
            f"   可选选项: {', '.join(q.banked_options)}",
            ""
            f"   全文: {line[len('【全文】'):].strip()[:6000]}",         # 取 q.text 中首个以 "【全文】" 开头的行（若有），然后追加一个空行
            ""
            f"   空{i}: {context}",                                    # i 从 1 起；context 规则同 7.6.9（[:400]+"..."，去 <...> 标签）
            ""
            "要求：按顺序给出答案，格式：1. do 2. make ...",              # 注意本行无缩进
            ""
```

### 7.7 _format_instructions（5767-5824）— 回复格式说明（全部【逐字】，按出现顺序）
首行：`"-" * 50`（50 个连字符）、`"请按以下格式回答："`。
`has_single = SINGLE_CHOICE / VOCABULARY_TEST / LISTENING_CHOICE / VIDEO_CHOICE 任一出现`；`has_multiple = MULTIPLE_CHOICE 出现`。
```python
            # has_single and not has_multiple：
            "单选题: 直接返回选项字母，如：A 或 1. A",
            "注意：每道题只选一个答案！",
            # has_multiple and not has_single：
            "多选题: 返回多个字母，如：AB 或 1. AB",
            "注意：每道题可能有一个或多个正确答案！",
            # 两者都有：
            "混合题型：",
            "- 单选题: 返回单个字母，如：A",
            "- 多选题: 返回多个字母，如：AB",
            "请仔细判断每道题是单选还是多选！",
            "判断依据：题目明确标注'多选'或有多个正确选项时选多个，否则单选",
            # BANKED_CLOZE 或 DROPDOWN_SELECT 出现：
            "选词/选择填空: 1. 答案1 2. 答案2 ...（答案可以是多词短语）",
            # FILL_IN 出现：
            "填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（可多词，保留小数）",
            # LISTENING_FILL_IN 出现：
            "听力/视频填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（照抄转写原文，保留小数）",
            # TRUE_FALSE 出现：
            "判断题: 每题回答 T 或 F，如：1. T 2. F",
            # TEXT 出现：
            "简答题: 1. 答案内容...",
            # MY_VOICE_TEXT 出现：
            "My voice文字作答: 1. 英文介绍内容（500字符以内）",
            # SORTING 出现：
            "排序题: 按题号返回排序后的字母，如：1. B E A D C F",
            # MATCHING 出现：
            "匹配题: 每空一个字母，格式：1. B 2. A 3. F（不要写单词）",
            # PARAGRAPH_MATCH 出现：
            "段落信息匹配: 1. H 2. N ...（只填段落字母，同一段可重复）",
            # LINK_MATCH 出现：
            "连线匹配: 提示序号配选项字母，格式：1. D 2. C 3. A 4. B（不要写选项原文）",
            "-" * 50,
```

### 7.8 build_speaking_script（5720-5758）— 口语稿/口语意图（唯一的 JSON 输出要求）
`build_speaking_script(q, directions="", target_seconds: float = 90.0, classify: bool = False, previous_score: Optional[float] = None) -> str`。
`target_seconds = max(1.0, float(target_seconds or 90.0))`；`words_low = max(12, int(target_seconds * 2.1))`；`words_high = max(words_low + 10, int(target_seconds * 2.6))`。
辅助 `speaking_script_target_seconds(limit, target=89.0)`（670-674）：`limit None 或 <=0 → 89.0`；否则 `max(1.0, min(target, limit*0.85, limit-3.0))`。
行拼接 `"\n".join(lines)`：
```python
    if classify:
        "【口语意图判断】根据题目要求和页面指示，判断学生应朗读/跟读题目材料，还是用英文自主回答。页面有样音本身不能证明需要跟读。",
        f"【题目要求】{(q.text or '').strip()[:900]}",
    else:
        "【口语录音题】请按题目要求准备一段可直接朗读的英文内容。",
        f"【题目要求】{(q.text or '').strip()[:900]}",
    # 若 directions.strip() 非空且 not in (q.text or '')：
        f"【题目指示】{directions.strip()[:400]}",
    # 若 vocab_store 存在且 len > 0：
        "【本单元 Vocabulary（尽量自然地用上这些表达，不要硬塞）】",
        *vocab_store.prompt_lines(24),
    if classify:
        "【输出要求】",
        '只输出严格 JSON。朗读或跟读时输出 {"mode":"read"}。自主回答时输出 {"mode":"answer","script":"英文回答正文"}。无法判断时不要猜，输出 {"mode":"unknown"}。',
        f"自主回答稿控制在约 {words_low}-{words_high} 词，且不能复述题干。",
    else:
        "【输出要求】",
        "1. 只输出可以直接朗读的英文正文；不要标题、不要 markdown、不要括号说明、不要中文。",
        f"2. 长度约 {words_low}-{words_high} 词，句子短、口语化，适合朗读。",
        "3. 紧扣题目要求组织内容，并给出具体理由或例子；不要复述题干。",
    # 若 previous_score is not None：
        f"上次录音得 {previous_score:g} 分。请依据题目要求检查是否误读题干，并改进回答。",
```

---

## 8. 期望的模型回复格式（回答任务问题 (d)）

### 8.1 客观题/文本题：纯文本，无 JSON schema
PromptBuilder 对除 §8.2 外的所有题型只通过 §7.7 的"请按以下格式回答"约束输出，期望格式按题型汇总：
| 题型 | 期望回复形态（来自 §7.7 原文） |
|---|---|
| SINGLE_CHOICE / VOCABULARY_TEST / LISTENING_CHOICE / VIDEO_CHOICE | `A` 或 `1. A` |
| MULTIPLE_CHOICE | `AB` 或 `1. AB` |
| BANKED_CLOZE / DROPDOWN_SELECT | `1. 答案1 2. 答案2 ...`（可为多词短语） |
| FILL_IN | 每空一行：`1. 答案1` / `2. 答案2 ...` |
| LISTENING_FILL_IN | 每空一行，同上，要求照抄转写 |
| TRUE_FALSE | `1. T 2. F` |
| TEXT | `1. 答案内容...` |
| MY_VOICE_TEXT | `1. 英文介绍内容（500字符以内）` |
| SORTING | `1. B E A D C F` |
| MATCHING | `1. B 2. A 3. F` |
| PARAGRAPH_MATCH | `1. H 2. N ...` |
| LINK_MATCH | `1. D 2. C 3. A 4. B` |
回复字符串的解析（编号/空号拆分、字母匹配）由 AnswerExecutor（5862 行起）完成，不在本文范围；Rust 侧应把"模型回复"建模为 `String` 而非结构体。

### 8.2 口语意图判断：唯一 JSON（classify=True）
`parse_speaking_decision(raw: str, stem: str = '') -> Optional[Dict[str, str]]`（UnipusAI_Helper.py:677-707）定义了可接受结构：
- 预处理：strip；去掉首尾 ````json` 代码围栏（`re.sub(r'^````(?:json)?\s*|\s*````$', '', value, flags=re.I)`）。
- `json.loads` 失败时，用 `re.search(r'\{\s*"mode"\s*:[\s\S]*?\}', value)` 取**第一个**含 `"mode"` 的对象再解析；仍失败 → None。
- 顶层必须是 JSON object；`mode` 字段：
  - `"read"` → `{"mode": "read", "script": ""}`
  - `"answer"` 且 `script` 为字符串 → 清洗（去围栏、去 `^(?:口语稿|参考答案|Answer|Script)\s*[:：]\s*` 前缀、把字符类 [*_`#>]+ 替换为单个空格、折叠空白），若为空 / 无 2 个连续字母 / 与题干（stem）仅保留字母后相同 → **None**；否则 `{"mode": "answer", "script": <清洗后>}`
  - 其他（含 `"unknown"`、缺 `mode`）→ None
即 JSON schema：`{"mode": "read"}` | `{"mode": "answer", "script": string}` | `{"mode": "unknown"}`（后者与非法输入同被解析为 None）。

---

## 9. 行为等价要点与易错点（Rust 实现自查）

1. **策略顺序即语义**：§3.1 顺序决定优先级，例如 RecordStrategy 先于 Checklist/SelfCheck，ParagraphMatching 排第 2（其 INPUT_SELECTOR ≥ 2 会抢在 VocabularyReadAloud 之前），StandardChoice 排在 VocabularyTest 之后（词汇题优先于普通单选）。不要按类名排序。
2. **容器发现链**（§3.5）同样是"首个命中即返回"，且第 10 步（独立选择题）要求 ≥ 2 个选择块，否则继续向下；第 13 步纯视频只要作用域无作答控件即返回单个容器。
3. 文本截断常量：词汇跟读 text[:1200]、definition[:200]；录音题 text[:1200]；段落匹配材料 [:12000]；选词填空全文 [:1800]、context[:400]；下拉填空全文 [:6000]、context[:400]；简答/阅读材料 [:6000]、写作材料 [:500]；填空 context 末 180 字符；匹配陈述末 200 字符；My voice 500 字符；Directions [:400]。
4. 字符串拼接分隔符各异：ParagraphMatching 用 `'【题目要求】' + directions + '\n' + text`；DropdownSelect 用 `directions + text`（无分隔）；BankedCloze/FillIn/TextInput 用 `\n`；VideoDub 文本含**字面量 `\n\n`**（源码转义）。
5. 前导空白：单选选项行 `" {letter}. {text}"`（1 空格），多选/其他 `"   {letter}. {text}"`（3 空格）；词汇表 `"     {zh} = {en}"`（5 空格）；匹配题陈述 `"  {n}. {s}"`（2 空格）；选词填空单词模式注意事项行首有 1 个空格（§7.6.9）；下拉填空 B 分支"要求："行无缩进。
6. `_is_multiple_choice` 的两条指令正则均带 `re.IGNORECASE`，第二条含中文 `多选`；判定的 `instructions` 把 directions 与 `.ques-title` 文本用单个空格连接。
7. `VocabularyTestStrategy.can_parse` 与 `_build_vocab_test` 都用 `^\d+[.、)\]]\s*` 去题号，但 `parse` 写入 `Question.text` 时**未去题号**（题号保留在提示词里）。
8. `Sort` 字母兜底 `chr(65 + idx)` 的 idx 是**元素下标**（含被跳过的空元素），不是 options 下标。
9. `SelfCheckStrategy.parse` 在 0 行时仍返回 Question（随后 `is_interactive()` 因 q_type=SELF_CHECK 为 True，会被当作可交互题）；`ChecklistStrategy` 则返回 None。
10. `DropdownSelectStrategy` 产出的 Question **没有 directions**（`Question.directions=""`），且 `blank_count=len(blanks)`，`answer_count` 因此优先取 blank_count。
11. `VideoStrategy` 产出 Question 时不传 directions（`""`）；AudioStrategy 传。
12. `TTSEngine` 的缓存键含 `float(max_seconds)` 的字符串形式（Python `110.0`）；缓存满 16 条**整体清空**；edge 连续失败 2 次后本次进程不再尝试 edge。
13. Python 正则细节：`\s`/@@"\d"` 为 Unicode 语义；`re.fullmatch` 要求整串匹配（Rust 用 `^...$` 或锚定）；`re.split(r'(?=(?<!\d)\d{1,2}\s*[.、)]\s)', s)` 为零宽分隔（保留分隔文本在结果段首）。
14. `Question.is_phrase_mode` 阈值 `> 0.3`，短语判定条件 `' ' in opt.strip() or len(opt) > 15`。
