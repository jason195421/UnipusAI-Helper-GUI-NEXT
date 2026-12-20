using System.Net.Http;
using System.Net.Http.Headers;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;
using System.Windows.Controls.Primitives;
using System.Windows.Data;
using LayUI.Wpf.Controls;
using LayUI.Wpf.Enum;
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
    private bool _connected;
    private bool _updatingUnitFilter;
    private bool _updatingTaskRows;
    private string _taskGridSignature = "";
    private readonly Dictionary<string, Control> _fields = new();
    private string _noticeText = "";
    private TextBlock? _noticeBlock;
    private readonly List<LayButton> _navigationButtons = new();
    private readonly List<TextBlock> _navigationIcons = new();
    private LayDataGrid? _taskGrid;
    private ObservableCollection<TaskGridRow>? _taskGridRows;
    private LayTextBox? _search;
    private LayComboBox? _unitFilter;
    private LayComboBox? _statusFilter;
    private LayNumericUpDown? _studyMinutes;
    private LayCheckBox? _studyAutoSubmit;
    private LayCheckBox? _studyMuteMedia;
    private TextBlock? _taskCountValue;
    private TextBlock? _progressValue;
    private LayProgressBar? _taskProgressBar;
    private TextBlock? _accountValue;
    private TextBlock? _homeStatus;
    private TextBlock? _homeModelInfo;
    private TextBlock? _studyStatus;
    private LayButton? _studyPauseButton;
    private StackPanel? _recentLogRows;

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
            ("home", "工作台", "\uf015"), ("tasks", "课程任务", "\uf0ae"),
            ("logs", "运行日志", "\uf022"), ("settings", "设置", "\uf013") })
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            content.Children.Add(new TextBlock { Text = icon, FontFamily = (FontFamily)FindResource("IconFont-FontAwesome"),
                FontSize = 17, Width = 25, VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)FindResource("SidebarMuted") });
            _navigationIcons.Add((TextBlock)content.Children[0]);
            content.Children.Add(new TextBlock { Text = label, FontSize = 14, VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)FindResource("SidebarForeground") });
            var button = new LayButton { Content = content,
                Style = (Style)FindResource("NavigationButton"), Type = ButtonStyle.Customize,
                Background = (Brush)FindResource("SidebarBackground"),
                HoverBackground = (Brush)FindResource("SidebarSecondary"),
                BorderBrush = Brushes.Transparent, Foreground = (Brush)FindResource("SidebarForeground"), Tag = key };
            AutomationProperties.SetName(button, label);
            button.Click += (_, _) => ShowPage(key);
            Navigation.Children.Add(button);
            _navigationButtons.Add(button);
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
            var wasConnected = _connected;
            _connected = true;
            if (!wasConnected) SetNotice("");
            if (stateText == _lastStateJson) return;
            _lastStateJson = stateText;
            _state = JsonNode.Parse(stateText)?.AsObject() ?? new();
            Footer.Text = "版本 " + Str(_state, "version");
            StatusText.Text = Str(_state, "status");
            StatusDot.Fill = Bool(_state, "busy")
                ? (Brush)FindResource("Warning")
                : Bool(_state, "ready") ? (Brush)FindResource("LayPrimary") : (Brush)FindResource("TextSecondary");
            if (_page == "home") UpdateHomeState();
            if (_page == "tasks") UpdateTaskRows();
            if (_page == "logs") PageHost.Content = BuildLogs();
        }
        catch (Exception ex)
        {
            _connected = false;
            _lastStateJson = "";
            StatusText.Text = "正在连接工作台…";
            StatusDot.Fill = (Brush)FindResource("Warning");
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
        catch (Exception ex)
        {
            if (path.StartsWith("/selection", StringComparison.Ordinal))
            {
                _lastStateJson = "";
                await RefreshState();
            }
            SetNotice(ex.Message);
        }
    }

    private void ShowPage(string key)
    {
        _page = key;
        _fields.Clear();
        _noticeBlock = null;
        foreach (var (button, index) in _navigationButtons.Select((button, index) => (button, index)))
        {
            var selected = new[] { "home", "tasks", "logs", "settings" }[index] == key;
            button.Background = (Brush)FindResource(selected ? "LayPrimary" : "SidebarBackground");
            button.HoverBackground = (Brush)FindResource(selected ? "LayPrimary" : "SidebarSecondary");
            _navigationIcons[index].Foreground = (Brush)FindResource(selected ? "SidebarForeground" : "SidebarMuted");
        }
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
    private LayGroupBox Card(UIElement child) => new() { Style = (Style)FindResource("Card"), Content = child };
    private TextBlock Heading(string text) => new() { Text = text, Style = (Style)FindResource("SectionHeading") };
    private static TextBlock Body(string text, double size = 14) => new() { Text = text, FontSize = size,
        Foreground = (Brush)Application.Current.FindResource("TextSecondary"), TextWrapping = TextWrapping.Wrap };
    private static LayButton ActionButton(string label, Action action, bool primary = false, bool danger = false)
    {
        var icon = ActionIcon(label);
        UIElement content;
        if (icon.Length > 0)
        {
            var row = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            row.Children.Add(new TextBlock { Text = icon, FontFamily = (FontFamily)Application.Current.FindResource("IconFont-FontAwesome"),
                FontSize = 14, Width = 20, VerticalAlignment = VerticalAlignment.Center });
            row.Children.Add(new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center });
            content = row;
        }
        else content = new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center };
        var button = new LayButton { Content = content, MinWidth = Math.Max(96, label.Length * 14 + 50),
            Type = danger ? ButtonStyle.Danger : primary ? ButtonStyle.Default : ButtonStyle.Primary };
        AutomationProperties.SetName(button, label);
        button.Click += (_, _) => action();
        return button;
    }

    private static string ActionIcon(string label) => label switch
    {
        "扫描全部课程" or "刷新任务" => "\uf021",
        "扫描当前单元" => "\uf002",
        "处理已选任务" or "按所选任务开始" or "继续计时" => "\uf04b",
        "处理当前页面" => "\uf0e7",
        "停止" => "\uf04d",
        "重启浏览器" => "\uf01e",
        "仅计时当前页" => "\uf017",
        "暂停" => "\uf04c",
        "跳过当前段" => "\uf04e",
        "清除计划" => "\uf014",
        "全选" => "\uf046",
        "选择必做" => "\uf006",
        "选择未完成" => "\uf096",
        "清除选择" => "\uf12d",
        "复制日志" => "\uf0c5",
        "检测 API" => "\uf1e6",
        "保存设置" => "\uf0c7",
        _ => ""
    };
    private void AddNotice(Panel panel)
    {
        _noticeBlock = new TextBlock { Text = _noticeText,
            Foreground = (Brush)FindResource("TextSecondary"),
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 8, 0, 0) };
        panel.Children.Add(_noticeBlock);
    }
    private void SetNotice(string value)
    {
        _noticeText = value;
        if (_noticeBlock != null) _noticeBlock.Text = value;
    }

    private void AboutButton_Click(object sender, RoutedEventArgs e)
    {
        var version = Str(_state, "version", "3.9.31");
        var content = new StackPanel { Margin = new Thickness(24, 18, 24, 20), Width = 430 };
        var title = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 18) };
        title.Children.Add(new Border { Width = 46, Height = 46, CornerRadius = new CornerRadius(10),
            Background = (Brush)FindResource("LayPrimary"), Child = new TextBlock { Text = "U", Foreground = Brushes.White,
                FontSize = 26, FontWeight = FontWeights.Bold, HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center } });
        var titleText = new StackPanel { Margin = new Thickness(12, 0, 0, 0) };
        titleText.Children.Add(new TextBlock { Text = "UnipusAI-Helper", FontSize = 21, FontWeight = FontWeights.SemiBold });
        titleText.Children.Add(Body("Python 桌面版 · LayUI-WPF Beta", 13));
        title.Children.Add(titleText);
        content.Children.Add(title);
        content.Children.Add(AboutRow("版本", version));
        content.Children.Add(AboutRow("界面", "LayUI-WPF Beta，可在设置中切换回 Qt Quick"));
        content.Children.Add(AboutRow("功能", "U校园AI版刷课工具"));
        content.Children.Add(AboutRow("项目地址", "https://github.com/jason195421/UnipusAI-Helper-GUI-NEXT"));
        content.Children.Add(new TextBlock { Text = "本项目是开源的，欢迎贡献代码和提出建议。",
            Foreground = (Brush)FindResource("TextSecondary"), TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 18) });
        var close = ActionButton("关闭", () => { if (Window.GetWindow(content) is LayWindow dialog) dialog.Close(); });
        close.HorizontalAlignment = HorizontalAlignment.Right;
        content.Children.Add(close);
        var window = new LayWindow
        {
            Title = "关于项目",
            Width = 500,
            Height = 360,
            MinWidth = 500,
            MinHeight = 360,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Owner = this,
            HeaderContent = "关于项目",
            HeaderBackground = (Brush)FindResource("SidebarBackground"),
            HeaderForeground = Brushes.White,
            Content = content
        };
        window.ShowDialog();
    }

    private UIElement AboutRow(string label, string value)
    {
        var row = new Grid { Margin = new Thickness(0, 4, 0, 4) };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(70) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.Children.Add(Body(label, 13));
        var valueText = Body(value, 13);
        valueText.Foreground = (Brush)FindResource("TextPrimary");
        Grid.SetColumn(valueText, 1);
        row.Children.Add(valueText);
        return row;
    }

    private UIElement BuildHome()
    {
        var stack = PageStack();
        var metrics = new UniformGrid { Columns = 3, Margin = new Thickness(0, 0, 0, 14) };
        metrics.Children.Add(Card(Metric("发现任务", Arr(_state, "tasks").Count.ToString(), out _taskCountValue)));
        var progress = Obj(_state, "progress");
        metrics.Children.Add(Card(ProgressMetric(progress)));
        metrics.Children.Add(Card(Metric("当前账号", Str(_state, "account", "未连接账号"), out _accountValue)));
        stack.Children.Add(metrics);
        var status = new StackPanel();
        status.Children.Add(Heading("运行状态"));
        _homeStatus = Body(Str(_state, "status", "等待登录"), 20);
        _homeModelInfo = Body("模型 · " + Str(_state, "model", "未配置") + "     版本 · " + Str(_state, "version"));
        status.Children.Add(_homeStatus);
        status.Children.Add(_homeModelInfo);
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
        _studyStatus = Body(Bool(study, "available")
            ? $"{Str(study, "taskTitle")} · 已学习 {Str(study, "elapsedText")} · 剩余 {Str(study, "remainingText")}" +
              (Bool(study, "paused") ? " · 已暂停" : "") + (Bool(study, "submitting") ? " · 正在作答提交" : "")
            : "选择课程任务后创建计划，或直接为浏览器当前题页计时。");
        status.Children.Add(_studyStatus);
        var studyButtons = new WpfWrapPanel { Margin = new Thickness(0, 10, 0, 0) };
        _studyMinutes = new LayNumericUpDown { Value = _studyMinutes?.Value ?? 30,
            MinValue = 1, MaxValue = 1440, Increment = 1, Width = 130,
            Margin = new Thickness(0, 0, 10, 0), ValueFormat = "0",
            ToolTip = "请输入 1 到 1440 分钟" };
        _studyAutoSubmit = new LayCheckBox { Content = "挂满后提交", IsChecked = _studyAutoSubmit?.IsChecked == true,
            VerticalAlignment = VerticalAlignment.Center };
        _studyMuteMedia = new LayCheckBox { Content = "自动静音", IsChecked = _studyMuteMedia?.IsChecked ?? true,
            VerticalAlignment = VerticalAlignment.Center };
        studyButtons.Children.Add(_studyMinutes);
        studyButtons.Children.Add(_studyAutoSubmit);
        studyButtons.Children.Add(_studyMuteMedia);
        studyButtons.Children.Add(ActionButton("按所选任务开始", () => StartStudy("/study"), true));
        studyButtons.Children.Add(ActionButton("仅计时当前页", () => StartStudy("/study/current")));
        studyButtons.Children.Add(ActionButton("继续计时", () => Run("/study/resume")));
        _studyPauseButton = ActionButton(Bool(study, "paused") ? "继续计时" : "暂停",
            () => Run("/study/pause", new { paused = !Bool(study, "paused") }));
        studyButtons.Children.Add(_studyPauseButton);
        studyButtons.Children.Add(ActionButton("跳过当前段", () => Run("/study/skip")));
        studyButtons.Children.Add(ActionButton("清除计划", () => Run("/study/clear")));
        status.Children.Add(studyButtons);
        AddNotice(status);
        stack.Children.Add(Card(status));
        var recent = new StackPanel();
        recent.Children.Add(Heading("最近日志"));
        _recentLogRows = new StackPanel();
        recent.Children.Add(_recentLogRows);
        UpdateRecentLogs();
        stack.Children.Add(Card(recent));
        return stack;
    }

    private static UIElement Metric(string label, string value, out TextBlock valueBlock)
    {
        var panel = new StackPanel();
        panel.Children.Add(Body(label, 13));
        valueBlock = new TextBlock { Text = value, FontSize = 24, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 6, 0, 0) };
        panel.Children.Add(valueBlock);
        return panel;
    }

    private UIElement ProgressMetric(JsonObject progress)
    {
        var panel = new StackPanel();
        panel.Children.Add(Body("本次完成", 13));
        _progressValue = new TextBlock { Text = ProgressLabel(progress), FontSize = 24,
            FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 6, 0, 10) };
        panel.Children.Add(_progressValue);
        _taskProgressBar = new LayProgressBar
        {
            Style = (Style)FindResource("LayProgressBarStyle"),
            Minimum = 0,
            Maximum = 100,
            Value = ProgressPercent(progress),
            Height = 12,
            Radius = 6,
            Foreground = (Brush)FindResource("LayPrimary"),
            Background = (Brush)FindResource("CardBorder")
        };
        AutomationProperties.SetName(_taskProgressBar, "本次任务完成进度");
        panel.Children.Add(_taskProgressBar);
        return panel;
    }

    private static string ProgressLabel(JsonObject progress) =>
        Str(progress, "completed", "0") + " / " + Str(progress, "total", "0");

    private static double ProgressPercent(JsonObject progress)
    {
        if (!double.TryParse(Str(progress, "completed", "0"), out var completed) ||
            !double.TryParse(Str(progress, "total", "0"), out var total) || total <= 0)
            return 0;
        return Math.Clamp(completed / total * 100, 0, 100);
    }

    private void UpdateHomeState()
    {
        if (_homeStatus == null) return;
        var progress = Obj(_state, "progress");
        _taskCountValue!.Text = Arr(_state, "tasks").Count.ToString();
        _progressValue!.Text = ProgressLabel(progress);
        _taskProgressBar!.Value = ProgressPercent(progress);
        _accountValue!.Text = Str(_state, "account", "未连接账号");
        _homeStatus.Text = Str(_state, "status", "等待登录");
        _homeModelInfo!.Text = "模型 · " + Str(_state, "model", "未配置") + "     版本 · " + Str(_state, "version");
        var study = Obj(_state, "study");
        _studyStatus!.Text = Bool(study, "available")
            ? $"{Str(study, "taskTitle")} · 已学习 {Str(study, "elapsedText")} · 剩余 {Str(study, "remainingText")}" +
              (Bool(study, "paused") ? " · 已暂停" : "") + (Bool(study, "submitting") ? " · 正在作答提交" : "")
            : "选择课程任务后创建计划，或直接为浏览器当前题页计时。";
        _studyPauseButton!.Content = Bool(study, "paused") ? "继续计时" : "暂停";
        UpdateRecentLogs();
    }

    private void UpdateRecentLogs()
    {
        if (_recentLogRows == null) return;
        _recentLogRows.Children.Clear();
        foreach (var row in Arr(_state, "logs").TakeLast(5).Reverse())
            _recentLogRows.Children.Add(Body(Str(row, "time") + "   " + Str(row, "message")));
    }

    private void StartStudy(string path)
    {
        if (_studyMinutes == null || _studyMinutes.Value < 1 || _studyMinutes.Value > 1440)
        {
            SetNotice("学习时长需要填写 1 到 1440 之间的整数分钟。");
            _studyMinutes?.Focus();
            return;
        }
        var minutes = decimal.ToInt32(_studyMinutes.Value);
        Run(path, new { minutes, autoSubmit = _studyAutoSubmit?.IsChecked == true,
            muteMedia = _studyMuteMedia?.IsChecked == true });
    }

    private UIElement BuildTasks()
    {
        _taskGridSignature = "";
        var stack = PageStack();
        var toolbar = new WpfWrapPanel();
        _search = new LayTextBox { Width = 250, Margin = new Thickness(0, 0, 8, 8), Watermark = "搜索任务" };
        _search.TextChanged += (_, _) => UpdateTaskRows();
        _unitFilter = new LayComboBox { Width = 190, Margin = new Thickness(0, 0, 8, 8) };
        _unitFilter.SelectionChanged += (_, _) => { if (!_updatingUnitFilter) UpdateTaskRows(); };
        _statusFilter = new LayComboBox { Width = 150, Margin = new Thickness(0, 0, 8, 8) };
        foreach (var item in new[] { "全部状态", "未完成", "已完成", "必做" }) _statusFilter.Items.Add(item);
        _statusFilter.SelectedIndex = 0; _statusFilter.SelectionChanged += (_, _) => UpdateTaskRows();
        toolbar.Children.Add(_search); toolbar.Children.Add(_unitFilter); toolbar.Children.Add(_statusFilter);
        toolbar.Children.Add(ActionButton("全选", () => SelectVisible("all")));
        toolbar.Children.Add(ActionButton("选择必做", () => SelectVisible("required")));
        toolbar.Children.Add(ActionButton("选择未完成", () => SelectVisible("pending")));
        toolbar.Children.Add(ActionButton("清除选择", () => SelectVisible("none")));
        stack.Children.Add(toolbar);
        var options = new WpfWrapPanel();
        var exclude = new LayCheckBox { Content = "排除不计分任务", IsChecked = Bool(_state, "excludeUngraded") };
        exclude.Checked += (_, _) => Run("/exclude-ungraded", new { enabled = true });
        exclude.Unchecked += (_, _) => Run("/exclude-ungraded", new { enabled = false });
        options.Children.Add(exclude);
        options.Children.Add(ActionButton("刷新任务", () => Run("/action", new { action = "scan" })));
        options.Children.Add(ActionButton("处理已选任务", () => Run("/action", new { action = "run" }), true));
        stack.Children.Add(options);
        _taskGrid = BuildTaskGrid();
        stack.Children.Add(Card(_taskGrid));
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
        if (_taskGrid is null) return;
        var units = Arr(_state, "tasks").Select(t => Str(t, "unit")).Distinct().Order().ToList();
        var selected = _unitFilter?.SelectedItem?.ToString();
        if (_unitFilter != null && (_unitFilter.Items.Count != units.Count + 1 || _unitFilter.Items.Cast<string>().Skip(1).Where((u, i) => i >= units.Count || u != units[i]).Any()))
        {
            _updatingUnitFilter = true;
            try
            {
                _unitFilter.Items.Clear(); _unitFilter.Items.Add("全部单元"); foreach (var item in units) _unitFilter.Items.Add(item);
                _unitFilter.SelectedItem = units.Contains(selected ?? "") ? selected : "全部单元";
            }
            finally { _updatingUnitFilter = false; }
        }
        var rows = FilteredTasks().Select(TaskGridRow.From).ToList();
        var signature = TaskGridSignature(rows);
        _taskGrid.IsEnabled = !Bool(_state, "busy");
        if (signature == _taskGridSignature) return;
        _taskGridSignature = signature;
        if (_taskGridRows != null && _taskGridRows.Select(row => row.Id).SequenceEqual(rows.Select(row => row.Id)))
        {
            _updatingTaskRows = true;
            try
            {
                for (var i = 0; i < rows.Count; i++) _taskGridRows[i].UpdateFrom(rows[i]);
            }
            finally { _updatingTaskRows = false; }
            return;
        }
        _taskGridRows = new ObservableCollection<TaskGridRow>(rows);
        foreach (var row in _taskGridRows)
            row.SelectionChanged = TaskGridRow_SelectionChanged;
        _taskGrid.ItemsSource = _taskGridRows;
    }

    private static string TaskGridSignature(IEnumerable<TaskGridRow> rows) =>
        JsonSerializer.Serialize(rows.Select(row => new
        {
            row.Id, row.Selected, row.Unit, row.Title, row.Section,
            row.StatusText, row.ProgressPercent, row.ProgressText
        }));

    private void TaskGridRow_SelectionChanged(TaskGridRow row, bool selected)
    {
        if (_updatingTaskRows) return;
        if (_taskGridRows != null) _taskGridSignature = TaskGridSignature(_taskGridRows);
        Run("/selection", new { ids = new[] { row.Id }, selected });
    }

    private LayDataGrid BuildTaskGrid()
    {
        var grid = new LayDataGrid
        {
            Style = (Style)FindResource("LayDataGridStyle"),
            AutoGenerateColumns = false,
            CanUserAddRows = false,
            CanUserDeleteRows = false,
            IsReadOnly = false,
            NoDataTips = "暂无课程任务",
            IsActive = false,
            MinHeight = 180,
            MaxHeight = 460,
            Margin = new Thickness(0, 4, 0, 4)
        };
        grid.Columns.Add(new DataGridTemplateColumn
        {
            Header = "选择",
            Width = 58,
            CellTemplate = SelectionCellTemplate()
        });
        grid.Columns.Add(new DataGridTextColumn { Header = "单元", Binding = new Binding(nameof(TaskGridRow.Unit)), Width = 130, IsReadOnly = true });
        grid.Columns.Add(new DataGridTextColumn { Header = "任务名称", Binding = new Binding(nameof(TaskGridRow.Title)), Width = new DataGridLength(1, DataGridLengthUnitType.Star), IsReadOnly = true });
        grid.Columns.Add(new DataGridTextColumn { Header = "章节", Binding = new Binding(nameof(TaskGridRow.Section)), Width = 160, IsReadOnly = true });
        grid.Columns.Add(new DataGridTextColumn { Header = "状态", Binding = new Binding(nameof(TaskGridRow.StatusText)), Width = 100, IsReadOnly = true });
        grid.Columns.Add(new DataGridTemplateColumn { Header = "进度", Width = 190, CellTemplate = ProgressCellTemplate() });
        return grid;
    }

    private DataTemplate SelectionCellTemplate()
    {
        var check = new FrameworkElementFactory(typeof(LayCheckBox));
        check.SetResourceReference(FrameworkElement.StyleProperty, "LayCheckBoxStyle");
        check.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Center);
        check.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        check.SetValue(ToggleButton.IsThreeStateProperty, false);
        check.SetBinding(ToggleButton.IsCheckedProperty, new Binding(nameof(TaskGridRow.Selected))
        {
            Mode = BindingMode.TwoWay,
            UpdateSourceTrigger = UpdateSourceTrigger.PropertyChanged
        });
        return new DataTemplate { VisualTree = check };
    }

    private DataTemplate ProgressCellTemplate()
    {
        var panel = new FrameworkElementFactory(typeof(StackPanel));
        panel.SetValue(StackPanel.OrientationProperty, Orientation.Horizontal);
        panel.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        var bar = new FrameworkElementFactory(typeof(LayProgressBar));
        bar.SetResourceReference(FrameworkElement.StyleProperty, "LayProgressBarStyle");
        bar.SetValue(FrameworkElement.WidthProperty, 118d);
        bar.SetValue(FrameworkElement.HeightProperty, 8d);
        bar.SetValue(LayProgressBar.RadiusProperty, 4d);
        bar.SetValue(ProgressBar.MinimumProperty, 0d);
        bar.SetValue(ProgressBar.MaximumProperty, 100d);
        bar.SetBinding(ProgressBar.ValueProperty, new Binding(nameof(TaskGridRow.ProgressPercent)));
        panel.AppendChild(bar);
        var text = new FrameworkElementFactory(typeof(TextBlock));
        text.SetValue(FrameworkElement.MarginProperty, new Thickness(8, 0, 0, 0));
        text.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        text.SetBinding(TextBlock.TextProperty, new Binding(nameof(TaskGridRow.ProgressText)));
        panel.AppendChild(text);
        return new DataTemplate { VisualTree = panel };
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
        AddSection(stack, "U校园账号", new[] { ("username", "用户名", false), ("password", "密码", true), ("url", "登录地址", false) });
        AddSection(stack, "AI 模型服务", new[] { ("api_key", "API Key", true), ("base_url", "API 地址", false), ("model", "模型名称", false), ("max_tokens", "最大 Tokens", false), ("temperature", "Temperature", false) });
        AddSection(stack, "服务令牌", new[] { ("token_full", "U校园访问令牌（可选）", true) });
        AddSection(stack, "答题与语音", new[] { ("score_threshold", "普通题达标分", false), ("record_score_threshold", "录音题达标分", false), ("target_accuracy", "目标正确率", false), ("skip_record_mode", "录音题处理方式", false), ("tts_voice", "语音音色", false), ("tts_proxy", "语音代理", false) });
        var options = new StackPanel(); options.Children.Add(Heading("偏好设置"));
        AddCombo(options, "browser", "浏览器", new[] { ("edge", "Microsoft Edge"), ("chrome", "Google Chrome") });
        AddCombo(options, "tts_engine", "语音引擎", new[] { ("auto", "自动"), ("edge", "Edge 在线语音"), ("sapi", "Windows 语音"), ("off", "关闭") });
        AddSwitch(options, "answer_api_enabled", "启用 AI 答案接口");
        AddSwitch(options, "debug_mode", "启用调试模式");
        AddSwitch(options, "screenshot", "保存任务截图");
        AddSwitch(options, "animations_enabled", "启用界面动画");
        AddSwitch(options, "update_check", "启动时检查更新");
        AddSwitch(options, "ui_backend", "使用 LayUI-WPF Beta（关闭后使用 Qt Quick）");
        stack.Children.Add(Card(options));
        var actions = new WpfWrapPanel();
        actions.Children.Add(ActionButton("保存设置", SaveSettings, true));
        actions.Children.Add(ActionButton("检测 API", () => Run("/test-api")));
        stack.Children.Add(actions);
        AddNotice(stack);
        return stack;
    }

    private async Task<JsonObject> LoadSettingsAsync()
    {
        try { return JsonNode.Parse(await _http.GetStringAsync("/settings"))?.AsObject() ?? new(); }
        catch { return new(); }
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
                var password = new LayPasswordBox { Text = Str(_settings, field.Key), MinWidth = 340,
                    HorizontalAlignment = HorizontalAlignment.Stretch, Margin = new Thickness(0, 5, 0, 12),
                    Watermark = field.Label, IsShowPasswrod = false };
                box = password;
            }
            else
            {
                var text = new LayTextBox { Text = Str(_settings, field.Key), MinWidth = 340,
                    HorizontalAlignment = HorizontalAlignment.Stretch, Watermark = field.Label };
                box = text;
            }
            _fields[field.Key] = box; panel.Children.Add(box);
        }
        parent.Children.Add(Card(panel));
    }

    private void AddCombo(Panel panel, string key, string label, (string Value, string Text)[] items)
    {
        panel.Children.Add(Body(label, 13));
        var combo = new LayComboBox { MinWidth = 260, HorizontalAlignment = HorizontalAlignment.Left, DisplayMemberPath = "Text", SelectedValuePath = "Value" };
        foreach (var item in items) combo.Items.Add(new ComboOption(item.Value, item.Text));
        combo.SelectedValue = Str(_settings, key, items[0].Value);
        _fields[key] = combo; panel.Children.Add(combo);
    }

    private void AddSwitch(Panel panel, string key, string label)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal,
            Margin = new Thickness(0, 5, 0, 10), VerticalAlignment = VerticalAlignment.Center };
        var isChecked = key == "ui_backend"
            ? string.Equals(Str(_settings, key), "layui", StringComparison.OrdinalIgnoreCase)
            : Bool(_settings, key);
        var toggle = new LaySwitch { IsChecked = isChecked, Width = 70, Height = 26,
            Margin = new Thickness(0, 0, 12, 0), VerticalAlignment = VerticalAlignment.Center,
            ToolTip = label };
        AutomationProperties.SetName(toggle, label);
        row.Children.Add(toggle);
        row.Children.Add(Body(label, 14));
        _fields[key] = toggle; panel.Children.Add(row);
    }

    private async void SaveSettings()
    {
        var data = new Dictionary<string, object?>
        {
            // LayUI-WPF currently uses its built-in light palette. Preserve any
            // saved cross-platform appearance preference while editing settings.
            ["theme_mode"] = Str(_settings, "theme_mode", "system")
        };
        foreach (var (key, control) in _fields)
            data[key] = control switch {
                LayTextBox text => text.Text,
                LayComboBox combo => combo.SelectedValue?.ToString(),
                LaySwitch toggle => key == "ui_backend"
                    ? (toggle.IsChecked == true ? "layui" : "qt")
                    : toggle.IsChecked,
                LayCheckBox check => check.IsChecked == true,
                _ => null
            };
        try
        {
            var result = await Request("/settings", data);
            _settings = await LoadSettingsAsync();
            SetNotice(Str(result, "message", "设置已保存"));
            if (_setup) { MessageBox.Show("配置已保存，请重新启动程序。", "UnipusAI-Helper"); Close(); }
        }
        catch (Exception ex) { SetNotice(ex.Message); }
    }

    private sealed class TaskGridRow : INotifyPropertyChanged
    {
        private bool _selected;

        public string Id { get; init; } = "";
        public bool Selected
        {
            get => _selected;
            set
            {
                if (_selected == value) return;
                _selected = value;
                PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(Selected)));
                SelectionChanged?.Invoke(this, value);
            }
        }
        public string Unit { get; set; } = "";
        public string Title { get; set; } = "";
        public string Section { get; set; } = "";
        public string StatusText { get; set; } = "";
        public double ProgressPercent { get; set; }
        public string ProgressText { get; set; } = "0%";
        public Action<TaskGridRow, bool>? SelectionChanged { get; set; }
        public event PropertyChangedEventHandler? PropertyChanged;

        public void UpdateFrom(TaskGridRow source)
        {
            if (Selected != source.Selected) Selected = source.Selected;
            if (Unit != source.Unit) { Unit = source.Unit; Changed(nameof(Unit)); }
            if (Title != source.Title) { Title = source.Title; Changed(nameof(Title)); }
            if (Section != source.Section) { Section = source.Section; Changed(nameof(Section)); }
            if (StatusText != source.StatusText) { StatusText = source.StatusText; Changed(nameof(StatusText)); }
            if (ProgressPercent != source.ProgressPercent) { ProgressPercent = source.ProgressPercent; Changed(nameof(ProgressPercent)); }
            if (ProgressText != source.ProgressText) { ProgressText = source.ProgressText; Changed(nameof(ProgressText)); }
        }

        private void Changed(string propertyName) =>
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));

        public static TaskGridRow From(JsonNode task)
        {
            var rawProgress = task["progress"]?.ToString() ?? "0";
            var progress = double.TryParse(rawProgress.TrimEnd('%'), out var value) ? value : 0;
            if (progress > 0 && progress <= 1) progress *= 100;
            progress = Math.Clamp(progress, 0, 100);
            return new TaskGridRow
            {
                Id = Str(task, "id"),
                Selected = Bool(task, "selected"),
                Unit = Str(task, "unit"),
                Title = Str(task, "title"),
                Section = Str(task, "section"),
                StatusText = Str(task, "statusText", Str(task, "status")),
                ProgressPercent = progress,
                ProgressText = $"{progress:0}%"
            };
        }
    }

    private sealed record ComboOption(string Value, string Text);
    private static JsonObject Obj(JsonObject parent, string key) => parent[key] as JsonObject ?? new();
    private static JsonArray Arr(JsonObject parent, string key) => parent[key] as JsonArray ?? new();
    private static string Str(JsonNode? node, string key, string fallback = "") => node is JsonObject obj ? obj[key]?.ToString() ?? fallback : fallback;
    private static bool Bool(JsonNode? node, string key) => bool.TryParse(Str(node, key), out var value) && value;
}
