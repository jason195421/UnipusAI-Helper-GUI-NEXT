using System.Collections.ObjectModel;
using System.Text.Json.Nodes;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace UnipusAI.Helper;

public sealed partial class MainWindow : Window
{
    private readonly ApiConnection? _api;
    private readonly DispatcherTimer _pollTimer = new() { Interval = TimeSpan.FromMilliseconds(500) };
    private readonly ObservableCollection<TaskItem> _visibleTasks = [];
    private readonly ObservableCollection<LogItem> _logEntries = [];
    private readonly List<NavigationViewItem> _unitItems = [];
    private readonly List<string> _models = [];
    private JsonNode? _snapshot;
    private JsonNode? _config;
    private string _activeUnit = "all";
    private string _filter = "all";
    private string _page = "tasks";
    private string _inspectedTaskId = "";
    private string _taskSignature = "";
    private string _logSignature = "";
    private string _unitSignature = "";
    private string _updateUrl = "";
    private bool _polling;
    private bool _setupMode;
    private bool _loadingSettings;
    private bool _returnToTasksWhenIdle;
    private bool _updateDismissed;
    private bool _apiTestRequested;
    private bool _followLogs = true;
    private bool _logScrollerAttached;

    public MainWindow(ApiConnection? api)
    {
        StartupDiagnostics.Write("MainWindow constructor");
        InitializeComponent();
        StartupDiagnostics.Write("MainWindow XAML loaded");
        _api = api;
        TaskList.ItemsSource = _visibleTasks;
        LogList.ItemsSource = _logEntries;
        AppWindow.Resize(new Windows.Graphics.SizeInt32(1190, 780));
        StartupDiagnostics.Write("MainWindow resized");
        RootGrid.Loaded += (_, _) => _ = InitializeAsync();
        RootGrid.SizeChanged += (_, _) => UpdateResponsiveLayout();
        LogList.Loaded += (_, _) => AttachLogScroller();
        _pollTimer.Tick += async (_, _) => await RefreshSnapshotAsync();
        UpdateBar.CloseButtonClick += (_, _) => _updateDismissed = true;
        Closed += (_, _) => { _pollTimer.Stop(); _api?.Dispose(); };

        var searchAccelerator = new KeyboardAccelerator { Key = VirtualKey.K, Modifiers = VirtualKeyModifiers.Control };
        searchAccelerator.Invoked += (_, args) => { ShowPage("tasks"); SearchBox.Focus(FocusState.Programmatic); args.Handled = true; };
        RootGrid.KeyboardAccelerators.Add(searchAccelerator);
    }

    public void ShowStartupError(string message)
    {
        ShowNotice(message, InfoBarSeverity.Error);
        Nav.IsEnabled = false;
    }

    private async Task InitializeAsync()
    {
        if (_api is null) return;
        try
        {
            var config = await _api.GetAsync("/api/config");
            if (config is not null) LoadSettings(config);
            await RefreshSnapshotAsync();
            _pollTimer.Start();
        }
        catch (Exception ex)
        {
            ShowNotice("连接本地工作台失败：" + ex.Message, InfoBarSeverity.Error);
            _pollTimer.Start();
        }
    }

    private async Task RefreshSnapshotAsync()
    {
        if (_api is null || _polling) return;
        _polling = true;
        try
        {
            var next = await _api.GetAsync("/api/snapshot");
            if (next is null) throw new InvalidOperationException("工作台未返回状态。");
            _snapshot = next;
            var setup = Bool(next, "setupMode");
            if (setup != _setupMode)
            {
                _setupMode = setup;
                TasksNav.IsEnabled = !setup;
                LogsNav.IsEnabled = !setup;
                AllUnitsNav.IsEnabled = !setup;
                SettingsTitle.Text = setup ? "开始配置" : "设置";
                SettingsSubtitle.Text = setup ? "填写账号和密码并保存，然后重新启动程序。" : "修改后保存。连接和任务设置将在下次启动时生效。";
                if (setup) ShowPage("settings");
            }
            RenderSnapshot(next);
            if (NoticeBar.IsOpen && NoticeBar.Severity == InfoBarSeverity.Error && NoticeBar.Title == "连接失败") NoticeBar.IsOpen = false;
        }
        catch (Exception ex)
        {
            ShowNotice("连接失败：" + ex.Message, InfoBarSeverity.Error, "连接失败");
        }
        finally { _polling = false; }
    }

