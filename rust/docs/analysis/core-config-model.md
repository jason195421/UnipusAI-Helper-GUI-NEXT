# 核心基础设施 / 配置 / 题目数据模型 / 文本工具 —— Rust 重写实现规格

- 项目：UnipusAI-Helper-GUI-NEXT（U校园AI版学习助手自动答题工具）
- 版本常量：APP_VERSION = "3.9.31"（unipus_helper/version.py:3）
- 行号格式：文件:行号（本次分析时的源码行号）。"原文"表示逐字引用；正则为 Python 源码 raw string 去掉 r'' 前缀后的原文，默认按 Python re 语义解释。
- 覆盖范围：基础设施（UnipusAI_Helper.py:1-360）、Config、QuestionType/Option/Question、口语与录音文本工具、VocabularyStore、Selectors、settings.py、paths.py、text_matching.py 与 _textmatch.cpp、android_crypto.py、record_skip.py、ffmpeg_runtime.py、whisper_runtime.py、platform_theme.py、config.example.json。浏览器驱动、答案执行、TTS、QML 不在本文范围。

## 0. 语义约定（Rust 实现必读）

| Python 语义 | 说明 | Rust 建议 |
|---|---|---|
| x or default | x 为 falsy（None / "" / 0 / False / 空容器）时取 default | 显式 is_empty / Option 判断，不要只判 None |
| str.strip() | 去两端 Unicode 空白（含全角空格 U+3000、NBSP） | str::trim() 同为 Unicode White_Space |
| re.search / re.fullmatch / re.I | search 子串匹配；fullmatch 整串；I 忽略大小写 | regex crate 用 (?i)；fullmatch 用 ^(…)$ 锚定 |
| str.split() 无参 | 按任意 Unicode 空白切分并丢弃空串 | str::split_whitespace() |
| round(x, 2) | 银行家舍入（round-half-even，按精确十进制） | (x*100).round()/100 不等价（Rust 为四舍五入远离零） |
| isinstance(True, int) 为真 | bool 是 int 子类，float(True)=1.0 | serde_json 的 Bool 与 Number 需显式兼容 |
| dict 迭代顺序 | 插入顺序 | HashMap 无序，需要保序时用 Vec / IndexMap |

## 1. 进程级基础设施（UnipusAI_Helper.py:1-360）

### 1.1 模块常量

| 名称 | 值 / 类型 | 行号 |
|---|---|---|
| BASE_DIR | str(PROJECT_ROOT)，见 §2 | UnipusAI_Helper.py:39 |
| GUI_MODE | bool，初值 False，由 _bootstrap_gui_stdio 置 True | UnipusAI_Helper.py:49 |
| _GUI_STDIO_STREAM | 初值 None，GUI 模式下指向 logs/gui-stderr.log 的 _SafeWriter | UnipusAI_Helper.py:50 |
| gui_log_queue | queue.Queue()，PrintRedirector 把每条 stdout 文本 strip 后放入 | UnipusAI_Helper.py:240 |
| DEBUG_MODE | bool，初值 False；Config.from_json 用 data.get("debug_mode", False) 原值覆盖（不经 _as_bool） | UnipusAI_Helper.py:242, 433-434 |
| DEFAULT_LOGIN_URL | "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome" | UnipusAI_Helper.py:244 |
| UCLOUD_HOME_URL | "https://ucloud.unipus.cn/home" | UnipusAI_Helper.py:245 |
| logger | logging.getLogger('UCampusBot') | UnipusAI_Helper.py:247 |

环境变量：UNIPUS_GUI、UNIPUS_GUI_NO_DIALOG、UNIPUS_ANDROID（== "1" 时浏览器层改用 android_selenium，见 250-273）、UNIPUS_DATA_DIR、UNIPUS_THEME、UNIPUS_ACCENT、UNIPUS_REDUCED_MOTION、UNIPUS_FFMPEG_DIR。

### 1.2 winsound 回退（UnipusAI_Helper.py:2-22）

try import winsound；ImportError 时定义 _MockWinsound 并赋给 winsound。_MockWinsound.MessageBeep(*args, **kwargs)：sys.platform == "darwin" 时 subprocess.run(["osascript", "-e", "beep"], stdout/stderr=DEVNULL, check=False)；否则 print('\a', end='', flush=True)；任何异常静默。

### 1.3 _SafeWriter（UnipusAI_Helper.py:53-108）

GUI 模式下 stdout/stderr 的替身，把文本追加写入日志文件。
- __init__(path)：_path=path，_fh=None，encoding='utf-8'。
- _file()：懒打开 open(path, 'a', encoding='utf-8', errors='replace')，先 os.makedirs(dirname, exist_ok=True)；任何异常返回 None。
- write(text)：取 _file()，非 None 则 write + flush；异常吞掉；返回 len(text)（text 为 str）否则 0。
- writelines(lines)：逐行调用 write。
- flush()：_fh 非 None 则 flush，异常吞掉。
- isatty() → False；fileno() → raise OSError('no fileno in GUI mode')；readable() → False；writable() → True；seekable() → False。

### 1.4 _NullInput（UnipusAI_Helper.py:111-126）

stdin 替身：encoding='utf-8'；readline(*args, **kwargs) → ''；read(...) → ''；isatty() → False；fileno() → raise OSError('no fileno in GUI mode')。

### 1.5 _bootstrap_gui_stdio() → bool（UnipusAI_Helper.py:129-154，模块导入时于 183 行自动调用）

1. forced = os.environ.get('UNIPUS_GUI','').strip().lower() in ('1','true','yes','on')。
2. headless = bool(sys.frozen) 且 (sys.stdout is None 或 sys.stderr is None 或 sys.stdin is None)。
3. 若 not (forced or headless)：对 sys.stdout、sys.stderr 若存在可调用的 reconfigure 则调用 reconfigure(encoding='utf-8', errors='backslashreplace')，捕获 OSError/ValueError；return False。
4. 否则 GUI_MODE=True；log_dir = BASE_DIR/logs；_GUI_STDIO_STREAM = _SafeWriter(log_dir/gui-stderr.log)；sys.stdout = _SafeWriter(log_dir/gui-stdout.log)；sys.stderr = _GUI_STDIO_STREAM；sys.stdin = _NullInput()；return True。

### 1.6 _gui_fatal(message)（UnipusAI_Helper.py:157-180）

- 非 GUI_MODE 直接 return。
- 若未设置环境变量 UNIPUS_GUI_NO_DIALOG（仅判断存在性）：
  - win32：ctypes.windll.user32.MessageBoxW(0, str(message), 'UnipusAI-Helper 启动失败', 0x10)。
  - darwin：safe = str(message)[:400] 把 '"' 替换为 "'"；脚本 display alert "UnipusAI-Helper" message "<safe>"，通过 osascript -e 执行，输出丢弃。
  - 任何异常吞掉。
- 无论是否弹窗：写 BASE_DIR/logs/启动失败.txt（utf-8，内容 str(message)），先 makedirs，异常吞掉。

### 1.7 ensure_writable_temp_dir() → str（UnipusAI_Helper.py:187-224）

候选目录按序（去重）：环境变量 TEMP、环境变量 TMP、LOCALAPPDATA/UnipusAI-Helper/tmp、BASE_DIR/logs/tmp、BASE_DIR/.tmp。
对每个候选：os.makedirs(exist_ok=True)；写入 probe 文件 <candidate>/.ucampus_write_probe_<pid>（utf-8，内容 'ok'）后 os.remove；任一步异常则试下一个。
成功后：os.environ['TEMP'] 与 os.environ['TMP'] 均设为该目录；tempfile.tempdir = 该目录；若原 TEMP 非空且 abspath 不同则 print(" 系统临时目录不可写，已切换到: {candidate}")（注意前导空格）；返回 candidate。
全部失败返回 ''。

### 1.8 setup_logging() → Logger（UnipusAI_Helper.py:276-360）

