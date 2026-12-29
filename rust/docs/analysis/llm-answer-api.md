# 实现规格：OpenAI 兼容客户端 / 官方答案接口 / 控分算法 / 更新检查

> 面向「Python → Rust 重写」的实现规格。行号引用格式为 `文件:行号`；所有字符串、正则、数字均为源码逐字抄录。
> 涉及文件：`UnipusAI_Helper.py`（1172–1581 行）、`unipus_helper/answer_api.py`、`unipus_helper/accuracy_control.py`、`unipus_helper/update_check.py`、`tests/test_pr83_answer_api_hardening.py`、`tests/test_answer_api_ci.py`。

---

## 0. Python → Rust 语义陷阱（通读）

| 语义 | Python 行为 | Rust 对应 / 注意 |
|---|---|---|
| `round()` | 浮点四舍六入五成双（banker's rounding）：`round(2.5)=2`、`round(3.5)=4` | `f64::round` 是「远离零」，**不等价**。影响点：`accuracy_control.py:63,76,77,414,422,48`。需自实现 half-to-even |
| `int(round(x))` | 同上 | 见 `plan_wrong_indices`（3.6） |
| `rng.uniform(a,b)` | `a + (b-a)*random()`，闭区间 | 可注入 RNG：`low + (high-low)*r` |
| `rng.sample(range(n),k)` | 不放回均匀抽 k 个索引 | 均匀洗牌取前 k，或等价算法 |
| `rng.choice(seq)` / `rng.randrange(n)` | 均匀 | 均匀 |
| 正则 lookaround `(?=` `(?!` `(?<=` `(?<!` | `re` 支持 | `regex` crate 不支持，需 `fancy-regex`。用到 lookaround 的正则已在各节标注 **[LA]** |
| `re.I` | Unicode 大小写折叠（对中文无影响） | `case_insensitive(true)` |
| `str.strip()` | 去除 Unicode 空白（含 `\u3000` 等） | `trim()` 只去 ASCII 空白；如需严格等价需按 Unicode 空白处理（实际输入影响极小） |
| 真值判断 | 空字符串/空列表/空 bytes/`None`/`0` 为假 | 显式 `is_empty()` / `is_none()` |
| `str(x or "")` | `None` → `""` | `Option` 映射 |
| 数值 | int 任意精度，float 双精度 | 本模块数值范围小，`i64`/`u64`/`f64` 足够 |
| `f"{x:.0f}"`、`f"{x:g}"` | 格式化 | `{:.0}`；`:g` 需自实现（见 `_fmt_number`） |

---

## 1. OpenAI 兼容大模型客户端（`UnipusAI_Helper.py:1172–1581`）

### 1.1 常量

| 名称 | 值 | 行号 |
|---|---|---|
| `MAX_AI_ERROR_SUMMARY` | `160` | 1176 |
| `_PARAM_FIELD_HINTS` | `('max_completion_tokens', 'unsupported parameter', 'not supported', 'unrecognized', 'unknown parameter', 'extra_forbidden')` | 1178–1181 |
| `_TEMPERATURE_HINTS` | `('unsupported', 'not supported', 'only the default', 'does not support', 'not allowed', 'cannot be', 'must be 1', 'invalid_value')` | 1182–1185 |
| `_BUDGET_LIMIT_HINTS` | `('max_tokens', 'max_completion_tokens', 'max output', 'too large', 'maximum context', 'must be <=', 'at most')` | 1186–1189 |
| `_REGION_BLOCKED_HINTS` | `('unsupported_country_region_territory', 'country, region, or territory not supported')` | 1190–1193 |
| `DEBUG_MODE` | 模块级 `False`；`Config.from_dict` 中被 `data.get("debug_mode", False)` 覆盖 | 242, 433–434 |

### 1.2 配置输入（`Config`，`UnipusAI_Helper.py:440–444`）

| 字段 | 默认值 | 备注 |
|---|---|---|
| `api_key: str` | `""`（`(data.get("api_key") or "").strip()`） | |
| `base_url: str` | `""` | |
| `model: str` | `""` | |
| `temperature` | `0.3`（`data.get("temperature", 0.3)`） | **可为 `None`**（配置显式 null），此时请求体 `"temperature": null` |
| `max_tokens: int` | `32768` | |

### 1.3 错误体提取（4 个自由函数）

**`_ai_error_message(payload) -> str`（1196–1204）**：递归取错误 JSON 的可读文本。
```python
if not isinstance(payload, dict): return ''
for key in ('message', 'detail'):
    value = payload.get(key)
    if isinstance(value, str) and value.strip(): return value.strip()
return _ai_error_message(payload.get('error'))   # 递归，最多再深入 error 层
```

**`_ai_error_body(exc) -> str`（1207–1230）**：按优先级取响应体：
1. `exc.body` 为 dict → `json.dumps(body, ensure_ascii=False)`（`TypeError/ValueError` → `str(body)`）
2. `exc.body` 为 bytes → `decode('utf-8', 'replace')`
3. `exc.body` 为非空 str → 原样
4. `exc.response.text` 为非空 str → 原样
5. `exc.read` 可调用 → `raw = exc.read()`（任何异常 → `''`）；bytes → utf-8 replace 解码；否则 `str(raw or '')`
6. 否则 `''`

**`_ai_error_text(exc) -> str`（1233–1235）**：`'\n'.join(非空部分 of (str(exc or ''), _ai_error_body(exc)))`

**`_ai_error_summary(exc, limit=160) -> str`（1238–1249）**：
```python
body = _ai_error_body(exc)
summary = ''
if body:
    try: summary = _ai_error_message(json.loads(body))
    except (TypeError, ValueError): summary = body
if not summary: summary = str(exc or '')
return ' '.join(summary.split())[:limit]    # 折叠所有空白为单空格后截断
```

### 1.4 错误分类谓词（全部先 `(text or '').lower()`）

| 函数 | 行号 | 判定 |
|---|---|---|
| `_rejects_max_tokens_field(text)` | 1252–1255 | `'max_tokens' in lowered AND any(h in lowered for h in _PARAM_FIELD_HINTS)`。注意：`'max_tokens'` **不是** `'max_completion_tokens'` 的子串，只提 max_completion_tokens 的错误不触发 |
| `_rejects_temperature_field(text)` | 1258–1261 | `'temperature' in lowered AND any(h in lowered for h in _TEMPERATURE_HINTS)` |
| `_rejects_budget_value(text)` | 1264–1269 | 若 `_rejects_max_tokens_field(lowered)` 为真 → `False`；否则 `any(h in lowered for h in _BUDGET_LIMIT_HINTS)` |
| `_is_region_blocked_text(text)` | 1272–1274 | `any(h in lowered for h in _REGION_BLOCKED_HINTS)` |

### 1.5 请求体构造 `_chat_request_kwargs(model, messages, temperature, max_tokens, use_max_completion_tokens: bool, omit_temperature: bool) -> Dict`（1277–1287）

```python
kwargs = {'model': model, 'messages': messages}
kwargs['max_completion_tokens' if use_max_completion_tokens else 'max_tokens'] = max_tokens
if not omit_temperature: kwargs['temperature'] = temperature
```
- 实际 HTTP：`POST {base_url}/chat/completions`，JSON body 即上述 dict（OpenAI Python SDK v1 的 `chat.completions.create` 默认不发送 `stream` 字段，即非流式）。头：`Authorization: Bearer {api_key}`。
- **源码未显式设置超时与 SDK 级重试**，依赖 openai SDK 默认（`timeout=600s`、`max_retries=2`）。Rust 侧需自行决定是否复刻；这是本项目源码未定义的外部行为。

### 1.6 客户端结构体 `OpenAICompatibleClient`（1290–1317）

`SYSTEM_PROMPT`（1292–1299，逐字）：
```text
你是一个专业的英语教学助手，擅长分析英语题目。
请根据题目要求给出准确答案，注意区分不同题型：
- 词汇匹配题：根据英文选中文，或根据中文选英文
- 选词填空：选择最合适的单词填入
- 阅读理解：基于文章内容作答
- 听力选择题：基于音频转写内容作答
- 视频选择题：基于视频转写内容作答
- 排序题：根据材料出现顺序返回选项字母序列
```

| 字段 | 类型 | 初始值 | 行号 |
|---|---|---|---|
| `enabled: bool` | 只读 | `bool(api_key.strip() and base_url.strip() and model.strip())`（三者均为非空字符串才 True） | 1303–1307 |
| `_client` | `Option<Client>` | `None`，懒加载 | 1308 |
| `_client_lock` | 互斥锁 | — | 1309 |
| `conversation_history: Vec<Message>` | `[{"role","content"}]` | `[]` | 1310 |
| `material_messages: Vec<Message>` | 同上 | `[]` | 1311 |
| `current_chapter_id: Option<String>` | | `None` | 1312 |
| `accumulated_passages: HashSet<String>` | md5 前 16 位 | `set()` | 1313 |
| `_use_max_completion_tokens: bool` | 降级记忆 | `False` | 1315 |
| `_omit_temperature: bool` | 降级记忆 | `False` | 1316 |
| `_param_signature: Option<(String,String)>` | `(base_url, model)` | `None` | 1317 |

**client 懒加载（1319–1329）**：`enabled && _client is None` 时加锁双重检查；`os.environ["UNIPUS_ANDROID"] == "1"` → `from unipus_helper.android_openai import OpenAI`，否则 `from openai import OpenAI`；`OpenAI(api_key=config.api_key, base_url=config.base_url)`。

### 1.7 上下文管理

| 方法 | 行号 | 行为 |
|---|---|---|
| `start_new_chapter(chapter_id)` | 1335–1337 | `current_chapter_id = chapter_id`；打印 `f" 记录章节: {chapter_id[:50]}"` |
| `force_reset(chapter_id)` | 1339–1344 | 清空 `conversation_history / material_messages / accumulated_passages`，设 `current_chapter_id`；打印 `f" 强制重置章节: {chapter_id[:50]}"` |
| `add_passage_if_new(p)` | 1346–1347 | `_add_context_if_new(p, "阅读材料", "材料")` |
| `add_audio_transcript_if_new(t)` | 1349–1350 | `_add_context_if_new(t, "听力音频转写", "音频转写")` |
| `add_video_transcript_if_new(t)` | 1352–1353 | `_add_context_if_new(t, "视频转写", "视频转写")` |