    private void RenderSnapshot(JsonNode state)
    {
        var tasks = state["tasks"] as JsonArray ?? [];
        var logs = state["logs"] as JsonArray ?? [];
        AccountText.Text = Text(state, "account", "未连接账号");
        var apiStatus = Text(state, "apiStatus");
        ModelText.Text = $"{Text(state, "model", "未配置模型")} · {apiStatus}";
        ToolTipService.SetToolTip(ModelText, ModelText.Text);
        if (_apiTestRequested && !Bool(state, "apiTesting") && apiStatus is not "检测中…" and not "")
        {
            _apiTestRequested = false;
            ShowNotice(apiStatus, Bool(state, "apiOk") ? InfoBarSeverity.Success
                : Bool(state, "apiFail") ? InfoBarSeverity.Warning : InfoBarSeverity.Informational);
        }
        var status = Text(state, "status", "正在连接");
        StatusText.Text = status;
        StatusDot.Fill = new SolidColorBrush(Bool(state, "busy") ? Colors.DarkOrange : Bool(state, "ready") ? Colors.ForestGreen : Colors.Gray);
        var taskSignature = tasks.ToJsonString() + Bool(state, "excludeUngraded") + Bool(state, "busy");
        if (taskSignature != _taskSignature)
        {
            _taskSignature = taskSignature;
            RenderUnits(tasks);
            RenderTasks();
        }
        else RenderControls();
        var logSignature = logs.ToJsonString();
        if (logSignature != _logSignature)
        {
            _logSignature = logSignature;
            var previousCount = _logEntries.Count;
            _logEntries.Clear();
            foreach (var log in logs)
            {
                if (log is null) continue;
                _logEntries.Add(new LogItem(Text(log, "time"), Text(log, "level"), Text(log, "message")));
            }
            LogCountText.Text = $"{_logEntries.Count} 条记录";
            CopyLogsButton.IsEnabled = _logEntries.Count > 0;
            LogEmpty.Visibility = _logEntries.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
            if (_page == "logs" && _followLogs && _logEntries.Count > previousCount && _logEntries.Count > 0)
                LogList.ScrollIntoView(_logEntries[^1]);
        }
        var available = Bool(state, "updateAvailable");
        _updateUrl = Text(state, "updateUrl");
        if (available && !_updateDismissed && !UpdateBar.IsOpen)
        {
            UpdateBar.Message = $"新版本 v{Text(state, "latestVersion")} 可用，当前 v{Text(state, "version")}。";
            UpdateBar.IsOpen = true;
        }
        if (!available) UpdateBar.IsOpen = false;
        if (_returnToTasksWhenIdle && !Bool(state, "busy"))
        {
            _returnToTasksWhenIdle = false;
            if (Text(state, "status") == "就绪" && string.IsNullOrEmpty(Text(state, "error"))) ShowPage("tasks");
        }
        var error = Text(state, "error");
        if (!string.IsNullOrEmpty(error)) ShowNotice(error, InfoBarSeverity.Error);
    }

    private void RenderUnits(JsonArray tasks)
    {
        var units = new Dictionary<string, (string Title, int Total, int Done)>();
        foreach (var task in tasks)
        {
            if (task is null) continue;
            var unit = Text(task, "unit", "当前单元");
            var title = Text(task, "unitName");
            units.TryGetValue(unit, out var count);
            units[unit] = (title, count.Total + 1, count.Done + (Text(task, "status") == "done" ? 1 : 0));
        }
        var signature = string.Join("|", units.Select(kv => $"{kv.Key}:{kv.Value.Total}:{kv.Value.Done}"));
        if (signature == _unitSignature) return;
        _unitSignature = signature;
        foreach (var item in _unitItems) Nav.MenuItems.Remove(item);
        _unitItems.Clear();
        AllUnitsNav.Content = $"全部单元  {tasks.Count}";
        foreach (var (name, count) in units)
        {
            var item = new NavigationViewItem { Content = $"{name}  {count.Done}/{count.Total}", Tag = "unit:" + name };
            ToolTipService.SetToolTip(item, string.IsNullOrEmpty(count.Title) ? name : count.Title);
            Nav.MenuItems.Add(item);
            _unitItems.Add(item);
        }
        if (_activeUnit != "all" && !units.ContainsKey(_activeUnit)) _activeUnit = "all";
    }