- logger = getLogger('UCampusBot')；若已有 handlers 直接返回（幂等，防止 PrintRedirector 再包一层导致递归）。
- setLevel(DEBUG)；log_dir = BASE_DIR/logs（makedirs）。
- clean_all_logs：glob <log_dir>/ucampus_*.log 逐个 os.remove，异常吞掉。
- 日志文件 <log_dir>/ucampus_<datetime.now().strftime("%Y-%m-%d_%H-%M-%S")>.log，FileHandler(encoding='utf-8')，level DEBUG，Formatter('[%(asctime)s] [%(levelname)s] [%(funcName)s:%(lineno)d]\n%(message)s\n', datefmt='%H:%M:%S')。
- 控制台 handler：流 = _GUI_STDIO_STREAM（当 GUI_MODE 且其非 None）否则 sys.stdout；level INFO；ConsoleFilter：record.levelno >= ERROR 时 record.msg = f" {record.msg}"（前加一个空格；只影响该 handler，文件 handler 已先格式化）；Formatter('%(message)s')。
- PrintRedirector(logger, level=INFO) 接管 sys.stdout：write(text)：text.strip() 非空时，若文本含 'Error'、'Exception'、'Traceback' 任一 → logger.error(text.strip())；否则含 'Warning' → logger.warning；否则 logger.info；随后 gui_log_queue.put(text.strip())。flush 空操作；isatty False；fileno raise OSError('no fileno in GUI mode')；encoding='utf-8'。

### 1.9 _load_runtime_dependencies()（UnipusAI_Helper.py:250-273）

UNIPUS_ANDROID == "1" → 从 unipus_helper.android_selenium 导入 ActionChains/By/EC/Keys/WebDriverWait 与各异常类；否则从 selenium 导入；driver_api、quit_driver 始终来自 unipus_helper.browser。

## 2. 路径与版本

### 2.1 unipus_helper/paths.py（1-33）

- PACKAGE_ROOT = Path(__file__).resolve().parent（包目录）。
- _project_root() → PROJECT_ROOT，规则按序：
  1. 环境变量 UNIPUS_DATA_DIR 非空：root = Path(值).expanduser()；若非绝对路径 raise ValueError("UNIPUS_DATA_DIR must be an absolute app-private directory")；返回 root.resolve()。
  2. 非 frozen（源码运行）：返回 PACKAGE_ROOT.parent。
  3. frozen 且 sys.platform == "darwin"：沿 sys.executable 的父目录向上找 name == "Contents" 者，返回 ~/Library/Application Support/UnipusAI-Helper。
  4. 否则返回可执行文件所在目录。
- QML_DIR = PACKAGE_ROOT / "qml"（不受 UNIPUS_DATA_DIR 影响）。

### 2.2 unipus_helper/version.py（1-3）

APP_VERSION = "3.9.31"。

## 3. 配置

### 3.1 _as_bool(value, default=False) → bool（UnipusAI_Helper.py:363-374）

1. value is None → default。
2. isinstance(value, bool) → value。
3. isinstance(value, (int, float)) → bool(value)（0/0.0 为 False）。
4. text = str(value).strip().lower()；text in ("", "none", "null") → default。
5. 返回 text not in ("0", "false", "no", "off", "disabled", "disable")。

### 3.2 Config（dataclass，frozen=True）（UnipusAI_Helper.py:377-463）

| 字段 | 类型 | 默认值 | from_json 取值与清洗 | 行号 |
|---|---|---|---|---|
| url | str | 无（必填） | data.get("url") or DEFAULT_LOGIN_URL | 379, 436 |
| username | str | 无 | (data.get("username") or "").strip() | 380, 437 |
| password | str | 无 | data.get("password") or ""（不 strip） | 381, 438 |
| token_full | str | 无 | data.get("token_full") or ""（不 strip、不去引号） | 383, 439 |
| api_key | str | 无 | (… or "").strip() | 382, 440 |
| base_url | str | 无 | (… or "").strip() | 384, 441 |
| model | str | 无 | (… or "").strip() | 385, 442 |
| temperature | float | 无 | data.get("temperature", 0.3)，原值不转换 | 386, 443 |
| max_tokens | int | 无 | data.get("max_tokens", 32768)，原值不转换 | 387, 444 |
| tts_engine | str | "auto" | (data.get("tts_engine") or "auto").strip() | 388, 445 |
| tts_voice | str | "" | (… or "").strip() | 389, 446 |
| tts_proxy | str | "" | (… or "").strip() | 390, 447 |
| screenshot | bool | False | bool(data.get("screenshot", False)) —— 注意字符串 "false" 为真 | 391, 448 |
| browser | str | DEFAULT_BROWSER = "edge" | normalize_browser(data.get("browser"))，见 §3.7 | 392, 449 |
| record_score_threshold | float | 70 | float(data.get(key, 70))，必须 0 <= v <= 100 | 393, 419-425 |
| score_threshold | float | 80 | float(data.get(key, 80))，必须 0 <= v <= 100 | 394, 419-425 |
| target_accuracy | str | "100" | parse_target_accuracy(data.get("target_accuracy", 100)) 返回的 canonical 文本 | 395, 426, 452 |
| target_accuracy_min | float | 100.0 | 同上下限 low | 396, 453 |
| target_accuracy_max | float | 100.0 | 同上下限 high | 397, 454 |
| skip_record_mode | str | "off" | normalize_skip_record_mode(data.get("skip_record_mode", "off"))，见 §9 | 398, 427 |
| answer_api_enabled | bool | True | _as_bool(data.get("answer_api_enabled"), True) | 399, 456 |
| answer_api_cache | bool | True | _as_bool(…, True) | 400, 457 |
| answer_api_open_id | str | "" | (… or "").strip() | 401, 458 |
| answer_api_secret | str | "" | (… or "").strip() | 402, 459 |
| answer_api_host | str | "" | (… or "").strip() | 403, 460 |
| answer_api_timeout | float | 30.0 | float(data.get("answer_api_timeout") or 30)；ValueError/TypeError 时 30.0；再 clamp 到 [5.0, 120.0] | 404, 428-432 |
| update_check | bool | True | _as_bool(…, True) | 405, 462 |

ai_configured（property，407-413）：api_key、base_url、model 三者 strip 后均非空。

from_json(path="config.json")（415-463）流程：open(path, "r", encoding="UTF-8") → json.load（文件缺失或非法 JSON 直接抛异常）。阈值循环：for key, default in (("record_score_threshold", 70), ("score_threshold", 80))：data[key] = float(data.get(key, default))；若不满足 0 <= v <= 100 raise ValueError；捕获 ValueError/TypeError 后 raise ValueError("{key} 必须是 0–100 之间的分数") from None。随后依次计算 target_accuracy、skip_record_mode、answer_api_timeout、DEBUG_MODE（全局副作用）并构造。

### 3.3 _parse_auth_token(raw) → (legacy_json: Optional[str], jwt: Optional[str])（UnipusAI_Helper.py:466-504）

~~~text
parsed = raw if isinstance(raw, dict) else None
token = "" if parsed is not None else str(raw or "").strip()
重复最多 2 次：
  若 parsed 不为 None 或 token 为空：break
  try decoded = json.loads(token)
  except (TypeError, ValueError):
     若 len(token) >= 2 且 token[0] == token[-1] 且 token[0] in "'\""：token = token[1:-1].strip(); continue
     否则 break
  若 decoded 是 str：token = decoded.strip()；否则 parsed = decoded
若 parsed 是 dict：
  token_info = parsed.get("tokenInfo")
  jwt = parsed.get("jwt") or parsed.get("Authorization")
  若 not jwt 且 token_info 是 dict：jwt = token_info.get("jwt")
  若 jwt 是 str 且 jwt.lower().startswith("bearer ")：jwt = jwt[7:].strip()
  若 jwt 不是 str 或 jwt.count(".") != 2：return None, None
  legacy_keys = {"rt", "jwt", "rtExpire", "jwtExpire"}
  legacy = json.dumps(parsed, ensure_ascii=False, separators=(",", ":")) 若 legacy_keys ⊆ parsed 的键集，否则 None
  return legacy, jwt
（token 为字符串路径）
若 token.lower().startswith("bearer ")：token = token[7:].strip()
若 token.count(".") == 2 且 all(token.split("."))（三段均非空）：return None, token
return None, None
~~~

### 3.4 parse_target_accuracy(raw) → (low: float, high: float, canonical: str)（unipus_helper/accuracy_control.py:26-79）

