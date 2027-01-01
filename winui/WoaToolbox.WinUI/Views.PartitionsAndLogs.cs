using System.Diagnostics;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI;
using WoaToolbox.Core;

namespace WoaToolbox.WinUI;

public sealed partial class MainWindow
{
    // ========================================================================= 5. Partitions & Wizards

    private void BuildPartitionsView()
    {
        var isRecovery = _deviceState?.SelectedDevice?.Mode == "recovery";
        var hasGpt = _deviceInfo?.Gpt is not null;

        var partActions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        if (_deviceInfo?.Gpt is { } gInfo && gInfo.Partitions.Any(p => p.RecommendedBackup))
        {
            partActions.Children.Add(UiFactory.StandardButton("重要を選択", (_, _) =>
            {
                foreach (var p in gInfo.Partitions.Where(p => p.RecommendedBackup))
                {
                    _selectedBackupPartitions.Add(p.Name);
                }
                RenderCurrentPage();
            }));
        }
        partActions.Children.Add(UiFactory.AccentButton(
            $"バックアップ (GPT + {_selectedBackupPartitions.Count})",
            async (_, _) => await CreateAndConfirmPlanAsync(new { kind = "backup", partitions = _selectedBackupPartitions.ToArray() }),
            isRecovery && hasGpt));

        PageHost.Children.Add(UiFactory.PageHeader("パーティション", "GPT · バックアップ / 復元", partActions));

        // GPT Partition Table Card
        var gptStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        gptStack.Children.Add(new TextBlock { Text = "GPT (LUN 0)", FontSize = 15, FontWeight = FontWeights.SemiBold });

        if (_deviceInfo?.Gpt is { } gpt)
        {
            var meta = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
            meta.Children.Add(UiFactory.Pill(gpt.LayoutLabel, SemanticKind.Info));
            meta.Children.Add(UiFactory.Pill(
                gpt.CopiesMatch ? "GPT 一致" : "GPT 不一致",
                gpt.CopiesMatch ? SemanticKind.Success : SemanticKind.Danger));
            var metaNote = UiFactory.SecondaryText($"総容量: {gpt.TotalHuman}  |  セクタ: {gpt.SectorSize} B  |  {gpt.Partitions.Count} パーティション");
            metaNote.VerticalAlignment = VerticalAlignment.Center;
            meta.Children.Add(metaNote);
            gptStack.Children.Add(meta);

            var list = new StackPanel { Spacing = DesignMetrics.TightGap, Padding = new Thickness(0, 0, DesignMetrics.ScrollbarGutter, 0) };
            foreach (var p in gpt.Partitions)
            {
                var row = new Grid { ColumnSpacing = 10, Padding = new Thickness(6, 4, 6, 4) };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(28) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(170) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(100) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var cb = new CheckBox { MinWidth = 24, IsChecked = _selectedBackupPartitions.Contains(p.Name) };
                var partName = p.Name;
                cb.Checked += (_, _) => { _selectedBackupPartitions.Add(partName); RenderCurrentPage(); };
                cb.Unchecked += (_, _) => { _selectedBackupPartitions.Remove(partName); RenderCurrentPage(); };
                Grid.SetColumn(cb, 0);
                row.Children.Add(cb);

                var nameTxt = new TextBlock { Text = p.Name, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center };
                Grid.SetColumn(nameTxt, 1);
                row.Children.Add(nameTxt);

                var sizeTxt = UiFactory.SecondaryText(p.SizeHuman, mono: true);
                sizeTxt.VerticalAlignment = VerticalAlignment.Center;
                Grid.SetColumn(sizeTxt, 2);
                row.Children.Add(sizeTxt);

                var lbaTxt = UiFactory.SecondaryText($"LBA {p.FirstLba} – {p.LastLba}", mono: true);
                lbaTxt.VerticalAlignment = VerticalAlignment.Center;
                Grid.SetColumn(lbaTxt, 3);
                row.Children.Add(lbaTxt);

                var badges = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.TightGap };
                if (p.RecommendedBackup)
                {
                    badges.Children.Add(UiFactory.Pill("重要", SemanticKind.Info));
                }
                if (p.Frozen)
                {
                    badges.Children.Add(UiFactory.Pill("凍結保護", SemanticKind.Warning));
                }
                else if (p.Restorable)
                {
                    badges.Children.Add(UiFactory.Pill("復元可", SemanticKind.Success));
                }
                Grid.SetColumn(badges, 4);
                row.Children.Add(badges);

                list.Children.Add(row);
            }
            gptStack.Children.Add(new ScrollViewer { MaxHeight = 280, Content = list });
        }
        else
        {
            gptStack.Children.Add(UiFactory.SecondaryText("リカバリ接続時に表示"));
        }
        PageHost.Children.Add(UiFactory.Card(gptStack));

