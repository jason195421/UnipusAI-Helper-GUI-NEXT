namespace UnipusAI.Helper;

internal static class StartupDiagnostics
{
    private static readonly object Gate = new();
    private static readonly string Path = System.IO.Path.Combine(
        System.IO.Path.GetTempPath(), "UnipusAI.Helper-startup.log");

    public static void Write(string stage, Exception? error = null)
    {
        try
        {
            lock (Gate)
            {
                File.AppendAllText(Path, $"{DateTimeOffset.Now:O} {stage}\n{error}\n");
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