- _RANGE_PATTERN = ^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$（用 match）。
- raw 为 None 或空白字符串 → (100.0, 100.0, "100")。
- raw 是 bool → raise ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")。
- raw 是 int/float：val = float(raw)；非有限或不在 [0,100] → ValueError("目标正确率必须是 0–100 之间的数值")；val = round(val, 2)；返回 (val, val, _fmt_number(val))。
- 否则 text = str(raw).strip()，_RANGE_PATTERN 不匹配 → ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")；low = group(1)，high = group(2) 若有否则 low；要求有限且 0 <= low <= high <= 100，否则分别 ValueError("目标正确率必须是 0–100 之间的数值") / ValueError("目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100")；各 round 2 位；canonical = _fmt_number(low)（low == high）否则 f"{_fmt_number(low)}-{_fmt_number(high)}"。
- _fmt_number(value)（47-51）：rounded = round(float(value), 2)；整数则 str(int(rounded))，否则 f"{rounded:g}"。
- 注意 config.example.json 里 target_accuracy 是数字 100，settings 里是字符串 "100"，两者均合法。

### 3.5 effective_score_threshold(score_threshold, target_range, *, is_record_or_subjective, record_score_threshold, tolerance=10.0) → float（accuracy_control.py:82-95）

录音/主观题 → record_score_threshold；low >= 100 且 high >= 100 → score_threshold；否则 min(score_threshold, max(0.0, low - tolerance))。

### 3.6 GUI 设置页配置（unipus_helper/settings.py，1-216）

CONFIG_PATH = PROJECT_ROOT / "config.json"（22）。

DEFAULT_CONFIG（24-52）：

| 键 | 默认值 |
|---|---|
| username / password / token_full / api_key / base_url / model | "" |
| url | "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome" |
| max_tokens | 32768 |
| temperature | 0.3 |
| record_score_threshold / score_threshold | 70 / 80 |
| target_accuracy | "100" |
| skip_record_mode | "off" |
| debug_mode | False |
| tts_engine / tts_voice / tts_proxy | "auto" / "" / "" |
| screenshot | False |
| answer_api_enabled | True |
| update_check | True |
| theme_mode | "system" |
| animations_enabled | True |
| ui_backend | "qt" |
| browser | "edge" |

STRING_FIELDS（54-58）：username, password, url, token_full, api_key, base_url, model, tts_engine, tts_voice, tts_proxy, browser, target_accuracy, skip_record_mode。

- load_config()（61-73，"never raises"）：cfg = dict(DEFAULT_CONFIG)；读 CONFIG_PATH（utf-8）json.load，若为 dict 则 cfg.update(data)，捕获 OSError/ValueError/TypeError；cfg.update(appearance_preferences(cfg))；cfg["ui_backend"] = normalize_ui_backend(cfg["ui_backend"])。
- appearance_preferences(data)（76-85）：theme_mode = str(data.get("theme_mode","system")).strip().lower()，不在 ("system","light","dark") 则 "system"；animations_enabled：若为 str 则 enabled = strip().lower() not in ("false","0","off","no")；结果 True if enabled is None else bool(enabled)。
- normalize_ui_backend(value)（88-90）：value 是 str 且 strip().lower() == "layui" → "layui"，否则 "qt"。
- _as_text(value, default="")（93-94）：None → default，否则 str(value)。
- _clean_token(value)（97-104）：_as_text 后 strip；长度 >= 2 且首尾同为 "'" 或同为 '"' 时去引号再 strip。
- normalize_config(data)（107-144，会抛 ValueError）：
  1. 非 dict → {}；out = dict(DEFAULT_CONFIG)；out.update(data 中不在 DEFAULT_CONFIG 的键值)（保留未知键）。
  2. STRING_FIELDS 各键 = _as_text(data.get(key, DEFAULT_CONFIG[key]))。
  3. token_full = _clean_token(data.get("token_full", ""))。
  4. max_tokens = int(float(data.get(...)))，TypeError/ValueError 时取默认。
  5. temperature = float(...)，失败取默认。
  6. record_score_threshold、score_threshold：float(...)，失败取默认；不满足 0 <= v <= 100 → raise ValueError("{key} must be between 0 and 100")。
  7. target_accuracy = parse_target_accuracy(data.get("target_accuracy","100")) 的 canonical。
  8. skip_record_mode = normalize_skip_record_mode(...)；ui_backend = normalize_ui_backend(...)。
  9. debug_mode、screenshot、answer_api_enabled、update_check：out[key] = (value is True) 或 (value 是 str 且 value.casefold() == "true")。
  10. out.update(appearance_preferences(data))。
- save_config(data)（147-165）：out = normalize_config(data)；CONFIG_PATH.parent.mkdir(parents=True, exist_ok=True)；在 CONFIG_PATH.parent 下 tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", prefix=".config-", suffix=".tmp", delete=False)；json.dump(out, indent=2, ensure_ascii=False)；flush + os.fsync；os.replace(临时文件, CONFIG_PATH)；finally 临时文件 unlink(missing_ok=True)；return True；IO 错误抛出。
- is_config_ready()（168-171）：username 与 password strip 后均非空。
- SettingsBridge(QObject)（174-216）：信号 saved()、failed(str)；常量属性 setupMode；槽 load() → load_config()；槽 save(data) → bool：非 dict → failed("配置数据格式无效") 返回 False；save_config({**load_config(), **data})；异常 → failed(str(exc)) 返回 False；成功后 previewAppearance(**appearance_preferences(data))，saved()，返回 True；槽 previewAppearance(theme_mode, animations_enabled) → platform_theme.set_appearance；槽 isReady() → is_config_ready()。

差异提醒：Config.from_json（机器人运行时）与 settings.load_config/normalize_config（设置页）是两套清洗逻辑，例如 temperature/max_tokens 在前者不转换，在后者转换；screenshot 在前者 bool(...)，在后者只认 True/"true"。

### 3.7 normalize_browser / DEFAULT_BROWSER（unipus_helper/browser.py:10, 130-147）

DEFAULT_BROWSER = "edge"。BROWSERS 键集合 {"edge", "chrome"}。别名表 _ALIASES：{"msedge": "edge", "microsoft-edge": "edge", "microsoft edge": "edge", "google-chrome": "chrome", "google chrome": "chrome"}。text = (value or "").strip().lower()；在 BROWSERS → text；在 _ALIASES → 映射值；否则（text 非空时 print " 未知的 browser 配置值 '{value}'，已回退到 {DEFAULT_BROWSER}"）返回 "edge"。

### 3.8 config.example.json（1-26）

~~~json
{
  "username": "",
  "password": "",
  "url": "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome",
  "api_key": "",
  "base_url": "",
  "model": "",
  "max_tokens": 32768,
  "temperature": 0.3,
  "record_score_threshold": 70,
  "score_threshold": 80,
  "target_accuracy": 100,
  "skip_record_mode": "off",
  "token_full": "",
  "debug_mode": false,
  "tts_engine": "auto",
  "tts_voice": "",
  "tts_proxy": "",
  "screenshot": false,
  "answer_api_enabled": true,
  "theme_mode": "system",
  "animations_enabled": true,
  "ui_backend": "qt",
  "update_check": true,
  "browser": "edge"
}
~~~

示例文件不含 answer_api_cache / answer_api_open_id / answer_api_secret / answer_api_host / answer_api_timeout，这些键缺省时走默认值。

## 4. 题目数据模型（UnipusAI_Helper.py:507-601）

### 4.1 QuestionType 枚举（507-530，auto() 从 1 递增）

