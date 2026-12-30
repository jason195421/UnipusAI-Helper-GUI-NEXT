# Rust 迁移进度

更新于 2026-12-29。

Rust workspace 位于 `rust/`，当前包含七个 crate。Rust CLI 已支持登录、课程任务扫描、批处理、配置查看与编辑、版本检查、API 连通性检测和模型列表获取。桌面界面仍由现有 QML / WPF 程序承载。

## 已迁移的主要逻辑

| Python 代码 | Rust 位置 | 当前范围 |
| --- | --- | --- |
| `unipus_helper/record_skip.py` | `unipus-core::record_skip` | 录音题跳过策略和分类 |
| `unipus_helper/accuracy_control.py` | `unipus-llm::accuracy` | 目标正确率解析、答案扰动和控分 |
| `unipus_helper/answer_api.py` | `unipus-llm::answer_api` | 官方答案 API、JWT、缓存和地址解析 |
| `unipus_helper/update_check.py` | `unipus-llm::update_check` | 发布版本检查与仓库版本回退 |
| `unipus_helper/text_matching.py` | `unipus-core::text` | 句子匹配和文本相似度 |
| `unipus_helper/course_catalog.py` | `unipus-bot::catalog`、`catalog_driver` | 课程目录扫描和任务打开 |
| `unipus_helper/task_grading.py` | `unipus-bot::grading` | 任务计分和目录完成状态核验 |
| `unipus_helper/settings.py` | `unipus-core::config` | 配置读取、归一化和持久化核心逻辑 |
| `unipus_helper/workbench_controller.py` | `unipus-bot::workbench` | 任务选择、工作台快照和可恢复学习计划 |
| `UnipusAI_Helper.py` 求解流程 | `unipus-bot::solver`、`unipus-strategies` | 目录批处理、解析、作答、录音和提交确认 |
| `unipus_helper/browser.py` | `unipus-browser` | 浏览器启动、CDP 驱动和测试假驱动 |
| `unipus_helper/native_ui.py` 的 API 检测逻辑 | `unipus-llm::api_probe` | `/models` 探测、聊天回退、模型列表和错误说明 |

## 桌面接入与 Python 清理边界

- 桌面入口的目标正确率解析与控分、录音题跳过、文本匹配、课程学习记录计分与叶子核验、任务可选性、浏览器名称归一化现通过 `unipus_helper/rust_backend.py` 调用 Rust JSON-lines sidecar。控分控制器状态保存在长期运行的 Rust 进程内。
- `course_catalog.py` 仍负责 Selenium 页面脚本、导航和 UI 适配。`READ_GRADING_JS` 从 Rust crate 提供，脚本运行后的学习记录解析和任务关联也交给 Rust。
- 已替换模块中的 Python 算法已删除；`accuracy_control.py`、`record_skip.py`、`task_grading.py` 和 `text_matching.py` 仅保留兼容导出。Android Python 配置运行时仍保留目标正确率和跳过模式的本地归一化，因为 Android 尚未接入桌面 Rust sidecar。
- Windows 与 macOS 桌面构建均会编译或下载 Rust CLI，并把它放入桌面包。macOS 按 arm64 / x64 分别编译，`.app` 将 sidecar 放在 `Contents/Resources/rust/`。
- QML / QObject 启动和桥接、Selenium 驱动适配、WPF 界面和录音平台接口仍由 Python、C# 或平台代码承载。

## 仍在 Python / Kotlin 的部分

- Qt Quick / QML 的桌面启动器和 QObject 桥接仍使用 Python。LayUI-WPF 后端仍使用 C# 与 Python 桥接。
- `environment_checker.py` 的交互式修复流程仍在 Python。Rust 浏览器 crate 能探测并启动浏览器，尚未迁移 FFmpeg 检查与安装引导。
- `audio_recognizer.py`、`ffmpeg_runtime.py` 和 `whisper_runtime.py` 尚未由 Rust 替代。Rust 视频处理器保留可注入的转写接口，默认实现没有接入本地 Whisper。
- 新版 ipublish 的文件上传、AI 口语练习等交互题组仍有未迁移类型，任务会按未完成处理。
- Android 应用仍以 Kotlin 为界面和 WebView 宿主，并复用现有 Android Python 运行时。
- 真实课程页面和真实平台提交尚未完成验证。测试主要覆盖离线假驱动和本地 HTTP 行为。

## 当前验证

- Rust workspace 测试通过 476 项，另有 2 项忽略。
- Rust release CLI 构建成功，CLI 帮助命令和 JSON-lines bridge 均可运行。
- Python 测试通过 319 项，含一条既有的非法转义 `SyntaxWarning`；新增 Rust sidecar 集成测试覆盖 bridge 操作和学习记录脚本一致性。
- Windows MSVC sidecar 已在本机编译，并通过 Python 适配层冒烟测试。`cargo clippy --workspace --all-targets` 成功，输出仓库既有 lint 警告。
- Git `origin` 指向 `https://github.com/jason195421/UnipusAI-Helper-GUI-NEXT.git`，`upstream` 保留 `https://github.com/YSJohnson/UnipusAI-Helper.git`。
- Windows 与 macOS 的 Rust sidecar 构建和桌面包交付 workflow 尚待 GitHub Actions 实际运行验证。
