package io.github.unipus.helper.ui

import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items as gridItems
import androidx.compose.foundation.lazy.items as listItems
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import io.github.unipus.helper.MainActivity
import io.github.unipus.helper.R
import org.json.JSONArray
import org.json.JSONObject
import top.yukonga.miuix.kmp.basic.BasicComponent
import top.yukonga.miuix.kmp.basic.ButtonDefaults
import top.yukonga.miuix.kmp.basic.Card
import top.yukonga.miuix.kmp.basic.Checkbox
import top.yukonga.miuix.kmp.basic.LinearProgressIndicator
import top.yukonga.miuix.kmp.blur.layerBackdrop
import top.yukonga.miuix.kmp.glass.GlassNavigationBar
import top.yukonga.miuix.kmp.glass.GlassNavigationItem
import top.yukonga.miuix.kmp.material.GlassDefaults
import top.yukonga.miuix.kmp.overlay.OverlayDialog
import top.yukonga.miuix.kmp.basic.Scaffold
import top.yukonga.miuix.kmp.basic.Switch
import top.yukonga.miuix.kmp.basic.TabRow
import top.yukonga.miuix.kmp.basic.Text
import top.yukonga.miuix.kmp.basic.TextButton
import top.yukonga.miuix.kmp.basic.TextField
import top.yukonga.miuix.kmp.basic.TopAppBar
import top.yukonga.miuix.kmp.theme.ColorSchemeMode
import top.yukonga.miuix.kmp.theme.MiuixTheme
import top.yukonga.miuix.kmp.theme.ThemeColorSpec
import top.yukonga.miuix.kmp.theme.ThemeController
import java.util.Locale

private val TabKeys = listOf("browser", "tasks", "logs", "settings")
private val TabLabels = listOf("课程浏览器", "任务", "日志", "设置")
private val TabIcons = intArrayOf(
    R.drawable.ic_tab_browser,
    R.drawable.ic_tab_tasks,
    R.drawable.ic_tab_logs,
    R.drawable.ic_tab_settings,
)
private val FilterKeys = listOf("all", "pending", "required", "done")
private val FilterLabels = listOf("全部", "未完成", "必修", "已完成")

/** Installs the Compose UI on a [ComponentActivity]. Called from the Java controller. */
fun attachUnipusUi(
    activity: ComponentActivity,
    controller: MainActivity,
    bridge: UiBridge,
    browserHost: FrameLayout,
) {
    bridge.bind(controller)
    activity.setContent {
        UnipusApp(bridge, controller, browserHost)
    }
}

@Composable
fun UnipusApp(bridge: UiBridge, controller: MainActivity, browserHost: FrameLayout) {
    val accent = bridge.config.optString("accent_color", "blue")
    val amoled = bridge.config.optBoolean("amoled_dark")
    val monet = bridge.config.optBoolean("use_monet", true)
    val blur = bridge.config.optBoolean("use_blur", true)
    val paletteStyle = bridge.config.optString("palette_style", "tonalSpot")
    val themeMode = bridge.config.optString("theme_mode", "system")

    val screen: @Composable () -> Unit = { UnipusScreen(bridge, controller, browserHost, blur) }
    if (monet) {
        val colorMode = when (themeMode) {
            "dark" -> ColorSchemeMode.MonetDark
            "light" -> ColorSchemeMode.MonetLight
            else -> ColorSchemeMode.MonetSystem
        }
        val colorController = ThemeController(
            colorSchemeMode = colorMode,
            keyColor = themeKeyColor(accent),
            paletteStyle = themePaletteStyle(paletteStyle),
            colorSpec = ThemeColorSpec.Spec2025,
            isDark = bridge.dark,
        )
        MiuixTheme(controller = colorController) {
            val colors = MiuixTheme.colorScheme
            MiuixTheme(colors = if (amoled) colors.copy(surface = Color.Black) else colors) {
                screen()
            }
        }
    } else {
        MiuixTheme(colors = miuixPalette(bridge.dark, accent, amoled)) {
            screen()
        }
    }
}