    private void RenderTasks()
    {
        if (_snapshot?["tasks"] is not JsonArray allTasks) return;
        var scoped = allTasks.Where(t => t is not null && (_activeUnit == "all" || Text(t, "unit") == _activeUnit)).ToList();
        var total = scoped.Count;
        var done = scoped.Count(t => Text(t, "status") == "done");
        var required = scoped.Count(t => Bool(t, "required"));
        var uploads = scoped.Count(t => Text(t, "status") == "needs_upload");
        ScopeText.Text = _activeUnit == "all" ? "全部单元" : _activeUnit;
        TaskPageTitle.Text = _activeUnit == "all" ? "课程任务" : _activeUnit;
        TaskPageSubtitle.Text = total == 0 ? Bool(_snapshot, "ready") ? "在课程浏览器中打开目录，然后扫描课程。" : "请在课程浏览器中完成登录。" : $"{total} 项任务 · {required} 项必修";
        TotalText.Text = total.ToString();
        DoneText.Text = done.ToString();
        PendingText.Text = (total - done).ToString();
        RequiredText.Text = $"{required} 项必修";
        UploadCountText.Text = $"{uploads} 项待上传";
        var uploadTasks = scoped.Where(t => Text(t, "status") == "needs_upload").ToList();
        UploadBar.Message = string.Join("；", uploadTasks.Take(4).Select(t =>
            $"{Text(t, "unit")} / {Text(t, "title")}" +
            (t?["uploadNotes"] is JsonArray notes && notes.Count > 0
                ? "：" + string.Join("、", notes.Select(n => n?.ToString()).Where(n => !string.IsNullOrWhiteSpace(n))) : "")))
            + (uploadTasks.Count > 4 ? $"；另有 {uploadTasks.Count - 4} 项" : "");
        UploadBar.IsOpen = uploads > 0 && _page == "tasks";
        var progress = total == 0 ? 0 : 100d * done / total;
        PercentText.Text = progress.ToString("0.0") + "%";
        CourseProgress.Value = progress;
        var leafTotal = scoped.Sum(t => Int(t?["leafSummary"], "total"));
        var leafDone = scoped.Sum(t => Int(t?["leafSummary"], "completed"));
        var leafPending = scoped.Sum(t => Int(t?["leafSummary"], "pending"));
        LeafCountText.Text = leafTotal == 0 ? "尚无任务明细" : $"叶子已完成 {leafDone} · 未确认 {leafPending}";

        var query = SearchBox.Text.Trim();
        var filtered = scoped.Where(t =>
            (_filter == "all" || _filter == "pending" && Text(t, "status") != "done"
                || _filter == "done" && Text(t, "status") == "done"
                || _filter == "required" && Bool(t, "required"))
            && (query.Length == 0 || $"{Text(t, "title")} {Text(t, "section")} {Text(t, "unit")} {Text(t, "score")}".Contains(query, StringComparison.CurrentCultureIgnoreCase))).ToList();
        var busy = Bool(_snapshot, "busy");
        var excludeUngraded = Bool(_snapshot, "excludeUngraded");
        _visibleTasks.Clear();
        foreach (var task in filtered)
        {
            if (task is null) continue;
            _visibleTasks.Add(TaskItem.FromJson(task, !busy && !(excludeUngraded &&
                string.Equals(task["scored"]?.ToString(), "false", StringComparison.OrdinalIgnoreCase))));
        }
        VisibleCountText.Text = $"{_visibleTasks.Count} 项";
        ListSummaryText.Text = $"显示 {_visibleTasks.Count} / {scoped.Count} 项任务";
        TaskEmpty.Visibility = _visibleTasks.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        TaskEmptyTitle.Text = scoped.Count > 0 ? "没有匹配的任务" : Bool(_snapshot, "ready") ? "还没有课程任务" : "等待 U 校园登录";
        TaskEmptySubtitle.Text = scoped.Count > 0 ? "试试其他关键词、筛选或单元。" : Bool(_snapshot, "ready") ? "在课程浏览器中打开目录，然后扫描课程。" : "请在课程浏览器中完成登录。";
        if (_visibleTasks.Count == 0 && _inspectedTaskId.Length > 0) _inspectedTaskId = "";
        if (_inspectedTaskId.Length > 0)
        {
            var inspected = allTasks.FirstOrDefault(t => Text(t, "id") == _inspectedTaskId);
            if (inspected is not null) FillDetail(DetailContent, TaskItem.FromJson(inspected, false));
        }
        RenderControls();
    }