**`_add_context_if_new(content, label, ack_label) -> bool`（1355–1379）**：
```python
if not content or not content.strip() or (label == '阅读材料' and len(content) < 50): return False
passage_hash = md5(content.encode('utf-8')).hexdigest()[:16]
if passage_hash in accumulated_passages: print(f"    {ack_label}已存在，跳过"); return False
accumulated_passages.add(passage_hash)
material_index = len(accumulated_passages)          # 1-based 序号 = 当前集合大小
material_messages.append({"role": "user", "content": f"【{label} {material_index}】\n\n{content}\n\n请理解以上内容，等待后续问题。"})
material_messages.append({"role": "assistant", "content": f"我已理解{ack_label} {material_index}。请提出问题。"})
print(f"    新增{ack_label}（{len(content)}字符），当前共{len(accumulated_passages)}份上下文")
return True
```
`len(content)` 是 Unicode 码点数（Rust `chars().count()`）。

### 1.8 参数降级记忆

**`_sync_param_policy()`（1394–1401）**：
```python
signature = (str(config.base_url or ''), str(config.model or ''))
if self._param_signature.unwrap_or(signature) != signature:   # Python: getattr(self,'_param_signature',signature) != signature
    self._use_max_completion_tokens = False
    self._omit_temperature = False
self._param_signature = signature
```

**`_chat_kwargs(messages, max_tokens)`（1403–1408）**：调用 `_chat_request_kwargs(config.model, messages, config.temperature, max_tokens, _use_max_completion_tokens, _omit_temperature)`。

**`_apply_param_downgrade(text, downgraded: &mut {'max_tokens': bool, 'temperature': bool}) -> bool`（1410–1422）**：同一 `ask()` 内每类最多降级一次。
```python
if not downgraded['max_tokens'] and _rejects_max_tokens_field(text):
    downgraded['max_tokens'] = True; self._use_max_completion_tokens = True
    print("    接口不支持 max_tokens，改用 max_completion_tokens 重试"); return True
if not downgraded['temperature'] and _rejects_temperature_field(text):
    downgraded['temperature'] = True; self._omit_temperature = True
    print("    接口不支持自定义 temperature，省略该参数重试"); return True
return False
```
注意：`_use_max_completion_tokens / _omit_temperature` 在客户端生命周期内持续生效，直到 `_sync_param_policy` 发现 base_url/model 变化。

**`_is_image_unsupported_error(exc) -> bool`（1381–1392，静态方法）**：
```python
text = str(exc).lower()
if not any(w in text for w in ('image', 'vision', 'multimodal', 'image_url', 'unsupported content',
                               'expected a string', 'must be a string', 'cannot unmarshal array')): return False
status = exc.status_code  (若 None → exc.response.status_code)
return status is None or status in (400, 404, 413, 415, 422)
```

### 1.9 `ask()` 状态机（1424–1581）★核心

签名：`ask(prompt: str, retry_count: int = 3, stop_requested: Option<Event> = None, screenshot: Option<bytes> = None, remember: bool = True, require_image: bool = False) -> Option<String>`
（实际调用：`ask(prompt, retry_count=2, stop_requested=…)` 10635；`ask(retry_prompt, retry_count=1, …)` 13221；默认 3）

```text
[前置] 1427: !enabled → print("    未配置 AI 接口，无法调用大模型作答"); return None
       1430: require_image && screenshot 为空 → print("   需要题目图片上下文但截图不可用，停止作答"); return None
       1433: print(f"当前ai对话历史共{len(conversation_history)}条")
       1434: _sync_param_policy()
       1435: max_tokens = max(config.max_tokens, 32768)            # 下限 32768
       1436: downgraded = {'max_tokens': False, 'temperature': False}   # 每次 ask 重置

[外层] for attempt in 0..retry_count:                               # 1437
       1438: stop_requested 已置位 → return None
       try:
         1441: ask_prompt = prompt
         1442: if attempt > 0: ask_prompt = prompt + "\n\n【重要】请直接给出最终答案，不要输出推理过程，不要解释。"
         1444: user_message = {"role":"user","content": ask_prompt}
         1445: if screenshot 非空:
                 user_message = {"role":"user","content":[
                     {"type":"text","text": ask_prompt},
                     {"type":"image_url","image_url":{"url":"data:image/png;base64," + base64(screenshot)}}]}
         1452: messages = [ {"role":"system","content":SYSTEM_PROMPT} ] + material_messages + conversation_history + [user_message]
         1459: DEBUG 打印（见 1.10）
         1474: shot = f"，附截图 {len(screenshot)//1024} KB" if screenshot else ""
         1475: print(f"【请求】已向 AI 发送请求（{len(ask_prompt)} 字{shot}，max_tokens={max_tokens}，第 {attempt+1}/{retry_count} 次），等待 {config.model} 返回...")
         1477: request_started = time.time()
         1479: request_tokens = max_tokens

[内层] loop {                                                  # 1480，无计数上限但必然终止（见下）
           1481: stop_requested 已置位 → return None
           1484: match client.chat.completions.create(_chat_kwargs(messages, request_tokens)):
             Ok(resp) => { response = resp; break }
             Err(exc) => {
               1488: if screenshot 非空 && _is_image_unsupported_error(exc):
                       1489: if require_image → print("   接口无法识别题目图片，停止作答"); return None
                       1492: screenshot = None
                       1493: messages = messages[..len-1] + [{"role":"user","content": ask_prompt}]
                       1494: print("   接口拒绝图片，改用纯文本重试"); continue      # 图片降级最多一次
               1496: error_text = _ai_error_text(exc)
               1497: if _apply_param_downgrade(error_text, downgraded) → continue   # 字段降级最多两次（各一次）
               1499: if _rejects_budget_value(error_text) && request_tokens > 4096:
                       next = request_tokens // 2           # 整除；最小落到 4096（8192//2）
                       1501: print(f"    模型不接受 max_tokens={request_tokens}，减半到 {next} 重试")
                       request_tokens = next; continue
               1504: raise exc                                # 其它错误 → 外层 catch
             }
         }
         1505: max_tokens = request_tokens                     # 减半结果跨 attempt 持久化
         1507: elapsed = time.time() - request_started
         1508: finish_reason = response.choices[0].finish_reason    # choices 为空会 IndexError → 外层 catch
         1509: answer = (response.choices[0].message.content or "").strip()
         1510: print(f"【返回】AI 已返回（耗时 {elapsed:.1f}s，finish_reason={finish_reason}，{len(answer)} 字）")
         1513: DEBUG 打印
         1522: if answer 为空:
                 1523: if finish_reason == 'length':
                         1524: if attempt == retry_count - 1 → print("推理耗尽 token，已达到最大重试次数"); return None
                         1527: if max_tokens < 32768: max_tokens = min(max_tokens * 2, 32768)
                         1529: print(f"推理耗尽 token（finish_reason=length），使用 max_tokens={max_tokens} 和简化问法重试")
                         continue                                        # 直接下一 attempt，不 sleep
                 1532: print(f"模型返回空内容（finish_reason={finish_reason}）"); return None
         1535: if remember:
                 conversation_history += [{"role":"user","content": prompt},          # 原始 prompt，非 ask_prompt
                                          {"role":"assistant","content": answer}]
                 conversation_history = conversation_history[-20:]                   # 只保留最近 20 条（10 轮）
         1541: print(f"AI回答: {answer}")
         return Some(answer)
       catch e:                                                  # 1544（含内层 raise 的异常）
         1545: DEBUG 打印
         1569: if attempt < retry_count - 1:
                 delay = (2 ** attempt) + random()                # random ∈ [0,1)：attempt0→1–2s, attempt1→2–3s, attempt2→4–5s
                 if stop_requested: if stop_requested.wait(delay) → return None    # 等待 delay 或被置位
                 else: sleep(delay)
         1576: if _is_region_blocked_text(_ai_error_text(e)):
                 print("   当前网络/代理地区不受支持（HTTP 403），请更换网络或代理节点后重试")   # 仅提示，不中断
         1578: print(f"AI调用失败: {_ai_error_summary(e, limit=200)}")   # 注意此处 limit=200，不是 160
         1579: logger.error(f"详细错误: {str(e)}", exc_info=True)
return None                                                     # 1581
```

**终止性**：内层循环每次 `continue` 都消耗一个有限资源：图片降级 1 次、字段降级 ≤2 次、预算减半 `log2(初始/4096)` 次。

### 1.10 控制台/调试输出（可选复刻，均为 `print`）

- 1459–1472（DEBUG 请求）：`"\n" + "="*60`、`" [DEBUG] API 请求详情"`、`f"   base_url: {base_url}"`、`f"   model:    {model}"`、`f"   temperature: {temperature}"`、`f"   max_tokens:  {max_tokens}"`、`f"   消息条数: {n}"`、每条 `f"   [{i}] {role}: {preview}"`（`preview = content[:300] + "..." if len(content) > 300 else content`；content 为数组时会直接打印 list 的 repr）、`"="*60 + "\n"`。
- 1513–1520（DEBUG 响应）：`" [DEBUG] API 响应详情"`、`f"   model:        {response.model}"`、`f"   finish_reason:{finish_reason}"`、`f"   usage:        {response.usage}"`、`f"   answer:       {answer[:500]}{'...' if len(answer) > 500 else ''}"`。
- 1545–1567（DEBUG 异常）：异常类型/信息、`e.response.status_code`/`dict(e.response.headers)`/`e.response.text[:1000]`、`e.body`、`e.status_code`、`traceback.print_exc()`。

---

## 2. 官方答案接口（`unipus_helper/answer_api.py`）

### 2.1 常量（31–58）

| 名称 | 值 | 行号 |
|---|---|---|
| `DEFAULT_SECRET` | `"a824b379f126b8b7aa5e33dee83fb0a05aa7462c"` | 31 |
| `ISSUER` | `"c4f772063dcfa98e9c50"` | 33 |
| `DEFAULT_HOST` | `"https://ucontent.unipus.cn"` | 34 |
| `PLACEHOLDER_OPEN_ID` | `"0" * 32`（32 个字符 '0'） | 36 |
| `KEY_PREFIX` | `"1a2b3c4d"` | 38 |
| `CIPHER_PREFIX` | `"unipus."` | 39 |
| `MIN_REQUEST_INTERVAL` | `0.8`（秒） | 41 |
| `RETRY_DELAYS` | `(1.0, 3.0)` | 43 |
| `MAX_CACHE_ENTRIES` | `500` | 45 |
| `_CN_TZ` | `UTC+8` | 47 |
| `ANSWER_API_PATH` | `"/course/api/v3/answer/{instance}/{node}/default"` | 58 |
| `CODE_MESSAGES` | `{0:"成功", 2:"该任务没有答案记录（taskId 可能取成了祖先节点）", 100100:"用户不存在（openId 不是 32 位十六进制）", 100200:"请求参数无效（openId 为空）"}` | 60–65 |

