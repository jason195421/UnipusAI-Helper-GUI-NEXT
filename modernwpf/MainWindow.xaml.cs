using System.Net.Http;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;
using System.Windows.Controls.Primitives;
using ModernWpf;
using ModernWpf.Controls;
using WpfWrapPanel = System.Windows.Controls.WrapPanel;

namespace UnipusAIHelper.UI;

public partial class MainWindow : Window
{
    private readonly HttpClient _http = new();
    private readonly string _baseUrl;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(1000) };
    private JsonObject _state = new();
    private string _lastStateJson = "";
    private JsonObject _settings = new();
    private string _page = "home";
    private bool _setup;
    private bool _refreshing;
    private readonly Dictionary<string, Control> _fields = new();
    private string _noticeText = "";
    private TextBlock? _noticeBlock;
    private StackPanel? _taskRows;
    private TextBox? _search;
    private ComboBox? _unitFilter;
    private ComboBox? _statusFilter;
    private NumberBox? _studyMinutes;
    private CheckBox? _studyAutoSubmit;
    private CheckBox? _studyMuteMedia;

    public MainWindow(string[] args)
    {
        InitializeComponent();
        var values = ParseArgs(args);
        _baseUrl = values.GetValueOrDefault("--bridge", "");
        var token = values.GetValueOrDefault("--token", "");
        _setup = values.ContainsKey("--setup");
        if (!Uri.TryCreate(_baseUrl, UriKind.Absolute, out _))
        {
            MessageBox.Show("Python 工作台接口地址无效。", "UnipusAI-Helper", MessageBoxButton.OK, MessageBoxImage.Error);
            Close();
            return;
        }
        _http.BaseAddress = new Uri(_baseUrl);
        _http.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", token);
        BuildNavigation();
        _timer.Tick += async (_, _) => await RefreshState();
        Loaded += async (_, _) =>
        {
            _settings = await LoadSettingsAsync();
            ApplyTheme(Str(_settings, "theme_mode", "system"));
            await RefreshState();
            ShowPage(_setup ? "settings" : "home");
            _timer.Start();
        };
        Closed += (_, _) => { _timer.Stop(); _http.Dispose(); };
    }

    private static Dictionary<string, string> ParseArgs(string[] args)
    {
        var result = new Dictionary<string, string>();
        for (var i = 0; i < args.Length; i++)
            if (args[i].StartsWith("--", StringComparison.Ordinal))
                result[args[i]] = i + 1 < args.Length && !args[i + 1].StartsWith("--", StringComparison.Ordinal) ? args[++i] : "true";
        return result;
    }

    private void BuildNavigation()
    {
        foreach (var (key, label, icon) in new[] {
            ("home", "工作台", "⌂"), ("tasks", "课程任务", "▤"),
            ("logs", "运行日志", "≡"), ("settings", "设置", "⚙") })
        {
            var button = new Button { Content = icon + "    " + label, HorizontalContentAlignment = HorizontalAlignment.Left,
                Margin = new Thickness(0, 2, 0, 4), Padding = new Thickness(13, 10, 8, 10), Background = Brushes.Transparent,
                BorderThickness = new Thickness(0), Tag = key };
            button.Click += (_, _) => ShowPage(key);
            Navigation.Children.Add(button);
        }
    }

    private async Task RefreshState()
    {
        if (_refreshing) return;
        _refreshing = true;
        try
        {
            using var response = await _http.GetAsync("/state");
            response.EnsureSuccessStatusCode();
            var stateText = await response.Content.ReadAsStringAsync();
            if (stateText == _lastStateJson) return;
            _lastStateJson = stateText;
            _state = JsonNode.Parse(stateText)?.AsObject() ?? new();
            Footer.Text = "版本 " + Str(_state, "version");
            StatusText.Text = Str(_state, "status");
            if (_page == "home") PageHost.Content = CreateScroll(BuildHome());
            if (_page == "tasks") UpdateTaskRows();
            if (_page == "logs") PageHost.Content = BuildLogs();
        }
        catch (Exception ex)
        {
            StatusText.Text = "正在连接工作台…";
            SetNotice(ex.Message);
        }
        finally { _refreshing = false; }
    }

    private async Task<JsonObject> Request(string path, object? body = null)
    {
        var content = new StringContent(JsonSerializer.Serialize(body ?? new { }), Encoding.UTF8, "application/json");
        using var response = await _http.PostAsync(path, content);
        var json = JsonNode.Parse(await response.Content.ReadAsStringAsync())?.AsObject() ?? new();
        if (!response.IsSuccessStatusCode || !Bool(json, "ok"))
            throw new InvalidOperationException(Str(json, "error", "操作未完成"));
        return json;
    }

    private async void Run(string path, object? body = null)
    {
        try { await Request(path, body); SetNotice(""); await RefreshState(); }
        catch (Exception ex) { SetNotice(ex.Message); }
    }

    private void ShowPage(string key)
    {
        _page = key;
        _fields.Clear();
        _noticeBlock = null;
        _studyMinutes = null;
        _studyAutoSubmit = null;
        _studyMuteMedia = null;
        PageTitle.Text = key switch { "home" => "工作台", "tasks" => "课程任务", "logs" => "运行日志", _ => "设置" };
        PageSubtitle.Text = key switch {
            "home" => "课程进度与快捷操作", "tasks" => "筛选课程任务并选择要处理的内容",
            "logs" => "查看最近的自动化运行记录", _ => "账号、模型与学习偏好" };
        PageHost.Content = key switch {
            "home" => CreateScroll(BuildHome()), "tasks" => CreateScroll(BuildTasks()),
            "logs" => BuildLogs(), _ => CreateScroll(BuildSettings()) };
    }

    private static ScrollViewer CreateScroll(UIElement child) => new() { Content = child, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
    private StackPanel PageStack() => new() { Margin = new Thickness(0, 0, 12, 0) };
    private Border Card(UIElement child) => new() { Style = (Style)FindResource("Card"), Child = child };
    private static TextBlock Heading(string text) => new() { Text = text, FontSize = 17, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 0, 0, 10) };
    private static TextBlock Body(string text, double size = 14) => new() { Text = text, FontSize = size, TextWrapping = TextWrapping.Wrap };
    private static Button ActionButton(string label, Action action, bool primary = false)
    {
        var button = new Button { Content = label, MinWidth = 90 };
        if (primary) button.Style = (Style)Application.Current.FindResource("AccentButtonStyle");
        button.Click += (_, _) => action();
        return button;
    }
    private void AddNotice(Panel panel)
    {
        _noticeBlock = new TextBlock { Text = _noticeText,
            Foreground = (Brush)FindResource("SystemControlForegroundBaseMediumBrush"),
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 8, 0, 0) };
        panel.Children.Add(_noticeBlock);
    }
    private void SetNotice(string value)
    {
        _noticeText = value;
        if (_noticeBlock != null) _noticeBlock.Text = value;
    }

    private UIElement BuildHome()
    {
        var stack = PageStack();
        var metrics = new UniformGrid { Columns = 3, Margin = new Thickness(0, 0, 0, 14) };
        metrics.Children.Add(Card(Metric("发现任务", Arr(_state, "tasks").Count.ToString())));
        var progress = Obj(_state, "progress");
        metrics.Children.Add(Card(Metric("本次完成", Str(progress, "completed", "0") + " / " + Str(progress, "total", "0"))));
        metrics.Children.Add(Card(Metric("当前账号", Str(_state, "account", "未连接账号"))));
        stack.Children.Add(metrics);
        var status = new StackPanel();
        status.Children.Add(Heading("运行状态"));
        status.Children.Add(Body(Str(_state, "status", "等待登录"), 20));
        status.Children.Add(Body("模型 · " + Str(_state, "model", "未配置") + "     版本 · " + Str(_state, "version")));
        var buttons = new WpfWrapPanel { Margin = new Thickness(0, 14, 0, 0) };
        buttons.Children.Add(ActionButton("扫描全部课程", () => Run("/action", new { action = "scan" }), true));
        buttons.Children.Add(ActionButton("扫描当前单元", () => Run("/action", new { action = "scan_unit" })));
        buttons.Children.Add(ActionButton("处理已选任务", () => Run("/action", new { action = "run" })));
        buttons.Children.Add(ActionButton("处理当前页面", () => Run("/action", new { action = "quick" })));
        buttons.Children.Add(ActionButton("停止", () => Run("/stop")));
        buttons.Children.Add(ActionButton("重启浏览器", () => Run("/restart-browser")));
        status.Children.Add(buttons);
        var study = Obj(_state, "study");
        status.Children.Add(Heading("学习计时"));
        status.Children.Add(Body(Bool(study, "available")
            ? $"{Str(study, "taskTitle")} · 已学习 {Str(study, "elapsedText")} · 剩余 {Str(study, "remainingText")}" +
              (Bool(study, "paused") ? " · 已暂停" : "") + (Bool(study, "submitting") ? " · 正在作答提交" : "")
            : "选择课程任务后创建计划，或直接为浏览器当前题页计时。"));
        var studyButtons = new WpfWrapPanel { Margin = new Thickness(0, 10, 0, 0) };
        var previousMinutes = _studyMinutes?.Value ?? 30;
        if (previousMinutes < 1 || previousMinutes > 1440) previousMinutes = 30;
        _studyMinutes = new NumberBox { Minimum = 1, Maximum = 1440,
            Value = previousMinutes,
            Width = 130, Margin = new Thickness(0, 0, 10, 0), PlaceholderText = "分钟" };
        _studyAutoSubmit = new CheckBox { Content = "挂满后提交", IsChecked = _studyAutoSubmit?.IsChecked == true,
            VerticalAlignment = VerticalAlignment.Center };
        _studyMuteMedia = new CheckBox { Content = "自动静音", IsChecked = _studyMuteMedia?.IsChecked ?? true,
            VerticalAlignment = VerticalAlignment.Center };
        studyButtons.Children.Add(_studyMinutes);
        studyButtons.Children.Add(_studyAutoSubmit);
        studyButtons.Children.Add(_studyMuteMedia);
        studyButtons.Children.Add(ActionButton("按所选任务开始", () => Run("/study", new {
            minutes = (int)(_studyMinutes?.Value ?? 30), autoSubmit = _studyAutoSubmit?.IsChecked == true,
            muteMedia = _studyMuteMedia?.IsChecked == true }), true));
        studyButtons.Children.Add(ActionButton("仅计时当前页", () => Run("/study/current", new {
            minutes = (int)(_studyMinutes?.Value ?? 30), autoSubmit = _studyAutoSubmit?.IsChecked == true,
            muteMedia = _studyMuteMedia?.IsChecked == true })));
        studyButtons.Children.Add(ActionButton("继续计时", () => Run("/study/resume")));
        studyButtons.Children.Add(ActionButton(Bool(study, "paused") ? "继续计时" : "暂停",
            () => Run("/study/pause", new { paused = !Bool(study, "paused") })));
        studyButtons.Children.Add(ActionButton("跳过当前段", () => Run("/study/skip")));
        studyButtons.Children.Add(ActionButton("清除计划", () => Run("/study/clear")));
        status.Children.Add(studyButtons);
        AddNotice(status);
        stack.Children.Add(Card(status));
        var recent = new StackPanel();
        recent.Children.Add(Heading("最近日志"));
        foreach (var row in Arr(_state, "logs").TakeLast(5).Reverse())
            recent.Children.Add(Body(Str(row, "time") + "   " + Str(row, "message")));
        stack.Children.Add(Card(recent));
        return stack;
    }

    private static UIElement Metric(string label, string value)
    {
        var panel = new StackPanel();
        panel.Children.Add(Body(label, 13));
        panel.Children.Add(new TextBlock { Text = value, FontSize = 24, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 6, 0, 0) });
        return panel;
    }

    private UIElement BuildTasks()
    {
        var stack = PageStack();
        var toolbar = new WpfWrapPanel();
        _search = new TextBox { Width = 250, Margin = new Thickness(0, 0, 8, 8), ToolTip = "搜索任务" };
        _search.TextChanged += (_, _) => UpdateTaskRows();
        _unitFilter = new ComboBox { Width = 190, Margin = new Thickness(0, 0, 8, 8) };
        _statusFilter = new ComboBox { Width = 150, Margin = new Thickness(0, 0, 8, 8) };
        foreach (var item in new[] { "全部状态", "未完成", "已完成", "必做" }) _statusFilter.Items.Add(item);
        _statusFilter.SelectedIndex = 0; _statusFilter.SelectionChanged += (_, _) => UpdateTaskRows();
        toolbar.Children.Add(_search); toolbar.Children.Add(_unitFilter); toolbar.Children.Add(_statusFilter);
        toolbar.Children.Add(ActionButton("全选", () => SelectVisible("all")));
        toolbar.Children.Add(ActionButton("选择必做", () => SelectVisible("required")));
        toolbar.Children.Add(ActionButton("选择未完成", () => SelectVisible("pending")));
        toolbar.Children.Add(ActionButton("清除选择", () => SelectVisible("none")));
        stack.Children.Add(toolbar);
        var options = new WpfWrapPanel();
        var exclude = new CheckBox { Content = "排除不计分任务", IsChecked = Bool(_state, "excludeUngraded") };
        exclude.Checked += (_, _) => Run("/exclude-ungraded", new { enabled = true });
        exclude.Unchecked += (_, _) => Run("/exclude-ungraded", new { enabled = false });
        options.Children.Add(exclude);
        options.Children.Add(ActionButton("刷新任务", () => Run("/action", new { action = "scan" })));
        options.Children.Add(ActionButton("处理已选任务", () => Run("/action", new { action = "run" }), true));
        stack.Children.Add(options);
        _taskRows = new StackPanel();
        stack.Children.Add(_taskRows);
        AddNotice(stack);
        UpdateTaskRows();
        return stack;
    }

    private List<JsonNode> FilteredTasks()
    {
        var query = _search?.Text?.Trim() ?? "";
        var unit = _unitFilter?.SelectedItem?.ToString() ?? "全部单元";
        var filter = _statusFilter?.SelectedIndex ?? 0;
        return Arr(_state, "tasks").OfType<JsonNode>().Where(t =>
            (unit == "全部单元" || Str(t, "unit") == unit) &&
            (query.Length == 0 || (Str(t, "title") + " " + Str(t, "section") + " " + Str(t, "unit")).Contains(query, StringComparison.CurrentCultureIgnoreCase)) &&
            (filter == 0 || filter == 1 && Str(t, "status") != "done" || filter == 2 && Str(t, "status") == "done" || filter == 3 && Bool(t, "required"))).ToList();
    }

    private void UpdateTaskRows()
    {
        if (_taskRows is null) return;
        var units = Arr(_state, "tasks").Select(t => Str(t, "unit")).Distinct().Order().ToList();
        var selected = _unitFilter?.SelectedItem?.ToString();
        if (_unitFilter != null && (_unitFilter.Items.Count != units.Count + 1 || _unitFilter.Items.Cast<string>().Skip(1).Where((u, i) => i >= units.Count || u != units[i]).Any()))
        {
            _unitFilter.Items.Clear(); _unitFilter.Items.Add("全部单元"); foreach (var item in units) _unitFilter.Items.Add(item);
            _unitFilter.SelectedItem = units.Contains(selected ?? "") ? selected : "全部单元";
        }
        _taskRows.Children.Clear();
        foreach (var task in FilteredTasks())
        {
            var row = new DockPanel { LastChildFill = true, Margin = new Thickness(2, 7, 2, 7) };
            var check = new CheckBox { IsChecked = Bool(task, "selected"), VerticalAlignment = VerticalAlignment.Center,
                IsEnabled = !Bool(_state, "busy") && !(Bool(_state, "excludeUngraded") && task["scored"]?.ToString() == "false") };
            var id = Str(task, "id");
            check.Checked += (_, _) => Run("/selection", new { ids = new[] { id }, selected = true });
            check.Unchecked += (_, _) => Run("/selection", new { ids = new[] { id }, selected = false });
            DockPanel.SetDock(check, Dock.Left); row.Children.Add(check);
            var details = new StackPanel { Margin = new Thickness(12, 0, 0, 0) };
            details.Children.Add(new TextBlock { Text = Str(task, "title"), FontSize = 15, FontWeight = FontWeights.Medium });
            details.Children.Add(Body(Str(task, "unit") + "  /  " + Str(task, "section") + "     " + Str(task, "statusText", Str(task, "status")) +
                (task["score"] != null ? "     " + task["score"] + " 分" : "") + (Bool(task, "required") ? "     必做" : ""), 12));
            row.Children.Add(details);
            _taskRows.Children.Add(Card(row));
        }
    }

    private void SelectVisible(string mode) => Run("/selection/mode", new { mode, ids = FilteredTasks().Select(t => Str(t, "id")).ToArray() });

    private ScrollViewer BuildLogs()
    {
        if (_page != "logs") return CreateScroll(new StackPanel());
        var oldOffset = (PageHost.Content as ScrollViewer)?.VerticalOffset ?? 0;
        var stack = PageStack();
        var actions = new WpfWrapPanel();
        actions.Children.Add(ActionButton("复制日志", () => {
            Clipboard.SetText(string.Join(Environment.NewLine, Arr(_state, "logs").Select(x => Str(x, "time") + "  " + Str(x, "message")))); SetNotice("日志已复制");
        }));
        actions.Children.Add(ActionButton("检测 API", () => Run("/test-api")));
        stack.Children.Add(actions);
        AddNotice(stack);
        foreach (var item in Arr(_state, "logs").Reverse())
            stack.Children.Add(Card(Body(Str(item, "time") + "   " + Str(item, "message"))));
        var viewer = CreateScroll(stack);
        viewer.Dispatcher.BeginInvoke(() => viewer.ScrollToVerticalOffset(oldOffset), DispatcherPriority.Loaded);
        return viewer;
    }

    private UIElement BuildSettings()
    {
        var stack = PageStack();
        _settings = LoadSettings();
        AddSection(stack, "U校园账号", new[] { ("username", "用户名", false), ("password", "密码", true), ("url", "登录地址", false) });
        AddSection(stack, "AI 模型服务", new[] { ("api_key", "API Key", true), ("base_url", "API 地址", false), ("model", "模型名称", false), ("max_tokens", "最大 Tokens", false), ("temperature", "Temperature", false) });
        AddSection(stack, "服务令牌", new[] { ("token_full", "U校园访问令牌（可选）", true) });
        AddSection(stack, "答题与语音", new[] { ("score_threshold", "普通题达标分", false), ("record_score_threshold", "录音题达标分", false), ("target_accuracy", "目标正确率", false), ("skip_record_mode", "录音题处理方式", false), ("tts_voice", "语音音色", false), ("tts_proxy", "语音代理", false) });
        var options = new StackPanel(); options.Children.Add(Heading("偏好设置"));
        AddCombo(options, "browser", "浏览器", new[] { ("edge", "Microsoft Edge"), ("chrome", "Google Chrome") });
        AddCombo(options, "theme_mode", "外观", new[] { ("system", "跟随系统"), ("light", "浅色"), ("dark", "深色") });
        AddCombo(options, "tts_engine", "语音引擎", new[] { ("auto", "自动"), ("edge", "Edge 在线语音"), ("sapi", "Windows 语音"), ("off", "关闭") });
        AddCheck(options, "answer_api_enabled", "启用 AI 答案接口");
        AddCheck(options, "debug_mode", "启用调试模式");
        AddCheck(options, "screenshot", "保存任务截图");
        AddCheck(options, "animations_enabled", "启用界面动画");
        AddCheck(options, "update_check", "启动时检查更新");
        stack.Children.Add(Card(options));
        var actions = new WpfWrapPanel();
        actions.Children.Add(ActionButton("保存设置", SaveSettings, true));
        actions.Children.Add(ActionButton("检测 API", () => Run("/test-api")));
        stack.Children.Add(actions);
        AddNotice(stack);
        return stack;
    }

    private JsonObject LoadSettings()
    {
        try { return JsonNode.Parse(_http.GetStringAsync("/settings").GetAwaiter().GetResult())?.AsObject() ?? new(); }
        catch { return new(); }
    }

    private async Task<JsonObject> LoadSettingsAsync()
    {
        try { return JsonNode.Parse(await _http.GetStringAsync("/settings"))?.AsObject() ?? new(); }
        catch { return new(); }
    }

    private static void ApplyTheme(string mode)
    {
        ThemeManager.Current.ApplicationTheme = mode.ToLowerInvariant() switch
        {
            "dark" => ApplicationTheme.Dark,
            "light" => ApplicationTheme.Light,
            _ => null
        };
    }

    private void AddSection(Panel parent, string title, (string Key, string Label, bool Secret)[] fields)
    {
        var panel = new StackPanel(); panel.Children.Add(Heading(title));
        foreach (var field in fields)
        {
            panel.Children.Add(Body(field.Label, 13));
            Control box;
            if (field.Secret)
            {
                var password = new PasswordBox { Password = Str(_settings, field.Key), MinWidth = 340,
                    HorizontalAlignment = HorizontalAlignment.Stretch, Margin = new Thickness(0, 5, 0, 12) };
                box = password;
            }
            else
            {
                var text = new TextBox { Text = Str(_settings, field.Key), MinWidth = 340,
                    HorizontalAlignment = HorizontalAlignment.Stretch };
                box = text;
            }
            _fields[field.Key] = box; panel.Children.Add(box);
        }
        parent.Children.Add(Card(panel));
    }

    private void AddCombo(Panel panel, string key, string label, (string Value, string Text)[] items)
    {
        panel.Children.Add(Body(label, 13));
        var combo = new ComboBox { MinWidth = 260, HorizontalAlignment = HorizontalAlignment.Left, DisplayMemberPath = "Text", SelectedValuePath = "Value" };
        foreach (var item in items) combo.Items.Add(new ComboOption(item.Value, item.Text));
        combo.SelectedValue = Str(_settings, key, items[0].Value);
        if (key == "theme_mode")
            combo.SelectionChanged += (_, _) => ApplyTheme(combo.SelectedValue?.ToString() ?? "system");
        _fields[key] = combo; panel.Children.Add(combo);
    }

    private void AddCheck(Panel panel, string key, string label)
    {
        var check = new CheckBox { Content = label, IsChecked = Bool(_settings, key) };
        _fields[key] = check; panel.Children.Add(check);
    }

    private async void SaveSettings()
    {
        var data = new Dictionary<string, object?>();
        foreach (var (key, control) in _fields)
            data[key] = control switch {
                PasswordBox secret => secret.Password,
                TextBox text => text.Text,
                ComboBox combo => combo.SelectedValue?.ToString(),
                CheckBox check => check.IsChecked == true,
                _ => null
            };
        try
        {
            var result = await Request("/settings", data);
            _settings = LoadSettings();
            ApplyTheme(Str(_settings, "theme_mode", "system"));
            SetNotice(Str(result, "message", "设置已保存"));
            if (_setup) { MessageBox.Show("配置已保存，请重新启动程序。", "UnipusAI-Helper"); Close(); }
        }
        catch (Exception ex) { SetNotice(ex.Message); }
    }

    private sealed record ComboOption(string Value, string Text);
    private static JsonObject Obj(JsonObject parent, string key) => parent[key] as JsonObject ?? new();
    private static JsonArray Arr(JsonObject parent, string key) => parent[key] as JsonArray ?? new();
    private static string Str(JsonNode? node, string key, string fallback = "") => node is JsonObject obj ? obj[key]?.ToString() ?? fallback : fallback;
    private static bool Bool(JsonNode? node, string key) => bool.TryParse(Str(node, key), out var value) && value;
}
