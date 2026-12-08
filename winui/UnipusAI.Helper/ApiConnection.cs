using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text.Json.Nodes;

namespace UnipusAI.Helper;

public sealed class ApiConnection : IDisposable
{
    private readonly HttpClient _client;

    private ApiConnection(Uri baseUri, string token)
    {
        _client = new HttpClient { BaseAddress = baseUri, Timeout = TimeSpan.FromSeconds(30) };
        _client.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", token);
    }

    public static ApiConnection FromArguments(string[] args)
    {
        string? baseUrl = null;
        string? token = null;
        for (var i = 1; i < args.Length - 1; i++)
        {
            if (args[i] == "--api-base") baseUrl = args[++i];
            else if (args[i] == "--api-token") token = args[++i];
        }

        if (string.IsNullOrWhiteSpace(baseUrl) || string.IsNullOrWhiteSpace(token)
            || !Uri.TryCreate(baseUrl, UriKind.Absolute, out var uri)
            || uri.Scheme != Uri.UriSchemeHttp
            || uri.Host != "127.0.0.1")
        {
            throw new ArgumentException("无法连接本地工作台服务。请从主程序启动界面。");
        }

        return new ApiConnection(uri, token);
    }

    public async Task<JsonNode?> GetAsync(string path)
    {
        using var response = await _client.GetAsync(path);
        response.EnsureSuccessStatusCode();
        return JsonNode.Parse(await response.Content.ReadAsStringAsync());
    }

    public async Task<JsonNode?> PostAsync(string path, object data)
    {
        using var response = await _client.PostAsJsonAsync(path, data);
        response.EnsureSuccessStatusCode();
        return JsonNode.Parse(await response.Content.ReadAsStringAsync());
    }

    public void Dispose() => _client.Dispose();
}
