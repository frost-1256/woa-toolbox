using WoaToolbox.Core;
using Xunit;

namespace WoaToolbox.Core.Tests;

public sealed class DesignMetricsTests
{
    [Fact]
    public void DialogContentFitsStrictlyInsideDialogInnerWidth()
    {
        Assert.True(DesignMetrics.DialogContentWidth < DesignMetrics.DialogInnerWidth);
        Assert.Equal(DesignMetrics.DialogMaxWidth - 2 * DesignMetrics.DialogPadding, DesignMetrics.DialogInnerWidth);
        Assert.Equal(0, DesignMetrics.DialogContentWidth % DesignMetrics.U);
    }

    [Fact]
    public void CornerRadiiFollowStrictConcentricHierarchy()
    {
        Assert.True(DesignMetrics.ControlRadius < DesignMetrics.NestedRadius);
        Assert.True(DesignMetrics.NestedRadius < DesignMetrics.CardRadius);
        Assert.Equal(DesignMetrics.CardRadius, DesignMetrics.DialogRadius);
        Assert.Equal(DesignMetrics.PillHeight / 2.0, DesignMetrics.PillRadius);
        Assert.Equal(12, DesignMetrics.ConcentricOuter(4, 8));
        Assert.Equal(8, DesignMetrics.ConcentricInner(12, 4));
    }

    [Theory]
    [InlineData(SemanticKind.Neutral, true)]
    [InlineData(SemanticKind.Neutral, false)]
    [InlineData(SemanticKind.Info, true)]
    [InlineData(SemanticKind.Info, false)]
    [InlineData(SemanticKind.Success, true)]
    [InlineData(SemanticKind.Success, false)]
    [InlineData(SemanticKind.Warning, true)]
    [InlineData(SemanticKind.Warning, false)]
    [InlineData(SemanticKind.Danger, true)]
    [InlineData(SemanticKind.Danger, false)]
    public void SemanticPalettesMeetWcagAaContrast(SemanticKind kind, bool isDark)
    {
        var palette = DesignMetrics.Palette(kind, isDark);
        var ratio = DesignMetrics.ContrastRatio(palette.Foreground, palette.Background);
        Assert.True(ratio >= 6.0, $"{kind} (dark={isDark}) contrast ratio {ratio:F2} < 6.0");
    }
}