        // Saved Backups Card
        var bkStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        var bkHead = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        bkHead.Children.Add(new TextBlock { Text = "バックアップ", FontSize = 15, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        bkHead.Children.Add(UiFactory.StandardButton("更新", async (_, _) => await RefreshBackupsAsync()));
        bkStack.Children.Add(bkHead);

        if (_backups.Count == 0)
        {
            bkStack.Children.Add(UiFactory.SecondaryText("バックアップはありません"));
        }
        else
        {
            foreach (var bk in _backups)
            {
                var body = new StackPanel { Spacing = 6 };
                var top = new Grid { ColumnSpacing = 12 };
                top.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                top.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var meta = new StackPanel { Spacing = 2 };
                meta.Children.Add(new TextBlock { Text = $"{bk.FolderName}（{bk.Product} / {bk.Serial}）", FontWeight = FontWeights.SemiBold });
                meta.Children.Add(UiFactory.SecondaryText($"作成: {bk.CreatedAt}  |  ファイル {bk.Files.Count} 件  |  指紋: {bk.LayoutFingerprint}", mono: true));
                Grid.SetColumn(meta, 0);
                top.Children.Add(meta);

                var bkDir = bk.Dir;
                if (bk.HasGpt)
                {
                    var restoreGpt = UiFactory.StandardButton("GPT を復元", async (_, _) =>
                        await CreateAndConfirmPlanAsync(new { kind = "restore_table", backup_dir = bkDir }), isRecovery && hasGpt);
                    Grid.SetColumn(restoreGpt, 1);
                    top.Children.Add(restoreGpt);
                }
                body.Children.Add(top);

                var restorable = bk.Files.Where(f => f.Restorable).ToList();
                if (restorable.Count > 0)
                {
                    var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
                    foreach (var f in restorable)
                    {
                        var part = f.Name;
                        row.Children.Add(UiFactory.StandardButton($"{f.Name} を復元 ({f.SizeHuman})", async (_, _) =>
                            await CreateAndConfirmPlanAsync(new { kind = "restore_partition", backup_dir = bkDir, partition = part }), isRecovery && hasGpt));
                    }
                    body.Children.Add(row);
                }
                bkStack.Children.Add(UiFactory.NestedCard(body));
            }
        }
        PageHost.Children.Add(UiFactory.Card(bkStack));

        // Wizard 1: Return to LineageOS
        var linContent = new StackPanel { Spacing = 10 };
        var bkPicker = new ComboBox { Header = "Android 構成の GPT バックアップ", HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (var bk in _backups.Where(b => b.HasGpt))
        {
            bkPicker.Items.Add(new ComboBoxItem { Content = $"{bk.FolderName} ({bk.CreatedAt})", Tag = bk.Dir });
        }
        if (bkPicker.Items.Count > 0) bkPicker.SelectedIndex = 0;
        linContent.Children.Add(bkPicker);

        var zipRow = BuildPathPickerRow("LineageOS ZIP", _lineageZipPath, v => _lineageZipPath = v, isFolder: false, ".zip");
        linContent.Children.Add(zipRow);
        linContent.Children.Add(UiFactory.AccentButton("LineageOS に戻す計画を作成", async (_, _) =>
        {
            var bkDir = (bkPicker.SelectedItem as ComboBoxItem)?.Tag as string ?? "";
            await CreateAndConfirmPlanAsync(new { kind = "return_to_android", backup_dir = bkDir, zip_path = _lineageZipPath });
        }, isRecovery && hasGpt && bkPicker.Items.Count > 0));

        PageHost.Children.Add(new Expander
        {
            Header = new TextBlock { Text = "LineageOS に戻す", FontWeight = FontWeights.SemiBold },
            Content = linContent,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch
        });

        // Wizard 2: Install Windows
        var winContent = new StackPanel { Spacing = 10 };
        winContent.Children.Add(BuildPathPickerRow("install.wim / install.esd", _wimPath, v => _wimPath = v, isFolder: false, ".wim", ".esd"));
        var idxRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        var idxBox = new NumberBox { Header = "WIM Index", Value = _wimIndex, Minimum = 1, Maximum = 32, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Inline, Width = 140 };
        idxBox.ValueChanged += (_, _) => _wimIndex = Math.Max(1, (int)idxBox.Value);
        var wdBox = new TextBox { Header = "展開先 WIN ドライブ", Text = _settings.WinDrive, Width = 140 };
        wdBox.TextChanged += (_, _) => _settings.WinDrive = wdBox.Text.Trim();
        var edBox = new TextBox { Header = "ESP ドライブ", Text = _settings.EspDrive, Width = 140 };
        edBox.TextChanged += (_, _) => _settings.EspDrive = edBox.Text.Trim();
        idxRow.Children.Add(idxBox); idxRow.Children.Add(wdBox); idxRow.Children.Add(edBox);
        winContent.Children.Add(idxRow);

        winContent.Children.Add(BuildPathPickerRow("ドライバーフォルダ（任意）", _driversDir, v => _driversDir = v, isFolder: true));
        winContent.Children.Add(BuildPathPickerRow("unattend.xml（任意）", _unattendPath, v => _unattendPath = v, isFolder: false, ".xml"));

        var useCfgCb = new CheckBox
        {
            Content = _loadedConfig is not null ? $"読み込み済みの構成バックアップを適用（{_loadedConfig.Dir}）" : "構成バックアップを適用（ドクター画面で読込済みのとき）",
            IsEnabled = _loadedConfig is not null,
            IsChecked = _loadedConfig is not null
        };
        winContent.Children.Add(useCfgCb);

        winContent.Children.Add(UiFactory.AccentButton("Windows インストール計画を作成", async (_, _) =>
            await CreateAndConfirmPlanAsync(new
            {
                kind = "install_windows",
                win_drive = _settings.WinDrive,
                esp_drive = _settings.EspDrive,
                wim_path = _wimPath,
                index = _wimIndex,
                drivers_dir = _driversDir,
                unattend_path = _unattendPath,
                use_loaded_config = useCfgCb.IsChecked == true
            })));

        PageHost.Children.Add(new Expander
        {
            Header = new TextBlock { Text = "Windows をインストール", FontWeight = FontWeights.SemiBold },
            Content = winContent,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch
        });
    }

    // ========================================================================= 6. Logs & Settings

    private void BuildLogsView()
    {
        PageHost.Children.Add(UiFactory.PageHeader("ログと設定", ""));

        // Profiles Management Card
        var profStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        profStack.Children.Add(new TextBlock { Text = "プロファイル", FontSize = 15, FontWeight = FontWeights.SemiBold });
        profStack.Children.Add(UiFactory.KeyValueRow("カスタムフォルダ", _init?.ProfilesDir ?? "", monoValue: true));

        var profBtns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = DesignMetrics.InnerGap };
        profBtns.Children.Add(UiFactory.AccentButton("現在の端末から作成", async (_, _) => await ShowGenerateProfileDialogAsync()));
        profBtns.Children.Add(UiFactory.StandardButton("フォルダを開く", (_, _) =>
        {
            if (string.IsNullOrWhiteSpace(_init?.ProfilesDir)) return;
            Directory.CreateDirectory(_init.ProfilesDir);
            Process.Start(new ProcessStartInfo { FileName = _init.ProfilesDir, UseShellExecute = true });
        }));
        profBtns.Children.Add(UiFactory.StandardButton("再読み込み", async (_, _) =>
        {
            if (_bridge is null) return;
            var res = await _bridge.CallAsync<ProfilesListDto>("profiles.reload");
            _profiles = res.Profiles;
            _activeProfile = res.ActiveProfile;
            PopulateProfileCombo();
            ShowBanner(InfoBarSeverity.Success, "再読み込み完了", $"{_profiles.Count} 件");
            RenderCurrentPage();
        }));
        profStack.Children.Add(profBtns);

        var profList = new StackPanel { Spacing = DesignMetrics.TightGap };
        foreach (var p in _profiles)
        {
            var variant = string.IsNullOrWhiteSpace(p.Variant) ? p.Soc : $"{p.Soc} / {p.Variant}";
            var tier = p.SupportTier switch { "verified" => "検証済", "generic" => "汎用", _ => "実験的" };
            var gpu = p.Gpu.EpinephrineSupported ? "Epinephrine" : "GPUタブ非表示";
            var custom = p.IsCustom ? " · Custom" : "";
            profList.Children.Add(UiFactory.SecondaryText($"• {p.DisplayName} ({p.Id}) [{tier} · {gpu}{custom}] — {variant}", mono: true));
        }
        profStack.Children.Add(profList);
        PageHost.Children.Add(UiFactory.Card(profStack));

        // Settings Card
        var setStack = new StackPanel { Spacing = DesignMetrics.SectionGap };
        setStack.Children.Add(new TextBlock { Text = "設定", FontSize = 15, FontWeight = FontWeights.SemiBold });

        var themeToggle = new ToggleSwitch
        {
            Header = "テーマ",
            IsOn = _settings.DarkTheme,
            OnContent = "ダーク",
            OffContent = "ライト"
        };
        themeToggle.Toggled += (_, _) =>
        {
            _settings.DarkTheme = themeToggle.IsOn;
            ApplyTheme(_settings.DarkTheme);
            RenderCurrentPage();
        };
        setStack.Children.Add(themeToggle);

        var autoGadget = new ToggleSwitch
        {
            Header = "リカバリ時に Mass Storage を自動提案",
            IsOn = _settings.AutoGadget
        };
        autoGadget.Toggled += (_, _) => _settings.AutoGadget = autoGadget.IsOn;
        setStack.Children.Add(autoGadget);

        setStack.Children.Add(BuildPathPickerRow("adb パス", _settings.AdbPath, v => _settings.AdbPath = v, isFolder: false, ".exe"));
        setStack.Children.Add(BuildPathPickerRow("fastboot パス", _settings.FastbootPath, v => _settings.FastbootPath = v, isFolder: false, ".exe"));
        setStack.Children.Add(BuildPathPickerRow("バックアップ先", _settings.BackupDir, v => _settings.BackupDir = v, isFolder: true));
        setStack.Children.Add(BuildPathPickerRow("UEFI 保存先", _settings.UefiDir, v => _settings.UefiDir = v, isFolder: true));
        setStack.Children.Add(BuildPathPickerRow("WinRM 資格情報 XML", _settings.WinrmCredentialXml, v => _settings.WinrmCredentialXml = v, isFolder: false, ".xml"));

        var winrmBox = new TextBox { Header = "WinRM ホスト", Text = _settings.WinrmComputer, PlaceholderText = "spacewar" };
        winrmBox.TextChanged += (_, _) => _settings.WinrmComputer = winrmBox.Text.Trim();
        setStack.Children.Add(winrmBox);

        setStack.Children.Add(UiFactory.AccentButton("保存", async (_, _) =>
        {
            if (_bridge is null) return;
            try
            {
                await _bridge.CallAsync<object>("settings.save", new { settings = _settings });
                ShowBanner(InfoBarSeverity.Success, "保存しました", "");
            }
            catch (Exception ex)
            {
                ShowBanner(InfoBarSeverity.Error, "保存に失敗しました", ex.Message);
            }
        }));
        PageHost.Children.Add(UiFactory.Card(setStack));

        // Audit Log Viewer Card
        var logStack = new StackPanel { Spacing = DesignMetrics.InnerGap };
        var logBar = new Grid { ColumnSpacing = DesignMetrics.InnerGap };
        logBar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        logBar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        logBar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var filterBox = new TextBox { PlaceholderText = "絞り込み...", Text = _logFilter };
        filterBox.TextChanged += async (_, _) =>
        {
            _logFilter = filterBox.Text;
            if (_bridge is not null)
            {
                var res = await _bridge.CallAsync<LogsListDto>("logs.list", new { filter = _logFilter });
                _logs = res.Entries;
            }
        };
        Grid.SetColumn(filterBox, 0);
        logBar.Children.Add(filterBox);

        var reloadLog = UiFactory.StandardButton("更新", async (_, _) => await RefreshLogsAsync());
        Grid.SetColumn(reloadLog, 1);
        logBar.Children.Add(reloadLog);

        var exportLog = UiFactory.StandardButton("書き出し", async (_, _) =>
        {
            var path = await PickSaveFileAsync("woa-toolbox.log", "ログファイル", ".log");
            if (string.IsNullOrWhiteSpace(path) || _bridge is null) return;
            try
            {
                await _bridge.CallAsync<object>("logs.export", new { path });
                ShowBanner(InfoBarSeverity.Success, "書き出しました", path);
            }
            catch (Exception ex)
            {
                ShowBanner(InfoBarSeverity.Error, "書き出しに失敗しました", ex.Message);
            }
        });
        Grid.SetColumn(exportLog, 2);
        logBar.Children.Add(exportLog);

        logStack.Children.Add(new TextBlock { Text = $"ログ ({_logs.Count})", FontSize = 15, FontWeight = FontWeights.SemiBold });
        logStack.Children.Add(logBar);

        var logText = _logs.Count > 0
            ? string.Join("\n", _logs.TakeLast(200).Select(l => l.Line))
            : "（まだログがありません）";
        logStack.Children.Add(new ScrollViewer
        {
            MaxHeight = 280,
            Content = UiFactory.SecondaryText(logText, mono: true)
        });
        PageHost.Children.Add(UiFactory.Card(logStack));
    }

    private Grid BuildPathPickerRow(string header, string initial, Action<string> onChange, bool isFolder, params string[] exts)
    {
        var g = new Grid { ColumnSpacing = 8 };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var box = new TextBox { Header = header, Text = initial };
        box.TextChanged += (_, _) => onChange(box.Text.Trim());
        Grid.SetColumn(box, 0);
        g.Children.Add(box);

        var btn = UiFactory.StandardButton("参照...", async (_, _) =>
        {
            var picked = isFolder ? await PickFolderAsync() : await PickOpenFileAsync(exts);
            if (!string.IsNullOrWhiteSpace(picked))
            {
                box.Text = picked;
                onChange(picked);
            }
        });
        btn.VerticalAlignment = VerticalAlignment.Bottom;
        Grid.SetColumn(btn, 1);
        g.Children.Add(btn);
        return g;
    }
}