@Composable
private fun UnipusScreen(
    bridge: UiBridge,
    controller: MainActivity,
    browserHost: FrameLayout,
    blurEnabled: Boolean,
) {
    val backdrop = rememberMiuixBlurBackdrop(blurEnabled)
    val density = LocalDensity.current
    val imeVisible = WindowInsets.ime.getBottom(density) > 0
    val animationsEnabled = bridge.config.optBoolean("animations_enabled", true)
    val pageStateHolder = rememberSaveableStateHolder()
    val page = bridge.page
    val pageContent: @Composable (String) -> Unit = { current ->
        when (current) {
            "tasks" -> pageStateHolder.SaveableStateProvider("tasks") { TasksPage(bridge, controller) }
            "logs" -> pageStateHolder.SaveableStateProvider("logs") { LogsPage(bridge, controller) }
            "settings" -> pageStateHolder.SaveableStateProvider("settings") { SettingsPage(bridge, controller) }
            else -> Unit
        }
    }
    Box(
        Modifier.fillMaxSize().then(
            if (backdrop != null) Modifier.layerBackdrop(backdrop) else Modifier
        ),
    ) {
        Scaffold(
            contentWindowInsets = WindowInsets(0, 0, 0, 0),
            topBar = {
                BoxWithConstraints(Modifier.fillMaxWidth()) {
                    val contentMax = if (page == "tasks") TaskGridMaxWidth else ContentMaxWidth
                    val base = if (page == "settings" && maxWidth >= 600.dp) 24.dp else 16.dp
                    val horizontal = contentSidePadding(maxWidth, contentMax, base)
                    TopAppBar(
                        title = pageTitle(page),
                        subtitle = bridge.subtitle,
                        titlePadding = horizontal,
                        actionIconPadding = horizontal,
                        actions = {
                            if (bridge.busy) {
                                TextButton(
                                    text = if (bridge.snapshot.optBoolean("busy")) "停止当前任务" else "停止语音操作",
                                    onClick = { controller.requestStop() },
                                    colors = ButtonDefaults.textButtonColorsPrimary(),
                                    insideMargin = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                                )
                            }
                        },
                    )
                }
            },
            bottomBar = {
                if (!imeVisible) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .windowInsetsPadding(
                                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)
                            )
                            .padding(top = 6.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        GlassNavigationBar(
                            items = TabLabels.mapIndexed { index, label ->
                                GlassNavigationItem(
                                    icon = ImageVector.vectorResource(TabIcons[index]),
                                    label = label,
                                    contentDescription = label,
                                )
                            },
                            selectedIndex = TabKeys.indexOf(page).coerceAtLeast(0),
                            onSelect = { controller.showPage(TabKeys[it]) },
                            backdrop = backdrop,
                            style = GlassDefaults.style(bridge.dark),
                            defaultWindowInsetsPadding = false,
                            modifier = Modifier
                                .widthIn(max = 600.dp)
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 4.dp),
                        )
                    }
                }
            },
        ) { padding ->
            Column(
                Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .consumeWindowInsets(padding)
                    .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                    .imePadding(),
            ) {
                Box(Modifier.fillMaxWidth().weight(1f)) {
                    AndroidView(
                        factory = {
                            (browserHost.parent as? ViewGroup)?.removeView(browserHost)
                            browserHost
                        },
                        modifier = Modifier.fillMaxSize(),
                    )
                    if (page != "browser") {
                        if (animationsEnabled) {
                            AnimatedContent(
                                targetState = page,
                                modifier = Modifier.fillMaxSize(),
                                transitionSpec = {
                                    (fadeIn(animationSpec = tween(220)) +
                                        slideInHorizontally(animationSpec = tween(260)) { width -> width / 12 }) togetherWith
                                        (fadeOut(animationSpec = tween(160)) +
                                            slideOutHorizontally(animationSpec = tween(180)) { width -> -width / 16 })
                                },
                                label = "page",
                            ) { current -> pageContent(current) }
                        } else {
                            pageContent(page)
                        }
                    }
                }
                if (page == "browser") BrowserBar(bridge, controller)
            }
            PageDialogs(bridge, controller)
        }
    }
}