    private void RenderControls()
    {
        if (_snapshot is null) return;
        var busy = Bool(_snapshot, "busy");
        var ready = Bool(_snapshot, "ready");
        var selected = (_snapshot["tasks"] as JsonArray ?? []).Count(t => Bool(t, "selected"));
        var selectedVisible = _visibleTasks.Count(t => t.Selected);
        var selectable = _visibleTasks.Where(t => t.Selectable).ToList();
        ScanAllButton.IsEnabled = ScanUnitButton.IsEnabled = QuickButton.IsEnabled = ready && !busy;
        RestartButton.IsEnabled = !busy;
        SelectVisibleCheck.IsEnabled = selectable.Count > 0 && !busy;
        SelectVisibleCheck.IsChecked = selectable.Count > 0 && selectedVisible == selectable.Count ? true : selectedVisible > 0 ? null : false;
        SelectPendingButton.IsEnabled = selectable.Count > 0 && !busy;
        ClearSelectionButton.IsEnabled = selected > 0 && !busy;
        ExcludeUngraded.IsEnabled = !busy;
        ExcludeUngraded.IsChecked = Bool(_snapshot, "excludeUngraded");
        HiddenSelectionText.Text = selected > selectedVisible ? $"另有 {selected - selectedVisible} 项已选任务不在当前列表" : "";
        RunTitle.Text = busy ? Int(_snapshot["progress"], "total") > 0
            ? $"已完成 {Int(_snapshot["progress"], "completed")} / {Int(_snapshot["progress"], "total")} 项"
            : Text(_snapshot, "status")
            : selected > 0 ? $"已选择 {selected} 项任务" : "选择需要处理的任务";
        RunSubtitle.Text = busy ? Text(_snapshot, "status") : selected > selectedVisible ? "包含其他单元或筛选隐藏的任务" : "可按单元或状态筛选，再批量选择";
        var progressTotal = Int(_snapshot["progress"], "total");
        RunProgress.Visibility = busy && progressTotal > 0 ? Visibility.Visible : Visibility.Collapsed;
        RunProgress.Value = progressTotal > 0 ? 100d * Int(_snapshot["progress"], "completed") / progressTotal : 0;
        RunButtonText.Text = busy ? Text(_snapshot, "status") == "正在停止" ? "正在停止…" : "停止处理" : "开始处理";
        RunIcon.Symbol = busy ? Symbol.Stop : Symbol.Play;
        RunButton.IsEnabled = Text(_snapshot, "status") != "正在停止" && (busy || ready && selected > 0);
    }

    private void FillDetail(StackPanel panel, TaskItem item)
    {
        panel.Children.Clear();
        panel.Children.Add(Label(item.Unit, 11, true));
        panel.Children.Add(Label(item.Title, 17, true));
        panel.Children.Add(Label(item.Section, 11));
        panel.Children.Add(Label($"{item.Requirement}  ·  {item.StatusLabel}  ·  {item.ScoreLabel}", 11));
        var leaf = item.Raw["leafSummary"];
        if (leaf is not null && Int(leaf, "total") > 0)
        {
            panel.Children.Add(Label("叶子进度", 12, true));
            panel.Children.Add(Label($"已完成 {Int(leaf, "completed")} / {Int(leaf, "total")} · 未确认 {Int(leaf, "pending")}", 11));
            var bar = new ProgressBar { Minimum = 0, Maximum = 100, Value = 100d * Int(leaf, "completed") / Math.Max(1, Int(leaf, "total")), Height = 5 };
            panel.Children.Add(bar);
            var basis = Text(leaf, "basisText");
            if (!string.IsNullOrWhiteSpace(basis)) panel.Children.Add(Label(basis, 11));
        }
        if (item.Raw["leaves"] is JsonArray leaves && leaves.Count > 0)
        {
            panel.Children.Add(Label("明细", 12, true));
            foreach (var entry in leaves)
            {
                if (entry is null) continue;
                var line = new StackPanel { Spacing = 2, Padding = new Thickness(0, 6, 0, 6) };
                line.Children.Add(Label(Text(entry, "name", Text(entry, "nodeId", "未命名")), 11, true));
                line.Children.Add(Label($"{Text(entry, "typeText", Text(entry, "tabType"))} · {Text(entry, "progressText", "—")} · {Text(entry, "stateText")}", 10));
                panel.Children.Add(line);
            }
        }
        if (item.Raw["uploadNotes"] is JsonArray notes && notes.Count > 0)
        {
            panel.Children.Add(Label("手动上传", 12, true));
            foreach (var note in notes) panel.Children.Add(Label(note?.ToString() ?? "", 11));
        }
    }

    private static TextBlock Label(string value, double size, bool bold = false) => new()
    {
        Text = value,
        TextWrapping = TextWrapping.Wrap,
        FontSize = size,
        FontWeight = bold ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal
    };

    private void UpdateResponsiveLayout()
    {
        var compact = RootGrid.ActualWidth < 1080;
        DetailColumn.Width = compact ? new GridLength(0) : new GridLength(280);
        DetailPane.Visibility = compact ? Visibility.Collapsed : Visibility.Visible;
        var narrow = RootGrid.ActualWidth < 850;
        if (OverviewGrid.ColumnDefinitions.Count != (narrow ? 2 : 4))
        {
            OverviewGrid.ColumnDefinitions.Clear();
            OverviewGrid.RowDefinitions.Clear();
            for (var i = 0; i < (narrow ? 2 : 4); i++)
                OverviewGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            if (narrow)
            {
                OverviewGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                OverviewGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            }
            for (var i = 0; i < OverviewGrid.Children.Count; i++)
            {
                if (OverviewGrid.Children[i] is not FrameworkElement child) continue;
                Grid.SetColumn(child, narrow ? i % 2 : i);
                Grid.SetRow(child, narrow ? i / 2 : 0);
            }
        }
    }

