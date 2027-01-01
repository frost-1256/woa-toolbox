using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace WoaToolbox.Core;

public sealed class BridgeException(string message, int code = -32000) : Exception(message)
{
    public int Code { get; } = code;
}

/// <summary>
/// Async newline-delimited JSON-RPC 2.0 client communicating with <c>woa-toolbox-bridge.exe</c>.
/// </summary>
public sealed class BridgeClient : IAsyncDisposable
{
    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        PropertyNameCaseInsensitive = true
    };

    private readonly Process _process;
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly ConcurrentDictionary<long, TaskCompletionSource<JsonElement>> _pending = new();
    private readonly CancellationTokenSource _cts = new();
    private readonly Task _readTask;
    private readonly Task _stderrTask;
    private readonly ConcurrentQueue<string> _stderrTail = new();
    private long _nextId;

    public event Action<ProgressEventDto>? ProgressReceived;
    public event Action<CompletedEventDto>? OperationCompleted;

    private BridgeClient(Process process)
    {
        _process = process;
        _readTask = Task.Run(() => ReadStdoutLoopAsync(_cts.Token));
        _stderrTask = Task.Run(() => ReadStderrLoopAsync(_cts.Token));
    }

    public static string LocateBridgeBinary(string? explicitPath = null)
    {
        if (!string.IsNullOrWhiteSpace(explicitPath) && File.Exists(explicitPath))
        {
            return explicitPath;
        }

        var baseDir = AppContext.BaseDirectory;
        var candidates = new List<string>
        {
            Path.Combine(baseDir, "woa-toolbox-bridge.exe"),
            Path.Combine(baseDir, "bridge", "woa-toolbox-bridge.exe")
        };

        var dir = new DirectoryInfo(baseDir);
        for (var i = 0; i < 8 && dir is not null; i++, dir = dir.Parent)
        {
            candidates.Add(Path.Combine(dir.FullName, "target", "release", "woa-toolbox-bridge.exe"));
            candidates.Add(Path.Combine(dir.FullName, "target", "debug", "woa-toolbox-bridge.exe"));
        }

        foreach (var path in candidates)
        {
            if (File.Exists(path))
            {
                return path;
            }
        }

        throw new FileNotFoundException(
            "woa-toolbox-bridge.exe が見つかりません。先に `cargo build -p woa-bridge --release` を実行してください。");
    }

    public static BridgeClient Start(bool demo = false, string? dataDir = null, string? bridgeExePath = null)
    {
        var exe = LocateBridgeBinary(bridgeExePath);
        var psi = new ProcessStartInfo
        {
            FileName = exe,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(false),
            StandardOutputEncoding = new UTF8Encoding(false),
            StandardErrorEncoding = new UTF8Encoding(false)
        };
        if (demo)
        {
            psi.ArgumentList.Add("--demo");
        }
        if (!string.IsNullOrWhiteSpace(dataDir))
        {
            psi.ArgumentList.Add("--data-dir");
            psi.ArgumentList.Add(dataDir);
        }

        var process = Process.Start(psi) ?? throw new InvalidOperationException("woa-toolbox-bridge を起動できませんでした。");
        return new BridgeClient(process);
    }

    public async Task<T> CallAsync<T>(string method, object? parameters = null, CancellationToken ct = default)
    {
        var id = Interlocked.Increment(ref _nextId);
        var tcs = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        _pending[id] = tcs;

        using var reg = ct.Register(() =>
        {
            if (_pending.TryRemove(id, out var waiting))
            {
                waiting.TrySetCanceled(ct);
            }
        });

        var payload = JsonSerializer.Serialize(new
        {
            jsonrpc = "2.0",
            id,
            method,
            @params = parameters ?? new { }
        });

        await _writeLock.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            await _process.StandardInput.WriteLineAsync(payload.AsMemory(), ct).ConfigureAwait(false);
            await _process.StandardInput.FlushAsync(ct).ConfigureAwait(false);
        }
        catch
        {
            _pending.TryRemove(id, out _);
            throw;
        }
        finally
        {
            _writeLock.Release();
        }

        var result = await tcs.Task.ConfigureAwait(false);
        var parsed = result.Deserialize<T>(JsonOpts);
        return parsed ?? throw new BridgeException($"応答の解釈に失敗しました: {method}");
    }

    private async Task ReadStdoutLoopAsync(CancellationToken ct)
    {
        try
        {
            while (!ct.IsCancellationRequested)
            {
                var line = await _process.StandardOutput.ReadLineAsync(ct).ConfigureAwait(false);
                if (line is null)
                {
                    break;
                }
                if (string.IsNullOrWhiteSpace(line))
                {
                    continue;
                }
                HandleIncomingLine(line);
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            FailAllPending(new BridgeException($"ブリッジ通信エラー: {ex.Message}"));
            return;
        }

        var tail = string.Join(" | ", _stderrTail);
        var reason = string.IsNullOrWhiteSpace(tail)
            ? "woa-toolbox-bridge プロセスが終了しました。"
            : $"woa-toolbox-bridge プロセスが終了しました: {tail}";
        FailAllPending(new BridgeException(reason));
    }

    private async Task ReadStderrLoopAsync(CancellationToken ct)
    {
        try
        {
            while (!ct.IsCancellationRequested)
            {
                var line = await _process.StandardError.ReadLineAsync(ct).ConfigureAwait(false);
                if (line is null)
                {
                    break;
                }
                _stderrTail.Enqueue(line);
                while (_stderrTail.Count > 20)
                {
                    _stderrTail.TryDequeue(out _);
                }
            }
        }
        catch
        {
        }
    }

    private void HandleIncomingLine(string line)
    {
        using var doc = JsonDocument.Parse(line);
        var root = doc.RootElement;

        if (root.TryGetProperty("id", out var idEl) && idEl.ValueKind == JsonValueKind.Number)
        {
            var id = idEl.GetInt64();
            if (!_pending.TryRemove(id, out var tcs))
            {
                return;
            }
            if (root.TryGetProperty("error", out var errEl))
            {
                var code = errEl.TryGetProperty("code", out var c) ? c.GetInt32() : -32000;
                var msg = errEl.TryGetProperty("message", out var m) ? m.GetString() ?? "Unknown error" : "Unknown error";
                tcs.TrySetException(new BridgeException(msg, code));
                return;
            }
            if (root.TryGetProperty("result", out var resEl))
            {
                tcs.TrySetResult(resEl.Clone());
                return;
            }
            tcs.TrySetException(new BridgeException("不正な JSON-RPC 応答を受信しました。"));
            return;
        }

        if (root.TryGetProperty("method", out var methodEl) && root.TryGetProperty("params", out var paramsEl))
        {
            var method = methodEl.GetString();
            if (method == "event/progress")
            {
                var ev = paramsEl.Deserialize<ProgressEventDto>(JsonOpts);
                if (ev is not null)
                {
                    ProgressReceived?.Invoke(ev);
                }
            }
            else if (method == "event/completed")
            {
                var ev = paramsEl.Deserialize<CompletedEventDto>(JsonOpts);
                if (ev is not null)
                {
                    OperationCompleted?.Invoke(ev);
                }
            }
        }
    }

    private void FailAllPending(Exception ex)
    {
        foreach (var kv in _pending)
        {
            if (_pending.TryRemove(kv.Key, out var tcs))
            {
                tcs.TrySetException(ex);
            }
        }
    }

    public async ValueTask DisposeAsync()
    {
        _cts.Cancel();
        try
        {
            _process.StandardInput.Close();
        }
        catch
        {
        }
        try
        {
            if (!_process.HasExited)
            {
                if (!_process.WaitForExit(1500))
                {
                    _process.Kill(entireProcessTree: true);
                }
            }
        }
        catch
        {
        }
        try
        {
            await Task.WhenAll(_readTask, _stderrTask).ConfigureAwait(false);
        }
        catch
        {
        }
        _process.Dispose();
        _writeLock.Dispose();
        _cts.Dispose();
    }
}