正则（`re.I` 已标注）：
```text
49  HEX32_PATTERN        = ^[0-9a-fA-F]{32}$
50  HEX_SEGMENT_PATTERN  = ^[0-9a-f]{12,}$           (re.I)
51  COURSEWARE_NODE_PATTERN = ^[a-zA-Z]\d+[a-zA-Z0-9_-]*$
52  INSTANCE_PATTERN     = ^course-[A-Za-z0-9:._+-]{1,180}$
53  NODE_PATTERN         = ^[A-Za-z0-9_-]{2,128}$
54  _SAFE_HOSTNAME_PATTERN = ^[a-z0-9.-]+$
55  _CONTROL_CHAR_RE     = [\x00-\x1f\x7f]
56  _URL_IN_TEXT_RE      = [a-z][a-z0-9+.-]*://[^\s'"<>()]+      (re.IGNORECASE)
57  _JWT_IN_TEXT_RE      = \beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b
```

### 2.2 错误类型（68–73）
- `AnswerApiError(RuntimeError)`：本机侧失败（解密、签名等）。
- `AnswerApiDependencyError(AnswerApiError)`：缺少依赖（requests / pycryptodome）。
Rust 建议：`enum AnswerApiError { Message(String), Dependency(String) }`。

### 2.3 基础工具（83–116）
- `_b64u(raw: &[u8]) -> String`：base64url 无填充（`urlsafe_b64encode().rstrip('=')`）。
- `is_valid_open_id(v) -> bool`：`str` 且 `HEX32_PATTERN.match(v.strip())`。
- `normalize_open_id(v) -> String`：`str(v or "").strip()` 合法则原样，否则 `PLACEHOLDER_OPEN_ID`。
- `mask_open_id(v) -> String`：空 → `"(空)"`；否则 `text[:4] + "…"`（`len>4`）或 `"…"`。
- `_is_valid_instance(v) -> bool`：str、strip 非空、不含 `".."`、`INSTANCE_PATTERN.fullmatch(text)`。
- `_is_valid_node(v) -> bool`：str、strip 非空、不含 `".."`、`NODE_PATTERN.fullmatch(text)`。

### 2.4 主机校验 `validate_answer_api_host(host, *, restrict_to_unipus=False) -> Result<String>`（119–170）

按顺序，任一失败抛 `ValueError`（消息逐字）：
1. 非 str → `"答案接口地址必须是字符串"`
2. `host.strip()` 为空 → `"答案接口地址为空"`
3. 含控制字符 `_CONTROL_CHAR_RE` 或任意 `ch.isspace()` → `"答案接口地址包含非法控制或空白字符"`
4. `urlsplit(cleaned).scheme.lower() != "https"` → `"答案接口仅允许使用 https:// 协议"`
5. `parsed.username / password` 非空，或 netloc 含 `"@"` → `"答案接口地址不允许包含内嵌凭据"`
6. 有 query 或 fragment → `"答案接口基地址不允许包含查询串或片段"`
7. `parsed.path not in ("", "/")` → `"答案接口基地址不允许包含自定义路径"`
8. 无 hostname → `"答案接口地址缺少主机名"`
9. `ipaddress.ip_address(hostname)` 成功 → `is_ip=True`；`restrict_to_unipus && is_ip` → `"答案接口不允许直接指向 IP 地址"`
10. `parsed.port` 解析 `ValueError` → `"答案接口端口无效"`；port 非 None 且 `not (1 <= port <= 65535)` → `"答案接口端口超出合法范围"`
11. 归一化：
    - IP：`host_norm = "[{hostname}]" if ":" in hostname else hostname`（IPv6 加方括号）
    - 域名：`hostname.encode("idna").decode("ascii")` 失败 → `"答案接口主机名 IDNA 编码无效"`；`host_norm = ascii.rstrip(".").lower()`；为空 / 含 `".."` / 不匹配 `_SAFE_HOSTNAME_PATTERN` → `"答案接口主机名包含非法字符"`
12. `restrict_to_unipus && not (host_norm == "unipus.cn" or host_norm.endswith(".unipus.cn"))` → `f"答案接口仅允许访问 *.unipus.cn 域名，已拒绝：{host_norm}"`
13. 返回 `f"https://{host_norm}:{port}"`（有 port）或 `f"https://{host_norm}"`。**无尾部斜杠**。

### 2.5 脱敏 `_redact_error_text(text, *, secrets=()) -> String`（173–196）
1. 对每个 `secret`：`len(str(secret)) >= 6` 时 `replace(value, "<redacted>")`。
2. `_URL_IN_TEXT_RE` 命中的 URL 替换为 `f"{scheme or 'https'}://{hostname or '<host>'}{path[:61]+'...' if len(path)>64 else path}{'?<redacted>' if query else ''}"`；异常 → `"<redacted-url>"`。
3. `_JWT_IN_TEXT_RE` 命中 → `"<redacted-jwt>"`。

### 2.6 自签 JWT `build_token(open_id=PLACEHOLDER, secret=DEFAULT_SECRET, issuer=ISSUER, expires_ms=None, now=None) -> String`（199–229）
```python
if not secret: raise AnswerApiError("答案接口签名密钥为空")
clock = time.time() if now is None else float(now)
ttl = 31536000000 if expires_ms is None else int(expires_ms)        # 365 天（毫秒）
header  = {"typ": "JWT", "alg": "HS256"}
payload = {"open_id": normalize_open_id(open_id), "iss": issuer, "name": "", "email": "",
           "administrator": False, "exp": int(clock * 1000) + ttl, "aud": "edx.unipus.cn"}
signing = b64u(json(header, separators=(",",":"))) + "." + b64u(json(payload, separators=(",",":")))
signature = HMAC_SHA256(key=secret.utf8, msg=signing.utf8)
return signing + "." + b64u(signature)
```
- JSON 为紧凑格式、键按上述插入顺序（服务端只校验签名 + iss + open_id 格式；键序影响签名字节但测试会用同样方式重算，保持一致即可）。
- 放入请求头 `x-annotator-auth-token`。

### 2.7 播放器地址解析 `parse_player_url(url) -> (instance, node)`（232–270）
```python
text = str(url or "").strip(); if not text: raise ValueError("播放器地址为空")
parts = urlsplit(text)
fragment = unquote(parts.fragment or "")
frag_path = fragment.split("?", 1)[0]
segments = [seg for seg in re.split(r"[/?#]", frag_path) if seg]
instance = next((seg for seg in segments if _is_valid_instance(seg)), "")
if not instance:                                   # 回退查询串
    query = parse_qs(parts.query)
    for key in ("courseInstanceId", "course_instance_id", "courseId"):
        for value in query.get(key, []):
            if _is_valid_instance(str(value).strip()): instance = str(value).strip(); break
        if instance: break
if not instance: raise ValueError("地址里找不到课程实例 id（course-…）")
hexes = [seg for seg in segments if HEX_SEGMENT_PATTERN.match(seg) and _is_valid_node(seg)]
if hexes: return instance, hexes[-1]                # 最后一个 12+ 位 hex 段
if "courseware" in segments:
    tail = segments[segments.index("courseware") + 1:]
    nodes = [seg for seg in tail if COURSEWARE_NODE_PATTERN.match(seg) and _is_valid_node(seg)]
    if nodes: return instance, nodes[-1]
raise ValueError("地址里找不到 taskId（12 位以上的 hex 段）")
```
注意：fragment 经 `unquote`，`%2B→+`，而 `+` 不会被转为空格，故 `course-v2:demo+101` 合法。

### 2.8 openId 提取
- `open_id_from_token(token) -> Option<String>`（273–292）：`unquote(str(token).strip())`；`lower().startswith("bearer ")` → 去掉前 7 字符再 strip；按 `.` 分段需 ≥2 段；`parts[1]` 补 `=` 到 4 的倍数后 base64url 解码 → JSON（任何异常 → None）；非 dict → None；按 `"openId","open_id","openid","openID"` 顺序取第一个 `is_valid_open_id` 的值 → `.strip()`。
- `read_open_id(driver) -> Option<String>`（295–305）：`driver is None → None`；`driver.get_cookie("jwt")` 异常 → None；cookie 为空 → None；否则 `open_id_from_token(cookie["value"] or "")`。

### 2.9 AES 解密 `load_aes()`（308–319）与 `decrypt_answers(data: &str, k: &str) -> Vec<JsonMap>`（322–346）
- `load_aes`：`UNIPUS_ANDROID=="1"` → `unipus_helper.android_crypto.AES`；否则 `Crypto.Cipher.AES`；导入失败 → `AnswerApiDependencyError("缺少 pycryptodome 依赖，无法解密答案，请运行 `pip install -r requirements.txt` 安装")`（原文用反引号包住命令）。
- `decrypt_answers`：
  1. 非 str 或不以 `"unipus."` 开头 → `AnswerApiError("答案密文格式不正确（缺少 unipus. 前缀）")`
  2. `key = ("1a2b3c4d" + k).utf8`；`len(key) != 16` → `AnswerApiError(f"AES 密钥长度异常（{len} 字节），k={k!r}")`
  3. `raw = bytes.fromhex(data[7:])` 失败 → `"答案密文不是合法 hex"`
  4. `raw` 为空或 `len % 16 != 0` → `"答案密文长度不是 AES 分组（16 字节）的整数倍"`
  5. `AES-128-ECB decrypt(raw).rstrip(b"\x00")`（去掉所有尾部 0x00 填充）；`ValueError` → `"答案密文 AES 解密失败"`
  6. UTF-8 解码 + JSON 解析失败 → `"答案明文不是合法 JSON（k 可能已轮换）"`
  7. 非数组 → `"答案明文不是数组"`
  8. 返回 `[item for item in payload if isinstance(item, dict)]`
- 加密约定（供测试/联调）：明文 = `json.dumps(items, ensure_ascii=False).utf8`，零填充到 16 倍数，密文 = `"unipus." + hex(cipher)`；k 为 8 位日期串 `YYYYMMDD`（北京时间）。

