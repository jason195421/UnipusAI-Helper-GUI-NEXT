using Microsoft.UI.Xaml;

namespace UnipusAI.Helper;

public partial class App : Application
{
    private MainWindow? _window;

    public App()
    {
        StartupDiagnostics.Write("App constructor");
        UnhandledException += (_, args) => StartupDiagnostics.Write("Unhandled XAML exception", args.Exception);
        try
        {
            InitializeComponent();
            StartupDiagnostics.Write("App resources loaded");
        }
        catch (Exception ex)
        {
            StartupDiagnostics.Write("App resource failure", ex);
            throw;
        }
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        StartupDiagnostics.Write("OnLaunched");
        ApiConnection? connection;
        try
        {
            connection = ApiConnection.FromArguments(Environment.GetCommandLineArgs());
            StartupDiagnostics.Write("API arguments accepted");
        }
        catch (ArgumentException ex)
        {
            StartupDiagnostics.Write("Missing API arguments", ex);
            _window = new MainWindow(null);
            _window.Activate();
            _window.ShowStartupError(ex.Message);
            return;
        }
        try
        {
            _window = new MainWindow(connection);
            StartupDiagnostics.Write("MainWindow constructed");
            _window.Activate();
            StartupDiagnostics.Write("MainWindow activated");
        }
        catch (Exception ex)
        {
            StartupDiagnostics.Write("Startup failure", ex);
            throw;
        }
    }
}
