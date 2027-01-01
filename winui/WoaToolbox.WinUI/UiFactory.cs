using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.UI;
using WoaToolbox.Core;

namespace WoaToolbox.WinUI;

internal static class UiFactory
{
    public static bool IsDarkTheme { get; set; } = true;

    public static Color ToWinColor(RgbColor c) => Color.FromArgb(c.A, c.R, c.G, c.B);

    /// <summary>Top-level Fluent 2 card (CornerRadius = 12, Padding = 16, 1px stroke).</summary>
    public static Border Card(UIElement child, Thickness? padding = null) => new()
    {
        Background = ResourceBrush("CardBackgroundFillColorDefaultBrush"),
        BorderBrush = ResourceBrush("CardStrokeColorDefaultBrush"),
        BorderThickness = new Thickness(DesignMetrics.CardStroke),
        CornerRadius = new CornerRadius(DesignMetrics.CardRadius),
        Padding = padding ?? new Thickness(DesignMetrics.CardPadding),
        HorizontalAlignment = HorizontalAlignment.Stretch,
        Child = child
    };

    /// <summary>
    /// Concentric inner card inside a Card or ContentDialog (CornerRadius = 8, Padding = 12, 1px stroke).
    /// Always stretches cleanly to its parent rail with zero right-edge protrusion.
    /// </summary>
    public static Border NestedCard(UIElement child, Thickness? padding = null) => new()
    {
        Background = ResourceBrush("CardBackgroundFillColorSecondaryBrush"),
        BorderBrush = ResourceBrush("CardStrokeColorDefaultBrush"),
        BorderThickness = new Thickness(DesignMetrics.CardStroke),
        CornerRadius = new CornerRadius(DesignMetrics.NestedRadius),
        Padding = padding ?? new Thickness(DesignMetrics.NestedPadding),
        HorizontalAlignment = HorizontalAlignment.Stretch,
        Child = child
    };