### 2.10 答案结构展平
**`child_answers(item) -> Option<Vec<Vec<String>>>`（349–390）**：
```python
if not dict(item): return None
raw = item.get("answer")
payload = json.loads(raw or "{}") if isinstance(raw,str) [ValueError→None]
       else raw if isinstance(raw,dict) else {}
if not dict(payload): return None
children = payload.get("children")
if children is None: return []
if not list(children): return None
result = []
for child in children:
    if not dict(child): return None
    values = child.get("answers")
    if values is None:                       result.append([])
    elif isinstance(values,str):              result.append([values.strip()] if values.strip() else [])
    elif isinstance(values,(list,tuple)):     result.append([str(v).strip() for v in values if v is not None and str(v).strip()])
    else:                                     result.append([str(values).strip()])
return result
```
**`flatten_items(items) -> Vec<Option<String>>`（393–402）：对每个 item，`child_answers` 为 None 则跳过该大题；否则每个小题组取 `answers[0]`（空组 → None）。
**`is_objective_answers(values) -> bool`（405–409）：`values` 为假（None/空）→ False；否则 `all(answer 非空)`。

### 2.11 HTTP 会话
- `_NoRedirectHandler`（415–417）：`redirect_request` 返回 None → **禁止任何 3xx 重定向**。
- `_UrllibResponse`（420–426）：`status_code: int`、`json() = json.loads(body.utf8)`。
- `_UrllibSession.get(url, *, headers=None, timeout=30.0, allow_redirects=False)`（429–451）：用带 `_NoRedirectHandler` 的 opener 发 GET；`status = resp.status or resp.getcode() or 0`；`HTTPError` → 读 body（异常则 `b""`）、**finally 关闭句柄**、返回 `(exc.code or 0, body)`；其它异常（URLError 等）向上抛。
- `_session(session=None)`（454–467）：显式 session 优先；否则惰性 `import requests`；缺模块 → `AnswerApiDependencyError("缺少 requests 依赖，无法访问答案接口")`。生产路径使用 `requests`。
- `_call_session_get(boss, url, headers, timeout)`（470–484）：检查 `boss.get` 签名是否含 `allow_redirects` 形参或 `**kwargs`；是 → `get(url, headers=, timeout=, allow_redirects=False)`，否则 `get(url, headers=, timeout=)`。Rust 中统一为「GET + 禁重定向 + timeout」。

### 2.12 `fetch_answers` 状态机 ★（487–584）

签名：`fetch_answers(instance, node, open_id=PLACEHOLDER_OPEN_ID, *, secret=DEFAULT_SECRET, host=DEFAULT_HOST, timeout=30.0, session=None, retries=2, sleep=None, log=None) -> Result`
返回结构：
- 成功：`{"ok": true, "code": 0, "k": str, "publish_version": body.publish_version|None, "items": Vec<Dict>, "flat": Vec<Option<String>>}`
- 失败：`{"ok": false, "code": int, "message": str}`，部分附带 `"http_status"`、`"k"`、`"missing_dependency": true`

```text
502: instance/node strip 后任一为空        → {ok:false, code:-1, message:"课程实例或任务节点为空"}
506: !_is_valid_instance || !_is_valid_node → {ok:false, code:-1, message:"课程实例或任务节点格式非法"}
509: validate_answer_api_host 失败         → {ok:false, code:-1, message:<校验错误原文>}
512: _session() 抛 AnswerApiDependencyError → 向上抛（不捕获）
514: build_token 抛 AnswerApiError         → {ok:false, code:-1, message:<原文>}
518: url = safe_host + "/course/api/v3/answer/" + quote(instance, safe=":-_.+") + "/" + quote(node, safe="-_") + "/default"
522: headers = {"x-annotator-auth-token": token, "Accept": "application/json"}
527: attempts = max(0, int(retries)) + 1      # 默认 3 次
529: sensitive = (secret, open_id, token)
for attempt in 0..attempts:
    try: response = GET(url, headers, timeout)
    catch exc: last_error = _redact_error_text(f"{type(exc).__name__}: {exc}", secrets)      # 重试
    else:
        status = int(response.status_code or 0)
        if status == 200:
            body = response.json()   # 失败 → {ok:false, code:200, message:"响应不是 JSON"}（不重试）
            非 dict                → {ok:false, code:200, message:"响应结构异常"}
            code = body.get("code")
            code != 0              → {ok:false, code, message: body.message or CODE_MESSAGES.get(code,"未知错误")}
            k = str(body.get("k") or "")
            items = decrypt_answers(str(body.get("data") or ""), k)
                AnswerApiDependencyError → {ok:false, code:0, message, k, missing_dependency:true}
                AnswerApiError         → {ok:false, code:0, message, k}
            → {ok:true, code:0, k, publish_version, items, flat: flatten_items(items)}
        last_error = f"HTTP {status}"
        300 <= status < 400       → {ok:false, code:status, http_status, message:f"HTTP {status}（答案接口拒绝重定向）"}   # 不重试
        status in (400,401,403,404) → {ok:false, code:status, http_status, message:f"HTTP {status}（签名、iss 或任务标识不正确）"}  # 不重试
        status < 500              → {ok:false, code:status, http_status, message:f"HTTP {status}"}    # 其余 4xx/0/2xx 不重试
        # 仅 status >= 500 落到这里 → 重试
    if attempt < attempts-1:
        delay = RETRY_DELAYS[min(attempt, len(RETRY_DELAYS)-1)]    # 1.0, 3.0
        log?(f"    答案接口请求失败（{last_error}），{delay:.0f}s 后重试")
        sleep(delay)
→ {ok:false, code:-1, message:f"请求失败：{last_error}"}
```

### 2.13 本地缓存 `AnswerCache`（590–722）
- `default_cache_path()`：`unipus_helper.paths.PROJECT_ROOT/.cache/answer_api.json`，导入失败回退 `<包目录父目录>/.cache/answer_api.json`。
- `today_stamp(moment=None)`：`datetime.fromtimestamp(ts, tz=UTC+8).strftime("%Y%m%d")`。
- `_is_date_stamp(v)`：长度 8、全数字、`strptime("%Y%m%d")` 成功。
- `task_key(instance,node) = f"{instance}|{node}"`。
- `VERSION = 1`；文件格式：`{"version": 1, "entries": {task_key: {"k": str, "publish_version": Any, "ts": int(秒), "items": [dict,...]}}}`。
- `_read()`：未启用 → `{}`；打开/解析任何异常 → `{}`；`version != 1` → `{}`；`entries` 非 dict → `{}`。
- `_write(entries)`：未启用直接返回；`mkdir -p`；同目录 `mkstemp(prefix=f".{name}.", suffix=".tmp")` 写入（`ensure_ascii=False`）后 `os.replace` 原子覆盖；失败则删除临时文件、静默。
- `get(instance, node, *, k=None, moment=None) -> Option<Entry>`：`stamp = k or today_stamp(moment)`（即**只命中当天 k**）；entry 非 dict → None；`entry.k != stamp` → None；`items` 非非空 list → None。
- `put(instance, node, *, k, items, publish_version=None, moment=None)`：`today = today_stamp(moment)`；**仅剔除 k 是合法日期且严格早于 today 的条目**（避免零点前后旧 k 误清当天）；写入 `{"k": k, "publish_version", "ts": int(time.time()), "items": list(items)}`；若 `len > max_entries`（500）按 `ts` 升序保留最新 `max_entries` 条。
- `clear() -> bool`：未启用 → False；否则写 `{}` → True。
- 全部 `get/put/clear` 持锁。

### 2.14 `OfficialAnswerProvider` 状态机 ★（728–1036）

**`_truthy(value, default=True)`（728–738）**：None → default；bool → 自身；int/float → `bool(v)`；字符串 strip.lower 后 `""/"none"/"null"` → default；否则 `not in ("0","false","no","off","disabled","disable")`。

**构造**（749–790），配置字段与默认：
| 字段 | 来源 | 默认 |
|---|---|---|
| `enabled` | `_truthy(config.answer_api_enabled)` | `True` |
| `secret` | `config.answer_api_secret.strip()` | `DEFAULT_SECRET` |
| `host` | `config.answer_api_host.strip()` | `DEFAULT_HOST` |
| `timeout: f64` | `float(config.answer_api_timeout or 30)`，解析失败 30，再 `min(120, max(5, t))` | `30.0` |
| `log` / `_sleep` / `_clock` | 可注入 | `print` / `time.sleep` / `time.time` |
| `_session` | 可注入 | `None`（走 requests） |
| `_configured_open_id` | `config.answer_api_open_id.strip()` | `""` |
| `cache` | 可注入，否则 `AnswerCache(enabled=_truthy(config.answer_api_cache))` | 启用 |

状态字段（774–790）：`instance=""`、`node=""`、`task_url=""`、`k=""`、`publish_version=None`、`items=[]`、`flat=[]`、`open_id=""`、`open_id_source=""`、`active=false`、`abandoned=false`、`reason= "尚未准备" if enabled else "已在配置里关闭官方答案接口"`、`_cursor=0`、`_last_request=0.0`、`_aes_checked=false`、`_disabled_reason=""`、`stats={"requests":0,"cache_hits":0,"used":0,"fallback":0}`。

**只读属性**：`item_count=len(items)`；`remaining = max(0, len(flat)-cursor) if flat else 0`；`remaining_items = max(0, len(items)-cursor) if items else 0`；`task_key = task_key(instance,node) if instance and node else ""`。
**`snapshot()`（809–824）**：`{enabled, active, abandoned, reason, instance, node, k, items:len, flat:len, cursor, open_id: mask_open_id(open_id), open_id_source, stats: copy}`。

**`_resolve_open_id(driver)`（827–838）**：配置值合法 → `source="config"`；否则 cookie 取到 → `"cookie"`；否则 `PLACEHOLDER_OPEN_ID`、`"placeholder"`。

**`_throttle()`（840–844）**：`elapsed = clock - _last_request`；若 `0 < elapsed < 0.8` → `sleep(0.8 - elapsed)`；`_last_request = clock()`。

**`_disable_for_dependency(reason)`（846–850）**：`_disabled_reason = reason`、`enabled=false`、`reason=_disabled_reason`、`log(f"    官方答案接口已停用：{reason}")`。

