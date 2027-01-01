namespace WoaToolbox.Core;

public enum SemanticKind
{
    Neutral,
    Info,
    Success,
    Warning,
    Danger
}

public readonly record struct RgbColor(byte A, byte R, byte G, byte B);

public readonly record struct SemanticPalette(RgbColor Background, RgbColor Border, RgbColor Foreground);

/// <summary>
/// Mathematical 4px grid, concentric corner radii, dialog geometry, and WCAG-verified semantic palettes.
/// All dimensions are logical pixels (dp).
/// </summary>
public static class DesignMetrics
{
    // Base grid unit (4 dp)
    public const int U = 4;
    public const int TightGap = U;          // 4
    public const int InnerGap = 2 * U;      // 8
    public const int SectionGap = 3 * U;    // 12
    public const int CardGap = 4 * U;       // 16
    public const int PageMarginX = 6 * U;   // 24
    public const int PageMarginTop = 4 * U; // 16
    public const int PageMarginBottom = 8 * U; // 32

    // Titlebar & Shell
    public const int TitleBarHeight = 12 * U;    // 48
    public const int CaptionReserve = 36 * U;    // 144 (3 * 46 caption buttons + 6 breathing room)
    public const int NavPaneWidth = 57 * U;      // 228
    public const int NavCompactWidth = 12 * U;   // 48
    public const int MaxPageWidth = 280 * U;     // 1120

    // Padding & Stroke
    public const int CardStroke = 1;
    public const int CardPadding = 4 * U;        // 16
    public const int NestedPadding = 3 * U;      // 12
    public const int CalloutPadX = 3 * U;        // 12
    public const int CalloutPadY = 10;           // 10 (optical vertical balance for 13px text)
    public const int ControlHeight = 8 * U;      // 32
    public const int PillHeight = 6 * U;         // 24
    public const int BadgeHeight = 22;           // 22
    public const int BadgeMinWidth = 52;
    public const int KvLabelWidth = 40 * U;      // 160
    public const int ScrollbarGutter = 3 * U;    // 12

    // Concentric Corner Radii
    // Control (6) -> Nested/Callout (8) -> Outer Card / Dialog (12)
    public const int ControlRadius = 6;
    public const int NestedRadius = 8;
    public const int CalloutRadius = 8;
    public const int CardRadius = 12;
    public const int DialogRadius = 12;
    public const int AppBadgeRadius = 8;
    public static double PillRadius => PillHeight / 2.0; // 12 (exact capsule)

    public static double ConcentricOuter(double innerRadius, double inset) => innerRadius + inset;
    public static double ConcentricInner(double outerRadius, double inset) => Math.Max(0, outerRadius - inset);

    // ContentDialog exact rail geometry (prevents right-edge overflow/clipping)
    public const int DialogMaxWidth = 620;
    public const int DialogPadding = 24;
    public const int DialogInnerWidth = DialogMaxWidth - 2 * DialogPadding; // 572
    public const int DialogContentWidth = 540; // <= DialogInnerWidth with 32px safety margin

    public static int LineHeight(double fontSize) => fontSize switch
    {
        <= 11 => 16,
        <= 12 => 18,
        <= 13 => 20,
        <= 14 => 20,
        <= 16 => 24,
        <= 20 => 28,
        <= 28 => 36,
        _ => (int)Math.Ceiling(fontSize * 1.25 / U) * U
    };

    /// <summary>
    /// WCAG AA+ semantic colors for both Dark and Light WinUI themes.
    /// </summary>
    public static SemanticPalette Palette(SemanticKind kind, bool isDark) => (kind, isDark) switch
    {
        (SemanticKind.Success, true) => new(
            new RgbColor(255, 22, 46, 36),
            new RgbColor(255, 42, 92, 70),
            new RgbColor(255, 110, 231, 183)),
        (SemanticKind.Success, false) => new(
            new RgbColor(255, 232, 248, 240),
            new RgbColor(255, 167, 224, 196),
            new RgbColor(255, 6, 95, 70)),

        (SemanticKind.Warning, true) => new(
            new RgbColor(255, 52, 41, 20),
            new RgbColor(255, 112, 86, 34),
            new RgbColor(255, 253, 224, 71)),
        (SemanticKind.Warning, false) => new(
            new RgbColor(255, 254, 247, 228),
            new RgbColor(255, 238, 205, 128),
            new RgbColor(255, 120, 53, 15)),

        (SemanticKind.Danger, true) => new(
            new RgbColor(255, 58, 24, 28),
            new RgbColor(255, 128, 48, 56),
            new RgbColor(255, 252, 165, 165)),
        (SemanticKind.Danger, false) => new(
            new RgbColor(255, 253, 236, 238),
            new RgbColor(255, 240, 174, 182),
            new RgbColor(255, 153, 27, 27)),

        (SemanticKind.Info, true) => new(
            new RgbColor(255, 23, 39, 60),
            new RgbColor(255, 48, 84, 130),
            new RgbColor(255, 147, 197, 253)),
        (SemanticKind.Info, false) => new(
            new RgbColor(255, 236, 244, 255),
            new RgbColor(255, 174, 206, 246),
            new RgbColor(255, 29, 78, 216)),

        (_, true) => new(
            new RgbColor(255, 42, 46, 52),
            new RgbColor(255, 70, 76, 86),
            new RgbColor(255, 203, 213, 225)),
        (_, false) => new(
            new RgbColor(255, 241, 245, 249),
            new RgbColor(255, 203, 213, 225),
            new RgbColor(255, 51, 65, 85)),
    };

    /// <summary>Relative luminance per WCAG 2.1.</summary>
    public static double RelativeLuminance(RgbColor c)
    {
        static double Linear(byte channel)
        {
            var s = channel / 255.0;
            return s <= 0.03928 ? s / 12.92 : Math.Pow((s + 0.055) / 1.055, 2.4);
        }
        return 0.2126 * Linear(c.R) + 0.7152 * Linear(c.G) + 0.0722 * Linear(c.B);
    }

    /// <summary>Contrast ratio (1.0 .. 21.0) between foreground and background.</summary>
    public static double ContrastRatio(RgbColor a, RgbColor b)
    {
        var la = RelativeLuminance(a);
        var lb = RelativeLuminance(b);
        var (hi, lo) = la >= lb ? (la, lb) : (lb, la);
        return (hi + 0.05) / (lo + 0.05);
    }
}