private fun pageTitle(page: String): String = when (page) {
    "tasks" -> "课程任务"
    "logs" -> "运行日志"
    "settings" -> "设置"
    else -> "课程浏览器"
}

@Composable
private fun BrowserBar(bridge: UiBridge, controller: MainActivity) {
    var showOptions by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().background(MiuixTheme.colorScheme.surface)) {
        Column(
            modifier = Modifier
                .widthIn(max = ContentMaxWidth)
                .fillMaxWidth()
                .align(Alignment.CenterHorizontally),
        ) {
            val url = bridge.browserUrl
            if (url.isNotEmpty()) {
                Text(
                    text = if (url.length > 96) url.take(93) + "…" else url,
                    style = MiuixTheme.textStyles.footnote2,
                    color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
                    maxLines = 1,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 2.dp),
                )
            }
            AdaptiveButtonRow(
                actions = listOf(
                    UiAction("后退", { controller.goBack() }),
                    UiAction("前进", { controller.goForward() }),
                    UiAction("更多", { showOptions = true }),
                    UiAction("登录完成", { controller.markReady() }, tone = ActionTone.Primary),
                ),
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
            )
        }
    }
    OverlayDialog(
        show = showOptions,
        title = "课程浏览器",
        onDismissRequest = { showOptions = false },
    ) {
        Column(Modifier.fillMaxWidth()) {
            DialogRow("刷新页面") { showOptions = false; controller.reloadPage() }
            DialogRow("打开登录页") { showOptions = false; controller.loadLoginPage() }
            DialogRow("扫描当前单元") { showOptions = false; controller.scanUnit() }
            DialogRow("切换浏览器窗口") { showOptions = false; controller.openWindows() }
            DialogRow("允许网页使用麦克风") { showOptions = false; controller.requestMicrophone() }
            DialogRow("重新加载课程浏览器") { showOptions = false; controller.restartBrowser() }
        }
        Spacer(Modifier.height(8.dp))
        TextButton(
            text = "关闭",
            onClick = { showOptions = false },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
private fun PageDialogs(bridge: UiBridge, controller: MainActivity) {
    val windows = bridge.windowHandles
    OverlayDialog(
        show = windows != null,
        title = "切换窗口",
        summary = "选择要操作的课程窗口",
        onDismissRequest = { bridge.windowHandles = null },
    ) {
        Column(Modifier.fillMaxWidth()) {
            windows?.forEachIndexed { index, handle ->
                DialogRow("课程窗口 " + (index + 1)) {
                    bridge.windowHandles = null
                    controller.switchWindow(handle)
                }
            }
        }
        Spacer(Modifier.height(8.dp))
        TextButton("取消", { bridge.windowHandles = null }, Modifier.fillMaxWidth())
    }

    val voices = bridge.voiceChoices
    OverlayDialog(
        show = voices != null,
        title = "英语离线语音",
        onDismissRequest = { bridge.voiceChoices = null },
    ) {
        Column(Modifier.fillMaxWidth()) {
            voices?.forEach { (label, name) ->
                DialogRow(label) {
                    bridge.voiceChoices = null
                    controller.pickVoice(name)
                }
            }
        }
        Spacer(Modifier.height(8.dp))
        TextButton("取消", { bridge.voiceChoices = null }, Modifier.fillMaxWidth())
    }
}

@Composable
private fun DialogRow(title: String, onClick: () -> Unit) {
    BasicComponent(title = title, onClick = onClick)
}

@Composable
private fun PageBackground(content: @Composable () -> Unit) {
    Box(Modifier.fillMaxSize().background(MiuixTheme.colorScheme.surface)) { content() }
}

@Composable
private fun TasksPage(bridge: UiBridge, controller: MainActivity) {
    val state = bridge.snapshot
    val tasks: JSONArray = state.optJSONArray("tasks") ?: JSONArray()
    val busy = bridge.busy
    val ready = state.optBoolean("ready")
    val filter = bridge.filter
    var query by rememberSaveable { mutableStateOf("") }
    var minutes by rememberSaveable { mutableStateOf("30") }
    var autoSubmit by rememberSaveable { mutableStateOf(false) }
    var muteMedia by rememberSaveable { mutableStateOf(true) }
    var done = 0
    var selectedCount = 0
    val needle = query.trim().lowercase(Locale.ROOT)
    val visible = ArrayList<JSONObject>()
    for (index in 0 until tasks.length()) {
        val task = tasks.optJSONObject(index) ?: continue
        val finished = task.optString("status") == "done"
        if (finished) done++
        if (task.optBoolean("selected")) selectedCount++
        if (filter == "pending" && finished) continue
        if (filter == "done" && !finished) continue
        if (filter == "required" && !task.optBoolean("required")) continue
        if (needle.isNotEmpty()) {
            val haystack = (task.optString("title") + " " + task.optString("unit")
                    + " " + task.optString("section")).lowercase(Locale.ROOT)
            if (!haystack.contains(needle)) continue
        }
        visible.add(task)
    }
    PageBackground {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val sidePadding = maxOf(16.dp, (maxWidth - TaskGridMaxWidth) / 2)
            LazyVerticalGrid(
                columns = GridCells.Adaptive(minSize = 340.dp),
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = sidePadding, top = 8.dp, end = sidePadding, bottom = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(start = 16.dp, top = 14.dp, end = 16.dp, bottom = 14.dp)) {
                    Text(
                        text = "全部 " + tasks.length() + "   ·   已完成 " + done + "   ·   已选 " + selectedCount,
                        style = MiuixTheme.textStyles.body1,
                    )
                    Spacer(Modifier.height(8.dp))
                    LinearProgressIndicator(
                        progress = if (tasks.length() == 0) 0f else done.toFloat() / tasks.length(),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                AdaptiveButtonRow(
                    actions = listOf(
                        UiAction("扫描课程", { controller.scanCourses() }, tone = ActionTone.Secondary),
                        UiAction("处理当前页", { controller.quickProcess() }, tone = ActionTone.Secondary),
                        UiAction(
                            label = if (busy) "停止" else "开始处理",
                            onClick = { if (busy) controller.requestStop() else controller.startRun() },
                            tone = ActionTone.Primary,
                        ),
                    ),
                )
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(16.dp)) {
                    TextField(
                        value = query,
                        onValueChange = { query = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = "搜索任务、单元或章节",
                        useLabelAsPlaceholder = true,
                        singleLine = true,
                    )
                    Spacer(Modifier.height(6.dp))
                    BasicComponent(
                        title = "排除不计分题目",
                        summary = "扫描和批量选择时跳过明确不计分的任务",
                        endActions = {
                            Switch(
                                checked = state.optBoolean("excludeUngraded"),
                                onCheckedChange = { controller.setExcludeUngraded(it) },
                            )
                        },
                    )
                }
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                StudyPanel(
                    state = state, controller = controller, busy = busy,
                    minutes = minutes, onMinutesChange = { minutes = it },
                    autoSubmit = autoSubmit, onAutoSubmitChange = { autoSubmit = it },
                    muteMedia = muteMedia, onMuteMediaChange = { muteMedia = it },
                )
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                TabRow(
                    tabs = FilterLabels,
                    selectedTabIndex = FilterKeys.indexOf(filter).coerceAtLeast(0),
                    onTabSelected = { controller.setFilter(FilterKeys[it]) },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                AdaptiveButtonRow(
                    actions = listOf(
                        UiAction("选择未完成必修", { controller.selectMode("pending") }, enabled = !busy),
                        UiAction("清空选择", { controller.selectMode("none") }, enabled = !busy),
                    ),
                )
            }
            if (!ready) {
                item(span = { GridItemSpan(maxLineSpan) }) {
                    Text(
                        text = "请先在课程浏览器完成登录，再点击「登录完成」。",
                        style = MiuixTheme.textStyles.footnote2,
                        color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
                    )
                }
            }
            gridItems(items = visible, key = { it.optString("id") }) { task ->
                TaskCard(task, busy, controller)
            }
            if (visible.isEmpty()) {
                item(span = { GridItemSpan(maxLineSpan) }) {
                    Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(16.dp)) {
                        Text(
                            text = if (tasks.length() == 0) "尚未扫描课程任务" else "没有匹配的任务",
                            style = MiuixTheme.textStyles.body2,
                            color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
                        )
                    }
                }
            }
            }
        }
    }
}

@Composable
private fun StudyPanel(
    state: JSONObject,
    controller: MainActivity,
    busy: Boolean,
    minutes: String,
    onMinutesChange: (String) -> Unit,
    autoSubmit: Boolean,
    onAutoSubmitChange: (Boolean) -> Unit,
    muteMedia: Boolean,
    onMuteMediaChange: (Boolean) -> Unit,
) {
    val study = state.optJSONObject("study") ?: JSONObject()
    val running = study.optBoolean("running")
    val available = study.optBoolean("available")
    val paused = study.optBoolean("paused")
    val submitting = study.optBoolean("submitting")
    val canResume = study.optBoolean("canResume")
    val elapsed = study.optDouble("elapsedMs", 0.0).toFloat()
    val total = study.optDouble("totalMs", 0.0).toFloat().coerceAtLeast(1f)
    val parsed = minutes.toIntOrNull()
    val validMinutes = parsed != null && parsed in 1..1440
    Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(16.dp)) {
        Text("学习时长", style = MiuixTheme.textStyles.body1)
        Spacer(Modifier.height(6.dp))
        TextField(
            value = minutes,
            onValueChange = onMinutesChange,
            modifier = Modifier.fillMaxWidth(),
            label = "总分钟数（1–1440）",
            useLabelAsPlaceholder = true,
            singleLine = true,
            enabled = !running,
        )
        Spacer(Modifier.height(4.dp))
        BasicComponent(
            title = "挂满后提交",
            summary = "每段计时结束后自动作答并确认提交",
            endActions = { Switch(checked = autoSubmit, onCheckedChange = onAutoSubmitChange) },
        )
        BasicComponent(
            title = "自动静音媒体",
            summary = "计时期间静音题目页媒体，结束后恢复",
            endActions = { Switch(checked = muteMedia, onCheckedChange = onMuteMediaChange) },
        )
        if (available) {
            Spacer(Modifier.height(6.dp))
            Text(
                text = if (submitting) "时长已满，正在作答提交：" + study.optString("taskTitle")
                    else (if (paused) "已暂停：" else "学习中：") + study.optString("taskTitle")
                        + " · " + study.optString("elapsedText") + " / " + study.optString("totalText")
                        + " · 本段剩 " + study.optString("remainingText")
                        + " · 第 " + (study.optInt("current", 0) + 1) + " / " + study.optInt("segments", 0) + " 段",
                style = MiuixTheme.textStyles.footnote2,
                color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
            )
            LinearProgressIndicator(
                progress = (elapsed / total).coerceIn(0f, 1f),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        Spacer(Modifier.height(8.dp))
        if (running) {
            AdaptiveButtonRow(
                actions = listOf(
                    UiAction(if (paused) "继续计时" else "暂停计时", { controller.pauseStudy(!paused) }, enabled = !submitting),
                    UiAction("跳过本段", { controller.skipStudySegment() }, enabled = !submitting),
                ),
            )
        } else if (available) {
            AdaptiveButtonRow(
                actions = listOf(
                    UiAction("继续上次进度", { controller.resumeStudy() }, enabled = canResume && !busy, tone = ActionTone.Primary),
                    UiAction("清除进度", { controller.clearStudyPlan() }, enabled = !busy),
                ),
            )
            if (study.optBoolean("pendingSubmit")) {
                Spacer(Modifier.height(4.dp))
                Text("上次进度有内容待作答提交，继续后会先完成提交。", style = MiuixTheme.textStyles.footnote2)
            }
        } else {
            AdaptiveButtonRow(
                actions = listOf(
                    UiAction("开始计时", { if (parsed != null) controller.startStudy(parsed, autoSubmit, muteMedia) }, enabled = validMinutes && !busy, tone = ActionTone.Primary),
                    UiAction("仅挂当前页", { if (parsed != null) controller.startCurrentStudy(parsed, autoSubmit, muteMedia) }, enabled = validMinutes && !busy),
                ),
            )
        }
    }
}

@Composable
private fun TaskCard(task: JSONObject, busy: Boolean, controller: MainActivity) {
    val selected = task.optBoolean("selected")
    val id = task.optString("id")
    Card(modifier = Modifier.fillMaxWidth(), insideMargin = PaddingValues(0.dp)) {
        BasicComponent(
            title = task.optString("title"),
            summary = taskMeta(task),
            startAction = {
                Checkbox(
                    state = if (selected) ToggleableState.On else ToggleableState.Off,
                    onClick = if (busy) null else ({ controller.toggleTask(id, !selected) }),
                )
            },
        )
    }
}

private fun taskMeta(task: JSONObject): String {
    val parts = ArrayList<String>()
    parts.add(task.optString("unit", "当前单元"))
    val section = task.optString("section")
    if (section.isNotEmpty() && section != "课程任务") parts.add(section)
    parts.add(if (task.optBoolean("required")) "必修" else "选修")
    val scored = task.opt("scored")
    if (scored == true) parts.add("计分") else if (scored == false) parts.add("不计分")
    val statusText = task.optString("statusText")
    parts.add(if (statusText.isNotEmpty()) statusText else when (task.optString("status")) {
        "done" -> "已完成"
        "doing" -> "进行中 · 可继续"
        else -> "未完成"
    })
    val score = task.opt("score")
    if (score != null && score != JSONObject.NULL) {
        parts.add(score.toString() + " 分" + if (task.optBoolean("score_abnormal")) "（异常）" else "")
    }
    return parts.joinToString(" · ")
}

@Composable
private fun LogsPage(bridge: UiBridge, controller: MainActivity) {
    val logs: JSONArray = bridge.snapshot.optJSONArray("logs") ?: JSONArray()
    var query by rememberSaveable { mutableStateOf("") }
    val needle = query.trim().lowercase(Locale.ROOT)
    val entries = ArrayList<Pair<Int, JSONObject>>()
    for (index in 0 until logs.length()) {
        val entry = logs.optJSONObject(index) ?: continue
        if (needle.isNotEmpty() && !entry.optString("message").lowercase(Locale.ROOT).contains(needle)) continue
        entries.add(index to entry)
    }
    val visible = entries.takeLast(150)
    val listState = rememberLazyListState()
    LaunchedEffect(visible.size, needle) {
        if (visible.isNotEmpty()) listState.animateScrollToItem(visible.size - 1)
    }
    PageBackground {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val sidePadding = maxOf(16.dp, (maxWidth - ContentMaxWidth) / 2)
            Column(Modifier.fillMaxSize()) {
            Column(Modifier.fillMaxWidth().padding(horizontal = sidePadding, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                TextField(
                    value = query,
                    onValueChange = { query = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = "筛选日志内容",
                    useLabelAsPlaceholder = true,
                    singleLine = true,
                )
                AdaptiveButtonRow(
                    actions = listOf(
                        UiAction("复制日志", { controller.copyLogs() }),
                        UiAction("分享 / 导出", { controller.exportLogs() }),
                    ),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                state = listState,
                contentPadding = PaddingValues(start = sidePadding, top = 4.dp, end = sidePadding, bottom = 16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (visible.isEmpty()) {
                    item {
                        Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(16.dp)) {
                            Text(
                                text = if (logs.length() == 0) "暂无日志" else "没有匹配的日志",
                                style = MiuixTheme.textStyles.body2,
                                color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
                            )
                        }
                    }
                }
                listItems(items = visible, key = { (index, _) -> "log-" + index }) { (index, entry) ->
                    Card(Modifier.fillMaxWidth(), insideMargin = PaddingValues(horizontal = 16.dp, vertical = 12.dp)) {
                        Text(
                            text = entry.optString("time") + " · " + entry.optString("level", "info"),
                            style = MiuixTheme.textStyles.footnote2,
                            color = MiuixTheme.colorScheme.onSurfaceVariantSummary,
                        )
                        val message = entry.optString("message")
                        if (message.isNotEmpty()) {
                            Spacer(Modifier.height(4.dp))
                            Text(text = message, style = MiuixTheme.textStyles.paragraph)
                        }
                    }
                }
            }
            }
        }
    }
}