**`_ensure_aes_ready() -> bool`（852–867）**：已有 `_disabled_reason` → `reason=`之，False；`_aes_checked` 已真 → True；置 `_aes_checked=true`；`load_aes()` 成功 → True；`AnswerApiDependencyError` 或 `AnswerApiError` → `_disable_for_dependency(str(exc))`，False。

**`prepare(url=None, driver=None, candidates=None) -> bool`（869–964）**：
```text
1.  reset()
2.  !enabled → reason = _disabled_reason or "已在配置里关闭官方答案接口"; return false
3.  urls = [url.strip] + ([driver.current_url] if driver) + [c.strip for c in candidates]     # 跳过空串
    依序 parse_player_url，第一个成功者胜出；parse_error 记录第一个错误消息
    全部失败 → reason = f"未能从当前地址解析任务：{parse_error or '地址为空'}"; return false
4.  instance/node/task_url 赋值；_resolve_open_id(driver)
5.  cached = cache.get(instance, node)  命中:
       items = [dict 过滤]; flat = flatten_items(items); k = cached.k; publish_version
       active = bool(items); reason = "命中本地缓存" or "缓存内容为空"; stats.cache_hits += 1
       active 时 log(f"    官方答案已就绪（命中缓存）：{len(items)} 个大题 / {len(flat)} 个小题")
       return active
6.  !_ensure_aes_ready() → active=false; return false
7.  _throttle(); stats.requests += 1
    result = fetch_answers(instance, node, open_id, secret, host, timeout, session, log, sleep)
      AnswerApiDependencyError → _disable_for_dependency(str); active=false; return false
      其它 Exception           → reason = _redact_error_text(f"答案接口异常：{type}: {exc}", secrets=(secret, open_id)); active=false; return false
8.  !result.ok → reason = result.message or "答案接口未返回答案"; 若 missing_dependency → _disable_for_dependency(reason); active=false; return false
9.  items/flat/k/publish_version 赋值; active = bool(items); reason = "已取到答案" or "接口返回空答案"
    active → cache.put(instance, node, k, items, publish_version); log(f"    官方答案已就绪：{len(items)} 个大题 / {len(flat)} 个小题")
    return active
```

**取答案**：
- `answers_at(index) -> Option<Vec<Vec<String>>>`（967–970）：`active && 0 <= index < len(items)` → `child_answers(items[index])`。
- `peek_aligned(child_count, lookahead=2) -> Option<(usize, Vec<Vec<String>>)>`（972–983）：`!active || abandoned || child_count <= 0` → None；`limit = min(len(items), cursor + max(0, lookahead) + 1)`；对 `index in [cursor, limit)`：`values = child_answers(items[index])`，`values is None || len != child_count` 跳过；首个匹配返回 `(index, values)`。不推进游标。
- `answers_for(group_index: Option<i64>, child_count, lookahead=2)`（985–996）：守卫同上；若 `group_index` 存在且 `>= 0`：`values = answers_at(group_index)`；若 `values` 非空且 `len == child_count`：**客观题**（`is_objective_answers`）→ 返回 `(group_index, values)`，**主观题 → 直接返回 None（不回退对齐，防止偷用下一组）**。否则 `peek_aligned(child_count, lookahead)`。
- `consume(index)`（998–1001）：`_cursor = max(_cursor, index+1)`；`stats.used += 1`。
- `mark_fallback()`：`stats.fallback += 1`。
- `abandon(reason="")`（1006–1011）：`abandoned=true`；`reason` 非空则覆盖 `reason` 并 `log(f"    官方答案接口本任务停用：{reason}；剩余题目交回 AI")`。
- `reset()`（1013–1025）：清空 `instance/node/task_url/k/publish_version/items/flat/open_id/open_id_source`，`active=false`、`abandoned=false`、`_cursor=0`。**不重置** `stats/_last_request/_aes_checked/_disabled_reason/reason`。

**`describe() -> String`（1028–1036）**：
- `!enabled` → 有 `_disabled_reason`：`f"官方答案接口已停用（{_disabled_reason}）"`；否则 `"官方答案接口已关闭"`
- `!active` → `f"官方答案接口未命中（{reason}）"`
- 否则 `f"官方答案接口就绪：{instance}/{node}，{len(items)} 个大题，游标 {_cursor}，k={k}"`

### 2.15 与主流程的集成（`UnipusAI_Helper.py`，上下文）
- 13999：每个 solver 一个 `OfficialAnswerProvider(config, log=print)`。
- `_answer_api_provider()` 14003–14012：`enabled && active && !abandoned` 才返回 provider。
- `_answer_api_prepare()` 14030–14050：先将 `stats.used/fallback` 置 0，再 `prepare(driver, candidates=当前URL+ipublish iframe src)`。
- `_answer_api_align()` 14215–14236：`counts = [slot_count] if slot_count == q_count else [slot_count, q_count]`；对每个 `>0` 且未试过的 count：`answers_for(group_index, count)`（group_index 有值）或 `peek_aligned(count)`；首个可转换者胜出。
- 老播放器 `_answer_api_page_answers` 14293–14314：含不支持题型 → `abandon('本页含接口未覆盖的题型')`；对齐失败 → `mark_fallback(); abandon('本页题目无可用官方答案（主观题或结构不匹配）')`；成功 → `consume(index)`。
- 新播放器 `_answer_api_publish_answers` 14316–14332：不支持题型或对齐失败 → 仅 `mark_fallback()`（不 abandon）；成功 → `consume(index)`。

### 2.16 命令行 `_main(argv)`（1042–1092）
参数：`--url / --instance / --node / --open-id(default "") / --no-cache / --json`。退出码：解析失败或缺参 → 2；接口失败 → 1（打印 `f"接口失败：code={code} {message}"`）；成功 0。默认逐行打印 `课程实例:`、`任务节点: … (k=…, publish_version=…)`、`大题 n: m 个小题`、`小题 n: <答案 或 '<无答案，走 AI>'>`；`--json` 输出 `{"instance","node","k","publish_version","items"}`（indent=2）。

---

## 3. 目标正确率控分算法（`unipus_helper/accuracy_control.py`）

### 3.1 常量与正则
`OBJECTIVE_TYPE_NAMES`（9–24）= `{"SINGLE_CHOICE","LISTENING_CHOICE","VIDEO_CHOICE","VOCABULARY_TEST","MULTIPLE_CHOICE","TRUE_FALSE","SORTING","MATCHING","PARAGRAPH_MATCH","LINK_MATCH","DROPDOWN_SELECT","BANKED_CLOZE","FILL_IN","LISTENING_FILL_IN"}`

```text
26  _RANGE_PATTERN = ^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$
29  _ANSWER_LABEL_PATTERN  = (?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)
30  _NUMBER_PREFIX_PATTERN = (?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]
32  _TF_DELIM_EN  = (?=$|[\s,.;:：，。、!！)）\]（(—\-])
33  _TF_DELIM_ZH  = (?=$|[，。、；：,.;:!?！？)）\]（(—\-])
34  _TF_LABELED_RE = (?:^|\n)\s*(?:答案|Answer)\s*[：:]\s*(.+)                         (re.I)
35  _TF_INDEX_PREFIX_RE = ^(?:[\(\（]\s*\d+\s*[\)\）]|\d+\s*[.、:：)）\]])\s*
36  _TF_WHITESPACE_RE = \s+
37  _TF_LEADING_EN_RE    = ^(TRUE|FALSE|T|F)(?=$|[\s,.;:：，。、!！)）\]（(—\-])        [LA]
38  _TF_LEADING_NEG_RE   = ^(?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)
39  _TF_LEADING_FALSE_RE = ^(?:错误|错|否|×|不对|假)(?=$|[，。、；：,.;:!?！？)）\]（(—\-])   [LA]
40  _TF_LEADING_TRUE_RE  = ^(?:正确|对|是|√|真)(?=$|[，。、；：,.;:!?！？)）\]（(—\-])       [LA]
41  _TF_NEG_ANYWHERE_RE  = (?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)
42  _TF_NEG_EN_RE = \b(?:NOT\s*[-_]?\s*(?:TRUE|T)|ISN['’]?T\s+TRUE|UNTRUE|INCORRECT|FALSE)\b
43  _TF_NUM_PREFIX_RE = ^[\d\s.、):：\]]+
44  _TF_WORD_RE = (?<![A-Z])(TRUE|FALSE|T|F)(?![A-Z])                                   [LA]
121 _INVISIBLE_OR_CTRL_RE = [\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\x00-\x08\x0b\x0c\x0e-\x1f\x7f]+
```

### 3.2 目标解析 `parse_target_accuracy(raw) -> (low, high, canonical)`（54–79）
```python
if raw is None or (str 且 strip 后为空): return (100.0, 100.0, "100")
if isinstance(raw, bool): raise ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")
if isinstance(raw, (int, float)):
    val = float(raw); not finite or not 0<=val<=100 → raise ValueError("目标正确率必须是 0–100 之间的数值")
    val = round(val, 2); return (val, val, _fmt_number(val))
text = str(raw).strip(); m = _RANGE_PATTERN.match(text) or raise ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")
low = float(m[1]); high = float(m[2]) if m[2] else low
not (finite both) → ValueError("目标正确率必须是 0–100 之间的数值")
not (0 <= low <= high <= 100) → ValueError("目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100")
low, high = round(low,2), round(high,2)
canonical = _fmt_number(low) if low == high else f"{_fmt_number(low)}-{_fmt_number(high)}"
```
**`_fmt_number(v)`（47–51）**：`r = round(v, 2)`；`r.is_integer() → str(int(r))`；否则 `f"{r:g}"`（去尾零的最短通用格式；Rust 需自实现去尾零逻辑）。

### 3.3 阈值 `effective_score_threshold(score_threshold, target_range, *, is_record_or_subjective, record_score_threshold, tolerance=10.0) -> f64`（82–95）
```python
if is_record_or_subjective: return float(record_score_threshold)
low, high = target_range
if low >= 100.0 and high >= 100.0: return float(score_threshold)
return min(float(score_threshold), max(0.0, float(low) - 10.0))
```
调用点 `_score_is_abnormal`（12727–12738）：`score < threshold`。

### 3.4 答案文本解析器（控分前置）

**`_clean_extracted(answer)`（103–108）**：依次
1. 去开头 `re.sub(rf"^{_ANSWER_LABEL_PATTERN}\s*[：:]\s*", "", text, flags=re.I)`
2. 去开头编号 `re.sub(rf"^(?:{_NUMBER_PREFIX_PATTERN})\s*", "", text.strip(), re.I)`
3. 去结尾标签 `re.sub(rf"\s*{_ANSWER_LABEL_PATTERN}\s*[：:]\s*$", "", text.strip(), re.I)`；最后 `strip()`