| 成员 | 值 | 含义（由解析策略判定） |
|---|---|---|
| SINGLE_CHOICE | 1 | 单选：选项容器且非多选、非听力/视频判定 |
| MULTIPLE_CHOICE | 2 | 多选：_is_multiple_choice 为真 |
| FILL_IN | 3 | 填空：.fe-scoop 输入框、无选项池、无材料容器 |
| TEXT | 4 | 文本作答：textarea 回复区 |
| SORTING | 5 | 排序：.sequence-view / .sortable-list-wrapper 或 [data-optionid][data-index] 行 |
| VOCABULARY_FLASHCARD | 6 | 单词闪卡：.vocContainer 等指示器且无选项 |
| BANKED_CLOZE | 7 | 选词填空：选项池 + .fe-scoop 空格 |
| VOCABULARY_TEST | 8 | 词汇测试：标题为英文单词、>= 2 选项 |
| VIDEO | 9 | 视频观看页 |
| AUDIO | 10 | 音频听读页 |
| DISCUSSION_BOARD | 11 | 讨论板页 |
| SELF_CHECK | 12 | 自检清单（Got it 勾选） |
| MY_VOICE_TEXT | 13 | My voice 文字作答（textarea + 上传区） |
| DROPDOWN_SELECT | 14 | 下拉选择填空 |
| LISTENING_FILL_IN | 15 | 听力填空 |
| LISTENING_CHOICE | 16 | 听力选择题 |
| VIDEO_CHOICE | 17 | 视频选择题 |
| TRUE_FALSE | 18 | 判断题（分组解析器） |
| MATCHING | 19 | 匹配题（>= 2 空 + 匹配指令） |
| RECORD | 20 | 录音题（含角色扮演、词汇跟读、视频配音） |
| ORAL_ALOUD | 21 | 朗读题（.p-oral-aloud-button） |
| LINK_MATCH | 22 | 连线匹配（分组解析器） |
| PARAGRAPH_MATCH | 23 | 段落匹配（>= 2 个段落输入） |

代码通过 q_type.name 字符串比较（如 record_skip.py:33 判断 "RECORD"/"ORAL_ALOUD"），Rust 需提供同名 name() 以保持字符串一致。

### 4.2 Option（dataclass，533-538）

letter: str；text: str；element: Any（DOM 元素句柄，Rust 可用不透明 id）；is_selected: bool = False。

### 4.3 Question（dataclass，541-601）

| 字段 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| number | int | 必填 | 题号 |
| text | str | 必填 | 题干（拼接后的提示文本） |
| q_type | QuestionType | 必填 | |
| element | Any | 必填 | 题容器元素 |
| options | List[Option] | [] | |
| inputs | List[Any] | [] | 输入框元素列表 |
| banked_options | List[str] | [] | 词库选项原文 |
| banked_blanks | List[Dict] | [] | 每空字典，观察到的键：context、right_context、hint、input、options、element |
| directions | str | "" | 题目指令 |
| group | Any | None | 分组题所属组元素 |
| needs_upload | bool | False | |
| blank_count | int | 0 | |
| record_items | List[Dict] | [] | 录音项，观察到的键：index、url、name、duration、lines、element、text、prompt、timed_start、vocab、role_play、vocab_index、vocab_total、group_type |
| link_items | List[Dict] | [] | 连线匹配项 |
| is_evaluation | bool | False | |
| question_id | str | "" | |
| group_key | str | "" | |
| speaking_intent | Optional[str] | None | "read" / "answer" / "unknown" / None |
| recording_limit_seconds | Optional[float] | None | 录音时长上限（秒） |

属性与方法：
- answer_count（563-565）：blank_count or len(inputs)（blank_count 为 0 时取输入框数）。
- is_interactive()（567-575）：q_type 属于 [VIDEO, AUDIO, VOCABULARY_FLASHCARD, DISCUSSION_BOARD, RECORD, ORAL_ALOUD, SELF_CHECK] → True；否则 bool(options or inputs or banked_blanks)。
- is_phrase_mode（577-582）：banked_options 为空 → False；phrase_count = 词库项中 strip 后含空格或长度 > 15 的个数；返回 phrase_count / len(banked_options) > 0.3。
- needs_speech_script（584-592）：speaking_intent in ("answer","unknown") → True；items = record_items or []，为空 → False；否则任一 item 的 url 与 text strip 后均空 → True。
- is_self_submitting_record（594-601）：ORAL_ALOUD → True；RECORD → items 非空且 items[0].get('vocab') 或 items[0].get('role_play') 为真；其他 False。

### 4.4 解析策略注册顺序与判定条件（UnipusAI_Helper.py:1614-1644，分发循环 2110-2114：按注册顺序取第一个 can_parse 为真的策略）

| 序 | 策略类 | can_parse 条件 | 产出 q_type | 行号 |
|---|---|---|---|---|
| 1 | RolePlayStrategy | 存在 .role-play-wrapper | RECORD（record_items=[{'role_play': True, 'text': '角色扮演'}]，text = directions or '角色扮演录音'） | 2135-2142 |
| 2 | ParagraphMatchingStrategy | 容器内类内常量 INPUT_SELECTOR 的元素 >= 2 | PARAGRAPH_MATCH | 4731-4798 |
| 3 | VocabularyReadAloudStrategy | 存在 .vocabulary-wrapper 或 .vocContainer .vocWord | RECORD | 3673-3718 |
| 4 | OralAloudStrategy | 存在 .p-oral-aloud-button | ORAL_ALOUD | 3724-3755 |
| 5 | VideoDubStrategy | 存在类内 ROW_SELECTOR 元素且存在 .ucomp-recorder .button-record, .record-button-group | RECORD | 3956-4030 |
| 6 | VideoStrategy | 存在 video 标签或 .video-js, .video-box, .question-video-player, video；不存在 .popupBox .question-common-abs-choice, .questionReplyBox .question-common-abs-choice；后续 has_real_questions 判定（4551 起，未逐行抄录） | VIDEO（text "视频观看页面"） | 4534-4571 |
| 7 | AudioStrategy | 无类内 ANSWER_SELECTOR 元素；find_record_buttons 为空；存在 audio[src]:not([src=""]), audio source[src] | AUDIO（text "音频听读页面"） | 4502-4518 |
| 8 | DiscussionBoardStrategy | 存在 .discussion-course-page-sdk / .ds-discussion-reply / .discussion-cloud-recordList-title 之一；2162-2175 另有 banked 特征排除逻辑（未逐行抄录） | DISCUSSION_BOARD（text "讨论板页面（无需作答）" 或 "讨论区发帖"） | 2145-2182 |
| 9 | RecordStrategy | 存在 .record-icon.button-record，或 find_record_buttons 非空，或存在 .p-oral-personal-state-flow-wrapper .button-start | RECORD | 3762-3880 |
| 10 | ChecklistStrategy | container.text 小写含 'got it' 且存在 table, .ant-table-tbody | SELF_CHECK（text "自我评估清单（共N项，全部标记 Got it）"） | 5135-5174 |
| 11 | SelfCheckStrategy | 存在 .ticket-view table, .ant-table-tbody；container.text 小写含 'got it'；指令文本（.layout-direction-container, .abs-direction）含 'check in the box' / "you've learned" / 'you have learned' / 'self-assessment' / 'checklist' 之一 | SELF_CHECK | 2187-2218 |
| 12 | SortingStrategy | 存在 .sequence-view, .sortable-list-wrapper | SORTING（text "排序题：请根据材料出现顺序重新排列选项"） | 2225-2270 |
| 13 | VocabularyFlashcardStrategy | 存在 .vocContainer / .vocabulary-flashcard / .flashcard-container / .vocActions / .vocabulary-actions 之一，且不存在 .option-wrap, .question-common-abs-choice | VOCABULARY_FLASHCARD（text "单词闪卡"） | 4576-4599 |
| 14 | VocabularyTestStrategy | 非多选；_extract_options >= 2；存在 Selectors.QUESTION_TITLE 元素；标题去编号 re.sub(r"^\d+[.、)\]]\s*", "", text) 后满足 re.match(r"^[a-zA-Z\-]+$", text) 且 1 < len(text) <= 20；has_chinese = re.search(r"[\u4e00-\u9fff]", text)；后续返回表达式见 2370-2377 | VOCABULARY_TEST | 2351-2385 |
| 15 | DropdownSelectStrategy | 存在 DROPDOWN_TRIGGER_SELECTOR 元素或 has_visible_dropdown(driver, container) | DROPDOWN_SELECT | 4605-4723 |
| 16 | BankedClozeStrategy | (存在 .option-wrapper .option, .option-wrapper .option-placeholder 或 .banked-options .option) 且 存在 .fe-scoop, .comp-abs-input input | BANKED_CLOZE | 2418-2505 |
| 17 | MatchingStrategy | .fe-scoop input 元素 >= 2 且 is_matching_direction(页面指令) | MATCHING | 4808-4885 |
| 18 | ListeningFillInStrategy | 存在 .fe-scoop input 且无 .option-wrapper, .banked-options；指令含媒体词 ['listen','audio','hear','talk','conversation','watch','video','clip','view'] 之一且含填空词 ['fill in','complete','blank','blanks'] 之一 | LISTENING_FILL_IN | 4270-4323 |
| 19 | StandardChoiceStrategy | 见下 | SINGLE_CHOICE / MULTIPLE_CHOICE / LISTENING_CHOICE / VIDEO_CHOICE | 2514-2584 |
| 20 | MyVoiceTextStrategy | 存在 textarea（_find_textarea）且存在 .question-multi-file-upload, .unipus-upload；页面文本小写含 ['record','upload','introduction','my voice','输入文字作答'] 之一 | MY_VOICE_TEXT | 2596-2632 |
| 21 | TextInputStrategy | 存在 textarea.question-textarea-content, textarea.question-inputbox-input, textarea.scoopFill_textarea；若容器 class 含 'question-common-abs-reply' 还需 .question-inputbox 或 .question-common-abs-scoop, .fe-scoop | TEXT | 4037-4230 |
| 22 | FillInStrategy | 存在 .fe-scoop input:not([type="hidden"]) 且无 .option-wrapper .option, .banked-options；无 .layout-material-container；无 textarea.question-textarea-content | FILL_IN | 4380-4472 |
| 23 | GenericReplyStrategy | 存在 _textareas 或 _scoop_inputs | TEXT（5199-5202）或 FILL_IN（5220-5223，text "填空题（共N个空）"） | 5181-5223 |