    private void ShowPage(string page)
    {
        if (_setupMode && page != "settings") return;
        _page = page;
        TasksPage.Visibility = page == "tasks" ? Visibility.Visible : Visibility.Collapsed;
        LogsPage.Visibility = page == "logs" ? Visibility.Visible : Visibility.Collapsed;
        SettingsPage.Visibility = page == "settings" ? Visibility.Visible : Visibility.Collapsed;
        UploadBar.IsOpen = page == "tasks" && (_snapshot?["tasks"] as JsonArray)?.Any(t => Text(t, "status") == "needs_upload" && (_activeUnit == "all" || Text(t, "unit") == _activeUnit)) == true;
        Nav.SelectedItem = page switch { "logs" => LogsNav, "settings" => SettingsNav, _ => _activeUnit == "all" ? TasksNav : _unitItems.FirstOrDefault(i => (string?)i.Tag == "unit:" + _activeUnit) ?? TasksNav };
    }

    private void ShowNotice(string message, InfoBarSeverity severity = InfoBarSeverity.Informational, string title = "")
    {
        NoticeBar.Title = title;
        NoticeBar.Message = message;
        NoticeBar.Severity = severity;
        NoticeBar.IsOpen = true;
    }

    private async Task<JsonNode?> PostAsync(string path, object payload, bool allowStatusFailure = false)
    {
        if (_api is null) return null;
        try
        {
            var result = await _api.PostAsync(path, payload);
            if (result is null) throw new InvalidOperationException("服务未返回结果。");
            if (!allowStatusFailure && result["ok"] is not null && !Bool(result, "ok"))
            {
                ShowNotice(Text(result, "error", "操作未完成，请重试。"), InfoBarSeverity.Error);
                return null;
            }
            await RefreshSnapshotAsync();
            return result;
        }
        catch (Exception ex)
        {
            ShowNotice("操作失败：" + ex.Message, InfoBarSeverity.Error);
            return null;
        }
    }

    private async Task ActionAsync(string action)
    {
        var result = await PostAsync("/api/action", new { action });
        if (result is not null && (action == "run" || action == "quick"))
        {
            _returnToTasksWhenIdle = true;
            ShowPage("logs");
        }
    }

