using System.Diagnostics;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using Windows.Storage.Pickers;
using Windows.UI;
using WinRT.Interop;
using WoaToolbox.Core;

namespace WoaToolbox.WinUI;

public sealed partial class MainWindow : Window
{
    private readonly bool _demoMode;
    private readonly string? _dataDirOverride;
    private readonly string? _screenshotDir;
    private readonly DispatcherTimer _pollTimer;

    private BridgeClient? _bridge;
    private IntPtr _hwnd;
    private bool _suppressProfileEvent;
    private bool _operationRunning;
    private string _activePage = "dashboard";

    // Cached state mirrored from woa-bridge
    private InitResultDto? _init;
    private SettingsDto _settings = new();
    private List<DeviceProfileDto> _profiles = [];
    private DeviceProfileDto? _activeProfile;
    private string _selectedProfileId = "";

    private DeviceStateDto? _deviceState;
    private DeviceInfoDto? _deviceInfo;
    private VolumesDto? _volumes;

    private string _targetMode = "offline";
    private DoctorResultDto? _doctorResult;
    private readonly HashSet<string> _selectedRepairs = [];
    private readonly Dictionary<string, bool> _doctorGroupExpanded = new();
    private bool _doctorIssuesOnly;
    private ConfigBackupLoadedDto? _loadedConfig;

    private GpuResultDto? _gpuResult;
    private string _appsText = "";
    private bool _showVkLog = true;

    private UefiListDto? _uefiList;
    private UefiBuildsDto? _uefiBuilds;
    private string _githubToken = "";
    private string? _selectedUefiSha;

    private List<BackupDto> _backups = [];
    private readonly HashSet<string> _selectedBackupPartitions = [];
    private string _lineageZipPath = "";
    private string _wimPath = "";
    private int _wimIndex = 1;
    private string _driversDir = "";
    private string _unattendPath = "";

    private List<LogEntryDto> _logs = [];
    private string _logFilter = "";
    private bool _profileSpecExpanded;

    public MainWindow(bool demoMode, string? dataDirOverride, string? screenshotDir)
    {
        _demoMode = demoMode;
        _dataDirOverride = dataDirOverride;
        _screenshotDir = screenshotDir;

        InitializeComponent();

        _hwnd = WindowNative.GetWindowHandle(this);
        var windowId = Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        appWindow.Resize(new SizeInt32(1280, 840));

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(TitleDragArea);
        TrySetMicaBackdrop();

        _pollTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(4) };
        _pollTimer.Tick += async (_, _) =>
        {
            if (!_operationRunning && _screenshotDir is null)
            {
                await RefreshDeviceAsync(silent: true);
            }
        };

        Closed += async (_, _) =>
        {
            _pollTimer.Stop();
            if (_bridge is not null)
            {
                await _bridge.DisposeAsync();
                _bridge = null;
            }
        };