StandardChoiceStrategy 细节：
- can_parse（2543-2557）：容器为 div 且 class 含 'question-common-abs-choice' 或 'question-common-abs-banked-cloze' → 选项选择器 .option-wrap .option, .option.isNotReview；否则找类内 CHOICE_BLOCK_SELECTOR，多于 1 个块 → False，1 个块时在其内找 .option-wrap .option, .option.isNotReview，否则直接在容器找；最终 len(options) >= 2。
- _is_multiple_choice（1587-1603）：容器 class 小写含 'multiplechoice' 或 'multiple-choice'；或存在 input[type="checkbox"], [role="checkbox"], .multipleChoice, [class*="MultipleChoice"], [class*="multiple-choice"]；或指令文本（directions + .ques-title 文本）匹配（IGNORECASE）\b(?:choose|select)\s+(?:the\s+)?true\s+statements\b 或 \bwhich\s+statements\s+are\s+true\b；或匹配 多选|\b(?:choose|select|check|tick|mark)\s+(?:all|two|three|four|five|six|seven|eight|nine|ten|[2-9]|multiple|more than one)\b。
- _is_listening_choice_page（2517-2528）：指令文本小写（directions 为空则取 .layout-direction-container, .abs-direction 文本）含 ['listen','audio','hear','conversation','passage','news'] 之一且含 ['choose','answer','best answer'] 之一。
- _is_video_choice_page（2530-2541）：含 ['watch','video','clip'] 之一且含 ['choose','answer','decide','true or false','statements'] 之一。
- parse（2576-2584）：is_video_choice 且非多选 → VIDEO_CHOICE；否则 is_listening_choice 且非多选 → LISTENING_CHOICE；否则 MULTIPLE_CHOICE（多选）或 SINGLE_CHOICE。

分组解析器（8891-9158）：题节点 options 非空 → MULTIPLE_CHOICE/SINGLE_CHOICE（8898）；[data-optionid][data-index] 行 → SORTING（8971）；判断题选项 → TRUE_FALSE（9030）；dropdown 标志 → DROPDOWN_SELECT 否则 FILL_IN（9077）；LINK_MATCH（9132）；textarea → TEXT（9158）。

## 5. 口语与录音文本工具（UnipusAI_Helper.py:604-802）

### 5.1 正则常量（604-617）

~~~regex
CJK_HINT_PATTERN  = [（(]\s*([\u4e00-\u9fa5][^（）()]{0,40}?)\s*[）)]
CJK_CHAR_PATTERN  = [\u4e00-\u9fa5]
SPEAKING_READ_PATTERN（re.I） =
\b(?:listen\s+(?:and|then)\s+repeat|(?:repeat|read)\s+after|repeat\s+the|read(?:\s+[^.!?]{1,60})?\s+aloud|imitate|shadow\s+the|practice\s+(?:the\s+)?pronunciation)\b|跟读|朗读|模仿发音
SPEAKING_ANSWER_PATTERN（re.I） =
\b(?:answer\s+(?:the\s+|these\s+|each\s+|following\s+)*(?:questions?|prompts?)|respond\s+to|talk\s+(?:about|on)|(?:express|give|share)\s+your\s+(?:opinions?|views?|ideas?|experiences?|thoughts?)|retell|describe\s+(?:a|an|the|your|this)|introduce\s+yourself|in\s+your\s+own\s+words)\b|回答问题|用自己的话|谈谈|复述|看图说话|表达观点
~~~

### 5.2 infer_speaking_intent(directions) → Optional[str]（620-633）

text = re.sub(r'\s+', ' ', str(directions or '')).strip()；空 → None。read = READ 匹配；answer = ANSWER 匹配。read 且 answer → 'unknown'；answer → 'answer'；read → 'read'；否则 None。

### 5.3 parse_recording_limit_seconds(directions='', timer_text='') → Optional[float]（636-667）

1. 对 timer_text 按行遍历：先 re.search(r'(?:录音时长|作答时长)\s*[:：]?\s*(\d{1,2}):([0-5]\d)', line)，命中且 seconds = 分*60 + 秒 > 0 → 返回 float(seconds)；否则 re.fullmatch(r'\s*(\d{1,2}):([0-5]\d)\s*', line) 同样处理。
2. 否则在 directions 中查找：
   - amount = (one|two|three|\d+(?:\.\d+)?)；unit = (minutes?|mins?|seconds?|secs?|分钟|分|秒)
   - 主正则（re.I）：(?:no more than|up to|within|at most|limited to|(?:speak|talk|record) for|不超过|至多|最多|限时|录音时长|作答时长)\s*[:：]?\s*<amount>\s*<unit>(?:内|以内)?
   - 未命中则备用正则（re.I）：\b<amount>\s*(minutes?|mins?|seconds?|secs?)\s+to\s+(?:speak|talk|record)\b
   - 都未命中 → None。
3. raw = group(1).lower()；value = float(raw)，'one'/'two'/'three' 分别为 1/2/3；unit_text = group(2).lower()；返回 value * (60 若 unit_text 以 'm' 或 '分' 开头，否则 1)。

### 5.4 speaking_script_target_seconds(limit, target=89.0) → float（670-674）

limit 为 None 或 <= 0 → float(target)；否则 max(1.0, min(float(target), limit*0.85, limit-3.0))。

### 5.5 parse_speaking_decision(raw, stem='') → Optional[Dict[str, str]]（677-707）

1. value = (raw or '').strip()；去代码围栏 re.sub(r'^~~~(?:json)?\s*|\s*~~~$', '', value, flags=re.I).strip()（源码中围栏为三个反引号，即 ```）。
2. json.loads；TypeError/ValueError 时 re.search(r'\{\s*"mode"\s*:[\s\S]*?\}', value) 取第一个对象再 loads；失败 → None。
3. 非 dict → None。mode = result.get('mode')：
   - 'read' → {'mode': 'read', 'script': ''}
   - 不是 'answer' 或 result.get('script') 不是 str → None。
4. script = AnswerExecutor._clean_extracted_answer(result['script'])（若 AnswerExecutor 已定义，定义于 6332）否则 result['script'].strip()。
5. 去围栏 re.sub(r'^~~~[a-zA-Z]*\s*|\s*~~~$', '', script).strip()（源码同样为三反引号）；去前缀标签 re.sub(r'^(?:口语稿|参考答案|Answer|Script)\s*[:：]\s*', '', script, flags=re.I)；re.sub(r'[*_`#>]+', ' ', script)；re.sub(r'\s+', ' ', script).strip()。
6. letters(text) = re.sub(r'[^a-z]', '', str(text or '').lower())；若 script 为空、或 re.search(r'[A-Za-z]{2}', script) 不命中、或 letters(script) == letters(stem) → None；否则 {'mode': 'answer', 'script': script}。

