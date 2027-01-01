using Microsoft.UI.Xaml;

namespace WoaToolbox.WinUI;

public partial class App : Application
{
    public static bool DemoMode { get; private set; }
    public static string? DataDirOverride { get; private set; }
    public static string? ScreenshotDir { get; private set; }
    public static MainWindow? Window { get; private set; }

    public App()
    {
        InitializeComponent();
        UnhandledException += (_, e) =>
        {
            try
            {
                var logPath = Path.Combine(Path.GetTempPath(), "woa-toolbox-winui-crash.log");
                File.AppendAllText(logPath, $"[{DateTimeOffset.Now:O}] {e.Exception}\n\n");
            }
            catch
            {
            }
        };
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var cli = Environment.GetCommandLineArgs();
        for (var i = 1; i < cli.Length; i++)
        {
            if (cli[i] == "--demo")
            {
                DemoMode = true;
            }
            else if (cli[i] == "--data-dir" && i + 1 < cli.Length)
            {
                DataDirOverride = cli[++i];
            }
            else if (cli[i] == "--screenshot" && i + 1 < cli.Length)
            {
                ScreenshotDir = cli[++i];
            }
        }

        Window = new MainWindow(DemoMode, DataDirOverride, ScreenshotDir);
        Window.Activate();
    }
}