    private void Nav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItemContainer is not NavigationViewItem item || item.Tag is not string tag) return;
        if (tag.StartsWith("unit:", StringComparison.Ordinal))
        {
            _activeUnit = tag[5..];
            RenderTasks();
            ShowPage("tasks");
        }
        else ShowPage(tag);
    }

    private void Filter_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not ToggleButton clicked || clicked.Tag is not string filter) return;
        _filter = filter;
        foreach (var button in new[] { FilterAll, FilterPending, FilterRequired, FilterDone }) button.IsChecked = button == clicked;
        RenderTasks();
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e) => RenderTasks();
    private async void ScanAll_Click(object sender, RoutedEventArgs e) => await ActionAsync("scan");
    private async void ScanUnit_Click(object sender, RoutedEventArgs e) => await ActionAsync("scan_unit");
    private async void Restart_Click(object sender, RoutedEventArgs e) => await PostAsync("/api/restart-browser", new { });
    private async void TestApi_Click(object sender, RoutedEventArgs e)
    {
        _apiTestRequested = true;
        if (await PostAsync("/api/test-api", new { }) is null) _apiTestRequested = false;
    }
    private async void Run_Click(object sender, RoutedEventArgs e)
    {
        if (Bool(_snapshot, "busy")) await PostAsync("/api/stop", new { });
        else await ActionAsync("run");
    }

    private async void Quick_Click(object sender, RoutedEventArgs e)
    {
        var dialog = new ContentDialog { XamlRoot = RootGrid.XamlRoot, Title = "处理当前页", Content = "确认处理课程浏览器中当前打开的题目？", PrimaryButtonText = "开始处理", CloseButtonText = "取消", DefaultButton = ContentDialogButton.Close };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary) await ActionAsync("quick");
    }

    private async void TaskCheck_Click(object sender, RoutedEventArgs e)
    {
        if (sender is CheckBox box && box.Tag is string id)
            await PostAsync("/api/select-tasks", new { ids = new[] { id }, selected = box.IsChecked == true });
    }

    private async void TaskDetail_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string id || _snapshot?["tasks"] is not JsonArray tasks) return;
        var item = tasks.FirstOrDefault(t => Text(t, "id") == id);
        if (item is null) return;
        _inspectedTaskId = id;
        var task = TaskItem.FromJson(item, false);
        if (DetailPane.Visibility == Visibility.Visible) FillDetail(DetailContent, task);
        else
        {
            var content = new StackPanel { Spacing = 12, Padding = new Thickness(0, 6, 0, 6) };
            FillDetail(content, task);
            var dialog = new ContentDialog { XamlRoot = RootGrid.XamlRoot, Title = "任务明细", Content = new ScrollViewer { Content = content, MaxHeight = 500 }, CloseButtonText = "关闭" };
            await dialog.ShowAsync();
        }
    }

    private async void SelectVisible_Click(object sender, RoutedEventArgs e)
    {
        var ids = _visibleTasks.Where(t => t.Selectable).Select(t => t.Id).ToArray();
        await PostAsync("/api/select-tasks", new { ids, selected = SelectVisibleCheck.IsChecked == true });
    }

    private async void SelectPending_Click(object sender, RoutedEventArgs e)
    {
        var visibleIds = _visibleTasks.Where(t => t.Selectable).Select(t => t.Id).ToArray();
        var targetIds = _visibleTasks.Where(t => t.Selectable && t.Required && t.Status != "done").Select(t => t.Id).ToArray();
        if (await PostAsync("/api/select-mode", new { mode = "none", ids = visibleIds }) is not null)
            await PostAsync("/api/select-tasks", new { ids = targetIds, selected = true });
    }

    private async void ClearSelection_Click(object sender, RoutedEventArgs e)
    {
        var ids = (_snapshot?["tasks"] as JsonArray ?? []).Where(t => Bool(t, "selected")).Select(t => Text(t, "id")).ToArray();
        await PostAsync("/api/select-tasks", new { ids, selected = false });
    }

    private async void ExcludeUngraded_Click(object sender, RoutedEventArgs e) => await PostAsync("/api/exclude-ungraded", new { enabled = ExcludeUngraded.IsChecked == true });

    private void CopyLogs_Click(object sender, RoutedEventArgs e)
    {
        var package = new DataPackage();
        package.SetText(string.Join(Environment.NewLine, _logEntries.Select(x => $"{x.Time}  {x.Message}")));
        Clipboard.SetContent(package);
        ShowNotice("运行日志已复制。", InfoBarSeverity.Success);
    }

    private void AttachLogScroller()
    {
        if (_logScrollerAttached) return;
        var viewer = FindScrollViewer(LogList);
        if (viewer is null) return;
        _logScrollerAttached = true;
        viewer.ViewChanged += (_, _) =>
        {
            _followLogs = viewer.VerticalOffset >= viewer.ScrollableHeight - 20;
            LatestLogsButton.Visibility = !_followLogs && _logEntries.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        };
    }

    private static ScrollViewer? FindScrollViewer(DependencyObject root)
    {
        if (root is ScrollViewer viewer) return viewer;
        for (var i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
        {
            var found = FindScrollViewer(VisualTreeHelper.GetChild(root, i));
            if (found is not null) return found;
        }
        return null;
    }

    private void LatestLogs_Click(object sender, RoutedEventArgs e)
    {
        _followLogs = true;
        LatestLogsButton.Visibility = Visibility.Collapsed;
        if (_logEntries.Count > 0) LogList.ScrollIntoView(_logEntries[^1]);
    }

    private async void OpenUpdate_Click(object sender, RoutedEventArgs e)
    {
        if (_updateUrl.Length > 0) await PostAsync("/api/open-external", new { url = _updateUrl });
    }

    private void LoadSettings(JsonNode config)
    {
        _loadingSettings = true;
        _config = config;
        UsernameBox.Text = Text(config, "username");
        PasswordBox.Password = Text(config, "password");
        UrlBox.Text = Text(config, "url");
        ApiKeyBox.Password = Text(config, "api_key");
        BaseUrlBox.Text = Text(config, "base_url");
        ModelBox.Text = Text(config, "model");
        MaxTokensBox.Value = Number(config, "max_tokens", 32768);
        TemperatureBox.Value = Number(config, "temperature", 0.3);
        RecordScoreBox.Value = Number(config, "record_score_threshold", 70);
        ScoreBox.Value = Number(config, "score_threshold", 80);
        TargetAccuracyBox.Text = Text(config, "target_accuracy", "100");
        SelectCombo(SkipRecordBox, Text(config, "skip_record_mode", "off"));
        SelectCombo(BrowserBox, Text(config, "browser", "edge"));
        SelectCombo(TtsEngineBox, Text(config, "tts_engine", "auto"));
        TtsVoiceBox.Text = Text(config, "tts_voice");
        TtsProxyBox.Text = Text(config, "tts_proxy");
        TokenBox.Text = Text(config, "token_full");
        AnswerApiSwitch.IsOn = Bool(config, "answer_api_enabled", true);
        UpdateCheckSwitch.IsOn = Bool(config, "update_check", true);
        DebugSwitch.IsOn = Bool(config, "debug_mode");
        ScreenshotSwitch.IsOn = Bool(config, "screenshot");
        SelectCombo(ThemeBox, Text(config, "theme_mode", "system"));
        AnimationsSwitch.IsOn = Bool(config, "animations_enabled", true);
        ApplyTheme();
        _loadingSettings = false;
    }

    private static void SelectCombo(ComboBox box, string value)
    {
        box.SelectedItem = box.Items.OfType<ComboBoxItem>().FirstOrDefault(item => (string?)item.Tag == value) ?? box.Items.OfType<ComboBoxItem>().FirstOrDefault();
    }

    private static string ComboValue(ComboBox box) => (box.SelectedItem as ComboBoxItem)?.Tag?.ToString() ?? "";

    private Dictionary<string, object> CurrentConfig() => new()
    {
        ["username"] = UsernameBox.Text.Trim(), ["password"] = PasswordBox.Password,
        ["url"] = UrlBox.Text.Trim(), ["api_key"] = ApiKeyBox.Password.Trim(),
        ["base_url"] = BaseUrlBox.Text.Trim(), ["model"] = ModelBox.Text.Trim(),
        ["max_tokens"] = MaxTokensBox.Value, ["temperature"] = TemperatureBox.Value,
        ["record_score_threshold"] = RecordScoreBox.Value, ["score_threshold"] = ScoreBox.Value,
        ["target_accuracy"] = TargetAccuracyBox.Text.Trim(), ["skip_record_mode"] = ComboValue(SkipRecordBox),
        ["browser"] = ComboValue(BrowserBox), ["tts_engine"] = ComboValue(TtsEngineBox),
        ["tts_voice"] = TtsVoiceBox.Text.Trim(), ["tts_proxy"] = TtsProxyBox.Text.Trim(),
        ["token_full"] = TokenBox.Text.Trim(), ["answer_api_enabled"] = AnswerApiSwitch.IsOn,
        ["update_check"] = UpdateCheckSwitch.IsOn, ["debug_mode"] = DebugSwitch.IsOn,
        ["screenshot"] = ScreenshotSwitch.IsOn, ["theme_mode"] = ComboValue(ThemeBox),
        ["animations_enabled"] = AnimationsSwitch.IsOn
    };

    private bool ValidateSettings()
    {
        if (string.IsNullOrWhiteSpace(UsernameBox.Text) || string.IsNullOrWhiteSpace(PasswordBox.Password))
        {
            SaveStatusText.Text = "请填写账号和密码。";
            (string.IsNullOrWhiteSpace(UsernameBox.Text) ? UsernameBox : (Control)PasswordBox).Focus(FocusState.Programmatic);
            return false;
        }
        if (double.IsNaN(MaxTokensBox.Value) || double.IsNaN(TemperatureBox.Value) || double.IsNaN(RecordScoreBox.Value) || double.IsNaN(ScoreBox.Value))
        {
            SaveStatusText.Text = "请检查数值设置。";
            return false;
        }
        var aiCount = new[] { ApiKeyBox.Password, BaseUrlBox.Text, ModelBox.Text }.Count(s => !string.IsNullOrWhiteSpace(s));
        if (aiCount is > 0 and < 3)
        {
            SaveStatusText.Text = "请补全 API Key、API 地址和模型名称，或全部留空。";
            return false;
        }
        return true;
    }

    private async Task SaveSettingsAsync()
    {
        if (!ValidateSettings()) return;
        SaveButton.IsEnabled = false;
        SaveStatusText.Text = "正在保存…";
        var result = await PostAsync("/api/config", new { data = CurrentConfig() });
        SaveButton.IsEnabled = true;
        if (result is null) { SaveStatusText.Text = "保存失败，请检查上方提示。"; return; }
        SaveStatusText.Text = Bool(result, "setupComplete") ? "配置已保存，正在关闭设置窗口…" : "设置已保存，连接与任务设置在重启后生效。";
        if (Bool(result, "setupComplete")) Close();
        else if (_api is not null)
        {
            var config = await _api.GetAsync("/api/config");
            if (config is not null) LoadSettings(config);
        }
    }

    private async void Save_Click(object sender, RoutedEventArgs e) => await SaveSettingsAsync();
    private async void SaveAccelerator_Invoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args) { args.Handled = true; if (_page == "settings") await SaveSettingsAsync(); }

    private void ThemeBox_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_loadingSettings) ApplyTheme();
    }

    private void ApplyTheme()
    {
        RootGrid.RequestedTheme = ComboValue(ThemeBox) switch { "dark" => ElementTheme.Dark, "light" => ElementTheme.Light, _ => ElementTheme.Default };
    }

    private async void ProbeApi_Click(object sender, RoutedEventArgs e)
    {
        ProbeApiButton.IsEnabled = false;
        ProbeStatusText.Text = "检测中…";
        var data = new { base_url = BaseUrlBox.Text.Trim(), api_key = ApiKeyBox.Password.Trim(), model = ModelBox.Text.Trim() };
        var result = await PostAsync("/api/probe-api", new { data }, allowStatusFailure: true);
        ProbeStatusText.Text = result is null ? "检测失败" : Text(result, "status", Bool(result, "ok") ? "接口正常" : "接口不可用");
        ProbeApiButton.IsEnabled = true;
    }

    private async void FetchModels_Click(object sender, RoutedEventArgs e)
    {
        FetchModelsButton.IsEnabled = false;
        ProbeStatusText.Text = "正在拉取模型…";
        var data = new { base_url = BaseUrlBox.Text.Trim(), api_key = ApiKeyBox.Password.Trim(), model = ModelBox.Text.Trim() };
        var result = await PostAsync("/api/models", new { data }, allowStatusFailure: true);
        _models.Clear();
        if (result?["ids"] is JsonArray ids)
            foreach (var item in ids) if (!string.IsNullOrWhiteSpace(item?.ToString())) _models.Add(item!.ToString());
        ModelBox.ItemsSource = _models.ToArray();
        ProbeStatusText.Text = result is null ? "拉取失败" : Text(result, "status", $"找到 {_models.Count} 个模型");
        FetchModelsButton.IsEnabled = true;
    }

    private void ModelBox_TextChanged(AutoSuggestBox sender, AutoSuggestBoxTextChangedEventArgs args)
    {
        if (args.Reason != AutoSuggestionBoxTextChangeReason.UserInput) return;
        sender.ItemsSource = _models.Where(x => x.Contains(sender.Text, StringComparison.OrdinalIgnoreCase)).Take(30).ToArray();
    }

    private static string Text(JsonNode? node, string key, string fallback = "") => node?[key]?.ToString() ?? fallback;
    private static bool Bool(JsonNode? node, string key, bool fallback = false)
    {
        var text = node?[key]?.ToString();
        return text is null ? fallback : text.Equals("true", StringComparison.OrdinalIgnoreCase) || text == "1";
    }
    private static int Int(JsonNode? node, string key) => int.TryParse(node?[key]?.ToString(), out var result) ? result : 0;
    private static double Number(JsonNode? node, string key, double fallback) => double.TryParse(node?[key]?.ToString(), out var result) ? result : fallback;
}