**`_parse_choice_letters(answer, valid_letters) -> Vec<String>`（111–118）**：
去前缀 `^\s*(?:单选题|多选题)\s*[：:]\s*` → `_clean_extracted(..).rstrip(".。").upper()` → 须 `fullmatch` `[A-Z][A-Z\s,，、/;&+]*` 否则 `[]` → `letters = 去重保序的 [A-Z]`（`dict.fromkeys`）→ `valid = {大写}` → `letters 非空 且 set(letters) ⊆ valid` 才返回。

**`_normalize_tf(answer) -> "T"|"F"|""`（126–161）**：
```text
raw = strip(_INVISIBLE_OR_CTRL_RE.sub("", str(answer or "")));  空 → ""
若 _TF_LABELED_RE 有匹配 → raw = 最后一个匹配的 group(1).strip()
stripped = strip(_TF_INDEX_PREFIX_RE.sub("", raw));  compact = 去全部空白;  upper = stripped.upper()
1) _TF_LEADING_EN_RE.match(upper)        → "T" if group(1) ∈ {TRUE,T} else "F"
2) _TF_LEADING_NEG_RE.match(compact) or _TF_LEADING_FALSE_RE.match(compact) → "F"
3) _TF_LEADING_TRUE_RE.match(compact)    → "T"
4) _TF_NEG_ANYWHERE_RE.search(compact) or "错误" in compact
   or compact.rstrip("。.") in ("错","否","×","不对","假","不是") or _TF_NEG_EN_RE.search(upper) → "F"
5) "正确" in compact or compact.rstrip("。.") in ("对","是","√","真") → "T"
6) text = _TF_NUM_PREFIX_RE.sub("", upper); m = _TF_WORD_RE.search(text);  无 → "";  "T" if m[1] ∈ {TRUE,T} else "F"
```

**`_parse_sorting_order(answer, valid_letters) -> Vec<String>`（164–185）**：
`valid` 大写去空；空 → `[]`。`upper = answer.upper()`。
- `fullmatch(r"\s*\d+\s*[.、:：\)\]]\s*([A-Z][A-Z\s,，、;；>→-]*)\s*")` 命中 → `upper = group(1)`
- `numbered = findall(r"\d+\s*[.、\)\]]\s*([A-Z])\b")`；`candidates = numbered or findall(r"\b([A-Z])\b")`
- 若 `len(candidates) < len(valid)`：对 `findall(r"[A-Z]+")` 的每个 chunk，取 `[ch for ch in chunk if ch in valid_set]`，首个 `len >= len(valid)` 者作为 candidates 并 break
- `order` = 按序去重且 `in valid_set` 的字母；`len(order) == len(valid)` 才返回，否则 `[]`

**`_parse_numbered_letters(answer, total, pool) -> Vec<String>`（188–205）**：
`valid = {str(x).upper() for x in pool if str(x).strip()}`；空或 `total<=0` → `[]`。
- `found: Map<int,str>`：`findall(r"(?:^|[\s,;，；])(\d{1,2})\s*[.、:：)）=\-]?\s*([A-Z])(?![A-Z])")` **[LA]**，`idx=num-1`，`0<=idx<total && letter in valid` → `setdefault`（首次优先）
- 有 found → `[found.get(i,"") for i in 0..total]`
- 否则 `seq = [ch for ch in findall(r"(?<![A-Z])([A-Z])(?![A-Z])") if ch in valid]` **[LA]**；`len(seq) >= total` → `seq[:total]`；否则 `(seq + [""]*total)[:total]`

**`_parse_link_pairs(answer, prompt_count, option_count) -> Vec<(usize, String)>`（208–220）**：`findall(r"(\d+)\s*[.\-:：)）]?\s*([A-Za-z])")`；`index=n-1`、`pos=ord(upper)-65`；越界或 index 重复则跳过；收集 `(index, 大写字母)`。

**`_parse_banked_values(answer, expected_count) -> Vec<String>`（223–293）**（记 `LABEL=_ANSWER_LABEL_PATTERN`、`NUM=_NUMBER_PREFIX_PATTERN`）：
```text
expected_count <= 0 → []
A. 文本规整：
   text = re.sub(rf"(?<!^)(?<![$\w])\s+((?:{LABEL}\s*[：:]\s*)?(?:{NUM}))", r"\n\1", answer.strip(), re.I)   [LA]
   text = re.sub(rf"^{LABEL}\s*[：:]\s*", "", text.strip(), re.I)
B. 编号 token 路径：token_re = (?<![\d.])(?:(?:空|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)|\.(?=\d+\.\d)|[、:：\)\]])  (re.I)  [LA]
   tokens = [(int(num), start, end) for finditer(text)]
   若 tokens 非空：cursor=0; 对 number in 1..=expected_count 取首个满足 token.start>=cursor 的 token；
       缺失 → 失败；否则 cursor = 该 token.end。
     成功后：values[n] = text[该 token.end .. 下一 token.start 或文末].strip() 去掉尾部 [\s,，;；]+；任一为空 → 失败。
     成功 → 返回 values
C. 逐空正则路径：result = [""]*n; label_prefix = (?:LABEL\s*[：:]\s*)?; next_prefix = (?<![$\w])(?:LABEL\s*[：:]\s*)?(?:NUM)   [LA]
   对 i in 1..=n：num_prefix = (?:(?:空\s*)?i\s*[.、:：\)\]]|Blank\s*i\s*[.、:：\)\]])
     m = search(rf"{label_prefix}{num_prefix}\s*(.*?)(?=\s*{next_prefix}\s*|$)", text, DOTALL|re.I)   [LA]
     命中 → result[i-1] = _clean_extracted(m[1]).replace("\n"," "); matched_any=true
   matched_any → 返回 result
D. 行路径：非空行 strip，去行首 (?:LABEL\s*[：:]\s*)?(?:NUM)\s*，跳过空行与纯数字行 ^\d+$，_clean_extracted；前 n 行填入 result；返回 result
```

**`_format_numbered(values) -> String`（296–304）**：对 `(idx, val)`：`text = str(val).strip()`（None → ""），空则跳过；分隔符 `". "` 若 `text[0].isdigit()` 否则 `"."`；拼 `f"{idx+1}{sep}{text}"`；以 `" "` 连接。

### 3.5 扰动
**`_mutate_word(word, rng) -> String`（340–361）**：
- `len >= 4`：`swap_positions = [i for i in range(1, len(word) - 2) if word[i].lower() != word[i+1].lower()]`（Python 半开区间，故 i 取 1..=len-3）；非空 → 随机选一 i 交换 `word[i]` 与 `word[i+1]`。
- `len >= 2`：`vowel_map = {"a":"e","e":"a","i":"o","o":"i","u":"a"}`；从末位向前找第一个元音字母替换（保持大小写）并返回；无元音：末字母非 `s` → 追加 `"S"`（全大写词）或 `"s"`；否则去掉末字母。
- `len == 1`：`"e"`（除非 word 是 `e/E` → `"a"`）。

**`_perturb_free_text(value, hint, rng) -> String`（307–337）**：
`raw = value.strip()`，空返回空。`prefix = hint.strip()`；若 `prefix` 非空且 `len(raw) > len(prefix)` 且 `raw[:len(prefix)].lower() == prefix.lower()` → `keep_prefix = raw[:len(prefix)]`，`mutable = raw[len(prefix):]`。
1. 若 `mutable` 含 `\d+` 且**不含任何字母**：首个数字串 `int+1` 替换。
2. 否则 `words = finditer(r"[A-Za-z]+")` 非空：取**最长**（`max` 取首个最大）单词 `_mutate_word`；若 `mutated.lower() != word.lower()` → 替换。
3. 否则追加后缀：`"s"`（`mutable.lower()` 不以 s 结尾）或 `"e"`。

**`_pick_wrong_blank_value(values, idx, hint, pool) -> String`（820–856）**：
`current = values[idx].strip()`，空返回 `""`。`prefix = hint.strip().lower()`；`is_numeric = 含数字 且 不含字母`。
`compatible(cand)`：非空、`cand.lower() != current.lower()`、数字性与 current 一致、若 `prefix` 非空则 `len(cand) > len(prefix) && cand.lower().startswith(prefix)`。
优先：`pool` 中兼容项随机 → 同大题其它空的值中兼容项随机 → `_perturb_free_text(current, hint, rng)`。

### 3.6 `AccuracyController` 状态机 ★（371–856）

**构造**：`AccuracyController(low=100.0, high=100.0, rng=None)`，`rng` 默认 `random.Random()`；`_debt: f64 = 0.0`。
`from_config_value(raw, rng)` = `AccuracyController(parse_target_accuracy(raw).0, .1, rng)`。
`enabled = low < 100.0 || high < 100.0`；`target_range=(low,high)`；`label = f"{fmt(low)}%"`（相等）或 `f"{fmt(low)}–{fmt(high)}%"`（en dash）；`reset() → _debt=0`。

**`plan_wrong_indices(total_items: usize, *, enforce_submit_floor=false) -> (HashSet<usize>, f64 rate)`（407–425）**：
```python
if !enabled or total_items <= 0: return (set(), 1.0)
rate = rng.uniform(low, high) / 100.0
if enforce_submit_floor:
    desired = int(round(total_items * (1.0 - rate)))        # banker's rounding!
    if low >= 60.0: max_wrong = (total_items * 2) // 5; wrong = max(0, min(desired, max_wrong))   # 最多 40%
    else:           wrong = max(0, min(total_items, desired))
    # 不更新 _debt
else:
    raw_wrong = total_items * (1.0 - rate) + _debt
    wrong = max(0, min(total_items, int(round(raw_wrong))))
    _debt = max(-1.0, min(1.0, raw_wrong - wrong))         # 债务夹在 [-1, 1]
chosen = rng.sample(0..total_items, wrong) if wrong > 0 else set()    # 不放回均匀
return (chosen, rate)
```

