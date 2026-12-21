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
using System.Windows.Controls.Primitives;
using System.Windows.Data;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Shapes;
using System.Windows.Threading;
using LayUI.Wpf.Controls;
using LayUI.Wpf.Enum;
using WpfWrapPanel = System.Windows.Controls.WrapPanel;

namespace UnipusAIHelper.UI;

public partial class MainWindow : Window
{
    private readonly HttpClient _http = new();
    private readonly string _baseUrl;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(1000) };
    private readonly DispatcherTimer _searchTimer = new() { Interval = TimeSpan.FromMilliseconds(150) };
    private JsonObject _state = new();
    private string _lastStateJson = "";
    private JsonObject _settings = new();
    private string _page = "home";
    private bool _setup;
    private bool _refreshing;
    private bool _connected;
    private bool _saving;
    private bool _updatingUnitFilter;
    private bool _updatingTaskRows;
    private string _taskGridSignature = "";
    private string _logsSignature = "";
    private string _recentLogSignature = "";
    private readonly Dictionary<string, Control> _fields = new();
    private string _noticeMessage = "";
    private bool _noticeDismissed;
    private readonly List<LayButton> _navigationButtons = new();
    private readonly List<TextBlock> _navigationIcons = new();
    private readonly List<TextBlock> _navigationLabels = new();
    private readonly List<LayButton> _busyDisabledButtons = new();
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
    private TextBlock? _progressHint;
    private TextBlock? _accountValue;
    private TextBlock? _homeStatus;
    private Ellipse? _homeStatusDot;
    private Border? _homeStatusChip;
    private TextBlock? _homeModelInfo;
    private TextBlock? _homeVersionInfo;
    private TextBlock? _studyStatus;
    private Border? _studyStateChip;
    private TextBlock? _studyStateText;
    private LayButton? _studyPauseButton;
    private LayButton? _studySkipButton;
    private LayButton? _studyClearButton;
    private LayButton? _homeStopButton;
    private StackPanel? _recentLogRows;
    private TextBlock? _taskSummaryText;
    private TextBlock? _taskResultText;
    private LayButton? _taskRunButton;
    private StackPanel? _logListPanel;
    private TextBlock? _logsCountText;
    private ScrollViewer? _logsScroll;
    private TextBlock? _saveHint;

    private enum NoticeKind { Info, Success, Error }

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
        _searchTimer.Tick += (_, _) => { _searchTimer.Stop(); UpdateTaskRows(); };
        BuildNavigation();
        _timer.Tick += async (_, _) => await RefreshState();
        PreviewKeyDown += MainWindow_PreviewKeyDown;
        Loaded += async (_, _) =>
        {
            _settings = await LoadSettingsAsync();
            await RefreshState();
            ShowPage(_setup ? "settings" : "home");
            _timer.Start();
        };
        Closed += (_, _) => { _timer.Stop(); _searchTimer.Stop(); _http.Dispose(); };
    }

    private static Dictionary<string, string> ParseArgs(string[] args)
    {
        var result = new Dictionary<string, string>();
        for (var i = 0; i < args.Length; i++)
            if (args[i].StartsWith("--", StringComparison.Ordinal))
                result[args[i]] = i + 1 < args.Length && !args[i + 1].StartsWith("--", StringComparison.Ordinal) ? args[++i] : "true";
        return result;
    }

    private void MainWindow_PreviewKeyDown(object sender, KeyEventArgs e)
    {
        if (_page == "settings" && e.Key == Key.S && Keyboard.Modifiers == ModifierKeys.Control)
        {
            e.Handled = true;
            SaveSettings();
        }
    }

    private void BuildNavigation()
    {
        foreach (var (key, label, icon) in new[] {
            ("home", "工作台", "\uf015"), ("tasks", "课程任务", "\uf0ae"),
            ("logs", "运行日志", "\uf022"), ("settings", "设置", "\uf013") })
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            var iconBlock = new TextBlock
            {
                Text = icon, FontFamily = (FontFamily)FindResource("IconFont-FontAwesome"),
                FontSize = 16, Width = 28, VerticalAlignment = VerticalAlignment.Center,
                Foreground = BrushOf("SidebarMuted"), TextWrapping = TextWrapping.NoWrap
            };
            var labelBlock = new TextBlock
            {
                Text = label, FontSize = 13.5, VerticalAlignment = VerticalAlignment.Center,
                Foreground = BrushOf("SidebarForeground"), TextWrapping = TextWrapping.NoWrap
            };
            content.Children.Add(iconBlock);
            content.Children.Add(labelBlock);
            var button = new LayButton
            {
                Content = content,
                Style = (Style)FindResource("NavigationButton"),
                Type = ButtonStyle.Customize,
                Background = Brushes.Transparent,
                HoverBackground = BrushOf("SidebarHover"),
                BorderBrush = Brushes.Transparent,
                Foreground = BrushOf("SidebarForeground"),
                Tag = key
            };
            AutomationProperties.SetName(button, label);
            button.Click += (_, _) => ShowPage(key);
            Navigation.Children.Add(button);
            _navigationButtons.Add(button);
            _navigationIcons.Add(iconBlock);
            _navigationLabels.Add(labelBlock);
        }
    }

    private async Task RefreshState()
    {
        if (_refreshing) return;
        _refreshing = true;
        var wasConnected = _connected;
        try
        {
            using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(3));
            using var response = await _http.GetAsync("/state", cts.Token);
            response.EnsureSuccessStatusCode();
            var stateText = await response.Content.ReadAsStringAsync(cts.Token);
            _connected = true;
            if (!wasConnected) SetNotice("");
            if (stateText == _lastStateJson) return;
            _lastStateJson = stateText;
            _state = JsonNode.Parse(stateText)?.AsObject() ?? new();
            UpdateChrome();
            if (_page == "home") UpdateHomeState();
            else if (_page == "tasks") UpdateTaskRows();
            else if (_page == "logs") UpdateLogs();
        }
        catch (Exception ex)
        {
            _connected = false;
            _lastStateJson = "";
            StatusText.Text = "正在连接工作台…";
            StatusDot.Fill = BrushOf("TextMuted");
            SetNotice(DescribeError(ex, "无法连接工作台，请确认 Python 服务正在运行。"), NoticeKind.Error);
        }
        finally { _refreshing = false; }
    }

    private void UpdateChrome()
    {
        Footer.Text = "版本 " + Str(_state, "version", "—");
        StatusText.Text = Str(_state, "status", "未连接");
        var busy = Bool(_state, "busy");
        var ready = Bool(_state, "ready");
        StatusDot.Fill = BrushOf(busy ? "WarningBrush" : ready ? "LayPrimary" : "TextMuted");
    }

    private async Task<JsonObject> Request(string path, object? body = null)
    {
        var content = new StringContent(JsonSerializer.Serialize(body ?? new { }), Encoding.UTF8, "application/json");
        using var response = await _http.PostAsync(path, content);
        var raw = await response.Content.ReadAsStringAsync();
        var json = new JsonObject();
        try { json = JsonNode.Parse(raw)?.AsObject() ?? new(); } catch (JsonException) { }
        if (!response.IsSuccessStatusCode || !Bool(json, "ok"))
            throw new InvalidOperationException(Str(json, "error", $"请求失败（HTTP {(int)response.StatusCode}）"));
        return json;
    }

    private async void Run(string path, object? body = null, string? successMessage = null, bool useResultMessage = false)
    {
        try
        {
            var result = await Request(path, body);
            var message = successMessage ?? (useResultMessage ? Str(result, "message") : "");
            SetNotice(message, NoticeKind.Success);
            await RefreshState();
        }
        catch (Exception ex)
        {
            if (path.StartsWith("/selection", StringComparison.Ordinal))
            {
                _lastStateJson = "";
                await RefreshState();
            }
            SetNotice(DescribeError(ex), NoticeKind.Error);
        }
    }

    private static string DescribeError(Exception ex, string? connectionFallback = null) =>
        ex is OperationCanceledException ? "请求超时，请稍后重试。"
        : ex is HttpRequestException ? (connectionFallback ?? "无法连接工作台，请确认 Python 服务正在运行。")
        : ex.Message;

    private void ShowPage(string key)
    {
        _page = key;
        _fields.Clear();
        _searchTimer.Stop();
        for (var i = 0; i < _navigationButtons.Count; i++)
        {
            var button = _navigationButtons[i];
            var selected = new[] { "home", "tasks", "logs", "settings" }[i] == key;
            button.Background = selected ? BrushOf("PrimaryGradient") : Brushes.Transparent;
            button.HoverBackground = selected ? BrushOf("LayPrimaryHover") : BrushOf("SidebarHover");
            button.Foreground = selected ? Brushes.White : BrushOf("SidebarForeground");
            button.FontWeight = selected ? FontWeights.SemiBold : FontWeights.Normal;
            _navigationIcons[i].Foreground = selected ? Brushes.White : BrushOf("SidebarMuted");
            _navigationLabels[i].Foreground = selected ? Brushes.White : BrushOf("SidebarForeground");
            _navigationLabels[i].FontWeight = selected ? FontWeights.SemiBold : FontWeights.Normal;
        }
        PageTitle.Text = key switch { "home" => "工作台", "tasks" => "课程任务", "logs" => "运行日志", _ => "设置" };
        PageSubtitle.Text = key switch {
            "home" => "课程进度与快捷操作", "tasks" => "筛选课程任务并选择要处理的内容",
            "logs" => "查看最近的自动化运行记录", _ => "账号、模型与学习偏好" };
        PageHost.Content = key switch {
            "home" => CreateScroll(BuildHome()),
            "tasks" => BuildTasks(),
            "logs" => BuildLogs(),
            _ => BuildSettings() };
        if (key == "home") UpdateHomeState();
        PageHost.BeginAnimation(OpacityProperty, new DoubleAnimation(0, 1, TimeSpan.FromMilliseconds(160)));
    }

    private static Brush BrushOf(string key) => Application.Current?.FindResource(key) as Brush ?? Brushes.Transparent;

    private static ScrollViewer CreateScroll(UIElement child) => new()
    {
        Content = child,
        VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
        Focusable = false
    };

    private StackPanel PageStack() => new() { Margin = new Thickness(0, 0, 8, 0) };
    private LayGroupBox Card(UIElement child) => new() { Style = (Style)FindResource("Card"), Content = child };
    private TextBlock Heading(string text) => new() { Text = text, Style = (Style)FindResource("SectionHeading") };

    private static TextBlock Body(string text, double size = 14) => new()
    {
        Text = text,
        FontSize = size,
        Foreground = BrushOf("TextSecondary"),
        TextWrapping = TextWrapping.Wrap
    };

    private static StackPanel ButtonContent(string label, string? forceIcon = null)
    {
        var icon = forceIcon ?? ActionIcon(label);
        var row = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        if (icon.Length > 0)
        {
            row.Children.Add(new TextBlock
            {
                Text = icon,
                FontFamily = (FontFamily)Application.Current.FindResource("IconFont-FontAwesome"),
                FontSize = 13,
                Width = 21,
                VerticalAlignment = VerticalAlignment.Center,
                TextWrapping = TextWrapping.NoWrap
            });
        }
        row.Children.Add(new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.NoWrap });
        return row;
    }

    private static LayButton ActionButton(string label, Action action, bool primary = false, bool danger = false)
    {
        var button = new LayButton
        {
            Content = ButtonContent(label),
            MinWidth = Math.Max(88, label.Length * 14 + 46),
            Margin = new Thickness(0, 0, 10, 10),
            Type = danger ? ButtonStyle.Danger : primary ? ButtonStyle.Default : ButtonStyle.Primary
        };
        AutomationProperties.SetName(button, label);
        button.Click += (_, _) => action();
        return button;
    }

    private static void SetButtonLabel(LayButton button, string label)
    {
        if (button.Content is StackPanel row)
        {
            var blocks = row.Children.OfType<TextBlock>().ToList();
            if (blocks.Count == 0) return;
            blocks[^1].Text = label;
            if (blocks.Count > 1)
            {
                var icon = ActionIcon(label);
                if (icon.Length > 0) blocks[0].Text = icon;
            }
        }
        AutomationProperties.SetName(button, label);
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
        "查看全部" => "\uf061",
        "关闭" => "\uf00d",
        _ => ""
    };

    private static Border IconTile(string icon, string backgroundKey, string foregroundKey, double size = 42)
    {
        return new Border
        {
            Width = size,
            Height = size,
            CornerRadius = new CornerRadius(size * 0.26),
            Background = BrushOf(backgroundKey),
            Child = new TextBlock
            {
                Text = icon,
                FontFamily = (FontFamily)Application.Current.FindResource("IconFont-FontAwesome"),
                FontSize = size * 0.40,
                Foreground = BrushOf(foregroundKey),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                TextWrapping = TextWrapping.NoWrap
            }
        };
    }

    private static StackPanel EmptyState(string icon, string title, string subtitle)
    {
        var panel = new StackPanel { HorizontalAlignment = HorizontalAlignment.Center, Margin = new Thickness(0, 22, 0, 18) };
        panel.Children.Add(new TextBlock
        {
            Text = icon,
            FontFamily = (FontFamily)Application.Current.FindResource("IconFont-FontAwesome"),
            FontSize = 24,
            Foreground = BrushOf("TextMuted"),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 10),
            TextWrapping = TextWrapping.NoWrap
        });
        panel.Children.Add(new TextBlock
        {
            Text = title, FontSize = 13.5, FontWeight = FontWeights.Medium,
            Foreground = BrushOf("TextSecondary"), HorizontalAlignment = HorizontalAlignment.Center
        });
        if (subtitle.Length > 0)
            panel.Children.Add(new TextBlock
            {
                Text = subtitle, FontSize = 12, Foreground = BrushOf("TextMuted"),
                HorizontalAlignment = HorizontalAlignment.Center, TextAlignment = TextAlignment.Center,
                Margin = new Thickness(0, 5, 0, 0), MaxWidth = 360
            });
        return panel;
    }

    private static Border LogRow(string time, string message, bool divider, bool compact = false)
    {
        var row = new Grid();
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(compact ? 62 : 76) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.Children.Add(new TextBlock
        {
            Text = string.IsNullOrWhiteSpace(time) ? "—" : time,
            FontFamily = new FontFamily("Consolas"),
            FontSize = 12,
            Foreground = BrushOf("TextMuted"),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 1, 10, 0),
            TextWrapping = TextWrapping.NoWrap
        });
        var messageBlock = new TextBlock
        {
            Text = message,
            FontSize = compact ? 12.5 : 13,
            Foreground = BrushOf("TextPrimary"),
            VerticalAlignment = VerticalAlignment.Top,
            TextWrapping = TextWrapping.Wrap
        };
        Grid.SetColumn(messageBlock, 1);
        row.Children.Add(messageBlock);
        return new Border
        {
            Padding = new Thickness(0, compact ? 8 : 10, 4, compact ? 8 : 10),
            BorderBrush = BrushOf("DividerBrush"),
            BorderThickness = new Thickness(0, 0, 0, divider ? 1 : 0),
            Child = row
        };
    }

    private void SetNotice(string value, NoticeKind kind = NoticeKind.Info)
    {
        var text = value ?? "";
        if (text.Length > 0 && _noticeDismissed && text == _noticeMessage) return;
        _noticeMessage = text;
        if (text.Length == 0)
        {
            _noticeDismissed = false;
            NoticeBar.Visibility = Visibility.Collapsed;
            return;
        }
        _noticeDismissed = false;
        var (bg, border, fg, icon) = kind switch
        {
            NoticeKind.Error => ("DangerSoft", "DangerBorder", "DangerBrush", "\uf06a"),
            NoticeKind.Success => ("SuccessSoft", "SuccessBorder", "SuccessBrush", "\uf058"),
            _ => ("StatusBackground", "NoticeBorder", "LayPrimaryDark", "\uf05a")
        };
        NoticeIcon.Text = icon;
        NoticeIcon.Foreground = BrushOf(fg);
        NoticeTextBlock.Text = text;
        NoticeTextBlock.Foreground = BrushOf(fg);
        NoticeBar.Background = BrushOf(bg);
        NoticeBar.BorderBrush = BrushOf(border);
        NoticeBar.Visibility = Visibility.Visible;
    }

    private void NoticeClose_Click(object sender, RoutedEventArgs e)
    {
        _noticeDismissed = true;
        NoticeBar.Visibility = Visibility.Collapsed;
    }

    private void AboutButton_Click(object sender, RoutedEventArgs e)
    {
        var version = Str(_state, "version", "3.9.31");
        var content = new StackPanel { Margin = new Thickness(24, 18, 24, 20), Width = 490 };
        var title = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 18) };
        title.Children.Add(new Border
        {
            Width = 46, Height = 46, CornerRadius = new CornerRadius(12),
            Background = BrushOf("PrimaryGradient"),
            Child = new TextBlock
            {
                Text = "U", Foreground = Brushes.White, FontSize = 26, FontWeight = FontWeights.Bold,
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
            }
        });
        var titleText = new StackPanel { Margin = new Thickness(12, 0, 0, 0) };
        titleText.Children.Add(new TextBlock { Text = "UnipusAI-Helper", FontSize = 21, FontWeight = FontWeights.SemiBold, Foreground = BrushOf("TextPrimary") });
        titleText.Children.Add(Body("Python 桌面版 · LayUI-WPF Beta", 13));
        title.Children.Add(titleText);
        content.Children.Add(title);
        content.Children.Add(AboutRow("版本", version));
        content.Children.Add(AboutRow("界面", "LayUI-WPF Beta，可在设置中切换回 Qt Quick"));
        content.Children.Add(AboutRow("功能", "U校园AI版刷课工具"));
        content.Children.Add(AboutRow("项目地址", "https://github.com/jason195421/UnipusAI-Helper-GUI-NEXT"));
        content.Children.Add(new TextBlock
        {
            Text = "本项目是开源的，欢迎贡献代码和提出建议。",
            Foreground = BrushOf("TextSecondary"), TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 18)
        });
        LayButton? close = null;
        close = ActionButton("关闭", () => { if (Window.GetWindow(content) is LayWindow dialog) dialog.Close(); }, true);
        close.HorizontalAlignment = HorizontalAlignment.Right;
        close.Height = 38;
        close.MinWidth = 96;
        close.Padding = new Thickness(15, 0, 15, 0);
        close.CornerRadius = new CornerRadius(7);
        close.FontSize = 13;
        close.Margin = new Thickness(0, 0, 0, 8);
        content.Children.Add(close);
        var window = new LayWindow
        {
            Title = "关于项目",
            Width = 574,
            Height = 364,
            MinWidth = 574,
            MinHeight = 364,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Owner = this,
            HeaderContent = "关于项目",
            HeaderBackground = BrushOf("SidebarBackground"),
            HeaderForeground = Brushes.White,
            Content = content
        };
        window.ShowDialog();
        _ = close;
    }

    private UIElement AboutRow(string label, string value)
    {
        var row = new Grid { Margin = new Thickness(0, 4, 0, 4) };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(70) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.Children.Add(Body(label, 13));
        var valueText = Body(value, 13);
        valueText.Foreground = BrushOf("TextPrimary");
        Grid.SetColumn(valueText, 1);
        row.Children.Add(valueText);
        return row;
    }

    private StackPanel BuildHome()
    {
        var stack = PageStack();
        var metrics = new Grid { Margin = new Thickness(0, 0, 0, 2) };
        for (var i = 0; i < 3; i++) metrics.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var progress = Obj(_state, "progress");

        var taskCard = MetricCard("\uf0ae", "LayPrimaryLight", "LayPrimary", "发现任务", Arr(_state, "tasks").Count.ToString(),
            out _taskCountValue, "课程任务总数", 25);
        var progressCard = ProgressCard(progress);
        var account = Str(_state, "account", "未连接账号");
        var accountCard = MetricCard("\uf007", "InfoSoft", "InfoBrush", "当前账号", string.IsNullOrWhiteSpace(account) ? "未连接账号" : account,
            out _accountValue, "当前登录账号", 20);
        Grid.SetColumn(taskCard, 0);
        Grid.SetColumn(progressCard, 1);
        Grid.SetColumn(accountCard, 2);
        taskCard.Margin = new Thickness(0, 0, 14, 16);
        progressCard.Margin = new Thickness(0, 0, 14, 16);
        accountCard.Margin = new Thickness(0, 0, 0, 16);
        metrics.Children.Add(taskCard);
        metrics.Children.Add(progressCard);
        metrics.Children.Add(accountCard);
        stack.Children.Add(metrics);

        stack.Children.Add(BuildStatusCard());
        stack.Children.Add(BuildRecentLogsCard());
        return stack;
    }

    private LayGroupBox MetricCard(string icon, string iconBg, string iconFg, string label, string value,
        out TextBlock valueBlock, string hint, double valueSize = 25)
    {
        var panel = new StackPanel();
        var top = new Grid();
        top.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        top.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        top.Children.Add(IconTile(icon, iconBg, iconFg, 42));
        var labelBlock = new TextBlock
        {
            Text = label, FontSize = 12.5, Foreground = BrushOf("TextSecondary"),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(12, 0, 0, 0), TextWrapping = TextWrapping.NoWrap
        };
        Grid.SetColumn(labelBlock, 1);
        top.Children.Add(labelBlock);
        panel.Children.Add(top);
        valueBlock = new TextBlock
        {
            Text = value, FontSize = valueSize, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 12, 0, 0),
            TextWrapping = TextWrapping.NoWrap, TextTrimming = TextTrimming.CharacterEllipsis
        };
        panel.Children.Add(valueBlock);
        panel.Children.Add(new TextBlock
        {
            Text = hint, FontSize = 11.5, Foreground = BrushOf("TextMuted"), Margin = new Thickness(0, 4, 0, 0),
            TextWrapping = TextWrapping.NoWrap, TextTrimming = TextTrimming.CharacterEllipsis
        });
        var card = Card(panel);
        card.Padding = new Thickness(18, 17, 18, 16);
        return card;
    }

    private LayGroupBox ProgressCard(JsonObject progress)
    {
        var panel = new StackPanel();
        var top = new Grid();
        top.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        top.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        top.Children.Add(IconTile("\uf058", "SuccessSoft", "SuccessBrush", 42));
        var labelBlock = new TextBlock
        {
            Text = "本次完成", FontSize = 12.5, Foreground = BrushOf("TextSecondary"),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(12, 0, 0, 0), TextWrapping = TextWrapping.NoWrap
        };
        Grid.SetColumn(labelBlock, 1);
        top.Children.Add(labelBlock);
        panel.Children.Add(top);
        _progressValue = new TextBlock { Text = ProgressLabel(progress), FontSize = 25, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 12, 0, 10) };
        panel.Children.Add(_progressValue);
        _taskProgressBar = new LayProgressBar
        {
            Style = (Style)FindResource("LayProgressBarStyle"),
            Minimum = 0, Maximum = 100, Value = ProgressPercent(progress),
            Height = 8, Radius = 4,
            Foreground = BrushOf("PrimaryGradient"), Background = BrushOf("CardBorder")
        };
        AutomationProperties.SetName(_taskProgressBar, "本次任务完成进度");
        panel.Children.Add(_taskProgressBar);
        _progressHint = new TextBlock { Text = ProgressHint(progress), FontSize = 11.5, Foreground = BrushOf("TextMuted"), Margin = new Thickness(0, 7, 0, 0) };
        panel.Children.Add(_progressHint);
        var card = Card(panel);
        card.Padding = new Thickness(18, 17, 18, 16);
        return card;
    }

    private static string ProgressHint(JsonObject progress)
    {
        var percent = ProgressPercent(progress);
        return percent > 0 ? $"完成度 {percent:0}%" : "尚未开始";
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

    private Border InfoPill(string icon, string label, out TextBlock valueBlock, string value)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        panel.Children.Add(new TextBlock
        {
            Text = icon, FontFamily = (FontFamily)FindResource("IconFont-FontAwesome"), FontSize = 11,
            Foreground = BrushOf("TextSecondary"), VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 6, 0),
            TextWrapping = TextWrapping.NoWrap
        });
        panel.Children.Add(new TextBlock
        {
            Text = label, FontSize = 12, Foreground = BrushOf("TextSecondary"),
            VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.NoWrap
        });
        valueBlock = new TextBlock
        {
            Text = value, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = BrushOf("TextPrimary"),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(6, 0, 0, 0), TextWrapping = TextWrapping.NoWrap
        };
        panel.Children.Add(valueBlock);
        return new Border
        {
            Background = BrushOf("NeutralSoft"), CornerRadius = new CornerRadius(8),
            Padding = new Thickness(10, 5, 11, 5), Margin = new Thickness(0, 0, 8, 0), Child = panel
        };
    }

    private LayGroupBox BuildStatusCard()
    {
        _busyDisabledButtons.Clear();
        var panel = new StackPanel();

        var header = new Grid();
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var heading = new StackPanel();
        heading.Children.Add(Heading("运行状态"));
        heading.Children.Add(new TextBlock { Text = "控制课程扫描、任务处理与浏览器会话", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) });
        header.Children.Add(heading);
        _homeStatusChip = new Border
        {
            CornerRadius = new CornerRadius(13), Padding = new Thickness(11, 6, 12, 6),
            Background = BrushOf("NeutralSoft"), VerticalAlignment = VerticalAlignment.Center
        };
        var chipPanel = new StackPanel { Orientation = Orientation.Horizontal };
        _homeStatusDot = new Ellipse { Width = 7, Height = 7, Fill = BrushOf("TextMuted"), VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0) };
        chipPanel.Children.Add(_homeStatusDot);
        _homeStatus = new TextBlock
        {
            Text = Str(_state, "status", "等待登录"), FontSize = 12, FontWeight = FontWeights.SemiBold,
            Foreground = BrushOf("TextSecondary"), VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.NoWrap
        };
        chipPanel.Children.Add(_homeStatus);
        _homeStatusChip.Child = chipPanel;
        Grid.SetColumn(_homeStatusChip, 1);
        header.Children.Add(_homeStatusChip);
        panel.Children.Add(header);

        var pills = new WpfWrapPanel { Margin = new Thickness(0, 14, 0, 0) };
        pills.Children.Add(InfoPill("\uf2db", "模型", out _homeModelInfo, Str(_state, "model", "未配置")));
        pills.Children.Add(InfoPill("\uf02b", "版本", out _homeVersionInfo, Str(_state, "version", "—")));
        panel.Children.Add(pills);

        var actions = new WpfWrapPanel { Margin = new Thickness(0, 16, 0, 4) };
        AddHomeAction(actions, "扫描全部课程", () => Run("/action", new { action = "scan" }), true);
        AddHomeAction(actions, "扫描当前单元", () => Run("/action", new { action = "scan_unit" }));
        AddHomeAction(actions, "处理已选任务", () => Run("/action", new { action = "run" }), true);
        AddHomeAction(actions, "处理当前页面", () => Run("/action", new { action = "quick" }));
        AddHomeAction(actions, "重启浏览器", () => Run("/restart-browser"));
        _homeStopButton = ActionButton("停止", () => Run("/stop"), false, true);
        actions.Children.Add(_homeStopButton);
        panel.Children.Add(actions);

        panel.Children.Add(new Border { Height = 1, Background = BrushOf("DividerBrush"), Margin = new Thickness(0, 10, 0, 16) });

        var studyHeader = new Grid();
        studyHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        studyHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var studyTitles = new StackPanel();
        studyTitles.Children.Add(Heading("学习计时"));
        studyTitles.Children.Add(new TextBlock { Text = "按计划时长自动计时，可在挂满后自动提交", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) });
        studyHeader.Children.Add(studyTitles);
        _studyStateChip = new Border
        {
            CornerRadius = new CornerRadius(11), Padding = new Thickness(10, 4, 10, 4),
            Background = BrushOf("NeutralSoft"), VerticalAlignment = VerticalAlignment.Center
        };
        _studyStateText = new TextBlock { Text = "未开始", FontSize = 11.5, FontWeight = FontWeights.Medium, Foreground = BrushOf("TextSecondary"), TextWrapping = TextWrapping.NoWrap };
        _studyStateChip.Child = _studyStateText;
        Grid.SetColumn(_studyStateChip, 1);
        studyHeader.Children.Add(_studyStateChip);
        panel.Children.Add(studyHeader);

        var studyInfo = new Border
        {
            Background = BrushOf("NeutralSoft"), CornerRadius = new CornerRadius(8),
            Padding = new Thickness(12, 10, 12, 10), Margin = new Thickness(0, 12, 0, 12)
        };
        _studyStatus = new TextBlock { Text = StudyStatusText(Obj(_state, "study")), FontSize = 13, Foreground = BrushOf("TextSecondary") };
        studyInfo.Child = _studyStatus;
        panel.Children.Add(studyInfo);

        var plan = new WpfWrapPanel { Margin = new Thickness(0, 0, 0, 4) };
        var minutesPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 16, 8) };
        minutesPanel.Children.Add(new TextBlock
        {
            Text = "计划时长（分钟）", FontSize = 12.5, Foreground = BrushOf("TextSecondary"),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 8, 0), TextWrapping = TextWrapping.NoWrap
        });
        _studyMinutes = new LayNumericUpDown
        {
            Value = _studyMinutes?.Value ?? 30, MinValue = 1, MaxValue = 1440, Increment = 1,
            ValueFormat = "0", Width = 118, Height = 36, ToolTip = "请输入 1 到 1440 分钟"
        };
        minutesPanel.Children.Add(_studyMinutes);
        plan.Children.Add(minutesPanel);
        _studyAutoSubmit = new LayCheckBox { Content = "挂满后提交", IsChecked = _studyAutoSubmit?.IsChecked == true, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 4, 16, 12) };
        _studyMuteMedia = new LayCheckBox { Content = "自动静音", IsChecked = _studyMuteMedia?.IsChecked ?? true, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 4, 16, 12) };
        plan.Children.Add(_studyAutoSubmit);
        plan.Children.Add(_studyMuteMedia);
        panel.Children.Add(plan);

        var study = Obj(_state, "study");
        var controls = new WpfWrapPanel { Margin = new Thickness(0, 8, 0, 0) };
        controls.Children.Add(ActionButton("按所选任务开始", () => StartStudy("/study"), true));
        controls.Children.Add(ActionButton("仅计时当前页", () => StartStudy("/study/current")));
        _studyPauseButton = ActionButton(Bool(study, "paused") ? "继续计时" : "暂停", () => Run("/study/pause", new { paused = !Bool(Obj(_state, "study"), "paused") }));
        controls.Children.Add(_studyPauseButton);
        _studySkipButton = ActionButton("跳过当前段", () => Run("/study/skip"));
        controls.Children.Add(_studySkipButton);
        _studyClearButton = ActionButton("清除计划", () => Run("/study/clear"));
        controls.Children.Add(_studyClearButton);
        panel.Children.Add(controls);
        return Card(panel);
    }

    private void AddHomeAction(Panel panel, string label, Action action, bool primary = false)
    {
        var button = ActionButton(label, action, primary);
        _busyDisabledButtons.Add(button);
        panel.Children.Add(button);
    }

    private static string StudyStatusText(JsonObject study) => Bool(study, "available")
        ? $"{Str(study, "taskTitle")} · 已学习 {Str(study, "elapsedText")} · 剩余 {Str(study, "remainingText")}" +
          (Bool(study, "paused") ? " · 已暂停" : "") + (Bool(study, "submitting") ? " · 正在作答提交" : "")
        : "选择课程任务后创建计划，或直接为浏览器当前题页计时。";

    private LayGroupBox BuildRecentLogsCard()
    {
        var panel = new StackPanel();
        var header = new Grid { Margin = new Thickness(0, 0, 0, 6) };
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var titles = new StackPanel();
        titles.Children.Add(Heading("最近日志"));
        titles.Children.Add(new TextBlock { Text = "最近 5 条运行记录，最新记录在最上方", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) });
        header.Children.Add(titles);
        var more = ActionButton("查看全部", () => ShowPage("logs"));
        more.Height = 30;
        more.MinWidth = 0;
        more.Padding = new Thickness(11, 0, 11, 0);
        more.CornerRadius = new CornerRadius(6);
        more.FontSize = 12;
        more.Margin = new Thickness(0, 2, 0, 0);
        more.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(more, 1);
        header.Children.Add(more);
        panel.Children.Add(header);
        _recentLogRows = new StackPanel();
        panel.Children.Add(_recentLogRows);
        _recentLogSignature = "";
        UpdateRecentLogs();
        return Card(panel);
    }

    private void UpdateHomeState()
    {
        if (_homeStatus == null) return;
        var progress = Obj(_state, "progress");
        var busy = Bool(_state, "busy");
        var ready = Bool(_state, "ready");
        var total = Arr(_state, "tasks").Count;
        _taskCountValue!.Text = total.ToString();
        _taskCountValue.ToolTip = $"共 {total} 个课程任务";
        _progressValue!.Text = ProgressLabel(progress);
        var percent = ProgressPercent(progress);
        _taskProgressBar!.Value = percent;
        _progressHint!.Text = ProgressHint(progress);
        var account = Str(_state, "account", "未连接账号");
        _accountValue!.Text = string.IsNullOrWhiteSpace(account) ? "未连接账号" : account;
        _accountValue.ToolTip = _accountValue.Text;
        _homeStatus.Text = Str(_state, "status", "等待登录");
        var statusFg = BrushOf(busy ? "WarningBrush" : ready ? "LayPrimaryDark" : "TextSecondary");
        _homeStatus.Foreground = statusFg;
        _homeStatusDot!.Fill = statusFg;
        _homeStatusChip!.Background = BrushOf(busy ? "WarningSoft" : ready ? "StatusBackground" : "NeutralSoft");
        _homeModelInfo!.Text = Str(_state, "model", "未配置");
        _homeVersionInfo!.Text = Str(_state, "version", "—");
        foreach (var button in _busyDisabledButtons) button.IsEnabled = !busy;
        if (_homeStopButton != null) _homeStopButton.IsEnabled = busy;

        var study = Obj(_state, "study");
        var available = Bool(study, "available");
        var paused = Bool(study, "paused");
        var submitting = Bool(study, "submitting");
        _studyStatus!.Text = StudyStatusText(study);
        _studyStatus.Foreground = BrushOf(available ? "TextPrimary" : "TextSecondary");
        var studyState = submitting ? "提交中" : !available ? "未开始" : paused ? "已暂停" : "计时中";
        _studyStateText!.Text = studyState;
        var (chipBg, chipFg) = submitting ? ("InfoSoft", "InfoBrush")
            : !available ? ("NeutralSoft", "TextSecondary")
            : paused ? ("WarningSoft", "WarningBrush")
            : ("StatusBackground", "LayPrimaryDark");
        _studyStateChip!.Background = BrushOf(chipBg);
        _studyStateText.Foreground = BrushOf(chipFg);
        if (_studyPauseButton != null)
        {
            SetButtonLabel(_studyPauseButton, paused ? "继续计时" : "暂停");
            _studyPauseButton.IsEnabled = available && !submitting;
        }
        if (_studySkipButton != null) _studySkipButton.IsEnabled = available && !submitting;
        if (_studyClearButton != null) _studyClearButton.IsEnabled = available;
        UpdateRecentLogs();
    }

    private void UpdateRecentLogs()
    {
        if (_recentLogRows == null) return;
        var logs = Arr(_state, "logs").TakeLast(5).Reverse().ToList();
        var signature = string.Join("\n", logs.Select(row => Str(row, "time") + "|" + Str(row, "message")));
        if (signature == _recentLogSignature) return;
        _recentLogSignature = signature;
        _recentLogRows.Children.Clear();
        if (logs.Count == 0)
        {
            _recentLogRows.Children.Add(EmptyState("\uf022", "暂无运行日志", "运行课程扫描或任务处理后，记录会显示在这里。"));
            return;
        }
        for (var i = 0; i < logs.Count; i++)
            _recentLogRows.Children.Add(LogRow(Str(logs[i], "time"), Str(logs[i], "message"), i < logs.Count - 1, true));
    }

    private void StartStudy(string path)
    {
        if (_studyMinutes == null || _studyMinutes.Value < 1 || _studyMinutes.Value > 1440)
        {
            SetNotice("学习时长需要填写 1 到 1440 之间的整数分钟。", NoticeKind.Error);
            _studyMinutes?.Focus();
            return;
        }
        var minutes = decimal.ToInt32(_studyMinutes.Value);
        Run(path, new { minutes, autoSubmit = _studyAutoSubmit?.IsChecked == true, muteMedia = _studyMuteMedia?.IsChecked == true });
    }

    private UIElement BuildTasks()
    {
        _taskGrid = null;
        _taskGridRows = null;
        _taskGridSignature = "";
        var root = new Grid();
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var filterPanel = new StackPanel();
        var filterHeader = new Grid { Margin = new Thickness(0, 0, 0, 14) };
        filterHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        filterHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var filterTitles = new StackPanel();
        filterTitles.Children.Add(new TextBlock { Text = "筛选与选择", FontSize = 14.5, FontWeight = FontWeights.SemiBold });
        filterTitles.Children.Add(new TextBlock { Text = "搜索或按单元、状态筛选课程任务，并批量选择要处理的内容", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) });
        filterHeader.Children.Add(filterTitles);
        var headerRight = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        var summaryChip = new Border
        {
            Background = BrushOf("StatusBackground"), CornerRadius = new CornerRadius(12),
            Padding = new Thickness(11, 5, 11, 5), VerticalAlignment = VerticalAlignment.Center
        };
        _taskSummaryText = new TextBlock { Text = "共 0 项 · 已选 0 项", FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = BrushOf("LayPrimaryDark"), TextWrapping = TextWrapping.NoWrap };
        summaryChip.Child = _taskSummaryText;
        headerRight.Children.Add(summaryChip);
        _taskRunButton = ActionButton("处理已选任务", () => Run("/action", new { action = "run" }), true);
        _taskRunButton.Height = 36;
        _taskRunButton.Margin = new Thickness(12, 0, 0, 0);
        headerRight.Children.Add(_taskRunButton);
        Grid.SetColumn(headerRight, 1);
        filterHeader.Children.Add(headerRight);
        filterPanel.Children.Add(filterHeader);

        var filters = new WpfWrapPanel { Margin = new Thickness(0, 0, 0, 2) };
        _search = new LayTextBox { Width = 200, Margin = new Thickness(0, 0, 10, 10), Watermark = "搜索任务名称、章节或单元" };
        _search.TextChanged += (_, _) => { _searchTimer.Stop(); _searchTimer.Start(); };
        _unitFilter = new LayComboBox { Width = 148, Margin = new Thickness(0, 0, 10, 10) };
        _unitFilter.SelectionChanged += (_, _) => { if (!_updatingUnitFilter) UpdateTaskRows(); };
        _statusFilter = new LayComboBox { Width = 124, Margin = new Thickness(0, 0, 10, 10) };
        foreach (var item in new[] { "全部状态", "未完成", "已完成", "必做" }) _statusFilter.Items.Add(item);
        _statusFilter.SelectedIndex = 0;
        _statusFilter.SelectionChanged += (_, _) => UpdateTaskRows();
        filters.Children.Add(_search);
        filters.Children.Add(_unitFilter);
        filters.Children.Add(_statusFilter);
        filters.Children.Add(ActionButton("刷新任务", () => Run("/action", new { action = "scan" })));
        filterPanel.Children.Add(filters);

        var selectionRow = new WpfWrapPanel();
        selectionRow.Children.Add(ActionButton("全选", () => SelectVisible("all")));
        selectionRow.Children.Add(ActionButton("选择必做", () => SelectVisible("required")));
        selectionRow.Children.Add(ActionButton("选择未完成", () => SelectVisible("pending")));
        selectionRow.Children.Add(ActionButton("清除选择", () => SelectVisible("none")));
        var exclude = new LayCheckBox { Content = "排除不计分任务", IsChecked = Bool(_state, "excludeUngraded"), VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(4, 4, 14, 12) };
        exclude.Checked += (_, _) => Run("/exclude-ungraded", new { enabled = true });
        exclude.Unchecked += (_, _) => Run("/exclude-ungraded", new { enabled = false });
        selectionRow.Children.Add(exclude);
        filterPanel.Children.Add(selectionRow);
        var filterCard = Card(filterPanel);
        filterCard.Margin = new Thickness(0, 0, 8, 14);
        filterCard.Padding = new Thickness(20, 16, 20, 8);
        Grid.SetRow(filterCard, 0);
        root.Children.Add(filterCard);

        var tablePanel = new Grid();
        tablePanel.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        tablePanel.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        var tableHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 10), LastChildFill = false };
        var tableTitles = new StackPanel();
        tableTitles.Children.Add(new TextBlock { Text = "课程任务", FontSize = 14.5, FontWeight = FontWeights.SemiBold });
        tableTitles.Children.Add(new TextBlock { Text = "勾选要处理的任务，状态与进度随工作台实时更新", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) });
        DockPanel.SetDock(tableTitles, Dock.Left);
        tableHeader.Children.Add(tableTitles);
        _taskResultText = new TextBlock { Text = "显示 0 / 0 项", FontSize = 12, Foreground = BrushOf("TextSecondary"), VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.NoWrap };
        DockPanel.SetDock(_taskResultText, Dock.Right);
        tableHeader.Children.Add(_taskResultText);
        tablePanel.Children.Add(tableHeader);
        _taskGrid = BuildTaskGrid();
        Grid.SetRow(_taskGrid, 1);
        tablePanel.Children.Add(_taskGrid);
        var tableCard = Card(tablePanel);
        tableCard.Margin = new Thickness(0, 0, 8, 0);
        tableCard.Padding = new Thickness(18, 16, 18, 12);
        tableCard.MinHeight = 300;
        Grid.SetRow(tableCard, 1);
        root.Children.Add(tableCard);
        UpdateTaskRows();
        return root;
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
        if (_page != "tasks" || _taskGrid is null) return;
        var tasks = Arr(_state, "tasks");
        var units = tasks.Select(t => Str(t, "unit")).Distinct().Order().ToList();
        var selectedUnit = _unitFilter?.SelectedItem?.ToString();
        if (_unitFilter != null && (_unitFilter.Items.Count != units.Count + 1 || _unitFilter.Items.Cast<string>().Skip(1).Where((u, i) => i >= units.Count || u != units[i]).Any()))
        {
            _updatingUnitFilter = true;
            try
            {
                _unitFilter.Items.Clear();
                _unitFilter.Items.Add("全部单元");
                foreach (var item in units) _unitFilter.Items.Add(item);
                _unitFilter.SelectedItem = units.Contains(selectedUnit ?? "") ? selectedUnit : "全部单元";
            }
            finally { _updatingUnitFilter = false; }
        }
        var allTasks = tasks.OfType<JsonNode>().ToList();
        var totalCount = allTasks.Count;
        var selectedCount = allTasks.Count(t => Bool(t, "selected"));
        var busy = Bool(_state, "busy");
        var rows = FilteredTasks().Select(TaskGridRow.From).ToList();
        if (_taskSummaryText != null) _taskSummaryText.Text = $"共 {totalCount} 项 · 已选 {selectedCount} 项";
        if (_taskResultText != null) _taskResultText.Text = $"显示 {rows.Count} / {totalCount} 项";
        if (_taskRunButton != null)
        {
            _taskRunButton.IsEnabled = !busy && selectedCount > 0;
            SetButtonLabel(_taskRunButton, selectedCount > 0 ? $"处理已选任务 ({selectedCount})" : "处理已选任务");
        }
        _taskGrid.IsEnabled = !busy;
        _taskGrid.NoDataTips = totalCount == 0 ? "暂无课程任务，点击「刷新任务」扫描课程" : "没有匹配当前筛选条件的任务";
        var signature = TaskGridSignature(rows);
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
            row.StatusKey, row.StatusText, row.ProgressPercent, row.ProgressText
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
            CanUserReorderColumns = false,
            CanUserResizeRows = false,
            CanUserSortColumns = false,
            IsReadOnly = false,
            SelectionUnit = DataGridSelectionUnit.FullRow,
            HeadersVisibility = DataGridHeadersVisibility.Column,
            NoDataTips = "暂无课程任务",
            IsActive = false,
            IsShowRowsFocusVisual = false,
            MinHeight = 180,
            Margin = new Thickness(0, 2, 0, 0),
            Background = BrushOf("CardBackground"),
            RowBackground = BrushOf("CardBackground"),
            AlternatingRowBackground = BrushOf("TableHeaderBackground"),
            Foreground = BrushOf("TextPrimary"),
            FontSize = 13,
            RowHeight = 46,
            ColumnHeaderHeight = 42,
            GridLinesVisibility = DataGridGridLinesVisibility.Horizontal,
            HorizontalGridLinesBrush = BrushOf("DividerBrush"),
            VerticalGridLinesBrush = Brushes.Transparent,
            BorderThickness = new Thickness(0),
            BorderBrush = Brushes.Transparent,
            ColumnHeaderStyle = (Style)FindResource("TableHeaderStyle"),
            RowStyle = (Style)FindResource("TableRowStyle")
        };
        grid.Columns.Add(new DataGridTemplateColumn
        {
            Header = "选择",
            Width = 68,
            MinWidth = 60,
            CellTemplate = SelectionCellTemplate()
        });
        grid.Columns.Add(new DataGridTextColumn
        {
            Header = "单元",
            Binding = new Binding(nameof(TaskGridRow.Unit)),
            Width = 100,
            IsReadOnly = true,
            ElementStyle = (Style)FindResource("TableCellTextStyle")
        });
        grid.Columns.Add(new DataGridTextColumn
        {
            Header = "任务名称",
            Binding = new Binding(nameof(TaskGridRow.Title)),
            Width = new DataGridLength(1, DataGridLengthUnitType.Star),
            MinWidth = 180,
            IsReadOnly = true,
            ElementStyle = (Style)FindResource("TableCellTextStyle")
        });
        grid.Columns.Add(new DataGridTextColumn
        {
            Header = "章节",
            Binding = new Binding(nameof(TaskGridRow.Section)),
            Width = 140,
            IsReadOnly = true,
            ElementStyle = (Style)FindResource("TableMutedTextStyle")
        });
        grid.Columns.Add(new DataGridTemplateColumn
        {
            Header = "状态",
            Width = 96,
            CellTemplate = StatusCellTemplate()
        });
        grid.Columns.Add(new DataGridTemplateColumn
        {
            Header = "进度",
            Width = 178,
            CellTemplate = ProgressCellTemplate()
        });
        return grid;
    }

    private DataTemplate SelectionCellTemplate()
    {
        var check = new FrameworkElementFactory(typeof(LayCheckBox));
        check.SetResourceReference(FrameworkElement.StyleProperty, "TaskCheckBoxStyle");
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

    private DataTemplate StatusCellTemplate()
    {
        var border = new FrameworkElementFactory(typeof(Border));
        border.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Left);
        border.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        border.SetValue(Border.CornerRadiusProperty, new CornerRadius(11));
        border.SetValue(Border.PaddingProperty, new Thickness(10, 4, 10, 4));
        border.SetBinding(Border.BackgroundProperty, new Binding(nameof(TaskGridRow.StatusBackground)));
        var text = new FrameworkElementFactory(typeof(TextBlock));
        text.SetBinding(TextBlock.TextProperty, new Binding(nameof(TaskGridRow.StatusText)));
        text.SetBinding(TextBlock.ForegroundProperty, new Binding(nameof(TaskGridRow.StatusForeground)));
        text.SetValue(TextBlock.FontSizeProperty, 12d);
        text.SetValue(TextBlock.FontWeightProperty, FontWeights.SemiBold);
        text.SetValue(TextBlock.TextWrappingProperty, TextWrapping.NoWrap);
        text.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        border.AppendChild(text);
        return new DataTemplate { VisualTree = border };
    }

    private DataTemplate ProgressCellTemplate()
    {
        var panel = new FrameworkElementFactory(typeof(StackPanel));
        panel.SetValue(StackPanel.OrientationProperty, Orientation.Horizontal);
        panel.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        var bar = new FrameworkElementFactory(typeof(LayProgressBar));
        bar.SetResourceReference(FrameworkElement.StyleProperty, "LayProgressBarStyle");
        bar.SetValue(FrameworkElement.WidthProperty, 108d);
        bar.SetValue(FrameworkElement.HeightProperty, 6d);
        bar.SetValue(LayProgressBar.RadiusProperty, 3d);
        bar.SetValue(ProgressBar.MinimumProperty, 0d);
        bar.SetValue(ProgressBar.MaximumProperty, 100d);
        bar.SetValue(Control.ForegroundProperty, BrushOf("LayPrimary"));
        bar.SetValue(Control.BackgroundProperty, BrushOf("CardBorder"));
        bar.SetBinding(ProgressBar.ValueProperty, new Binding(nameof(TaskGridRow.ProgressPercent)));
        panel.AppendChild(bar);
        var text = new FrameworkElementFactory(typeof(TextBlock));
        text.SetValue(FrameworkElement.MarginProperty, new Thickness(9, 0, 0, 0));
        text.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        text.SetValue(TextBlock.FontSizeProperty, 12d);
        text.SetValue(TextBlock.ForegroundProperty, BrushOf("TextSecondary"));
        text.SetValue(TextBlock.TextWrappingProperty, TextWrapping.NoWrap);
        text.SetBinding(TextBlock.TextProperty, new Binding(nameof(TaskGridRow.ProgressText)));
        panel.AppendChild(text);
        return new DataTemplate { VisualTree = panel };
    }

    private void SelectVisible(string mode) => Run("/selection/mode", new { mode, ids = FilteredTasks().Select(t => Str(t, "id")).ToArray() });

    private UIElement BuildLogs()
    {
        _logListPanel = null;
        _logsCountText = null;
        _logsScroll = null;
        _logsSignature = "";
        var root = new Grid();
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var toolbar = new Grid { Margin = new Thickness(0, 0, 8, 14) };
        toolbar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        toolbar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var toolbarTitles = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        toolbarTitles.Children.Add(new TextBlock { Text = "运行记录", FontSize = 14.5, FontWeight = FontWeights.SemiBold });
        _logsCountText = new TextBlock { Text = "暂无运行日志", FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 4, 0, 0) };
        toolbarTitles.Children.Add(_logsCountText);
        toolbar.Children.Add(toolbarTitles);
        var toolbarActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        var copy = ActionButton("复制日志", () =>
        {
            Clipboard.SetText(string.Join(Environment.NewLine, Arr(_state, "logs").Select(x => Str(x, "time") + "  " + Str(x, "message"))));
            SetNotice("日志已复制到剪贴板", NoticeKind.Success);
        });
        copy.Margin = new Thickness(0, 0, 10, 0);
        toolbarActions.Children.Add(copy);
        var test = ActionButton("检测 API", () => Run("/test-api", null, null, true));
        test.Margin = new Thickness(0);
        toolbarActions.Children.Add(test);
        Grid.SetColumn(toolbarActions, 1);
        toolbar.Children.Add(toolbarActions);
        Grid.SetRow(toolbar, 0);
        root.Children.Add(toolbar);

        var viewer = new ScrollViewer
        {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Focusable = false
        };
        _logListPanel = new StackPanel();
        viewer.Content = _logListPanel;
        _logsScroll = viewer;
        var card = Card(viewer);
        card.Margin = new Thickness(0, 0, 8, 0);
        card.Padding = new Thickness(18, 8, 10, 8);
        card.MinHeight = 220;
        Grid.SetRow(card, 1);
        root.Children.Add(card);
        UpdateLogs();
        return root;
    }

    private void UpdateLogs()
    {
        if (_logListPanel is null) return;
        var logs = Arr(_state, "logs");
        var signature = logs.ToJsonString();
        if (signature == _logsSignature) return;
        _logsSignature = signature;
        var offset = _logsScroll?.VerticalOffset ?? 0;
        _logListPanel.Children.Clear();
        if (_logsCountText != null) _logsCountText.Text = logs.Count > 0 ? $"共 {logs.Count} 条运行记录，按时间倒序显示" : "暂无运行日志";
        if (logs.Count == 0)
        {
            _logListPanel.Children.Add(EmptyState("\uf022", "暂无运行日志", "运行自动化任务后，运行记录会按时间倒序显示在这里。"));
            return;
        }
        var items = logs.Reverse().ToList();
        for (var i = 0; i < items.Count; i++)
            _logListPanel.Children.Add(LogRow(Str(items[i], "time"), Str(items[i], "message"), i < items.Count - 1));
        if (offset > 0 && _logsScroll != null)
        {
            var target = _logsScroll;
            target.Dispatcher.BeginInvoke(() => target.ScrollToVerticalOffset(offset), DispatcherPriority.Loaded);
        }
    }

    private UIElement BuildSettings()
    {
        var root = new Grid();
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var stack = PageStack();
        stack.Children.Add(SectionCard("\uf007", "LayPrimaryLight", "LayPrimaryDark", "U校园账号", "登录 U 校园所需的账号与入口地址",
            FieldGrid(
                ("username", "用户名", false, false),
                ("password", "密码", true, false),
                ("url", "登录地址", false, true))));
        stack.Children.Add(SectionCard("\uf2db", "InfoSoft", "InfoBrush", "AI 模型服务", "配置用于自动答题的模型接口",
            FieldGrid(
                ("api_key", "API Key", true, true),
                ("base_url", "API 地址", false, false),
                ("model", "模型名称", false, false),
                ("max_tokens", "最大 Tokens", false, false),
                ("temperature", "Temperature", false, false))));
        stack.Children.Add(SectionCard("\uf084", "WarningSoft", "WarningBrush", "服务令牌", "可选：导入已有的 U 校园访问令牌",
            FieldGrid(
                ("token_full", "U校园访问令牌（可选）", true, true))));
        stack.Children.Add(SectionCard("\uf130", "SuccessSoft", "SuccessBrush", "答题与语音", "达标分数、录音题策略与语音配置",
            FieldGrid(
                ("score_threshold", "普通题达标分", false, false),
                ("record_score_threshold", "录音题达标分", false, false),
                ("target_accuracy", "目标正确率", false, false),
                ("skip_record_mode", "录音题处理方式", false, false),
                ("tts_voice", "语音音色", false, false),
                ("tts_proxy", "语音代理", false, false))));
        stack.Children.Add(BuildPreferencesCard());
        var scroll = CreateScroll(stack);
        Grid.SetRow(scroll, 0);
        root.Children.Add(scroll);

        var bar = new Border
        {
            Background = BrushOf("CardBackground"),
            BorderBrush = BrushOf("CardBorder"),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(16, 10, 16, 10),
            Margin = new Thickness(0, 2, 8, 12)
        };
        var barGrid = new Grid();
        barGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        barGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var hintPanel = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        hintPanel.Children.Add(new TextBlock { Text = "保存后立即生效", FontSize = 12.5, FontWeight = FontWeights.Medium });
        _saveHint = new TextBlock { Text = "修改设置后点击保存（Ctrl+S），部分偏好将在下次启动时生效", FontSize = 11.5, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 3, 0, 0) };
        hintPanel.Children.Add(_saveHint);
        barGrid.Children.Add(hintPanel);
        var barActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        var test = ActionButton("检测 API", () => Run("/test-api", null, null, true));
        test.Margin = new Thickness(0, 0, 10, 0);
        barActions.Children.Add(test);
        var save = ActionButton("保存设置", SaveSettings, true);
        save.Margin = new Thickness(0);
        save.MinWidth = 122;
        barActions.Children.Add(save);
        Grid.SetColumn(barActions, 1);
        barGrid.Children.Add(barActions);
        bar.Child = barGrid;
        Grid.SetRow(bar, 1);
        root.Children.Add(bar);
        return root;
    }

    private LayGroupBox SectionCard(string icon, string iconBg, string iconFg, string title, string subtitle, UIElement content)
    {
        var panel = new StackPanel();
        var header = new Grid { Margin = new Thickness(0, 0, 0, 16) };
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.Children.Add(IconTile(icon, iconBg, iconFg, 36));
        var titles = new StackPanel { Margin = new Thickness(12, 0, 0, 0), VerticalAlignment = VerticalAlignment.Center };
        titles.Children.Add(new TextBlock { Text = title, FontSize = 15, FontWeight = FontWeights.SemiBold });
        titles.Children.Add(new TextBlock { Text = subtitle, FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 3, 0, 0) });
        Grid.SetColumn(titles, 1);
        header.Children.Add(titles);
        panel.Children.Add(header);
        panel.Children.Add(content);
        var card = Card(panel);
        card.Padding = new Thickness(20, 16, 20, 8);
        return card;
    }

    private Grid FieldGrid(params (string Key, string Label, bool Secret, bool FullWidth)[] fields)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        void EnsureRow(int r)
        {
            while (grid.RowDefinitions.Count <= r)
                grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        }
        var row = 0;
        var col = 0;
        foreach (var field in fields)
        {
            if (field.FullWidth && col != 0) { row++; col = 0; }
            EnsureRow(row);
            var cell = CreateFieldCell(field.Key, field.Label, field.Secret);
            Grid.SetRow(cell, row);
            if (field.FullWidth)
            {
                Grid.SetColumn(cell, 0);
                Grid.SetColumnSpan(cell, 2);
                cell.Margin = new Thickness(0, 0, 0, 14);
                row++;
                col = 0;
            }
            else
            {
                Grid.SetColumn(cell, col);
                cell.Margin = new Thickness(0, 0, col == 0 ? 14 : 0, 14);
                col++;
                if (col == 2) { col = 0; row++; }
            }
            grid.Children.Add(cell);
        }
        return grid;
    }

    private StackPanel CreateFieldCell(string key, string label, bool secret)
    {
        var cell = new StackPanel();
        cell.Children.Add(new TextBlock { Text = label, Style = (Style)FindResource("FieldLabel") });
        Control box;
        if (secret)
        {
            box = new LayPasswordBox
            {
                Text = Str(_settings, key), HorizontalAlignment = HorizontalAlignment.Stretch,
                Watermark = label, IsShowPasswrod = false, ToolTip = label
            };
        }
        else
        {
            box = new LayTextBox
            {
                Text = Str(_settings, key), HorizontalAlignment = HorizontalAlignment.Stretch,
                Watermark = label, ToolTip = label
            };
        }
        cell.Children.Add(box);
        _fields[key] = box;
        return cell;
    }

    private LayGroupBox BuildPreferencesCard()
    {
        var panel = new StackPanel();
        AddPreferenceCombo(panel, "browser", "浏览器", "自动化任务使用的浏览器",
            new[] { ("edge", "Microsoft Edge"), ("chrome", "Google Chrome") }, false);
        AddPreferenceCombo(panel, "tts_engine", "语音引擎", "答题语音的合成方式",
            new[] { ("auto", "自动"), ("edge", "Edge 在线语音"), ("sapi", "Windows 语音"), ("off", "关闭") }, false);
        AddPreferenceSwitch(panel, "answer_api_enabled", "启用 AI 答案接口", "使用已配置的模型服务自动生成答案", false);
        AddPreferenceSwitch(panel, "debug_mode", "调试模式", "记录更详细的运行日志，便于排查问题", false);
        AddPreferenceSwitch(panel, "screenshot", "保存任务截图", "执行任务时保存页面截图", false);
        AddPreferenceSwitch(panel, "animations_enabled", "启用界面动画", "启用页面切换与界面动效", false);
        AddPreferenceSwitch(panel, "update_check", "启动时检查更新", "有新版本时在启动阶段提醒", false);
        AddPreferenceSwitch(panel, "ui_backend", "使用 LayUI-WPF Beta 界面", "关闭后下次启动改用 Qt Quick 界面", true);
        return SectionCard("\uf1de", "NeutralSoft", "TextSecondary", "偏好设置", "界面、浏览器与答题相关选项", panel);
    }

    private StackPanel PreferenceRow(string title, string description, FrameworkElement control, bool isLast)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var texts = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 20, 0) };
        texts.Children.Add(new TextBlock { Text = title, FontSize = 13.5, FontWeight = FontWeights.Medium });
        texts.Children.Add(new TextBlock { Text = description, FontSize = 12, Foreground = BrushOf("TextSecondary"), Margin = new Thickness(0, 3, 0, 0) });
        grid.Children.Add(texts);
        control.VerticalAlignment = VerticalAlignment.Center;
        control.Margin = new Thickness(0);
        Grid.SetColumn(control, 1);
        grid.Children.Add(control);
        var container = new StackPanel();
        container.Children.Add(new Border { Padding = new Thickness(0, 10, 0, 10), Child = grid });
        if (!isLast) container.Children.Add(new Border { Height = 1, Background = BrushOf("DividerBrush") });
        return container;
    }

    private void AddPreferenceCombo(Panel panel, string key, string title, string description, (string Value, string Text)[] items, bool isLast)
    {
        var combo = new LayComboBox
        {
            Width = 190, HorizontalAlignment = HorizontalAlignment.Right,
            DisplayMemberPath = "Text", SelectedValuePath = "Value"
        };
        foreach (var item in items) combo.Items.Add(new ComboOption(item.Value, item.Text));
        combo.SelectedValue = Str(_settings, key, items[0].Value);
        _fields[key] = combo;
        panel.Children.Add(PreferenceRow(title, description, combo, isLast));
    }

    private void AddPreferenceSwitch(Panel panel, string key, string title, string description, bool isLast)
    {
        var isChecked = key == "ui_backend"
            ? string.Equals(Str(_settings, key), "layui", StringComparison.OrdinalIgnoreCase)
            : Bool(_settings, key);
        var toggle = new LaySwitch { IsChecked = isChecked, Height = 22, VerticalAlignment = VerticalAlignment.Center, ToolTip = title };
        AutomationProperties.SetName(toggle, title);
        _fields[key] = toggle;
        panel.Children.Add(PreferenceRow(title, description, toggle, isLast));
    }

    private async Task<JsonObject> LoadSettingsAsync()
    {
        try { return JsonNode.Parse(await _http.GetStringAsync("/settings"))?.AsObject() ?? new(); }
        catch { return new(); }
    }

    private async void SaveSettings()
    {
        if (_saving) return;
        _saving = true;
        try
        {
            var data = new Dictionary<string, object?>
            {
                // LayUI-WPF currently uses its built-in light palette. Preserve any
                // saved cross-platform appearance preference while editing settings.
                ["theme_mode"] = Str(_settings, "theme_mode", "system")
            };
            foreach (var (key, control) in _fields)
                data[key] = control switch
                {
                    LayTextBox text => text.Text,
                    LayComboBox combo => combo.SelectedValue?.ToString(),
                    LaySwitch toggle => key == "ui_backend"
                        ? (toggle.IsChecked == true ? "layui" : "qt")
                        : toggle.IsChecked,
                    LayCheckBox check => check.IsChecked == true,
                    _ => null
                };
            var result = await Request("/settings", data);
            _settings = await LoadSettingsAsync();
            var message = Str(result, "message", "设置已保存");
            SetNotice(message, NoticeKind.Success);
            if (_saveHint != null)
            {
                _saveHint.Text = "设置已保存，部分更改将在下次启动时生效";
                _saveHint.Foreground = BrushOf("SuccessBrush");
            }
            if (_setup) { MessageBox.Show("配置已保存，请重新启动程序。", "UnipusAI-Helper"); Close(); }
        }
        catch (Exception ex)
        {
            var message = DescribeError(ex);
            SetNotice(message, NoticeKind.Error);
            if (_saveHint != null)
            {
                _saveHint.Text = "保存失败：" + message;
                _saveHint.Foreground = BrushOf("DangerBrush");
            }
        }
        finally { _saving = false; }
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
        public string StatusKey { get; set; } = "";
        public string StatusText { get; set; } = "";
        public Brush StatusBackground { get; set; } = Brushes.Transparent;
        public Brush StatusForeground { get; set; } = Brushes.Gray;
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
            if (StatusKey != source.StatusKey)
            {
                StatusKey = source.StatusKey;
                StatusBackground = source.StatusBackground;
                StatusForeground = source.StatusForeground;
                Changed(nameof(StatusBackground));
                Changed(nameof(StatusForeground));
            }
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
            var statusKey = Str(task, "status", "pending").ToLowerInvariant();
            var (background, foreground) = StatusColors(statusKey);
            return new TaskGridRow
            {
                Id = Str(task, "id"),
                Selected = Bool(task, "selected"),
                Unit = Str(task, "unit"),
                Title = Str(task, "title"),
                Section = Str(task, "section"),
                StatusKey = statusKey,
                StatusText = Str(task, "statusText", Str(task, "status")),
                StatusBackground = background,
                StatusForeground = foreground,
                ProgressPercent = progress,
                ProgressText = $"{progress:0}%"
            };
        }

        private static (Brush Background, Brush Foreground) StatusColors(string statusKey) => statusKey switch
        {
            "done" or "completed" or "finished" => (BrushOf("SuccessSoft"), BrushOf("SuccessBrush")),
            "in_progress" or "running" or "doing" => (BrushOf("LayPrimaryLight"), BrushOf("LayPrimaryDark")),
            "failed" or "error" => (BrushOf("DangerSoft"), BrushOf("DangerBrush")),
            _ => (BrushOf("NeutralSoft"), BrushOf("TextSecondary"))
        };
    }

    private sealed record ComboOption(string Value, string Text);
    private static JsonObject Obj(JsonObject parent, string key) => parent[key] as JsonObject ?? new();
    private static JsonArray Arr(JsonObject parent, string key) => parent[key] as JsonArray ?? new();
    private static string Str(JsonNode? node, string key, string fallback = "") => node is JsonObject obj ? obj[key]?.ToString() ?? fallback : fallback;
    private static bool Bool(JsonNode? node, string key) => bool.TryParse(Str(node, key), out var value) && value;
}