public sealed class TaskItem
{
    public required string Id { get; init; }
    public required string Title { get; init; }
    public required string Unit { get; init; }
    public required string Section { get; init; }
    public required string Status { get; init; }
    public required string StatusLabel { get; init; }
    public required string Requirement { get; init; }
    public required string ScoreLabel { get; init; }
    public required bool Required { get; init; }
    public required bool Selected { get; init; }
    public required bool Selectable { get; init; }
    public required JsonNode Raw { get; init; }

    public static TaskItem FromJson(JsonNode node, bool selectable)
    {
        var status = node["status"]?.ToString() ?? "unknown";
        var score = node["score"]?.ToString();
        var required = string.Equals(node["required"]?.ToString(), "true", StringComparison.OrdinalIgnoreCase);
        return new TaskItem
        {
            Id = node["id"]?.ToString() ?? "",
            Title = node["title"]?.ToString() ?? "未命名任务",
            Unit = node["unit"]?.ToString() ?? "当前单元",
            Section = node["section"]?.ToString() ?? "课程任务",
            Status = status,
            StatusLabel = status switch { "done" => "已完成", "doing" => "进行中", "todo" => "未开始", "needs_upload" => "待上传", _ => "待确认" },
            Requirement = required ? "必修" : "选修",
            ScoreLabel = score is null ? "—" : score + " 分",
            Required = required,
            Selected = string.Equals(node["selected"]?.ToString(), "true", StringComparison.OrdinalIgnoreCase),
            Selectable = selectable,
            Raw = node.DeepClone()
        };
    }
}

public sealed record LogItem(string Time, string Level, string Message)
{
    public string LevelLabel => Level switch { "error" => "错误", "warning" => "提醒", "success" => "完成", _ => "信息" };
}