**`apply_to_blank_list(answers: &[String], *, hints=None, banked_options=None, enforce_submit_floor=false) -> (Vec<String>, changed)`（427–461）**（仅填空列表路径）：
1. 复制；`!enabled || answers 空` → `(values, 0)`
2. `valid_indices = 非空白项下标`；空 → `(values, 0)`
3. `(wrong_slots, rate) = plan_wrong_indices(len(valid_indices), …)`；空 → 返回
4. `target_indices = {valid_indices[slot]}`；`pool = banked_options 去空白`
5. 对 `target_indices` 升序：`hint = hints[idx]`（越界则 ""）；`new_val = _pick_wrong_blank_value(原始 values, idx, hint, pool)`；若 `new_val` 非空且 `lower != values[idx].strip().lower()` → 替换并 `changed += 1`
6. `changed>0` 时打印 `f"    正确率控制：目标 {label}（抽样 {rate*100:.0f}%），本批 {n_valid} 空，刻意错答 {changed} 空"`

**`apply_to_items(items: &[(q, ans)], *, enforce_submit_floor=false) -> (Vec<String>, changed_units)`（463–520）**：
1. `outputs = items.map(ans)`；`!enabled || items 空` → `(outputs, 0)`
2. 对每个 `(item_idx, (q, ans))`：`state = _inspect_item(q, ans)`；`None` 跳过；否则对 `state.perturbable` 每个 `sub_idx` 追加 `_AtomicEntry{item_idx, sub_idx, kind}`
3. `total_units = atomic_entries.len()`；0 → 返回
4. `(wrong_slots, rate) = plan_wrong_indices(total_units, …)`；空 → 返回
5. 按 `slot` 升序分组到 `selected_by_item[item_idx] = [sub_index...]`
6. 对每个 item：`(new_answer, delta) = _apply_item_perturbation(state, sub_indices, enforce_submit_floor, total_units, already_changed=changed_units)`；`delta>0 && new_answer 非空` → `outputs[item_idx] = new_answer; changed_units += delta`
7. `changed_units>0` 打印 `f"    正确率控制：目标 {label}（抽样 {rate*100:.0f}%），共 {total_units} 项客观小题，刻意错答 {changed_units} 项"`

**`_inspect_item(q, answer) -> Option<State>`（522–707）**：
```text
answer 空白 → None;  q_name = q.q_type.name;  不在 OBJECTIVE_TYPE_NAMES → None;  q.is_evaluation → None
单选类 (SINGLE_CHOICE|LISTENING_CHOICE|VIDEO_CHOICE|VOCABULARY_TEST):
    valid = [ (opt.letter or chr(65+idx)).upper() for idx,opt in enumerate(q.options) ]; len<2 → None
    letters = _parse_choice_letters(answer, valid); len != 1 → None
    → {kind:"single_choice", valid, current: letters[0], perturbable:[0]}
TRUE_FALSE: letter=_normalize_tf(answer) ∉ {T,F} → None;  → {kind:"true_false", current, perturbable:[0]}
MULTIPLE_CHOICE: valid 同上 (<2→None); letters = _parse_choice_letters; 空 → None
    → {kind:"multiple_choice", valid, current: letters, perturbable:[0]}
SORTING: valid 同上; order = _parse_sorting_order(answer, valid); len<2 → None;  → {kind:"sorting", order, perturbable:[0]}
MATCHING|PARAGRAPH_MATCH:
    inputs = q.inputs; blanks = q.banked_blanks; total = len(inputs) or len(blanks); <=0 → None
    MATCHING:        pool = [opt.letter.upper() for opt in q.options if opt.letter] or [x.upper() for x in q.banked_options] or list("ABCDEF")
    PARAGRAPH_MATCH: pool = [x.upper() for x in q.banked_options] or list("ABCDEFGHIJKLMNO")
    len(pool)<2 → None;  letters = _parse_numbered_letters(answer, total, pool); 全空 → None
    perturbable = [i for i,v in enumerate(letters) if v]
    → {kind:"letter_blanks", pool, values: letters, perturbable}
LINK_MATCH:
    link_items = q.link_items 中的 dict; prompts = side=="right"; options = side=="left"
    len(prompts)<1 || len(options)<2 → None;  pairs = _parse_link_pairs(answer, len(prompts), len(options)); 空 → None
    → {kind:"link_match", pairs, option_count: len(options), perturbable: 0..len(pairs)}
DROPDOWN_SELECT:
    blanks = q.banked_blanks; count = len(blanks) or int(q.answer_count or 0); <=0 → None
    values = _parse_banked_values(answer, count); len != count or 全空 → None
    global_pool = q.banked_options 去空白;  pools[i] = blanks[i]["options"] 去空白（若 blanks[i] 是 dict）否则 global_pool
    perturbable = [i for i,v in enumerate(values) if v.strip() and pools[i] 中存在 lower != v.strip().lower() 的项]
    空 → None;  → {kind:"dropdown", values, pools, perturbable}
BANKED_CLOZE|FILL_IN|LISTENING_FILL_IN:
    blanks = q.banked_blanks
    count = len(blanks)  若 (BANKED_CLOZE 且 blanks 非空)  否则 (int(q.answer_count or 0) or len(blanks));  <=0 → None
    values = _parse_banked_values(answer, count); len != count or 全空 → None
    hints[i] = blanks[i]["hint"] or ""（越界/非 dict → ""）;  pool = q.banked_options 去空白
    perturbable = [i for i,v in enumerate(values) if v.strip()];  空 → None
    → {kind:"text_blanks", values, hints, pool, perturbable}
其它 → None
```

**`_apply_item_perturbation(state, sub_indices, *, enforce_submit_floor, total_units, already_changed) -> (String, usize)`（709–818）**：
```text
single_choice : alts = valid  {current}; 空 → ("",0);  (rng.choice(alts), 1)
true_false    : ("F" if current=="T" else "T", 1)
multiple_choice: selected = current; unselected = valid  selected; choices = []
                 if len(selected) >= 2: drop = rng.choice(selected); choices += [selected  {drop}]
                 if unselected: add = rng.choice(unselected); choices += [selected + [add]]; if len(selected)==1: choices += [[add]]
                 choices 空 → ("",0);  ("".join(sorted(rng.choice(choices))), 1)
sorting       : pos = rng.randrange(len(order)-1); 交换 order[pos], order[pos+1];  (" ".join(order), 1)
letter_blanks : 对 idx∈sub_indices: alts = pool  {values[idx]}; 非空 → values[idx]=rng.choice(alts), changed++
                (_format_numbered(values), changed)
link_match    : option_letters = 'A'..'A'+option_count; used = pairs 的字母集; unused = 未使用者
                 targets = sub_indices
                 len(targets) >= 2: assigned = [pairs[i].1 for i in targets]; rotated = assigned[1:] + assigned[:1]  # 左旋一位
                     pairs[i] = (pairs[i].0, rotated[k]);  (" ".join(f"{idx+1}.{letter}"), len(targets))
                 len(targets) == 1: idx=targets[0]
                     unused 非空 → pairs[idx] = (idx0, rng.choice(unused)); (格式同上, 1)
                     否则 len(pairs) >= 2: max_wrong = (total_units*2)//5 if (enforce_submit_floor && low>=60.0) else total_units
                        already_changed + 2 <= max_wrong → other = rng.choice([i for i in 0..len(pairs) if i != idx]);
                        交换 pairs[idx] 与 pairs[other] 的字母 → (格式同上, 2)
                 其余 → ("", 0)
dropdown      : 对 idx: alts = pools[idx] 中 lower != values[idx].strip().lower() 者; 非空 → 随机替换, changed++  (_format_numbered, changed)
text_blanks   : 对 idx: new_val = _pick_wrong_blank_value(原始 values, idx, hints[idx], pool);
                   非空且 lower 不同 → 替换, changed++   (_format_numbered(values), changed)
```

### 3.7 调用上下文（`UnipusAI_Helper.py`）
- 12028–12031：`AccuracyController(config.target_accuracy_min, config.target_accuracy_max)`（默认 100/100）；`_accuracy_controller()` 12041–12054 懒建。
- `apply_to_*` 调用点：13241、14577、14715、16340 用 `enforce_submit_floor=False`；16904、16942 用 `True`（提交前兜底）。

---

## 4. 更新检查（`unipus_helper/update_check.py`）

### 4.1 常量（15–24）
```text
GITHUB_REPO        = "jason195421/UnipusAI-Helper-GUI-NEXT"
REPO_URL           = "https://github.com/" + GITHUB_REPO
RELEASES_API_URL   = "https://api.github.com/repos/" + GITHUB_REPO + "/releases/latest"
MAIN_RAW_URL       = "https://raw.githubusercontent.com/" + GITHUB_REPO + "/main/unipus_helper/version.py"
DEFAULT_TIMEOUT    = 5.0
UNAVAILABLE_MESSAGE = "检查更新暂时不可用"
_VERSION_RE = ^\s*APP_VERSION\s*=\s*["']([^"']+)["']     (re.MULTILINE)
_NUMBER_RE = \d+(?:\.\d+)*
```
`UpdateUnavailable(RuntimeError)`：远端空 body / 非 JSON 等**可预期临时故障**。

### 4.2 版本比较（31–64）
- `version_key(v) -> Vec<u64>`：`_NUMBER_RE.search(str(v or ""))` 的首个数字串按 `.` 切成整数元组；无 → `()`。
- `compare_versions(l, r) -> i32`：两侧补 0 到同长；`>→1, <→-1, 否则 0`。例：`3.9.9 < 3.9.20`、`"3.9" == "3.9.0"`、`"v3.9.20" == "3.9.20"`。
- `is_newer_version(c, cur) = compare_versions(c, cur) > 0`。
- `normalize_version(v) = _NUMBER_RE.search(..)?.group(0) or ""`。
- `extract_app_version(source) = _VERSION_RE.search(source)?.group(1).strip() or ""`。