### 5.6 短语变形填空判定（709-732）

~~~regex
EXPRESSION_BANK_PATTERN（re.I）  = expressions?\s+given\s+below|fill\s+in\s+the\s+blanks\s+with\s+the\s+expressions
EXPRESSION_FORM_PATTERN（re.I）  = change\s+the\s+form
EXPRESSION_ONCE_PATTERN（re.I）  = each\s+expression|expressions?\s+can\s+be\s+used
~~~
is_expression_bank_question(q)：text = f"{q.directions or ''}\n{q.text or ''}"；BANK_PATTERN 命中 → True；否则 FORM_PATTERN 与 ONCE_PATTERN 同时命中 → True。

EXPRESSION_BANK_HINTS（716-724，七条提示原文）：
1. "【短语变形填空】请输出按句子语法变形后的完整表达，不要照抄词库原形。"
2. "1. 不规则动词整体变化：dig up→dug up、take up→took up、come to the rescue→came to the rescue。"
3. "2. 空格若缺助动词或 be 动词，要一并写进空里：will get away from、are equipped with（be 随主语变位）。"
4. "3. take ... for granted 的 ... 要换成句子需要的宾语；put one's feet up 的 one's 要按主语换成 their / his / her。"
5. "4. 词库里每个表达恰好用一次：不要重复、不要漏用；先通读全部句子做全局分配，再逐空给答案。"
6. "5. 每个空可以包含多个单词，答案里不要带括号注释、词形解释或其它说明。"
7. "6. 只有空位在句首时首字母才大写：At the heart of / Early on / In the course of；句中一律保持小写：distinguish / come up with / wrestled with / rather than / refrain from。平台大小写也计分。"

### 5.7 前缀提示判定（784-802）

PREFIX_STOPWORDS（784-793）集合：a, an, the, and, or, of, to, in, on, at, for, with, by, as, is, are, was, were, be, been, being, that, this, these, those, it, its, their, his, her, our, your, my, from, into, about, than, then, so, but, if, when, while, can, will, would, should, could, may, might, must, have, has, had, do, does, did, not, no, more, most, very, also, such, which, who, whom, whose, there, here, we, you, they, he, she, i, per, all, any, some, each, every, both, other, same, own。

looks_like_given_prefix(hint)：text = (hint or '').strip()；空或 len > 5 → False；text.lower() 在停用词集合 → False；否则 re.fullmatch(r"[A-Za-z][A-Za-z'\-]*", text) 为真。

### 5.8 下拉触发器（734-781）

- CLOZE_DROPDOWN_PLACEHOLDER = '点击选择'。
- DROPDOWN_TRIGGER_SELECTOR = .scoop-select-wrapper, .ant-select, .ant-select-selector, .ant-dropdown-trigger, [role="combobox"], select
- DROPDOWN_TRIGGER_JS（740-770）：在 root 内用 TreeWalker 找包含占位文本"点击选择"的文本节点，向上最多 4 层父元素匹配 a,button,[role="button"],[role="combobox"],[class*="select"],[class*="dropdown"],[tabindex]，可见且未重复者优先；否则 querySelector(SEL) 可见且未重复者。find_dropdown_triggers(driver, root) 执行脚本，异常返回 []；has_visible_dropdown = bool(find_dropdown_triggers(...))。

## 6. 文本工具

### 6.1 中文提示提取（805-824）

- extract_cjk_hints(text) → List[str]：CJK_HINT_PATTERN.findall(text or '') 各项 strip 后非空者（取括号内第一捕获组）。
- blank_cjk_hints(q) → List[str]：inputs = q.inputs or []；count = len(inputs)；count <= 0 → []。aligned：对 q.banked_blanks[:count] 每个 blank，around = f"{blank.get('right_context') or ''} {blank.get('context') or ''}"，extract_cjk_hints(around) 的首个元素或 ''。若 len(aligned) == count 且全部非空 → aligned。否则 hints = extract_cjk_hints(q.text or '')；len(hints) == count 时返回 hints，否则 []。

### 6.2 词汇归一化正则（827-831）与 _normalize_vocab_key（834-838）

