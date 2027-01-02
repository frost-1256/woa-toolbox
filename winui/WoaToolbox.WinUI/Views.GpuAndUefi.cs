using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI;
using WoaToolbox.Core;

namespace WoaToolbox.WinUI;

public sealed partial class MainWindow
{
    // ========================================================================= 3. GPU Driver

    private void BuildGpuView()
    {
        var hwId = _activeProfile?.Gpu.HardwareId ?? "ACPI\\AKAT*";
        PageHost.Children.Add(UiFactory.PageHeader(
            "GPU ドライバー",
            $"Akatsuki Epinephrine · {hwId}",
            UiFactory.AccentButton("読み込み", async (_, _) => await RefreshGpuAsync())));

        PageHost.Children.Add(BuildTargetSelectorCard());

        if (_gpuResult is null)
        {
            PageHost.Children.Add(UiFactory.Card(UiFactory.SecondaryText("「読み込み」で状態を表示")));
            return;
        }

        var st = _gpuResult.State;

        // Summary Row: Driver + Mode Controls (16px gutter = 4U)
        var topGrid = new Grid { ColumnSpacing = DesignMetrics.CardGap };
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.1, GridUnitType.Star) });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.0, GridUnitType.Star) });

        var drvStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        var drvHead = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        drvHead.Children.Add(new TextBlock { Text = "ドライバー", FontSize = 15, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        drvHead.Children.Add(UiFactory.StatusBadge(st.Driver.Status));
        drvStack.Children.Add(drvHead);
        drvStack.Children.Add(new TextBlock { Text = st.Driver.Detail, TextWrapping = TextWrapping.Wrap });
        var modeText = st.ConfiguredMode?.ToString() switch
        {
            "display_only" => "0: 表示専用",
            "full" => "1: フル WDDM",
            "full_once" => "2: フル WDDM (1回)",
            "full_persistent" => "3: フル WDDM (常用)",
            { } other => other,
            null => "未設定"
        };
        drvStack.Children.Add(UiFactory.KeyValueRow("モード", modeText));
        drvStack.Children.Add(UiFactory.KeyValueRow("BootStrikes", st.Strikes.ToString(), monoValue: true));
        if (!string.IsNullOrWhiteSpace(_gpuResult.ResolvedInstance))
        {
            drvStack.Children.Add(UiFactory.KeyValueRow("インスタンス", _gpuResult.ResolvedInstance, monoValue: true));
        }

        if (st.Packages.Count > 0)
        {
            var pkgCombo = new ComboBox { Header = "DriverStore パッケージ", HorizontalAlignment = HorizontalAlignment.Stretch };
            foreach (var p in st.Packages)
            {
                pkgCombo.Items.Add(new ComboBoxItem { Content = $"v{p.Version} — {Path.GetFileName(Path.GetDirectoryName(p.Inf))}", Tag = p.Inf });
            }
            pkgCombo.SelectedIndex = 0;
            drvStack.Children.Add(pkgCombo);
            drvStack.Children.Add(UiFactory.StandardButton("強制割り当て", async (_, _) =>
            {
                if (pkgCombo.SelectedItem is ComboBoxItem ci && ci.Tag is string inf)
                {
                    await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "force_bind", inf });
                }
            }));
        }

        var drvCard = UiFactory.Card(drvStack);
        Grid.SetColumn(drvCard, 0);
        topGrid.Children.Add(drvCard);

        // Mode & umd.cfg controls
        var ctrlStack = new StackPanel { Spacing = DesignMetrics.SectionGap };
        ctrlStack.Children.Add(new TextBlock { Text = "モード・umd.cfg", FontSize = 15, FontWeight = FontWeights.SemiBold });

        var modeBtns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        modeBtns.Children.Add(UiFactory.AccentButton("フル WDDM (3)", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "full_wddm" })));
        modeBtns.Children.Add(UiFactory.StandardButton("表示専用 (0)", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "display_only" })));
        modeBtns.Children.Add(UiFactory.StandardButton("WARP フォールバック", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "warp_fallback" })));
        ctrlStack.Children.Add(modeBtns);

        if (st.CfgProblems.Count > 0)
        {
            ctrlStack.Children.Add(UiFactory.Callout(
                SemanticKind.Warning,
                "umd.cfg 警告",
                string.Join("\n", st.CfgProblems)));
        }

        var appsBox = new TextBox
        {
            Header = "VkApps",
            Text = _appsText,
            PlaceholderText = "* / dwm.exe, chrome.exe"
        };
        appsBox.TextChanged += (_, _) => _appsText = appsBox.Text;
        ctrlStack.Children.Add(appsBox);

        var cfgBtns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        cfgBtns.Children.Add(UiFactory.StandardButton("VkApps を保存", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "apps", apps = _appsText })));
        cfgBtns.Children.Add(UiFactory.StandardButton("DLL 権限を付与", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "gpu_change", change = "grant_dll_access" })));
        ctrlStack.Children.Add(cfgBtns);

        var ctrlCard = UiFactory.Card(ctrlStack);
        Grid.SetColumn(ctrlCard, 1);
        topGrid.Children.Add(ctrlCard);
        PageHost.Children.Add(topGrid);

        // Firmware & DLL ACL Checklist (16px gutter = 4U)
        var checkGrid = new Grid { ColumnSpacing = DesignMetrics.CardGap };
        checkGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        checkGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var fwCard = BuildStatusListCard("ファームウェア", st.Firmware, "対象なし");
        var aclCard = BuildStatusListCard("UMD DLL 権限", st.DllAccess, "未検出");
        Grid.SetColumn(fwCard, 0);
        Grid.SetColumn(aclCard, 1);
        checkGrid.Children.Add(fwCard);
        checkGrid.Children.Add(aclCard);
        PageHost.Children.Add(checkGrid);

        // Live Diagnostics & Registry settings
        if (st.Diagnostics.Count > 0)
        {
            PageHost.Children.Add(BuildStatusListCard("EpiDiag", st.Diagnostics, ""));
        }

        // Logs Viewer
        var logStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        var logHead = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        logHead.Children.Add(new TextBlock { Text = "UMD ログ", FontSize = 15, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        logHead.Children.Add(UiFactory.StandardButton("umd_vk.log", (_, _) => { _showVkLog = true; RenderCurrentPage(); }, !_showVkLog));
        logHead.Children.Add(UiFactory.StandardButton("umd.log", (_, _) => { _showVkLog = false; RenderCurrentPage(); }, _showVkLog));
        logStack.Children.Add(logHead);

        var lines = _showVkLog ? _gpuResult.UmdVkLogTail : _gpuResult.UmdLogTail;
        logStack.Children.Add(new ScrollViewer
        {
            MaxHeight = 220,
            Content = UiFactory.SecondaryText(lines.Count > 0 ? string.Join("\n", lines) : "（ログがありません）", mono: true)
        });
        PageHost.Children.Add(UiFactory.Card(logStack));
    }

    private static Border BuildStatusListCard(string title, List<StatusItemDto> items, string emptyText)
    {
        var stack = new StackPanel { Spacing = 8 };
        stack.Children.Add(new TextBlock { Text = title, FontSize = 15, FontWeight = FontWeights.SemiBold });
        if (items.Count == 0)
        {
            stack.Children.Add(UiFactory.SecondaryText(emptyText));
        }
        else
        {
            foreach (var it in items)
            {
                var row = new Grid { ColumnSpacing = 10 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(60) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                var b = UiFactory.StatusBadge(it.Status);
                Grid.SetColumn(b, 0);
                row.Children.Add(b);
                var t = new StackPanel { Spacing = 1 };
                t.Children.Add(new TextBlock { Text = it.Title, FontWeight = FontWeights.SemiBold, FontSize = 13 });
                t.Children.Add(UiFactory.SecondaryText(it.Detail));
                Grid.SetColumn(t, 1);
                row.Children.Add(t);
                stack.Children.Add(row);
            }
        }
        return UiFactory.Card(stack);
    }

    private async Task RefreshGpuAsync()
    {
        if (_bridge is null) return;
        try
        {
            _gpuResult = await _bridge.CallAsync<GpuResultDto>("gpu.status", CurrentTargetParams());
            _appsText = _gpuResult.AppsText;
            RenderCurrentPage();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "GPU 状態の取得に失敗しました", ex.Message);
        }
    }

    // ========================================================================= 4. UEFI

    private void BuildUefiView()
    {
        var importBtn = UiFactory.AccentButton("インポート", async (_, _) =>
        {
            var path = await PickOpenFileAsync(".img");
            if (string.IsNullOrWhiteSpace(path) || _bridge is null) return;
            try
            {
                await _bridge.CallAsync<object>("uefi.import", new { path });
                await RefreshUefiListAsync();
                ShowBanner(InfoBarSeverity.Success, "追加しました", Path.GetFileName(path));
            }
            catch (Exception ex)
            {
                ShowBanner(InfoBarSeverity.Error, "インポートに失敗しました", ex.Message);
            }
        });
        PageHost.Children.Add(UiFactory.PageHeader("UEFI", "RAM 一時起動 (fastboot boot)", importBtn));

        // Local Library Card
        var libStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        libStack.Children.Add(new TextBlock { Text = "ローカルライブラリ", FontSize = 15, FontWeight = FontWeights.SemiBold });

        var images = _uefiList?.Images ?? [];
        var isFastboot = _deviceState?.SelectedDevice?.Mode == "fastboot";
        if (images.Count == 0)
        {
            libStack.Children.Add(UiFactory.SecondaryText("イメージがありません"));
        }
        else
        {
            foreach (var img in images)
            {
                var row = new Grid { ColumnSpacing = 12 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var info = new StackPanel { Spacing = 3 };
                var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                titleRow.Children.Add(new TextBlock { Text = img.File, FontWeight = FontWeights.SemiBold, FontSize = 14 });
                foreach (var tag in img.Tags)
                {
                    titleRow.Children.Add(UiFactory.Pill(tag, SemanticKind.Success));
                }
                info.Children.Add(titleRow);
                info.Children.Add(UiFactory.SecondaryText(
                    $"SHA-256: {img.Sha256[..Math.Min(16, img.Sha256.Length)]}…  |  {img.Size / 1024} KiB  |  v{img.HeaderVersion}  |  {img.AddedAt}",
                    mono: true));
                if (!string.IsNullOrWhiteSpace(img.Note))
                {
                    info.Children.Add(UiFactory.SecondaryText($"メモ: {img.Note}"));
                }

                var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
                var sha = img.Sha256;
                var canBoot = isFastboot && (_activeProfile?.Uefi.FastbootBootSupported ?? true);
                var bootBtn = UiFactory.AccentButton("RAM から起動", async (_, _) =>
                    await CreateAndConfirmPlanAsync(new { kind = "boot_uefi", sha256 = sha }), canBoot);
                if (_activeProfile?.Uefi.FastbootBootSupported == false)
                {
                    ToolTipService.SetToolTip(bootBtn, "このプロファイルでは fastboot boot (RAM 起動) は非対応です");
                }
                actions.Children.Add(bootBtn);
                actions.Children.Add(UiFactory.StandardButton("メモ編集", (_, _) =>
                {
                    _selectedUefiSha = _selectedUefiSha == sha ? null : sha;
                    RenderCurrentPage();
                }));

                Grid.SetColumn(info, 0);
                Grid.SetColumn(actions, 1);
                row.Children.Add(info);
                row.Children.Add(actions);

                var cardBody = new StackPanel { Spacing = 8 };
                cardBody.Children.Add(row);

                if (_selectedUefiSha == sha)
                {
                    var noteBox = new TextBox { Header = "メモ", Text = img.Note };
                    var tagsBox = new TextBox { Header = "タグ（カンマ区切り）", Text = string.Join(", ", img.Tags) };
                    var saveBtn = UiFactory.AccentButton("保存", async (_, _) =>
                    {
                        if (_bridge is null) return;
                        var tags = tagsBox.Text.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
                        await _bridge.CallAsync<object>("uefi.annotate", new { sha256 = sha, note = noteBox.Text, tags });
                        _selectedUefiSha = null;
                        await RefreshUefiListAsync();
                    });
                    cardBody.Children.Add(noteBox);
                    cardBody.Children.Add(tagsBox);
                    cardBody.Children.Add(saveBtn);
                }

                libStack.Children.Add(UiFactory.NestedCard(cardBody));
            }
        }
        PageHost.Children.Add(UiFactory.Card(libStack));

        // GitHub Actions Card
        var ghStack = new StackPanel { Spacing = DesignMetrics.SectionGap };
        var uefiProf = _uefiList?.ProfileUefi ?? _activeProfile?.Uefi;
        ghStack.Children.Add(new TextBlock { Text = "GitHub Actions", FontSize = 15, FontWeight = FontWeights.SemiBold });

        if (uefiProf is null || string.IsNullOrWhiteSpace(uefiProf.Repository))
        {
            ghStack.Children.Add(UiFactory.SecondaryText("このプロファイルには GitHub リポジトリが未設定です"));
        }
        else
        {
            ghStack.Children.Add(UiFactory.KeyValueRow("ソース", $"{uefiProf.Repository} ({uefiProf.Workflow} / {uefiProf.Artifact})", monoValue: true));
            var tokenRow = new Grid { ColumnSpacing = DesignMetrics.InnerGap };
            tokenRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            tokenRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var tokenBox = new PasswordBox
            {
                Header = _init?.HasEnvGithubToken == true ? "GitHub トークン (環境変数あり)" : "GitHub トークン",
                Password = _githubToken,
                PlaceholderText = "ghp_..."
            };
            tokenBox.PasswordChanged += (_, _) => _githubToken = tokenBox.Password;
            Grid.SetColumn(tokenBox, 0);
            tokenRow.Children.Add(tokenBox);

            var fetchBtn = UiFactory.AccentButton("一覧を取得", async (_, _) =>
            {
                if (_bridge is null) return;
                try
                {
                    _uefiBuilds = await _bridge.CallAsync<UefiBuildsDto>("uefi.builds", new { token = _githubToken });
                    RenderCurrentPage();
                }
                catch (Exception ex)
                {
                    ShowBanner(InfoBarSeverity.Error, "ビルド一覧の取得に失敗しました", ex.Message);
                }
            });
            fetchBtn.VerticalAlignment = VerticalAlignment.Bottom;
            Grid.SetColumn(fetchBtn, 1);
            tokenRow.Children.Add(fetchBtn);
            ghStack.Children.Add(tokenRow);

            if (_uefiBuilds is not null)
            {
                if (!string.IsNullOrWhiteSpace(_uefiBuilds.Warning))
                {
                    ghStack.Children.Add(UiFactory.Callout(
                        SemanticKind.Warning,
                        "ビルド選択の注意",
                        _uefiBuilds.Warning));
                }

                foreach (var b in _uefiBuilds.Builds.Take(10))
                {
                    var row = new Grid { ColumnSpacing = DesignMetrics.SectionGap };
                    row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                    row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                    var left = new StackPanel { Spacing = DesignMetrics.TightGap };
                    var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
                    titleRow.Children.Add(new TextBlock { Text = $"#{b.RunNumber}  {b.Branch}", FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
                    if (_uefiBuilds.RecommendedRun == b.RunNumber)
                    {
                        titleRow.Children.Add(UiFactory.Pill("推奨", SemanticKind.Success));
                    }
                    if (b.RecommendedFix == true)
                    {
                        titleRow.Children.Add(UiFactory.Pill("v38+ 推奨", SemanticKind.Success));
                    }
                    if (b.IrmFix == true)
                    {
                        titleRow.Children.Add(UiFactory.Pill("修正入り", SemanticKind.Info));
                    }
                    if (!string.IsNullOrWhiteSpace(b.ArtifactName))
                    {
                        titleRow.Children.Add(UiFactory.Pill(b.ArtifactName, SemanticKind.Neutral));
                    }
                    left.Children.Add(titleRow);
                    left.Children.Add(UiFactory.SecondaryText($"{b.ImageName}  |  {b.Commit[..Math.Min(8, b.Commit.Length)]}  |  {b.CreatedAt}", mono: true));

                    var runNo = b.RunNumber;
                    var dlBtn = UiFactory.StandardButton("ダウンロード", async (_, _) =>
                    {
                        if (_bridge is null) return;
                        try
                        {
                            await _bridge.CallAsync<object>("uefi.download", new { run_number = runNo, token = _githubToken });
                            await RefreshUefiListAsync();
                            ShowBanner(InfoBarSeverity.Success, "UEFI をダウンロードしました", b.ImageName);
                        }
                        catch (Exception ex)
                        {
                            ShowBanner(InfoBarSeverity.Error, "ダウンロードに失敗しました", ex.Message);
                        }
                    });
                    dlBtn.VerticalAlignment = VerticalAlignment.Center;
                    Grid.SetColumn(left, 0);
                    Grid.SetColumn(dlBtn, 1);
                    row.Children.Add(left);
                    row.Children.Add(dlBtn);
                    ghStack.Children.Add(UiFactory.NestedCard(row));
                }
            }
        }
        PageHost.Children.Add(UiFactory.Card(ghStack));
    }
}