### 4.3 抓取（67–114）
- `_read(url, opener, timeout) -> Vec<u8>`：`with opener(url, timeout) as resp: body = resp.read()`；`body 为空 → UpdateUnavailable("响应 body 为空")`。
- `_fetch_release_version(opener, timeout) -> String`：读 `RELEASES_API_URL`；UTF-8(replace) 解码后 `json.loads` 失败 → `UpdateUnavailable("Releases 返回内容不是有效 JSON")`；`tag = str(payload.tag_name or payload.name or "").strip()`；`tag.casefold().startswith("userscript-")` → `ValueError("油猴版 Release，继续检查桌面版 main")`；`version = normalize_version(tag)`；空 → `ValueError("Releases 中没有可用的版本号")`。
- `_fetch_raw_version(opener, timeout) -> String`：读 `MAIN_RAW_URL` 解码；`extract_app_version` 为空 → `ValueError("main 分支的 APP_VERSION 解析失败")`。
- `fetch_latest_version(opener=None, timeout=5.0) -> {"version": str, "source": "releases"|"main"}`：
```text
opener = opener or urllib.request.urlopen
reasons = []; unavailable = false
for (label, fetcher) in [("releases", _fetch_release_version), ("main", _fetch_raw_version)]:
    try: return {version: fetcher(opener, timeout), source: label}
    catch UpdateUnavailable e: unavailable = true; reasons += [f"{label}: {e}"]
    catch Exception e:            reasons += [f"{label}: {type(e).__name__}"]      # 只记类型名
if unavailable: raise UpdateUnavailable("；".join(reasons))      # 全角分号连接
raise RuntimeError("；".join(reasons) or "无法获取最新版本")
```
Python 的 `urlopen` 不带自定义 User-Agent（默认 `Python-urllib/3.x`）、跟随重定向、GET；Rust 侧按普通 HTTPS GET 实现即可。

### 4.4 对外接口（117–166）
- `check_for_update(current_version, enabled=True, opener=None, timeout=5.0, logger=None) -> Option<UpdateInfo>`：
  - `!enabled` → `None`（**不发请求**）
  - 任何异常 → `None`；`logger` 存在时：`UpdateUnavailable` → `debug("{UNAVAILABLE_MESSAGE}：{exc}")`，其它 → `debug("更新检查失败（已忽略）：{exc}")`
  - 非 `is_newer_version(latest.version, current_version)` → `debug("更新检查：当前 v{current} 已是最新")`；`None`
  - 否则 `message = "发现新版本 v{latest}（当前 v{current}），请 git pull 更新：{REPO_URL}"`；`info(message)`；返回 `{"version", "source", "current": str(current_version), "url": REPO_URL, "message"}`
- `start_update_check(current_version, enabled=True, opener=None, timeout=5.0, logger=None, on_result=None) -> Option<JoinHandle>`：`!enabled` → `debug("更新检查已关闭，未发起请求")`，`None`；否则启动**守护线程**（名 `update-check`）执行 `check_for_update(…, enabled=True)`；结果非 None 且 `on_result` 存在 → 调用（回调异常吞掉）。主程序调用：`workbench_controller.py:323–328`。

---

## 5. 测试固定的行为（Rust 端必须有等价断言）

### 5.1 `tests/test_pr83_answer_api_hardening.py`
| 测试 | 固定行为 |
|---|---|
| `HostValidationTests` 60–103 | `validate_answer_api_host("https://ucontent.unipus.cn/") == "https://ucontent.unipus.cn"`；`"https://example.test/" → 无尾斜杠`；`"https://proxy.example.com:8443/" → "https://proxy.example.com:8443"`；`restrict_to_unipus=True` 放行 unipus、拒绝 `example.test` 与 `https://127.0.0.1/`；拒绝 `""`、`http://`、`user:pass@`、`/custom/path`、`?x=1`、`#frag`、`\r\n` 注入、含空格主机 |
| `test_custom_host_and_secret_succeeds` 107–124 | 自定义 `secret`+`host` 成功；`flat == ["A","B"]`；仅 1 次调用；URL 以 `https://example.test/course/api/v3/answer/` 开头；`allow_redirects == False` |
| `test_missing_requests_without_session_raises_answer_api_error_offline` 126–130 | `requests` 缺失（`session=None`）→ 抛 `AnswerApiError` 且是 `AnswerApiDependencyError` 子类 |
| `test_missing_pycryptodome_sets_explicit_flag_via_exception_subclass` 132–148 | `load_aes` 抛 `AnswerApiDependencyError` → `ok=False`、`missing_dependency=True`（不向外抛） |
| `test_decrypt_rejects_bad_aes_block_length` 150–152 | `decrypt_answers("unipus.abcd", "20261130")`（2 字节）→ `AnswerApiError` |
| `test_urllib_session_closes_http_error_handle` 154–174 | urllib 路径 `HTTPError 403` → `status_code==403`，且错误句柄被 `close()` |
| `test_redirect_3xx_is_rejected_without_retry` 176–188 | `302` → `ok=False, code=302`，**仅 1 次调用**（`retries=2` 也不重试） |
| `CachePruningTests` 192–214 | `put` 只清理 k 严格早于当天的条目；写入 k=昨天 的条目**不会**清掉 k=今天 的条目，且该昨天条目本身保留 |
| `test_remaining_preserves_flat_contract…` 242–249 | `items=[2空组,3空组]`：`remaining=5, remaining_items=2`；`consume(0)` 后 `remaining=4, remaining_items=1` |
| `test_peek_aligned_respects_lookahead…` 251–260 | 游标 1、`lookahead=1` 能看到 index 2（`(2, [[],[]])`）；`lookahead=0` → `None` |
| `test_answers_for_does_not_steal_next_objective_group…` 262–271 | 组 0 为主观（`[[],[]]`）时 `answers_for(0, 2) == None`（不回退到组 1）；`answers_for(1, 2) == (1, [["foo"],["bar"]])` |
| `test_prepare_custom_host_and_describe…` 273–322 | 关闭时 `describe() == "官方答案接口已关闭"`；缺 pycryptodome → `prepare` False、`enabled` False、`describe` 含 `"已停用"` 与 `"pycryptodome"`；缺 requests → 同样 `"已停用"` 与 `"requests"` |

### 5.2 `tests/test_answer_api_ci.py`
| 测试 | 固定行为 |
|---|---|
| `test_build_token_structure_and_signature` 124–138 | token 三段；header 解码 == `{"typ":"JWT","alg":"HS256"}`；payload `open_id`/`iss` 正确；签名 == `b64url(HMAC-SHA256(secret, "{h}.{p}"))` 无填充；非法 open_id → 占位值；空 secret → `AnswerApiError` |
| `test_parse_player_url_variants` 140–150 | `…#/course-v2:…/courseware/111111111111/abcdef0123456789` → 取 hex 段；`…/courseware/n100` → `("…","n100")`；hash 无实例时回退 `?courseInstanceId=`；空串、无实例、无 taskId → `ValueError` |
| `test_open_id_and_mask_helpers` 152–159 | `open_id_from_token("Bearer <jwt>")`；`"broken" → None`；`read_open_id(driver)`/`None`；`mask_open_id("a"*32) == "aaaa…"`；`"" → "(空)"` |
| `test_decrypt_roundtrip_and_errors` 164–181 | 加解密往返；错误 k / 无前缀 / 非 hex / 非数组明文 → `AnswerApiError` |
| `test_child_answers_flatten_and_objective_check` 183–192 | `child_answers` 客观/主观/坏 JSON(None)；`flatten_items([obj, subj]) == ["D","C",None,None]`；`is_objective_answers` 三例 |
| `test_cache_put_get_corruption_disabled_and_clear` 196–215 | 同 k 命中、异 k 未命中；`clear()`；损坏文件 → None；禁用时 `put` 不建文件、`clear()==False` |
| `test_fetch_answers_success_custom_host_and_error_handling` 228–256 | URL == `"https://example.test" + ANSWER_PATH`（INSTANCE 中的 `+` 保留）；`flat` 正确；`code=2` 与 `401` 均 1 次调用；`502→ConnectionError→成功` 共 3 次且 sleep 序列 `[1.0, 3.0]`；非 JSON → `ok=False` |
| `test_provider_lifecycle_open_id_priority_and_throttling` 258–310 | open_id 优先级 `config > cookie > placeholder`（`open_id_source`）；命中缓存不再请求；`consume(0)` 后 `answers_for(1,1) == (1, [["word"]])`；`abandon` 后 `peek_aligned → None`；`reset()` 后 `active=False`；间隔 0.2s 时 sleep 恰为 `0.8-0.2=0.6` 一次 |

### 5.3 补充：`tests/test_update_check.py`（同样约束第 4 节）
`compare_versions("3.9.20","3.9.9")>0`、`<0`、`==0("3.9.20","v3.9.20")`、`==0("3.9","3.9.0")`；`extract_app_version` 单/双引号；Releases 命中 `"v3.9.21"` → `source="releases"`、message 含 `git pull`、超时等于 `DEFAULT_TIMEOUT`、有 `info` 日志；同版本 → None；`tag_name="userscript-v0.1.3"` → 回退 main（`source="main"`）；Releases 异常 → 依次请求 `RELEASES_API_URL`、`MAIN_RAW_URL`；解析失败静默（debug 日志）；空 body / 非 JSON → 日志含 `UNAVAILABLE_MESSAGE`；超时静默；`enabled=False` 不发请求且 `start_update_check` 返回 None；后台检查恰好回调一次。

---

## 6. Rust 实现建议与「源码未定义」清单

**建议模块划分**：`llm`（客户端 + 降级 + 重试）、`answer_api::{jwt, host, url, aes, fetch, cache, provider}`、`accuracy::{parse, perturb, controller}`、`update_check`。错误类型：`AnswerApiError{Message(String), Dependency(String)}`；`UpdateUnavailable` 独立变体；控分 `Rng` 通过 trait 注入。

**必须复刻的数值/字符串**：`32768`、`4096`、`20`（历史条数）、`50`（阅读材料最短字符）、`16`（md5 前缀长度）、`0.8s`、`(1.0,3.0)s`、`500` 条缓存、`5.0/120.0s` 超时夹取、`10.0` 阈值容差、`40%` 错题上限（`total*2//5`）、`60.0` 的 low 分界、债务夹取 `[-1,1]`、`5.0s` 更新超时、`31536000000ms` JWT TTL；所有打印/日志字符串按各节原文。

**源码未定义、依赖外部库默认值的行为**（Rust 需自定并记录）：
1. OpenAI SDK 默认超时（600s）与 SDK 内部重试（2 次）——本项目未显式设置。
2. OpenAI SDK 发送的其余 HTTP 头（`User-Agent`、`X-Stainless-*` 等）。
3. `requests` 库的 TLS/代理/连接池行为（`answer_api` 生产路径）。
4. `urllib` 默认 User-Agent（`Python-urllib/3.x`）与重定向策略（`update_check`）。
5. `PROJECT_ROOT` 的解析（`unipus_helper/paths.py`）决定缓存文件位置。
6. `UNIPUS_ANDROID=1` 时的 `android_openai`/`android_crypto` 替代实现。