~~~regex
_VOCAB_PAREN_RE     = [（(].*?[)）]
_VOCAB_PUNCT_RE     = [\s，,。.；;、:：!！?？'"“”‘’…—-]+
_VOCAB_SPACES_RE    = \s+
_VOCAB_AUDIO_EXT_RE = \.(wav|mp3|m4a|ogg|flac)$   （re.I）
_LATIN_WORD_RE      = [A-Za-z]{2}
~~~
_normalize_vocab_key(text)：value = (text or '').strip()；去括号 _VOCAB_PAREN_RE.sub('', value)；去标点 _VOCAB_PUNCT_RE.sub('', value)；返回 value.lower()。

### 6.3 VocabularyStore（841-915）—— 纯内存，无磁盘文件

- MAX_PAIRS = 80。字段 pairs: Dict[str, str]（key = 归一化中文 → en），rows: List[Tuple[str, str]]（按插入顺序保存 (en, zh)）。
- __len__ = len(rows)。
- add_rows(rows) → int：遍历 rows；dict 行取 row.get('en') or row.get('english') 与 row.get('zh') or row.get('chinese')；list/tuple 行且 len >= 2 取 row[0]、row[1]；其他跳过；self.add 成功则计数 +1。
- add(en, zh) → bool：
  1. en = _VOCAB_SPACES_RE.sub(' ', en or '').strip(' .;:-')；en = _VOCAB_AUDIO_EXT_RE.sub('', en).strip()。
  2. zh = _VOCAB_SPACES_RE.sub(' ', zh or '').strip(' .;:-')。
  3. en 或 zh 为空 → False；_LATIN_WORD_RE.search(en) 不命中或 CJK_CHAR_PATTERN.search(zh) 不命中 → False；len(en) > 80 或 len(zh) > 40 → False。
  4. key = _normalize_vocab_key(zh)；空 → False。
  5. self.pairs.get(key, '').lower() == en.lower() → False（去重）。
  6. key 不在 pairs 且 len(rows) >= 80 → False。
  7. pairs[key] = en；rows 中剔除 _normalize_vocab_key(row[1]) == key 的旧行；rows.append((en, zh))；返回 True。
- lookup(hint) → Optional[str]：
  1. key = _normalize_vocab_key(hint)；空 → None。
  2. key in pairs → pairs[key]。
  3. 按 pairs 插入顺序遍历 (candidate, en)：candidate 非空且 len(candidate) >= 2 且 len(key) >= 2 且 (key in candidate 或 candidate in key) → 返回该 en（首个命中）。
  4. 否则取 _similarity(key, candidate) 最大者（严格大于才替换，平局取先出现者）；best_score >= 0.84 返回 best，否则 None。
- prompt_lines(limit=40) → List[str]：对 rows[:limit] 每行 f"     {zh} = {en}"（前缀 5 个空格）。
- clear()：清空 pairs 与 rows。
- 数据来源：_harvest_vocabulary（13643-13656）执行 VOCAB_PAIRS_JS（2867 起）从页面收集 {en, zh} 字典行；add_rows 导入。

### 6.4 _similarity(left, right) → float（918-926）

left 或 right 为空 → 0.0；相等 → 1.0；common = |set(left) ∩ set(right)|；base = max(|set(left)|, |set(right)|) 或 1；返回 common / base * 0.9。因此 lookup 的 0.84 阈值等价于字符集合比值 common/base >= 0.9333…（0.84 / 0.9）。

### 6.5 text_matching.py（unipus_helper/text_matching.py，1-62）

STOP_WORDS（7-11）frozenset：the, and, that, with, from, this, have, were, their, they, into, such, when, what, which, been, also, more, some, many, other, after, before, over, than, them。

keyword_positions(corpus, option_texts, minimum_score=0.34) → Optional[List[int]]：sentences = re.split(r"(?<=[.!?])\s+", corpus) 中 strip 后非空的句子；调用 best_sentence_positions(sentences, option_texts, minimum_score)。

best_sentence_positions（43-55）：优先调用 C 扩展 _textmatch.best_sentence_positions，任何异常回退纯 Python 实现。

_python_best_sentence_positions（19-40）：
1. sentences 或 option_texts 为空 → None。
2. sentence_words = [set(sentence.split()) for sentence in sentences]。
3. 对每个 option：words = {word for word in option.split() if len(word) > 2 and word not in STOP_WORDS}；len(words) < 2 → None。
4. best_index=-1, best_score=0.0；按索引遍历 sentence_words：score = len(words & candidates) / len(words)；score > best_score 时更新（严格大于，保留首个最大）。
5. best_index < 0 或 best_score < minimum_score → None；否则 result.append(best_index)。
6. 全部通过返回 result。

### 6.6 _textmatch.cpp（unipus_helper/_textmatch.cpp，1-152）

- 模块名 _textmatch，单方法 best_sentence_positions(sentences, option_texts, minimum_score=0.34)，参数格式 "OO|d"。
- minimum_score < 0.0 或 > 1.0 → ValueError("minimum_score must be between 0 and 1")（Python 回退实现无此校验）。
- read_strings：非序列 → TypeError("expected a sequence of strings")；任一非 str → TypeError("all items must be strings")；按 UTF-8 转为 std::string。
- tokenize(text)（44-64）：以 std::isspace（ASCII 空白）切分；仅保留 size() > 2（字节数）且不在 kStopWords 的词；返回 unordered_set。
- 算法（91-131）：sentence_words = 各句 tokenize；对每个 option：words = tokenize(option)；words.size() < 2 → 返回 None；overlap = words 中每个词在 sentence_words[i] 的 count 之和；score = overlap / words.size()；严格大于更新；best_index < 0 或 best_score < minimum_score → None；否则加入结果列表。
- 与 Python 实现的等价性：Python 句子集合未过滤，但交集只可能包含 option 已过滤的词，因此结果一致；差异仅在非 ASCII 文本（Python 按 Unicode 码点计长、Unicode 空白切分；C++ 按字节与 ASCII 空白）。

## 7. Selectors（UnipusAI_Helper.py:929-965，原文）

~~~css
CHOICE_OPTIONS:
  .option.isNotReview
  div.option
  .MultipleChoice--checkbox-item-34A_-
  ul[class*="single-choice"] li label
  .option-wrap
OPTION_CAPTION:
  .caption
  span[class*="index"]
  .MultipleChoice--checkbox-opt-2F4xY
OPTION_CONTENT:
  .component-htmlview.content
  div.html-view[class*="content"]
  .html-view
  .content
  p
QUESTION_TITLE:
  .ques-title
  .component-htmlview.ques-title
  .question-inputbox-header
  .component-htmlview
  .title
  p
  .question-stem
SUBMIT_BUTTON:
  button[type="submit"]
  button[class*="submit"]
  button[class*="confirm"]
  .submit-bar-pc--btn-1_Xvo
  .btns-submit button.submit-btn
  button.submit-btn
  .btn
LEVEL1_TABS:
  .pc-header-tabs-container .pc-tab-row > .tab
  .pc-header-tabs-container .ant-col.tab
  .pc-tab-row > [class*="pc-header-tab"]
LEVEL2_TABS:
  .pc-header-tasks-row > .pc-task
  :scope > div > div > .pc-header-tasks-row > .pc-task
~~~

## 8. AES 解密边界（android_crypto.py + answer_api.py + Android 端）

### 8.1 算法结论

- 模式：AES/ECB，无 IV。
- 填充：密码层 NoPadding；调用方解密后 rstrip(b"\x00")，即零字节填充（Zero padding），不是 PKCS7。
- 密钥派生：无哈希/KDF。key = ("1a2b3c4d" + str(k or "")).encode("utf-8")，KEY_PREFIX = "1a2b3c4d"（answer_api.py:38），key 长度必须 == 16（answer_api.py:326-328），否则 AnswerApiError("AES 密钥长度异常（{len} 字节），k={k!r}"）。测试用例同样以 b"\x00" * pad 填充（tests/test_pr83_answer_api_hardening.py:31）。
- 密文：字符串以 CIPHER_PREFIX = "unipus." 开头（answer_api.py:39, 324），否则 AnswerApiError("答案密文格式不正确（缺少 unipus. 前缀）"）；去前缀后 bytes.fromhex，失败 → AnswerApiError("答案密文不是合法 hex")；为空或长度非 16 的倍数 → AnswerApiError("答案密文长度不是 AES 分组（16 字节）的整数倍")；解密 ValueError → AnswerApiError("答案密文 AES 解密失败")；明文 utf-8 JSON 解码失败 → AnswerApiError("答案明文不是合法 JSON（k 可能已轮换）"）；非数组 → AnswerApiError("答案明文不是数组")；只保留 dict 元素（answer_api.py:322-346）。
- 后端选择 load_aes()（answer_api.py:308-319）：环境变量 UNIPUS_ANDROID == "1" → unipus_helper.android_crypto.AES；否则 Crypto.Cipher.AES（pycryptodome）；ImportError → AnswerApiDependencyError("缺少 pycryptodome 依赖，无法解密答案，请运行 pip install -r requirements.txt 安装")。

Rust 建议：aes + ecb（NoPadding）解密后手动去除尾部 0x00；或 block_padding::ZeroPadding（注意其在无填充字节时报错，与 rstrip 行为不同）。

### 8.2 unipus_helper/android_crypto.py（1-50）

- 模块状态 _bridge = None，_lock = threading.Lock()；configure(bridge) 在锁内设置 _bridge。
- class AES：MODE_ECB = 1。new(key, mode)：key = bytes(key)；len 不在 (16, 24, 32) → ValueError("Invalid AES key length")；mode != MODE_ECB → ValueError("Only the answer API's AES ECB mode is supported")；锁内取 bridge，为 None → RuntimeError("Android crypto bridge is not initialized")；返回 _Cipher(bridge, key)。
- _Cipher.decrypt(data) → bytes：raw = bytes(data)；len(raw) % 16 != 0 → ValueError("AES ciphertext length must be a multiple of 16 bytes")；调用 bridge.callJson(json.dumps({"op": "aes_decrypt", "key": base64(key), "data": base64(raw)}))（标准 base64，ASCII）；response = json.loads(str(返回值))；response.get("ok") 为假 → error = response.get("error") or {}；raise RuntimeError(error.get("message", "Android AES decryption failed"))；否则 base64.b64decode(response["value"], validate=True)。

### 8.3 Android 端 decryptAes（android/app/src/main/java/io/github/unipus/helper/BrowserKernel.java:817-839）

- 会话已销毁 → error("InvalidSessionIdException", "Browser session was closed")。
- key = Base64.decode(data.key)，ciphertext = Base64.decode(data.data)（Base64.DEFAULT）。
- key 长度不是 16/24/32 → error("InvalidArgumentException", "AES key must contain 16, 24 or 32 bytes")。
- ciphertext 长度 % 16 != 0 或 > 8 * 1024 * 1024 → error("InvalidArgumentException", "AES data must contain complete 16-byte blocks within the size limit")。
- Cipher.getInstance("AES/ECB/NoPadding")，SecretKeySpec(key, "AES")，DECRYPT_MODE，doFinal；返回 {"ok": true, "value": Base64(NO_WRAP)}。
- IllegalArgumentException → error("InvalidArgumentException", "Invalid Base64 AES input")；GeneralSecurityException → error("WebDriverException", "Native AES decryption failed")；finally 把 key 字节清零。

## 9. record_skip.py（unipus_helper/record_skip.py，1-88）

- SKIP_RECORD_MODES = ("off", "follow_aloud", "all")。
- SKIP_RECORD_LABELS：off → "不跳过（正常作答）"；follow_aloud → "仅跳过跟读与朗读"；all → "跳过全部录音题（含自由口语）"。
- normalize_skip_record_mode(raw)：None → "off"；bool → True 为 "all"，False 为 "off"；value = str(raw).strip().lower()，空 → "off"；在 SKIP_RECORD_MODES → value；否则 raise ValueError("skip_record_mode 必须是 off、follow_aloud 或 all")。
- is_record_question(q)：q_type.name in ("RECORD", "ORAL_ALOUD")。
- is_follow_aloud_question(q)：name == "ORAL_ALOUD" → True；name != "RECORD" → False；items = list(q.record_items or [])，空 → False；first = items[0] 若为 dict 否则 {}；first.get("vocab") 或 first.get("role_play") → True；group_type = str(first.get("group_type") or "").strip()：== "vocabulary_group" → True；== "oral_personal_state_group" → 任一 item 的 url strip 非空；否则若 q.needs_speech_script 是 bool → 取反；否则 not any(item 的 url 与 text 均为空)。
- should_skip_record_question(q, mode)：normalized = normalize(mode)；"off" 或非录音题 → False；"all" → True；否则 is_follow_aloud_question(q)。
- should_skip_publish_group_fast(group_type, mode) → Optional[bool]：normalized "off" → False；"all" → True；group_type.strip() == "vocabulary_group" → True；否则 None（需逐题判断）。

## 10. ffmpeg_runtime.py / whisper_runtime.py

### 10.1 unipus_helper/ffmpeg_runtime.py（1-131）

- _EXE = ".exe"（win32）否则 ""。
- platform_id()：machine = platform.machine().lower()，arm = machine in ("arm64", "aarch64")；win32 → "win32-arm64" / "win32-x64"；darwin → "darwin-arm64" / "darwin-x64"；其他 → "linux-arm64" / "linux-x64"。
- _candidate_roots() 顺序：sys._MEIPASS（若存在）；frozen 时 sys.executable 所在目录，darwin 再找名为 "Contents" 的祖先并依次给出 Contents/Resources、Contents/Frameworks、Contents/MacOS；最后 PROJECT_ROOT。
- bundled_ffmpeg_dir()：对每个 root 检查 root/ffmpeg/<platform_id>/ffmpeg<_EXE> 是否为文件，返回首个目录，否则 None。
- _ensure_executable(directory)：对 ffmpeg、ffprobe：若 mode & 0o111 为 0 则 chmod(mode | 0o755)；os.access(X_OK) 不通过 → False；OSError → False。
- _writable_copy(directory)：fallback = tempfile.gettempdir()/unipus_ffmpeg_<platform_id>；两文件必须存在；目标不存在或大小不同才 copyfile；chmod 0o755；OSError → None。
- ensure_ffmpeg_on_path()：directory = bundled_ffmpeg_dir()，None → None；非 Windows（_EXE == ""）且 _ensure_executable 失败 → _writable_copy 或原目录；resolved = directory.resolve()；PATH 中无 normcase 相同项时前置 resolved + 路径分隔符 + 原 PATH；设置环境变量 UNIPUS_FFMPEG_DIR = resolved；返回 directory。幂等。

### 10.2 unipus_helper/whisper_runtime.py（1-58）

MODEL_NAME = "base"，MODEL_FILE = "base.pt"，SUBDIR = "whisper_models"。_candidate_roots 与 ffmpeg 相同顺序。bundled_whisper_dir()：首个 root/SUBDIR/base.pt 为文件的目录；bundled_whisper_model()：该目录/base.pt，否则 None。导入时无副作用。

## 11. platform_theme.py（unipus_helper/platform_theme.py，1-290）

- is_windows() = sys.platform == "win32"；is_macos() = sys.platform == "darwin"。
- _registry_dword(path, name)：winreg 打开 HKEY_CURRENT_USER 下 path 读取 name 并 int()，OSError/ValueError/TypeError → None（非 Windows 直接 None）。path 用 Software\Microsoft\Windows\CurrentVersion\Themes\Personalize。
- _system_dark() → bool：
  1. UNIPUS_THEME（strip 小写）in ("dark","1","true") → True；in ("light","0","false") → False。
  2. Windows：AppsUseLightTheme（0 为暗）→ 非 None 则返回其 == 0；否则 SystemUsesLightTheme == 0；都没有 → False。
  3. macOS：subprocess ["defaults","read","-g","AppleInterfaceStyle"]（timeout 2）returncode == 0 且 stdout 含 "dark"（小写比较）；OSError/SubprocessError → False。
  4. Linux/其他：GTK_THEME 含 "light" → False；gsettings get org.gnome.desktop.interface color-scheme（timeout 2）stdout 含 "prefer-light" → False；否则 True。
- default_accent(dark)：Windows "#60CDFF" / "#0078D4"；macOS "#0A84FF" / "#007AFF"；其他 "#77B4FF" / "#0067C0"（暗 / 亮）。
- ui_font_family()：从 QFontDatabase.families() 中按平台首选顺序取首个存在的字体：Windows ("Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI", "Noto Sans SC")；macOS ("PingFang SC", "SF Pro Text", "Helvetica Neue", "Noto Sans SC")；其他 ("Noto Sans SC", "Source Han Sans SC", "DejaVu Sans")；无则 ""。
- PlatformInfo(dark=None, accent=None, parent=None, *, theme_mode="system", animations_enabled=True)：
  - _theme_override：UNIPUS_THEME in ("dark","1","true") → "dark"，in ("light","0","false") → "light"，否则 ""。
  - _theme_mode = normalize(theme_mode)（不在 system/light/dark 则 "system"）；_dark = dark 若显式给出，否则 _resolve_dark(_theme_mode)：有覆盖 → 覆盖 == "dark"；mode == "system" → _system_dark()；否则 mode == "dark"。
  - _accent = accent 或 UNIPUS_ACCENT 或 ""；_animations_enabled = bool；_family = ui_font_family()；_force_reduced_motion = UNIPUS_REDUCED_MOTION in ("1","true","yes","on")。
  - setAppearance(theme_mode, animations_enabled)：mode 变化或 dark 变化时更新并 app.styleHints().setColorScheme(color_scheme())，发 themeChanged；动画开关变化时发 animationsChanged。
  - reducedMotion：强制 → True；否则 Qt 可访问性 motionPreference == ReducedMotion。
  - 属性：accent = QColor(_accent or default_accent(_dark))；accentFill = dark 时 darker(112) 否则原色；accentPressed = dark 时 lighter(112) 否则 darker(118)；accentHex；themeId：Windows "winui3-dark"/"winui3-light"，macOS "mac-dark"/"mac-light"，其他 "fluent-dark"/"fluent-light"；color_scheme() → Dark/Light。
- set_appearance(theme_mode, animations_enabled)：若全局 _PLATFORM_INFO 已创建则调用其 setAppearance。
- register_platform_theme(...)：单例创建 PlatformInfo。expose_platform_theme(context, platform_info=None)：context.setContextProperty("PlatformInfo", 实例)。

## 12. Rust 移植陷阱清单

1. Config.screenshot 用 bool(...)：字符串 "false" 为真；settings.normalize_config 则只认 True/"true"。两套逻辑需分别复刻。
2. answer_api_timeout：0 或缺失 → 30；再 clamp [5, 120]。
3. parse_target_accuracy 用 Python round（银行家舍入）并格式化为 :g；Rust 需自实现以免边界差异。布尔值必须显式拒绝。
4. keyword_positions 的句子切分依赖后行断言 (?<=[.!?])，regex crate 不支持，需手工扫描或 fancy-regex。
5. VocabularyStore.lookup 的子串匹配与最高分匹配依赖 pairs 的插入顺序；Rust 需用 Vec<(String,String)> 或 IndexMap 保序，且"严格大于"才替换。
6. _similarity 阈值 0.84 与 0.9 系数涉及浮点比较，建议直接复刻浮点表达式 common / base * 0.9 >= 0.84。
7. text_matching 的 Python 回退与 C++ 加速在纯 ASCII 文本下等价；非 ASCII 文本以 Python 语义为准（码点计数、Unicode 空白）。
8. _normalize_vocab_key 的标点类含 '—' 与 '-'（位于类末尾，为字面量），以及全角引号“”‘’。
9. Config.from_json 与 setup_logging 均有全局副作用（DEBUG_MODE、sys.stdout 替换），Rust 应用显式状态传递。
10. _parse_auth_token 的循环最多两次，且 JSON 字符串字面量会被二次解析。
11. save_config 为原子写：临时文件 + fsync + rename；Rust 用 tempfile + persist。
12. Selectors 中含哈希后缀的类名（34A_-、2F4xY、1_Xvo）为平台构建产物，需原样保留。