        RootGrid.Loaded += async (_, _) => await InitializeAppAsync();
    }

    private void TrySetMicaBackdrop()
    {
        try
        {
            SystemBackdrop = new MicaBackdrop();
        }
        catch
        {
        }
    }

    private async Task InitializeAppAsync()
    {
        try
        {
            _bridge = BridgeClient.Start(_demoMode, _dataDirOverride);
            _bridge.ProgressReceived += ev => DispatcherQueue.TryEnqueue(() => OnProgress(ev));
            _bridge.OperationCompleted += ev => DispatcherQueue.TryEnqueue(() => OnOperationCompleted(ev));

            _init = await _bridge.CallAsync<InitResultDto>("app.init");
            _settings = _init.Settings;
            _profiles = _init.Profiles;
            _activeProfile = _init.ActiveProfile;
            _selectedProfileId = _init.SelectedProfileId;
            _backups = _init.Backups;

            VersionText.Text = $"v{_init.Version}";
            ApplyTheme(_settings.DarkTheme);
            UpdateStatusPill();
            PopulateProfileCombo();
            SyncProfileCapabilities();

            if (_init.ProfileWarnings.Count > 0)
            {
                ShowBanner(InfoBarSeverity.Warning, "プロファイル読み込み警告", string.Join("\n", _init.ProfileWarnings));
            }

            NavView.SelectedItem = NavView.MenuItems[0];
            await RefreshDeviceAsync(silent: false);
            await RefreshUefiListAsync();
            await RefreshLogsAsync();

            if (_screenshotDir is not null)
            {
                await RunScreenshotSuiteAsync(_screenshotDir);
                Close();
                return;
            }

            _pollTimer.Start();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "バックエンドの初期化に失敗しました", ex.Message);
        }
    }

    private void ApplyTheme(bool dark)
    {
        UiFactory.IsDarkTheme = dark;
        RootGrid.RequestedTheme = dark ? ElementTheme.Dark : ElementTheme.Light;
        try
        {
            var windowId = Win32Interop.GetWindowIdFromWindow(_hwnd);
            var tb = AppWindow.GetFromWindowId(windowId).TitleBar;
            tb.ButtonForegroundColor = dark ? Color.FromArgb(255, 244, 244, 246) : Color.FromArgb(255, 24, 24, 27);
            tb.ButtonInactiveForegroundColor = dark ? Color.FromArgb(255, 140, 140, 148) : Color.FromArgb(255, 120, 124, 132);
            tb.ButtonHoverForegroundColor = tb.ButtonForegroundColor;
            tb.ButtonHoverBackgroundColor = dark ? Color.FromArgb(28, 255, 255, 255) : Color.FromArgb(18, 0, 0, 0);
        }
        catch
        {
        }
        UpdateStatusPill();
    }

    private void UpdateStatusPill()
    {
        if (_init is null)
        {
            return;
        }
        var (kind, label) = _init.Demo
            ? (SemanticKind.Info, "DEMO")
            : _init.Elevated
                ? (SemanticKind.Success, "管理者")
                : (SemanticKind.Warning, "一般");
        var pal = DesignMetrics.Palette(kind, UiFactory.IsDarkTheme);
        StatusPillBorder.Background = new SolidColorBrush(UiFactory.ToWinColor(pal.Background));
        StatusPillBorder.BorderBrush = new SolidColorBrush(UiFactory.ToWinColor(pal.Border));
        StatusPillText.Foreground = new SolidColorBrush(UiFactory.ToWinColor(pal.Foreground));
        StatusPillText.Text = label;
    }

    private void PopulateProfileCombo()
    {
        _suppressProfileEvent = true;
        try
        {
            ProfileCombo.Items.Clear();
            var autoLabel = _activeProfile is not null
                ? $"自動: {_activeProfile.DisplayName}"
                : "自動";
            ProfileCombo.Items.Add(new ComboBoxItem { Content = autoLabel, Tag = "" });
            var selectedIdx = 0;

            for (var i = 0; i < _profiles.Count; i++)
            {
                var p = _profiles[i];
                var suffix = p.IsCustom ? " [Custom]" : "";
                ProfileCombo.Items.Add(new ComboBoxItem
                {
                    Content = $"{p.DisplayName}{suffix}",
                    Tag = p.Id
                });
                if (!string.IsNullOrEmpty(_selectedProfileId) &&
                    string.Equals(_selectedProfileId, p.Id, StringComparison.OrdinalIgnoreCase))
                {
                    selectedIdx = i + 1;
                }
            }
            ProfileCombo.SelectedIndex = selectedIdx;
        }
        finally
        {
            _suppressProfileEvent = false;
        }
    }

    private void SyncProfileCapabilities()
    {
        var showGpu = _activeProfile?.Gpu.EpinephrineSupported == true;
        GpuNavItem.Visibility = showGpu ? Visibility.Visible : Visibility.Collapsed;
        if (!showGpu && _activePage == "gpu")
        {
            _activePage = "dashboard";
            NavView.SelectedItem = NavView.MenuItems[0];
        }
    }

    private async void ProfileCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressProfileEvent || _bridge is null || ProfileCombo.SelectedItem is not ComboBoxItem item)
        {
            return;
        }
        var id = item.Tag as string ?? "";
        try
        {
            var res = await _bridge.CallAsync<ProfilesListDto>("profiles.select", new { profile_id = id });
            _profiles = res.Profiles;
            _selectedProfileId = res.SelectedProfileId;
            _activeProfile = res.ActiveProfile;
            _settings.ProfileId = _selectedProfileId;
            _gpuResult = null;
            PopulateProfileCombo();
            SyncProfileCapabilities();
            await RefreshUefiListAsync();
            RenderCurrentPage();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "プロファイル切替エラー", ex.Message);
        }
    }

    private async void RefreshHeaderBtn_Click(object sender, RoutedEventArgs e)
    {
        await RefreshDeviceAsync(silent: false);
        if (_activePage == "uefi") await RefreshUefiListAsync();
        if (_activePage == "partitions") await RefreshBackupsAsync();
        if (_activePage == "logs") await RefreshLogsAsync();
    }

    private void NavView_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItem is NavigationViewItem item && item.Tag is string tag)
        {
            _activePage = tag;
            RenderCurrentPage();
            ContentScroll.ChangeView(null, 0, null, true);
        }
    }

    private void RenderCurrentPage()
    {
        PageHost.Children.Clear();
        switch (_activePage)
        {
            case "dashboard":
                BuildDashboardView();
                break;
            case "doctor":
                BuildDoctorView();
                break;
            case "gpu":
                BuildGpuView();
                break;
            case "uefi":
                BuildUefiView();
                break;
            case "partitions":
                BuildPartitionsView();
                break;
            case "logs":
                BuildLogsView();
                break;
        }
    }

    private void ShowBanner(InfoBarSeverity severity, string title, string message)
    {
        GlobalInfoBar.Severity = severity;
        GlobalInfoBar.Title = title;
        GlobalInfoBar.Message = message;
        GlobalInfoBar.IsOpen = true;
    }

    private async Task RefreshDeviceAsync(bool silent)
    {
        if (_bridge is null) return;
        try
        {
            _deviceState = await _bridge.CallAsync<DeviceStateDto>("device.probe");
            _activeProfile = _deviceState.ActiveProfile;

            if (_deviceState.SelectedDevice is not null)
            {
                try
                {
                    _deviceInfo = await _bridge.CallAsync<DeviceInfoDto>("device.info");
                    _activeProfile = _deviceInfo.ActiveProfile;
                }
                catch
                {
                    _deviceInfo = null;
                }
            }
            else
            {
                _deviceInfo = null;
            }

            try
            {
                _volumes = await _bridge.CallAsync<VolumesDto>("device.volumes");
                if (!string.IsNullOrWhiteSpace(_volumes.SuggestedWin) && string.IsNullOrWhiteSpace(_settings.WinDrive))
                {
                    _settings.WinDrive = _volumes.SuggestedWin + ":";
                }
                if (!string.IsNullOrWhiteSpace(_volumes.SuggestedEsp) && string.IsNullOrWhiteSpace(_settings.EspDrive))
                {
                    _settings.EspDrive = _volumes.SuggestedEsp + ":";
                }
            }
            catch
            {
            }

            PopulateProfileCombo();
            SyncProfileCapabilities();
            if (_activePage is "dashboard" or "partitions")
            {
                RenderCurrentPage();
            }
        }
        catch (Exception ex)
        {
            if (!silent)
            {
                ShowBanner(InfoBarSeverity.Warning, "端末情報の取得に失敗しました", ex.Message);
            }
        }
    }

    private async Task RefreshUefiListAsync()
    {
        if (_bridge is null) return;
        try
        {
            _uefiList = await _bridge.CallAsync<UefiListDto>("uefi.list");
            if (_activePage == "uefi") RenderCurrentPage();
        }
        catch
        {
        }
    }

    private async Task RefreshBackupsAsync()
    {
        if (_bridge is null) return;
        try
        {
            var res = await _bridge.CallAsync<BackupsListDto>("backups.list");
            _backups = res.Backups;
            if (_activePage == "partitions") RenderCurrentPage();
        }
        catch
        {
        }
    }

    private async Task RefreshLogsAsync()
    {
        if (_bridge is null) return;
        try
        {
            var res = await _bridge.CallAsync<LogsListDto>("logs.list", new { filter = _logFilter });
            _logs = res.Entries;
            if (_activePage == "logs") RenderCurrentPage();
        }
        catch
        {
        }
    }

    // ---------------------------------------------------------------- Plan -> Confirm -> Execute

    private async Task CreateAndConfirmPlanAsync(object planParams)
    {
        if (_bridge is null) return;
        if (_operationRunning)
        {
            ShowBanner(InfoBarSeverity.Warning, "操作実行中", "現在の操作が完了するまでお待ちください。");
            return;
        }
        try
        {
            var env = await _bridge.CallAsync<PlanEnvelopeDto>("plan.create", planParams);
            await ShowPlanDialogAsync(env);
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "計画を作成できませんでした", ex.Message);
        }
    }

    private async Task ShowPlanDialogAsync(PlanEnvelopeDto env, bool autoCloseForScreenshot = false, string? capturePath = null)
    {
        var plan = env.Plan;
        // Constrain root strictly to DesignMetrics.DialogContentWidth (540 <= 620 - 2*24) so EVERY callout,
        // card, command block, and TextBox shares exact 0px-aligned left & right rails with zero clipping.
        var root = new StackPanel
        {
            Spacing = DesignMetrics.SectionGap,
            Width = DesignMetrics.DialogContentWidth,
            HorizontalAlignment = HorizontalAlignment.Stretch
        };

        var riskKind = plan.RiskLevel switch
        {
            0 => SemanticKind.Info,
            1 => SemanticKind.Warning,
            _ => SemanticKind.Danger
        };
        root.Children.Add(UiFactory.Callout(
            riskKind,
            $"リスク: {plan.RiskLabel}",
            $"有効期限: 約 {plan.ExpiresInSeconds / 60} 分"));

        var targetLines = new List<string>();
        if (!string.IsNullOrWhiteSpace(plan.Target.Serial)) targetLines.Add($"シリアル: {plan.Target.Serial}");
        if (!string.IsNullOrWhiteSpace(plan.Target.Mode)) targetLines.Add($"モード: {plan.Target.Mode}");
        if (!string.IsNullOrWhiteSpace(plan.Target.Windows)) targetLines.Add($"Windows 対象: {plan.Target.Windows}");
        if (!string.IsNullOrWhiteSpace(plan.Target.GptFingerprint)) targetLines.Add($"GPT 指紋: {plan.Target.GptFingerprint}");
        if (targetLines.Count > 0)
        {
            root.Children.Add(UiFactory.NestedCard(UiFactory.SecondaryText(string.Join("\n", targetLines), mono: true)));
        }

        if (plan.Warnings.Count > 0)
        {
            var title = plan.Warnings.Count == 1 ? "注意" : $"注意（{plan.Warnings.Count} 件）";
            var body = plan.Warnings.Count == 1
                ? plan.Warnings[0]
                : string.Join("\n", plan.Warnings.Select(w => $"• {w}"));
            root.Children.Add(UiFactory.Callout(SemanticKind.Warning, title, body));
        }

        // Steps list: concise overview by default; commands are disclosed on click (per step or all at once).
        var totalCommands = plan.Steps.Sum(s => s.Commands.Count);
        var stepDisclosures = new List<(Border Divider, FrameworkElement Body, FontIcon Chevron, TextBlock Label, int Count)>();

        if (plan.Steps.Count > 0)
        {
            var stepsHeader = new Grid { ColumnSpacing = DesignMetrics.InnerGap };
            stepsHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            stepsHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            stepsHeader.Children.Add(new TextBlock
            {
                Text = "手順",
                FontSize = 12,
                FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
                Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush"),
                VerticalAlignment = VerticalAlignment.Center
            });

            if (totalCommands > 0)
            {
                var allExpanded = false;
                var toggleAllBtn = new Button
                {
                    Content = $"すべて開く ({totalCommands})",
                    FontSize = 11,
                    Padding = new Thickness(8, 2, 8, 2),
                    MinHeight = 24,
                    CornerRadius = new CornerRadius(DesignMetrics.ControlRadius),
                    Background = new SolidColorBrush(Colors.Transparent),
                    BorderThickness = new Thickness(0),
                    Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush")
                };
                toggleAllBtn.Click += (_, _) =>
                {
                    allExpanded = !allExpanded;
                    toggleAllBtn.Content = allExpanded ? "すべて閉じる" : $"すべて開く ({totalCommands})";
                    foreach (var d in stepDisclosures)
                    {
                        var vis = allExpanded ? Visibility.Visible : Visibility.Collapsed;
                        d.Divider.Visibility = vis;
                        d.Body.Visibility = vis;
                        d.Chevron.Glyph = allExpanded ? "\uE70E" : "\uE70D";
                        d.Label.Text = allExpanded ? "閉じる" : $"{d.Count} 行";
                    }
                };
                Grid.SetColumn(toggleAllBtn, 1);
                stepsHeader.Children.Add(toggleAllBtn);
            }
            root.Children.Add(stepsHeader);
        }

        var stepsPanel = new StackPanel { Spacing = DesignMetrics.InnerGap, HorizontalAlignment = HorizontalAlignment.Stretch };
        for (var i = 0; i < plan.Steps.Count; i++)
        {
            var step = plan.Steps[i];
            var box = new StackPanel { Spacing = DesignMetrics.InnerGap };

            var headerGrid = new Grid { ColumnSpacing = DesignMetrics.InnerGap };
            headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var titleBlock = new TextBlock
            {
                Text = $"{i + 1}. {step.Title}",
                FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
                FontSize = 13,
                LineHeight = DesignMetrics.LineHeight(13),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(titleBlock, 0);
            headerGrid.Children.Add(titleBlock);

            if (step.Commands.Count > 0)
            {
                var cmdCount = step.Commands.Count;
                var label = new TextBlock
                {
                    Text = $"{cmdCount} 行",
                    FontSize = 11,
                    Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush"),
                    VerticalAlignment = VerticalAlignment.Center
                };
                var chevron = new FontIcon
                {
                    Glyph = "\uE70D",
                    FontSize = 10,
                    Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush"),
                    VerticalAlignment = VerticalAlignment.Center
                };
                var hintRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4, VerticalAlignment = VerticalAlignment.Center };
                hintRow.Children.Add(label);
                hintRow.Children.Add(chevron);
                Grid.SetColumn(hintRow, 1);
                headerGrid.Children.Add(hintRow);

                var headerBtn = new Button
                {
                    Content = headerGrid,
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    HorizontalContentAlignment = HorizontalAlignment.Stretch,
                    Background = new SolidColorBrush(Colors.Transparent),
                    BorderThickness = new Thickness(0),
                    Padding = new Thickness(0),
                    MinHeight = 24
                };

                var divider = new Border
                {
                    Height = 1,
                    Background = UiFactory.ResourceBrush("DividerStrokeColorDefaultBrush"),
                    Visibility = Visibility.Collapsed
                };
                var cmdBody = UiFactory.SecondaryText(string.Join("\n", step.Commands), mono: true);
                cmdBody.Visibility = Visibility.Collapsed;

                headerBtn.Click += (_, _) =>
                {
                    var open = cmdBody.Visibility == Visibility.Collapsed;
                    var vis = open ? Visibility.Visible : Visibility.Collapsed;
                    divider.Visibility = vis;
                    cmdBody.Visibility = vis;
                    chevron.Glyph = open ? "\uE70E" : "\uE70D";
                    label.Text = open ? "閉じる" : $"{cmdCount} 行";
                };

                box.Children.Add(headerBtn);
                box.Children.Add(divider);
                box.Children.Add(cmdBody);
                stepDisclosures.Add((divider, cmdBody, chevron, label, cmdCount));
            }
            else
            {
                box.Children.Add(headerGrid);
            }

            stepsPanel.Children.Add(UiFactory.NestedCard(box, new Thickness(DesignMetrics.NestedPadding, DesignMetrics.InnerGap + 2, DesignMetrics.NestedPadding, DesignMetrics.InnerGap + 2)));
        }
        root.Children.Add(new ScrollViewer
        {
            MaxHeight = 240,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Content = stepsPanel
        });

        TextBox? confirmBox = null;
        if (plan.RequiresTypedConfirmation && !string.IsNullOrWhiteSpace(plan.ConfirmText))
        {
            confirmBox = new TextBox
            {
                Header = $"実行を承認するには「{plan.ConfirmText}」と入力してください",
                PlaceholderText = plan.ConfirmText,
                CornerRadius = new CornerRadius(DesignMetrics.ControlRadius),
                HorizontalAlignment = HorizontalAlignment.Stretch
            };
            root.Children.Add(confirmBox);
        }

        var dialog = new ContentDialog
        {
            XamlRoot = RootGrid.XamlRoot,
            Title = plan.Title,
            Content = root,
            PrimaryButtonText = "実行する",
            CloseButtonText = "キャンセル",
            DefaultButton = ContentDialogButton.Close,
            IsPrimaryButtonEnabled = !plan.RequiresTypedConfirmation,
            CornerRadius = new CornerRadius(DesignMetrics.DialogRadius),
            RequestedTheme = RootGrid.RequestedTheme
        };

        if (confirmBox is not null)
        {
            confirmBox.TextChanged += (_, _) =>
            {
                dialog.IsPrimaryButtonEnabled = string.Equals(
                    confirmBox.Text.Trim(), plan.ConfirmText, StringComparison.Ordinal);
            };
        }

        if (autoCloseForScreenshot && capturePath is not null)
        {
            dialog.Opened += async (_, _) =>
            {
                await Task.Delay(350);
                await ScreenCapture.CaptureWindowPngAsync(_hwnd, capturePath);
                dialog.Hide();
            };
            await dialog.ShowAsync();
            if (_bridge is not null)
            {
                await _bridge.CallAsync<object>("plan.cancel", new { plan_id = env.PlanId });
            }
            return;
        }

        var answer = await dialog.ShowAsync();
        if (answer != ContentDialogResult.Primary || _bridge is null)
        {
            if (_bridge is not null)
            {
                try { await _bridge.CallAsync<object>("plan.cancel", new { plan_id = env.PlanId }); } catch { }
            }
            return;
        }

        try
        {
            var typed = confirmBox?.Text ?? "";
            var started = await _bridge.CallAsync<ExecuteStartedDto>("plan.execute", new
            {
                plan_id = env.PlanId,
                typed_confirmation = typed
            });
            _operationRunning = true;
            OperationTitleText.Text = started.Title;
            OperationDetailText.Text = "開始しています...";
            OperationProgressBar.IsIndeterminate = true;
            OperationBanner.Visibility = Visibility.Visible;
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "実行を開始できませんでした", ex.Message);
        }
    }

    private void OnProgress(ProgressEventDto ev)
    {
        OperationDetailText.Text = ev.Message;
        if (ev.Done.HasValue && ev.Total.HasValue && ev.Total.Value > 0)
        {
            OperationProgressBar.IsIndeterminate = false;
            OperationProgressBar.Maximum = 100;
            OperationProgressBar.Value = Math.Clamp(ev.Done.Value * 100.0 / ev.Total.Value, 0, 100);
        }
        else
        {
            OperationProgressBar.IsIndeterminate = true;
        }
    }

    private async void OnOperationCompleted(CompletedEventDto ev)
    {
        _operationRunning = false;
        OperationBanner.Visibility = Visibility.Collapsed;
        if (ev.Ok)
        {
            var msg = ev.Outcome is not null ? string.Join("\n", ev.Outcome.Lines) : "完了しました。";
            ShowBanner(InfoBarSeverity.Success, $"完了: {ev.Title}", msg);
        }
        else
        {
            ShowBanner(InfoBarSeverity.Error, $"失敗: {ev.Title}", ev.Error ?? "不明なエラー");
        }
        await RefreshDeviceAsync(silent: true);
        await RefreshBackupsAsync();
        await RefreshLogsAsync();
        RenderCurrentPage();
    }

    private async void CancelOperationBtn_Click(object sender, RoutedEventArgs e)
    {
        if (_bridge is null) return;
        try
        {
            await _bridge.CallAsync<object>("operation.cancel");
            OperationDetailText.Text = "中止を要求しています...";
        }
        catch
        {
        }
    }

    // ---------------------------------------------------------------- Native File/Folder Pickers & Elevation

    private async Task<string?> PickOpenFileAsync(params string[] extensions)
    {
        var picker = new FileOpenPicker { SuggestedStartLocation = PickerLocationId.DocumentsLibrary };
        InitializeWithWindow.Initialize(picker, _hwnd);
        if (extensions.Length == 0)
        {
            picker.FileTypeFilter.Add("*");
        }
        else
        {
            foreach (var ext in extensions) picker.FileTypeFilter.Add(ext);
        }
        var file = await picker.PickSingleFileAsync();
        return file?.Path;
    }

    private async Task<string?> PickSaveFileAsync(string defaultName, string extLabel, string ext)
    {
        var picker = new FileSavePicker { SuggestedFileName = defaultName };
        InitializeWithWindow.Initialize(picker, _hwnd);
        picker.FileTypeChoices.Add(extLabel, new List<string> { ext });
        var file = await picker.PickSaveFileAsync();
        return file?.Path;
    }

    private async Task<string?> PickFolderAsync()
    {
        var picker = new FolderPicker();
        InitializeWithWindow.Initialize(picker, _hwnd);
        picker.FileTypeFilter.Add("*");
        var folder = await picker.PickSingleFolderAsync();
        return folder?.Path;
    }

    private void RestartAsAdmin()
    {
        if (_init?.Demo == true)
        {
            ShowBanner(InfoBarSeverity.Informational, "デモモード", "デモモードでは既に管理者権限ありとして動作します。");
            return;
        }
        try
        {
            var exe = Environment.ProcessPath;
            if (string.IsNullOrWhiteSpace(exe)) return;
            Process.Start(new ProcessStartInfo
            {
                FileName = exe,
                UseShellExecute = true,
                Verb = "runas"
            });
            Close();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Warning, "管理者として再起動できませんでした", ex.Message);
        }
    }

    private object CurrentTargetParams() => new
    {
        mode = _targetMode,
        win_drive = _settings.WinDrive,
        esp_drive = _settings.EspDrive,
        computer = _settings.WinrmComputer,
        credential_xml = _settings.WinrmCredentialXml
    };

    private async Task ShowGenerateProfileDialogAsync(bool autoCloseForScreenshot = false, string? capturePath = null)
    {
        if (_bridge is null) return;

        var suggestedProduct = (_deviceInfo?.Product ?? _deviceState?.SelectedDevice?.Product ?? "custom-woa").ToLowerInvariant();
        var suggestedId = _deviceInfo?.DiskGib is { } g
            ? $"{suggestedProduct}-{(g >= 190 ? "256" : "128")}-custom"
            : $"{suggestedProduct}-custom";

        var root = new StackPanel
        {
            Spacing = DesignMetrics.SectionGap,
            Width = DesignMetrics.DialogContentWidth,
            HorizontalAlignment = HorizontalAlignment.Stretch
        };

        root.Children.Add(UiFactory.Callout(
            SemanticKind.Info,
            "現在の端末状態を正常基準としてプロファイルを生成",
            "ACPI マーカー・無効化デバイス・サービス・WLAN・RAM/ディスク容量・Epinephrine 有無・重要パーティションを自動収集して JSON 保存します。"));

        var idBox = new TextBox
        {
            Header = "プロファイル ID（英数字・ハイフン）",
            Text = suggestedId,
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius)
        };
        var nameBox = new TextBox
        {
            Header = "表示名",
            Text = _deviceInfo?.Product is { } prod ? $"{prod} (Custom)" : "Custom WoA Device",
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius)
        };
        var socBox = new TextBox
        {
            Header = "SoC",
            Text = _activeProfile?.Soc ?? "Qualcomm Snapdragon",
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius)
        };
        var repoBox = new TextBox
        {
            Header = "UEFI GitHub リポジトリ（任意・owner/repo）",
            PlaceholderText = "空欄でローカル UEFI のみ",
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius)
        };

        var sourceCombo = new ComboBox
        {
            Header = "収集元",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius)
        };
        if (_doctorResult is not null)
        {
            sourceCombo.Items.Add(new ComboBoxItem { Content = $"直近の診断スナップショット ({_doctorResult.Target})", Tag = "cached" });
        }
        sourceCombo.Items.Add(new ComboBoxItem { Content = $"オフライン (WIN {_settings.WinDrive} / ESP {_settings.EspDrive})", Tag = "offline" });
        sourceCombo.Items.Add(new ComboBoxItem { Content = $"WinRM ({(string.IsNullOrWhiteSpace(_settings.WinrmComputer) ? "未設定" : _settings.WinrmComputer)})", Tag = "winrm" });
        sourceCombo.Items.Add(new ComboBoxItem { Content = "この端末 (ローカル)", Tag = "local" });
        sourceCombo.SelectedIndex = 0;

        root.Children.Add(idBox);
        root.Children.Add(nameBox);
        root.Children.Add(socBox);
        root.Children.Add(sourceCombo);
        root.Children.Add(repoBox);

        var scroll = new ScrollViewer
        {
            MaxHeight = 460,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = root
        };

        var dialog = new ContentDialog
        {
            XamlRoot = RootGrid.XamlRoot,
            Title = "現在の端末からプロファイルを作成",
            Content = scroll,
            PrimaryButtonText = "作成して適用",
            CloseButtonText = "キャンセル",
            DefaultButton = ContentDialogButton.Primary,
            CornerRadius = new CornerRadius(DesignMetrics.DialogRadius),
            RequestedTheme = RootGrid.RequestedTheme
        };

        if (autoCloseForScreenshot && capturePath is not null)
        {
            dialog.Opened += async (_, _) =>
            {
                await Task.Delay(300);
                await ScreenCapture.CaptureWindowPngAsync(_hwnd, capturePath);
                dialog.Hide();
            };
        }

        if (await dialog.ShowAsync() != ContentDialogResult.Primary)
        {
            return;
        }

        try
        {
            var srcTag = (sourceCombo.SelectedItem as ComboBoxItem)?.Tag as string ?? "offline";
            var res = await _bridge.CallAsync<GeneratedProfileResultDto>("profiles.generate", new
            {
                id = idBox.Text.Trim(),
                display_name = nameBox.Text.Trim(),
                soc = socBox.Text.Trim(),
                uefi_repository = repoBox.Text.Trim(),
                use_cached = srcTag == "cached",
                mode = srcTag == "cached" ? _targetMode : srcTag,
                win_drive = _settings.WinDrive,
                esp_drive = _settings.EspDrive,
                computer = _settings.WinrmComputer,
                credential_xml = _settings.WinrmCredentialXml
            });
            _profiles = res.Profiles;
            _selectedProfileId = res.SelectedProfileId;
            _activeProfile = res.ActiveProfile;
            _settings.ProfileId = _selectedProfileId;
            _gpuResult = null;
            PopulateProfileCombo();
            SyncProfileCapabilities();
            await RefreshUefiListAsync();
            ShowBanner(InfoBarSeverity.Success, $"プロファイルを作成しました: {res.GeneratedProfile.DisplayName}", res.SavedPath);
            RenderCurrentPage();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "プロファイルを作成できませんでした", ex.Message);
        }
    }

    // ---------------------------------------------------------------- Automated Screenshot Suite (--screenshot)

    private async Task RunScreenshotSuiteAsync(string outDir)
    {
        Directory.CreateDirectory(outDir);

        // Preload Doctor, GPU, UEFI builds, Logs in demo mode so every view shows rich real data
        if (_bridge is not null)
        {
            try
            {
                _doctorResult = await _bridge.CallAsync<DoctorResultDto>("doctor.run", CurrentTargetParams());
                _selectedRepairs.Clear();
                foreach (var id in _doctorResult.Recommended) _selectedRepairs.Add(id);
            }
            catch { }
            try { _gpuResult = await _bridge.CallAsync<GpuResultDto>("gpu.status", CurrentTargetParams()); _appsText = _gpuResult.AppsText; } catch { }
            try { _uefiBuilds = await _bridge.CallAsync<UefiBuildsDto>("uefi.builds", new { }); } catch { }
            try { await RefreshLogsAsync(); } catch { }
        }

        string[] pages = ["dashboard", "doctor", "gpu", "uefi", "partitions", "logs"];
        for (var i = 0; i < pages.Length; i++)
        {
            var tag = pages[i];
            NavView.SelectedItem = tag == "logs" ? NavView.FooterMenuItems[0] : NavView.MenuItems[i];
            _activePage = tag;
            RenderCurrentPage();
            await Task.Delay(350);
            await ScreenCapture.CaptureWindowPngAsync(_hwnd, Path.Combine(outDir, $"{tag}.png"));
        }

        // Also capture the Mass Storage Plan dialog (long Japanese warnings + script) AND Repair Plan dialog
        if (_bridge is not null)
        {
            NavView.SelectedItem = NavView.MenuItems[0];
            _activePage = "dashboard";
            RenderCurrentPage();
            await Task.Delay(250);
            try
            {
                var msEnv = await _bridge.CallAsync<PlanEnvelopeDto>("plan.create", new { kind = "mass_storage" });
                await ShowPlanDialogAsync(msEnv, autoCloseForScreenshot: true, capturePath: Path.Combine(outDir, "plan_mass_storage.png"));
            }
            catch { }

            if (_selectedRepairs.Count > 0)
            {
                NavView.SelectedItem = NavView.MenuItems[1];
                _activePage = "doctor";
                RenderCurrentPage();
                await Task.Delay(250);
                var env = await _bridge.CallAsync<PlanEnvelopeDto>("plan.create", new
                {
                    kind = "repair",
                    checks = _selectedRepairs.Where(id => id != "wifi_pilc").Take(3).ToArray()
                });
                await ShowPlanDialogAsync(env, autoCloseForScreenshot: true, capturePath: Path.Combine(outDir, "plan_confirm.png"));
            }

            // Capture Generate Profile from Current Device dialog
            NavView.SelectedItem = NavView.FooterMenuItems[0];
            _activePage = "logs";
            RenderCurrentPage();
            await Task.Delay(250);
            await ShowGenerateProfileDialogAsync(autoCloseForScreenshot: true, capturePath: Path.Combine(outDir, "dialog_generate_profile.png"));

            // Capture generic-qcom-woa profile (GPU tab hidden + safety callout)
            var gen = await _bridge.CallAsync<ProfilesListDto>("profiles.select", new { profile_id = "generic-qcom-woa" });
            _activeProfile = gen.ActiveProfile;
            _selectedProfileId = gen.SelectedProfileId;
            PopulateProfileCombo();
            SyncProfileCapabilities();
            NavView.SelectedItem = NavView.MenuItems[0];
            _activePage = "dashboard";
            RenderCurrentPage();
            await Task.Delay(300);
            await ScreenCapture.CaptureWindowPngAsync(_hwnd, Path.Combine(outDir, "dashboard_generic.png"));

            // Restore auto profile and capture Light theme verification
            var auto = await _bridge.CallAsync<ProfilesListDto>("profiles.select", new { profile_id = "" });
            _activeProfile = auto.ActiveProfile;
            _selectedProfileId = auto.SelectedProfileId;
            PopulateProfileCombo();
            SyncProfileCapabilities();
            ApplyTheme(false);
            NavView.SelectedItem = NavView.MenuItems[0];
            _activePage = "dashboard";
            RenderCurrentPage();
            await Task.Delay(300);
            await ScreenCapture.CaptureWindowPngAsync(_hwnd, Path.Combine(outDir, "dashboard_light.png"));
            ApplyTheme(true);
        }
    }
}