    /// <summary>
    /// Pixel-exact Fluent 2 Callout banner replacing InfoBar inside Cards and ContentDialogs.
    /// Wraps long Japanese copy strictly inside its parent width and preserves concentric corners.
    /// </summary>
    public static Border Callout(SemanticKind kind, string title, string message)
    {
        var pal = DesignMetrics.Palette(kind, IsDarkTheme);
        var glyph = kind switch
        {
            SemanticKind.Success => "\uE73E",
            SemanticKind.Warning => "\uE7BA",
            SemanticKind.Danger => "\uEA39",
            SemanticKind.Info => "\uE946",
            _ => "\uE946"
        };

        var grid = new Grid { ColumnSpacing = DesignMetrics.InnerGap + 2 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var icon = new FontIcon
        {
            Glyph = glyph,
            FontSize = 15,
            Foreground = new SolidColorBrush(ToWinColor(pal.Foreground)),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 2, 0, 0)
        };
        Grid.SetColumn(icon, 0);
        grid.Children.Add(icon);

        var text = new StackPanel { Spacing = 2 };
        if (!string.IsNullOrWhiteSpace(title))
        {
            text.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 13,
                LineHeight = DesignMetrics.LineHeight(13),
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(ToWinColor(pal.Foreground)),
                TextWrapping = TextWrapping.Wrap
            });
        }
        if (!string.IsNullOrWhiteSpace(message))
        {
            text.Children.Add(new TextBlock
            {
                Text = message,
                FontSize = 12,
                LineHeight = DesignMetrics.LineHeight(12),
                Foreground = ResourceBrush("TextFillColorPrimaryBrush"),
                TextWrapping = TextWrapping.Wrap
            });
        }
        Grid.SetColumn(text, 1);
        grid.Children.Add(text);

        return new Border
        {
            Background = new SolidColorBrush(ToWinColor(pal.Background)),
            BorderBrush = new SolidColorBrush(ToWinColor(pal.Border)),
            BorderThickness = new Thickness(DesignMetrics.CardStroke),
            CornerRadius = new CornerRadius(DesignMetrics.CalloutRadius),
            Padding = new Thickness(DesignMetrics.CalloutPadX, DesignMetrics.CalloutPadY, DesignMetrics.CalloutPadX, DesignMetrics.CalloutPadY),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Child = grid
        };
    }

    public static StackPanel PageHeader(string title, string subtitle, FrameworkElement? rightAction = null)
    {
        var grid = new Grid { ColumnSpacing = DesignMetrics.CardGap };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var text = new StackPanel { Spacing = DesignMetrics.TightGap };
        text.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 26,
            LineHeight = DesignMetrics.LineHeight(26),
            FontWeight = FontWeights.SemiBold
        });
        if (!string.IsNullOrWhiteSpace(subtitle))
        {
            text.Children.Add(new TextBlock
            {
                Text = subtitle,
                FontSize = 13,
                LineHeight = DesignMetrics.LineHeight(13),
                Foreground = ResourceBrush("TextFillColorSecondaryBrush"),
                TextWrapping = TextWrapping.Wrap
            });
        }
        Grid.SetColumn(text, 0);
        grid.Children.Add(text);

        if (rightAction is not null)
        {
            rightAction.VerticalAlignment = VerticalAlignment.Center;
            Grid.SetColumn(rightAction, 1);
            grid.Children.Add(rightAction);
        }

        var wrap = new StackPanel { Spacing = 0 };
        wrap.Children.Add(grid);
        return wrap;
    }

    public static TextBlock SecondaryText(string text, bool mono = false) => new()
    {
        Text = text,
        FontSize = mono ? 12 : 13,
        LineHeight = DesignMetrics.LineHeight(mono ? 12 : 13),
        FontFamily = mono ? new FontFamily("Cascadia Mono, Consolas, Yu Gothic UI") : FontFamily.XamlAutoFontFamily,
        Foreground = ResourceBrush("TextFillColorSecondaryBrush"),
        TextWrapping = TextWrapping.Wrap,
        IsTextSelectionEnabled = true
    };

    public static Border StatusBadge(string status)
    {
        var upper = status.ToUpperInvariant();
        var kind = upper switch
        {
            "PASS" or "OK" or "LOW" => SemanticKind.Success,
            "WARN" or "MEDIUM" => SemanticKind.Warning,
            "FAIL" or "ERROR" or "HIGH" => SemanticKind.Danger,
            _ => SemanticKind.Neutral
        };
        var pal = DesignMetrics.Palette(kind, IsDarkTheme);
        return new Border
        {
            Background = new SolidColorBrush(ToWinColor(pal.Background)),
            BorderBrush = new SolidColorBrush(ToWinColor(pal.Border)),
            BorderThickness = new Thickness(DesignMetrics.CardStroke),
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius),
            Padding = new Thickness(8, 0, 8, 0),
            Height = DesignMetrics.BadgeHeight,
            MinWidth = DesignMetrics.BadgeMinWidth,
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Center,
            Child = new TextBlock
            {
                Text = upper,
                FontSize = 11,
                FontWeight = FontWeights.SemiBold,
                TextAlignment = TextAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = new SolidColorBrush(ToWinColor(pal.Foreground))
            }
        };
    }

    public static Border Pill(string text, SemanticKind kind)
    {
        var pal = DesignMetrics.Palette(kind, IsDarkTheme);
        return new Border
        {
            Background = new SolidColorBrush(ToWinColor(pal.Background)),
            BorderBrush = new SolidColorBrush(ToWinColor(pal.Border)),
            BorderThickness = new Thickness(DesignMetrics.CardStroke),
            CornerRadius = new CornerRadius(DesignMetrics.PillRadius),
            Height = DesignMetrics.PillHeight,
            Padding = new Thickness(10, 0, 10, 0),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Center,
            Child = new TextBlock
            {
                Text = text,
                FontSize = 11,
                FontWeight = FontWeights.SemiBold,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = new SolidColorBrush(ToWinColor(pal.Foreground))
            }
        };
    }

    public static Grid KeyValueRow(string key, string value, bool monoValue = false)
    {
        var g = new Grid { ColumnSpacing = DesignMetrics.SectionGap };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(DesignMetrics.KvLabelWidth) });
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var k = new TextBlock
        {
            Text = key,
            FontSize = 13,
            LineHeight = DesignMetrics.LineHeight(13),
            Foreground = ResourceBrush("TextFillColorSecondaryBrush"),
            VerticalAlignment = VerticalAlignment.Center
        };
        var v = new TextBlock
        {
            Text = value,
            FontSize = monoValue ? 12 : 13,
            LineHeight = DesignMetrics.LineHeight(monoValue ? 12 : 13),
            FontFamily = monoValue ? new FontFamily("Cascadia Mono, Consolas, Yu Gothic UI") : FontFamily.XamlAutoFontFamily,
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
            VerticalAlignment = VerticalAlignment.Center
        };
        Grid.SetColumn(k, 0);
        Grid.SetColumn(v, 1);
        g.Children.Add(k);
        g.Children.Add(v);
        return g;
    }

    public static Border MetricTile(string label, string value, SemanticKind kind)
    {
        var pal = DesignMetrics.Palette(kind, IsDarkTheme);
        var stack = new StackPanel { Spacing = DesignMetrics.TightGap };
        stack.Children.Add(new TextBlock
        {
            Text = label,
            FontSize = 12,
            LineHeight = DesignMetrics.LineHeight(12),
            Foreground = ResourceBrush("TextFillColorSecondaryBrush")
        });
        stack.Children.Add(new TextBlock
        {
            Text = value,
            FontSize = 24,
            LineHeight = 28,
            FontWeight = FontWeights.Bold,
            Foreground = new SolidColorBrush(ToWinColor(pal.Foreground))
        });
        return Card(stack, new Thickness(DesignMetrics.CardPadding, DesignMetrics.SectionGap, DesignMetrics.CardPadding, DesignMetrics.SectionGap));
    }

    public static Button AccentButton(string text, RoutedEventHandler onClick, bool enabled = true)
    {
        var btn = new Button
        {
            Content = text,
            IsEnabled = enabled,
            MinHeight = DesignMetrics.ControlHeight,
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius),
            Padding = new Thickness(14, 5, 14, 5)
        };
        if (Application.Current.Resources.TryGetValue("AccentButtonStyle", out var style) && style is Style s)
        {
            btn.Style = s;
        }
        btn.Click += onClick;
        return btn;
    }

    public static Button StandardButton(string text, RoutedEventHandler onClick, bool enabled = true)
    {
        var btn = new Button
        {
            Content = text,
            IsEnabled = enabled,
            MinHeight = DesignMetrics.ControlHeight,
            CornerRadius = new CornerRadius(DesignMetrics.ControlRadius),
            Padding = new Thickness(14, 5, 14, 5)
        };
        btn.Click += onClick;
        return btn;
    }

    public static Brush ResourceBrush(string key)
    {
        // Resolve theme-aware Fluent 2 surface/stroke/text brushes directly from IsDarkTheme so
        // runtime Dark <-> Light switching never leaks stale App-level dark brushes onto light cards.
        Color? color = (key, IsDarkTheme) switch
        {
            ("CardBackgroundFillColorDefaultBrush", true) => Color.FromArgb(255, 34, 34, 36),
            ("CardBackgroundFillColorDefaultBrush", false) => Color.FromArgb(255, 255, 255, 255),
            ("CardBackgroundFillColorSecondaryBrush", true) => Color.FromArgb(255, 42, 42, 45),
            ("CardBackgroundFillColorSecondaryBrush", false) => Color.FromArgb(255, 246, 247, 249),
            ("CardStrokeColorDefaultBrush", true) => Color.FromArgb(255, 56, 56, 60),
            ("CardStrokeColorDefaultBrush", false) => Color.FromArgb(255, 222, 226, 232),
            ("DividerStrokeColorDefaultBrush", true) => Color.FromArgb(255, 52, 52, 56),
            ("DividerStrokeColorDefaultBrush", false) => Color.FromArgb(255, 228, 231, 236),
            ("TextFillColorPrimaryBrush", true) => Color.FromArgb(255, 244, 244, 246),
            ("TextFillColorPrimaryBrush", false) => Color.FromArgb(255, 24, 24, 27),
            ("TextFillColorSecondaryBrush", true) => Color.FromArgb(255, 176, 180, 188),
            ("TextFillColorSecondaryBrush", false) => Color.FromArgb(255, 82, 88, 99),
            _ => null
        };
        if (color is { } c)
        {
            return new SolidColorBrush(c);
        }
        if (Application.Current.Resources.TryGetValue(key, out var val) && val is Brush b)
        {
            return b;
        }
        return new SolidColorBrush(Colors.Transparent);
    }
}
