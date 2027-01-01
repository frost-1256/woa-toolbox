using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI;
using WoaToolbox.Core;

namespace WoaToolbox.WinUI;

public sealed partial class MainWindow
{
    // ========================================================================= 1. Dashboard

    private void BuildDashboardView()
    {
        var subtitle = _activeProfile is not null
            ? $"{_activeProfile.DisplayName} · {_activeProfile.Soc}"
            : "";

        var headerActions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        if (_activeProfile is not null)
        {
            var (tierLabel, tierKind) = _activeProfile.SupportTier switch
            {
                "verified" => ("実機検証済", SemanticKind.Success),
                "generic" => ("汎用", SemanticKind.Neutral),
                _ => ("実験的", SemanticKind.Warning)
            };
            headerActions.Children.Add(UiFactory.Pill(tierLabel, tierKind));
        }
        if (_init is not null && !_init.Elevated && !_init.Demo)
        {
            headerActions.Children.Add(UiFactory.AccentButton("管理者で再起動", (_, _) => RestartAsAdmin()));
        }
        headerActions.Children.Add(UiFactory.StandardButton("再検出", async (_, _) => await RefreshDeviceAsync(silent: false)));
        PageHost.Children.Add(UiFactory.PageHeader("ホーム", subtitle, headerActions));

        if (!string.IsNullOrWhiteSpace(_deviceInfo?.VariantWarning))
        {
            PageHost.Children.Add(UiFactory.Callout(
                SemanticKind.Warning,
                "ハードウェア / 容量の不一致",
                _deviceInfo.VariantWarning));
        }
        else if (_activeProfile is not null && _activeProfile.SupportTier != "verified" && _activeProfile.Cautions.Count > 0)
        {
            PageHost.Children.Add(UiFactory.Callout(
                SemanticKind.Warning,
                _activeProfile.SupportTier == "generic" ? "汎用プロファイル" : "実験的プロファイル",
                string.Join("\n", _activeProfile.Cautions.Select(c => $"• {c}"))));
        }

        // Top 2-column grid: Device Status + Quick Actions (16px gutter = 4U)
        var topGrid = new Grid { ColumnSpacing = DesignMetrics.CardGap };
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.2, GridUnitType.Star) });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.0, GridUnitType.Star) });

        var devStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        var devHead = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.SectionGap };
        devHead.Children.Add(new TextBlock { Text = "接続中の端末", FontSize = 15, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var modeBadgeText = _deviceInfo?.ModeLabel
            ?? _deviceState?.SelectedDevice?.Mode
            ?? (_deviceState?.PinState == "choose" ? "複数検出" : "未接続");
        devHead.Children.Add(UiFactory.Pill(
            modeBadgeText,
            _deviceState?.SelectedDevice is not null ? SemanticKind.Success : SemanticKind.Neutral));
        devStack.Children.Add(devHead);

        if (_deviceState?.PinState == "choose" && _deviceState.Candidates.Count > 0)
        {
            devStack.Children.Add(UiFactory.SecondaryText("複数の端末が接続されています。操作対象を選んでください:"));
            foreach (var cand in _deviceState.Candidates)
            {
                var serial = cand.Serial;
                devStack.Children.Add(UiFactory.AccentButton(
                    $"{cand.Serial} ({cand.Mode} / {cand.Product ?? "不明"}) を選択",
                    async (_, _) =>
                    {
                        if (_bridge is null) return;
                        _deviceState = await _bridge.CallAsync<DeviceStateDto>("device.select", new { serial });
                        await RefreshDeviceAsync(silent: false);
                    }));
            }
        }
        else if (_deviceState?.SelectedDevice is { } dev)
        {
            devStack.Children.Add(UiFactory.KeyValueRow("シリアル", dev.Serial, monoValue: true));
            devStack.Children.Add(UiFactory.KeyValueRow("製品コード", _deviceInfo?.Product ?? dev.Product ?? "不明", monoValue: true));
            devStack.Children.Add(UiFactory.KeyValueRow("プロファイル", _activeProfile?.Id ?? "未設定", monoValue: true));
            if (_deviceInfo?.DiskGib is { } gib)
            {
                var cap = _activeProfile?.Storage.StorageGb is { } sgb ? $"{gib} GiB / {sgb}GB UFS" : $"{gib} GiB";
                devStack.Children.Add(UiFactory.KeyValueRow("LUN 0", cap));
            }
            if (_deviceInfo?.MassStorage is { } ms)
            {
                devStack.Children.Add(UiFactory.KeyValueRow("Mass Storage", ms.Enabled ? $"有効 ({ms.Disk})" : "無効"));
            }
            if (!string.IsNullOrEmpty(_deviceState.PinnedSerial))
            {
                var unpinBtn = UiFactory.StandardButton("固定解除", async (_, _) =>
                {
                    if (_bridge is null) return;
                    _deviceState = await _bridge.CallAsync<DeviceStateDto>("device.unpin");
                    _deviceInfo = null;
                    RenderCurrentPage();
                });
                unpinBtn.Margin = new Thickness(0, 4, 0, 0);
                devStack.Children.Add(unpinBtn);
            }
        }
        else
        {
            var adbState = _deviceState?.Probe.AdbAvailable == true ? "OK" : "未検出";
            var fbState = _deviceState?.Probe.FastbootAvailable == true ? "OK" : "未検出";
            devStack.Children.Add(UiFactory.SecondaryText("端末が接続されていません"));
            devStack.Children.Add(UiFactory.KeyValueRow("ツール", $"adb: {adbState} / fastboot: {fbState}", monoValue: true));
        }

        var devCard = UiFactory.Card(devStack);
        Grid.SetColumn(devCard, 0);
        topGrid.Children.Add(devCard);

        // Right column: separated Power/Reboot card + USB Storage & Shortcuts card
        var rightCol = new StackPanel { Spacing = DesignMetrics.CardGap };

        var hasDevice = _deviceState?.SelectedDevice is not null;
        var isRecovery = _deviceState?.SelectedDevice?.Mode == "recovery";

        // Card 1: Power & Reboot
        var powerStack = new StackPanel { Spacing = DesignMetrics.SectionGap };
        powerStack.Children.Add(new TextBlock { Text = "電源・再起動", FontSize = 15, FontWeight = FontWeights.SemiBold });
        var rebootRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        rebootRow.Children.Add(UiFactory.StandardButton("通常再起動", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "reboot", target = "system" }), hasDevice));
        rebootRow.Children.Add(UiFactory.StandardButton("リカバリへ", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "reboot", target = "recovery" }), hasDevice));
        rebootRow.Children.Add(UiFactory.StandardButton("Fastboot へ", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "reboot", target = "bootloader" }), hasDevice));
        powerStack.Children.Add(rebootRow);
        rightCol.Children.Add(UiFactory.Card(powerStack));

        // Card 2: USB Storage (Recovery)
        var usbStack = new StackPanel { Spacing = DesignMetrics.SectionGap };
        usbStack.Children.Add(new TextBlock { Text = "USB ストレージ（リカバリ）", FontSize = 15, FontWeight = FontWeights.SemiBold });
        var msSupported = _activeProfile?.Storage.MassStorageSupported ?? true;
        var msRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        msRow.Children.Add(UiFactory.AccentButton(
            msSupported ? "Mass Storage を有効化" : "Mass Storage 非対応",
            async (_, _) => await CreateAndConfirmPlanAsync(new { kind = "mass_storage" }),
            isRecovery && msSupported));
        if (_volumes is not null && _volumes.OfflineGadgetDisks == 1)
        {
            msRow.Children.Add(UiFactory.StandardButton("Gadget オンライン化", async (_, _) =>
                await CreateAndConfirmPlanAsync(new { kind = "online_gadget" })));
        }
        if (_volumes is not null && _volumes.GadgetMatchesPhone)
        {
            msRow.Children.Add(UiFactory.StandardButton("WIN / ESP マウント", async (_, _) =>
                await CreateAndConfirmPlanAsync(new { kind = "gadget_letters", mount = true })));
            msRow.Children.Add(UiFactory.StandardButton("マウント解除", async (_, _) =>
                await CreateAndConfirmPlanAsync(new { kind = "gadget_letters", mount = false })));
        }
        usbStack.Children.Add(msRow);
        rightCol.Children.Add(UiFactory.Card(usbStack));

        Grid.SetColumn(rightCol, 1);
        topGrid.Children.Add(rightCol);

        PageHost.Children.Add(topGrid);

        // GPT & Volumes Summary Card (16px gutter = 4U)
        var sumGrid = new Grid { ColumnSpacing = DesignMetrics.CardGap };
        sumGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        sumGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var gptStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        gptStack.Children.Add(new TextBlock { Text = "GPT", FontSize = 15, FontWeight = FontWeights.SemiBold });
        if (_deviceInfo?.Gpt is { } gpt)
        {
            gptStack.Children.Add(UiFactory.KeyValueRow("構成", gpt.LayoutLabel));
            gptStack.Children.Add(UiFactory.KeyValueRow("容量", $"{gpt.TotalHuman} ({gpt.SectorSize} B)"));
            gptStack.Children.Add(UiFactory.KeyValueRow("整合性", gpt.CopiesMatch ? "正常" : $"不一致 ({gpt.BackupError})"));
            gptStack.Children.Add(UiFactory.KeyValueRow("指紋", gpt.Fingerprint, monoValue: true));
        }
        else
        {
            gptStack.Children.Add(UiFactory.SecondaryText("リカバリ接続時に表示"));
        }
        var gptCard = UiFactory.Card(gptStack);
        Grid.SetColumn(gptCard, 0);
        sumGrid.Children.Add(gptCard);

        var volStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        volStack.Children.Add(new TextBlock { Text = "Windows ボリューム", FontSize = 15, FontWeight = FontWeights.SemiBold });
        if (_volumes is not null)
        {
            volStack.Children.Add(UiFactory.KeyValueRow("USB Gadget",
                _volumes.Gadget is not null
                    ? $"Disk {_volumes.Gadget.Disk} (WIN: {_volumes.SuggestedWin ?? "-"} / ESP: {_volumes.SuggestedEsp ?? "-"})"
                    : _volumes.OfflineGadgetDisks > 0
                        ? $"オフライン {_volumes.OfflineGadgetDisks} 台 (Disk {_volumes.OfflineGadgetDisk})"
                        : "未検出"));
            var interesting = _volumes.Volumes.Where(v => v.Windows || v.Esp || v.Gadget).Take(5).ToList();
            if (interesting.Count > 0)
            {
                foreach (var v in interesting)
                {
                    var role = v.Windows ? "Windows" : v.Esp ? "ESP" : "Gadget";
                    var fsPart = string.IsNullOrWhiteSpace(v.Fs) ? "" : $" ({v.Fs})";
                    volStack.Children.Add(UiFactory.SecondaryText($"• {v.Letter}: [{role}] {v.Label}{fsPart}", mono: true));
                }
            }
            else
            {
                volStack.Children.Add(UiFactory.SecondaryText("未マウント"));
            }
        }
        else
        {
            volStack.Children.Add(UiFactory.SecondaryText("未取得"));
        }
        var volCard = UiFactory.Card(volStack);
        Grid.SetColumn(volCard, 1);
        sumGrid.Children.Add(volCard);

        PageHost.Children.Add(sumGrid);

        // Collapsible Hardware & Safety Reference Card (keeps Home clean; 1-click access to brick-prevention rules)
        if (_activeProfile is { } prof)
        {
            var specStack = new StackPanel { Spacing = _profileSpecExpanded ? DesignMetrics.SectionGap : 0 };
            var specHeader = new Grid { ColumnSpacing = DesignMetrics.InnerGap };
            specHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            specHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
            titleRow.Children.Add(new TextBlock { Text = "端末仕様・注意事項", FontSize = 14, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
            titleRow.Children.Add(UiFactory.Pill(
                prof.Gpu.EpinephrineSupported ? "Epinephrine 対応" : "GPU タブ非表示",
                prof.Gpu.EpinephrineSupported ? SemanticKind.Info : SemanticKind.Neutral));
            Grid.SetColumn(titleRow, 0);
            specHeader.Children.Add(titleRow);

            var chev = new FontIcon
            {
                Glyph = _profileSpecExpanded ? "\uE70E" : "\uE70D",
                FontSize = 12,
                Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush"),
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(chev, 1);
            specHeader.Children.Add(chev);

            var toggleBtn = new Button
            {
                Content = specHeader,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(2)
            };
            toggleBtn.Click += (_, _) => { _profileSpecExpanded = !_profileSpecExpanded; RenderCurrentPage(); };
            specStack.Children.Add(toggleBtn);

            if (_profileSpecExpanded)
            {
                specStack.Children.Add(new Border { Height = 1, Background = UiFactory.ResourceBrush("DividerStrokeColorDefaultBrush") });
                var details = new StackPanel { Spacing = DesignMetrics.InnerGap };
                if (!string.IsNullOrWhiteSpace(prof.Hardware.StorageType))
                {
                    var sector = prof.Storage.ExpectedSectorSize is { } s ? $" / セクタ {s} B" : "";
                    var slots = prof.Hardware.AbSlots ? "A/B スロット" : "A のみ";
                    details.Children.Add(UiFactory.KeyValueRow("ストレージ / スロット", $"{prof.Hardware.StorageType}{sector} · {slots}"));
                }
                if (!string.IsNullOrWhiteSpace(prof.Gpu.DriverStack))
                {
                    details.Children.Add(UiFactory.KeyValueRow("GPU スタック", prof.Gpu.DriverStack));
                }
                if (prof.Storage.ForbiddenLuns.Count > 0)
                {
                    details.Children.Add(UiFactory.KeyValueRow("書き込み厳禁 LUN", string.Join(" / ", prof.Storage.ForbiddenLuns), monoValue: true));
                }
                if (prof.Storage.RequiredBackupPartitions.Count > 0)
                {
                    details.Children.Add(UiFactory.KeyValueRow("推奨バックアップ", string.Join(", ", prof.Storage.RequiredBackupPartitions), monoValue: true));
                }
                if (prof.Hardware.BootloaderNotes.Count > 0)
                {
                    details.Children.Add(UiFactory.KeyValueRow("起動手順", string.Join(" / ", prof.Hardware.BootloaderNotes)));
                }
                if (prof.Cautions.Count > 0)
                {
                    details.Children.Add(UiFactory.Callout(
                        SemanticKind.Warning,
                        $"注意事項 ({prof.Cautions.Count})",
                        string.Join("\n", prof.Cautions.Select(c => $"• {c}"))));
                }
                specStack.Children.Add(details);
            }

            PageHost.Children.Add(UiFactory.Card(specStack, new Thickness(DesignMetrics.CardPadding, DesignMetrics.SectionGap, DesignMetrics.CardPadding, DesignMetrics.SectionGap)));
        }
    }

    // ========================================================================= 2. Doctor

    private void BuildDoctorView()
    {
        var docHeaderBtns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        docHeaderBtns.Children.Add(UiFactory.StandardButton("現状からプロファイル作成", async (_, _) => await ShowGenerateProfileDialogAsync()));
        docHeaderBtns.Children.Add(UiFactory.AccentButton("診断を実行", async (_, _) => await RunDoctorAsync()));
        PageHost.Children.Add(UiFactory.PageHeader("ドクター", _activeProfile?.DisplayName ?? "", docHeaderBtns));

        PageHost.Children.Add(BuildTargetSelectorCard());

        // Config Backup Bar
        var cfgRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        cfgRow.Children.Add(UiFactory.StandardButton("構成を読込", async (_, _) =>
        {
            var dir = await PickFolderAsync();
            if (string.IsNullOrWhiteSpace(dir) || _bridge is null) return;
            try
            {
                _loadedConfig = await _bridge.CallAsync<ConfigBackupLoadedDto>("doctor.load_config", new { dir });
                ShowBanner(InfoBarSeverity.Success, "構成バックアップを読込済", $"{_loadedConfig.Files.Count} ファイル");
                RenderCurrentPage();
            }
            catch (Exception ex)
            {
                ShowBanner(InfoBarSeverity.Error, "構成バックアップを読み込めませんでした", ex.Message);
            }
        }));
        cfgRow.Children.Add(UiFactory.StandardButton("構成を保存", async (_, _) =>
            await CreateAndConfirmPlanAsync(new
            {
                kind = "config_backup",
                mode = _targetMode,
                win_drive = _settings.WinDrive,
                esp_drive = _settings.EspDrive,
                computer = _settings.WinrmComputer,
                credential_xml = _settings.WinrmCredentialXml
            })));
        cfgRow.Children.Add(UiFactory.StandardButton("構成を復元", async (_, _) =>
            await CreateAndConfirmPlanAsync(new { kind = "config_restore" }), _loadedConfig is not null && _doctorResult is not null));
        if (_loadedConfig is not null)
        {
            cfgRow.Children.Add(UiFactory.Pill($"読込済 ({_loadedConfig.Files.Count})", SemanticKind.Success));
        }
        PageHost.Children.Add(UiFactory.Card(cfgRow, new Thickness(DesignMetrics.CardPadding, DesignMetrics.SectionGap, DesignMetrics.CardPadding, DesignMetrics.SectionGap)));

        if (_doctorResult is null)
        {
            PageHost.Children.Add(UiFactory.Card(UiFactory.SecondaryText("「診断を実行」で結果を表示")));
            return;
        }

        if (!_doctorResult.HwMatched)
        {
            PageHost.Children.Add(UiFactory.Callout(
                SemanticKind.Warning,
                "対象ハードウェア未一致（保護ガード）",
                $"「{_doctorResult.Profile.DisplayName}」の ACPI ハードウェアが未検出のため書き込みはブロックされます。"));
        }

        // 4-metric strip (12px gutter = 3U)
        var metrics = new Grid { ColumnSpacing = DesignMetrics.SectionGap };
        for (var i = 0; i < 4; i++) metrics.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var mPass = UiFactory.MetricTile("PASS", _doctorResult.Summary.Pass.ToString(), SemanticKind.Success);
        var mWarn = UiFactory.MetricTile("WARN", _doctorResult.Summary.Warn.ToString(), SemanticKind.Warning);
        var mFail = UiFactory.MetricTile("FAIL", _doctorResult.Summary.Fail.ToString(), SemanticKind.Danger);
        var mSkip = UiFactory.MetricTile("SKIP", _doctorResult.Summary.Skip.ToString(), SemanticKind.Neutral);
        Grid.SetColumn(mPass, 0); Grid.SetColumn(mWarn, 1); Grid.SetColumn(mFail, 2); Grid.SetColumn(mSkip, 3);
        metrics.Children.Add(mPass); metrics.Children.Add(mWarn); metrics.Children.Add(mFail); metrics.Children.Add(mSkip);
        PageHost.Children.Add(metrics);

        // Action bar for repairs + quick filter
        var repairBar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        repairBar.Children.Add(UiFactory.AccentButton(
            $"修復 ({_selectedRepairs.Count})",
            async (_, _) => await CreateAndConfirmPlanAsync(new { kind = "repair", checks = _selectedRepairs.ToArray() }),
            _selectedRepairs.Count > 0));
        repairBar.Children.Add(UiFactory.StandardButton("推奨を選択", (_, _) =>
        {
            _selectedRepairs.Clear();
            foreach (var id in _doctorResult.Recommended)
            {
                var chk = _doctorResult.Report.Checks.FirstOrDefault(c => c.Id == id);
                var needs = chk?.Repair?.NeedsBackup;
                if (needs is null || (_loadedConfig?.Files.Contains(needs) ?? false))
                {
                    _selectedRepairs.Add(id);
                }
            }
            RenderCurrentPage();
        }));
        repairBar.Children.Add(UiFactory.StandardButton("解除", (_, _) =>
        {
            _selectedRepairs.Clear();
            RenderCurrentPage();
        }));
        repairBar.Children.Add(UiFactory.StandardButton(
            _doctorIssuesOnly ? "すべて表示" : "要確認のみ",
            (_, _) =>
            {
                _doctorIssuesOnly = !_doctorIssuesOnly;
                RenderCurrentPage();
            }));
        PageHost.Children.Add(repairBar);

        // Grouped checks inside Expanders
        var groupTitles = new Dictionary<string, string>
        {
            ["boot"] = "ブート構成 (BCD)",
            ["devices"] = "無効化するデバイス",
            ["services"] = "サービス",
            ["wifi"] = "Wi-Fi の連鎖",
            ["system"] = "システム・アカウント",
            ["hardware"] = "動作中のハードウェア"
        };

        var visibleChecks = _doctorIssuesOnly
            ? _doctorResult.Report.Checks.Where(c => c.Status is "FAIL" or "WARN").ToList()
            : _doctorResult.Report.Checks;
        if (visibleChecks.Count == 0 && _doctorIssuesOnly)
        {
            PageHost.Children.Add(UiFactory.Callout(SemanticKind.Success, "問題なし", "FAIL / WARN の項目はありません。"));
            return;
        }

        foreach (var grp in visibleChecks.GroupBy(c => c.Group))
        {
            var title = groupTitles.GetValueOrDefault(grp.Key, grp.Key);
            var fails = grp.Count(c => c.Status == "FAIL");
            var warns = grp.Count(c => c.Status == "WARN");
            var header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
            header.Children.Add(new TextBlock { Text = $"{title} ({grp.Count()})", FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
            if (fails > 0) header.Children.Add(UiFactory.Pill($"FAIL {fails}", SemanticKind.Danger));
            if (warns > 0) header.Children.Add(UiFactory.Pill($"WARN {warns}", SemanticKind.Warning));

            var list = new StackPanel { Spacing = 10, Padding = new Thickness(0, 4, 0, 4) };
            foreach (var check in grp)
            {
                var row = new Grid { ColumnSpacing = 10 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(28) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(62) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

                if (check.Repair is not null)
                {
                    var needsFile = check.Repair.NeedsBackup;
                    var missingBackup = needsFile is not null && !(_loadedConfig?.Files.Contains(needsFile) ?? false);
                    var cb = new CheckBox
                    {
                        MinWidth = 24,
                        IsChecked = _selectedRepairs.Contains(check.Id),
                        IsEnabled = !missingBackup
                    };
                    if (missingBackup)
                    {
                        ToolTipService.SetToolTip(cb, $"先に構成バックアップ（{needsFile}）を読み込んでください");
                    }
                    var checkId = check.Id;
                    cb.Checked += (_, _) => { _selectedRepairs.Add(checkId); RenderCurrentPage(); };
                    cb.Unchecked += (_, _) => { _selectedRepairs.Remove(checkId); RenderCurrentPage(); };
                    Grid.SetColumn(cb, 0);
                    row.Children.Add(cb);
                }

                var badge = UiFactory.StatusBadge(check.Status);
                Grid.SetColumn(badge, 1);
                row.Children.Add(badge);

                var info = new StackPanel { Spacing = 2 };
                info.Children.Add(new TextBlock { Text = check.Title, FontWeight = FontWeights.SemiBold, FontSize = 13 });
                info.Children.Add(UiFactory.SecondaryText(check.Detail));
                if (check.Repair is not null)
                {
                    var note = check.Repair.NeedsBackup is not null
                        ? $"修復案: {check.Repair.Summary}（要: {check.Repair.NeedsBackup}）"
                        : $"修復案: {check.Repair.Summary}";
                    info.Children.Add(UiFactory.SecondaryText(note, mono: true));
                }
                Grid.SetColumn(info, 2);
                row.Children.Add(info);

                list.Children.Add(row);
            }

            var grpKey = grp.Key;
            var expanded = _doctorGroupExpanded.TryGetValue(grpKey, out var saved) ? saved : (fails > 0 || warns > 0);
            var cardStack = new StackPanel { Spacing = expanded ? 12 : 0 };

            var headerGrid = new Grid { ColumnSpacing = 10 };
            headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            Grid.SetColumn(header, 0);
            headerGrid.Children.Add(header);
            var chevron = new FontIcon
            {
                Glyph = expanded ? "\uE70E" : "\uE70D",
                FontSize = 12,
                Foreground = UiFactory.ResourceBrush("TextFillColorSecondaryBrush"),
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(chevron, 1);
            headerGrid.Children.Add(chevron);

            var toggleBtn = new Button
            {
                Content = headerGrid,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(2, 2, 2, 2)
            };
            toggleBtn.Click += (_, _) =>
            {
                _doctorGroupExpanded[grpKey] = !expanded;
                RenderCurrentPage();
            };
            cardStack.Children.Add(toggleBtn);

            if (expanded)
            {
                cardStack.Children.Add(new Border
                {
                    Height = 1,
                    Background = UiFactory.ResourceBrush("DividerStrokeColorDefaultBrush")
                });
                cardStack.Children.Add(list);
            }

            PageHost.Children.Add(UiFactory.Card(cardStack, new Thickness(14, 10, 14, 12)));
        }
    }

    private async Task RunDoctorAsync()
    {
        if (_bridge is null) return;
        try
        {
            _doctorResult = await _bridge.CallAsync<DoctorResultDto>("doctor.run", CurrentTargetParams());
            _activeProfile = _doctorResult.Profile;
            _selectedRepairs.Clear();
            foreach (var id in _doctorResult.Recommended)
            {
                var chk = _doctorResult.Report.Checks.FirstOrDefault(c => c.Id == id);
                var needs = chk?.Repair?.NeedsBackup;
                if (needs is null || (_loadedConfig?.Files.Contains(needs) ?? false))
                {
                    _selectedRepairs.Add(id);
                }
            }
            PopulateProfileCombo();
            SyncProfileCapabilities();
            RenderCurrentPage();
        }
        catch (Exception ex)
        {
            ShowBanner(InfoBarSeverity.Error, "診断に失敗しました", ex.Message);
        }
    }

    private Border BuildTargetSelectorCard()
    {
        var top = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.SectionGap };

        var modeCombo = new ComboBox { Header = "接続", MinWidth = 176 };
        modeCombo.Items.Add(new ComboBoxItem { Content = "オフライン (USB)", Tag = "offline" });
        modeCombo.Items.Add(new ComboBoxItem { Content = "WinRM", Tag = "winrm" });
        modeCombo.Items.Add(new ComboBoxItem { Content = "ローカル", Tag = "local" });
        modeCombo.SelectedIndex = _targetMode switch { "winrm" => 1, "local" => 2, _ => 0 };
        modeCombo.SelectionChanged += (_, _) =>
        {
            if (modeCombo.SelectedItem is ComboBoxItem ci && ci.Tag is string tag && tag != _targetMode)
            {
                _targetMode = tag;
                RenderCurrentPage();
            }
        };
        top.Children.Add(modeCombo);

        if (_targetMode == "offline")
        {
            var winBox = new TextBox { Header = "WIN", Text = _settings.WinDrive, Width = 104, PlaceholderText = "R:" };
            winBox.TextChanged += (_, _) => _settings.WinDrive = winBox.Text.Trim();
            var espBox = new TextBox { Header = "ESP (任意)", Text = _settings.EspDrive, Width = 112, PlaceholderText = "Y:" };
            espBox.TextChanged += (_, _) => _settings.EspDrive = espBox.Text.Trim();
            top.Children.Add(winBox);
            top.Children.Add(espBox);
        }
        else if (_targetMode == "winrm")
        {
            var hostBox = new TextBox { Header = "ホスト / IP", Text = _settings.WinrmComputer, Width = 220, PlaceholderText = "spacewar" };
            hostBox.TextChanged += (_, _) => _settings.WinrmComputer = hostBox.Text.Trim();
            top.Children.Add(hostBox);
        }

        return UiFactory.Card(top, new Thickness(DesignMetrics.CardPadding, DesignMetrics.SectionGap, DesignMetrics.CardPadding, DesignMetrics.SectionGap));
    }
}
