using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using DesktopBar.Interop;

namespace DesktopBar.Services
{
    internal static class NativeTemperatureSetup
    {
        private const string InstallerUrl = "https://github.com/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe";
        private const string ReleaseApiUrl = "https://api.github.com/repos/namazso/PawnIO.Setup/releases/latest";
        private const string InstallerPublisher = "namazso.eu";
        private const int MaxInstallerBytes = 32 * 1024 * 1024;
        private const string TaskName = "YukiDeskTctlSlave";
        private static int _installing;
        private static readonly string CachedInstaller = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "YukiDesk", "Downloads", "PawnIO_setup.exe");

        internal static bool IsInstalling => Volatile.Read(ref _installing) != 0;
        internal static bool HasReading => TemperatureSlave.IsFresh || PawnIoTctl.IsAvailable;
        internal static bool HasCachedInstaller => File.Exists(CachedInstaller)
            && DateTime.UtcNow - File.GetLastWriteTimeUtc(CachedInstaller) < TimeSpan.FromDays(7);
        internal static bool IsInstalled => File.Exists(Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "PawnIO", "PawnIOLib.dll"));

        // 返回空值代表已取得读数。只有用户触发安装时才下载或请求提权。
        internal static async Task<string> EnableAsync(IProgress<string> progress, CancellationToken cancellation = default,
            string localInstaller = null)
        {
            if (Interlocked.Exchange(ref _installing, 1) != 0)
                return "另一个窗口正在配置温度组件。";

            string setup = null;
            bool usingCache = false;
            bool signatureVerified = false;
            try
            {
                if (HasReading) return null;
                string exe = Environment.ProcessPath;
                if (string.IsNullOrWhiteSpace(exe) || !File.Exists(exe))
                    throw new FileNotFoundException("无法定位 YukiDesk.exe。");

                if (!IsInstalled)
                {
                    setup = Path.Combine(Path.GetTempPath(), $"YukiDesk-PawnIO-{Guid.NewGuid():N}.exe");
                    usingCache = localInstaller == null && HasCachedInstaller;
                    if (usingCache) localInstaller = CachedInstaller;
                    if (localInstaller == null)
                        await DownloadInstallerAsync(setup, progress, cancellation).ConfigureAwait(false);
                    else
                        await CopyInstallerAsync(localInstaller, setup, cancellation).ConfigureAwait(false);

                    using var installerLock = File.Open(setup, FileMode.Open, FileAccess.Read, FileShare.Read);
                    ValidateInstallerSize(installerLock.Length);
                    progress.Report("正在验证 PawnIO 数字签名…");
                    await Task.Run(() => VerifyInstaller(setup), cancellation).ConfigureAwait(false);
                    signatureVerified = true;
                    if (localInstaller == null) CacheVerifiedInstaller(setup);

                    progress.Report("请在 Windows 弹出的窗口中完成 PawnIO 安装。");
                    cancellation.ThrowIfCancellationRequested();
                    var installer = new ProcessStartInfo(setup) { UseShellExecute = true, Verb = "runas" };
                    int exitCode = await RunAsync(installer).ConfigureAwait(false);
                    if (exitCode != 0 || !IsInstalled)
                        return "PawnIO 安装未完成，可以重新尝试。";
                }

                progress.Report("正在配置温度监测。Windows 可能会请求管理员授权。");
                cancellation.ThrowIfCancellationRequested();
                // 直接启动安装器与系统任务工具，提权流程不执行临时脚本。
                string[] createArguments = {
                    "/Create", "/F", "/TN", TaskName, "/TR", $"\"{exe}\" --tempslave",
                    "/SC", "ONLOGON", "/RL", "HIGHEST"
                };
                int taskResult = await RunTaskAsync(false, createArguments).ConfigureAwait(false);
                if (taskResult != 0)
                    taskResult = await RunTaskAsync(true, createArguments).ConfigureAwait(false);
                if (taskResult != 0) return "无法创建温度监测任务，可以重新尝试。";
                int startResult = await RunTaskAsync(false, "/Run", "/TN", TaskName).ConfigureAwait(false);
                if (startResult != 0)
                    startResult = await RunTaskAsync(true, "/Run", "/TN", TaskName).ConfigureAwait(false);
                if (startResult != 0) return "无法启动温度监测任务，可以重新尝试。";

                progress.Report("正在检测原生 CPU 温度读数…");
                PawnIoTctl.InvalidateProbe();
                for (int attempt = 0; attempt < 6 && !HasReading; attempt++)
                    await Task.Delay(800).ConfigureAwait(false);

                return HasReading ? null : "已配置温度组件，暂未收到读数。可以稍后重新检测。";
            }
            catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
            {
                return "已取消温度组件设置。";
            }
            catch (HttpRequestException ex)
            {
                App.Log("下载 PawnIO 失败: " + ex);
                return "连接 GitHub 下载 PawnIO 失败。可重试，或通过「从本地安装包安装」选择官方安装包。";
            }
            catch (Win32Exception ex) when (ex.NativeErrorCode == 1223)
            {
                return "已取消管理员授权，可以重新尝试。";
            }
            catch (Exception ex) when (usingCache && !signatureVerified
                && ex is IOException or UnauthorizedAccessException or System.Security.Cryptography.CryptographicException)
            {
                App.Log("已下载的 PawnIO 缓存无法使用: " + ex);
                try { File.Delete(CachedInstaller); }
                catch (Exception cleanup) when (cleanup is IOException or UnauthorizedAccessException)
                { App.Log("清理 PawnIO 缓存失败: " + cleanup.Message); }
                return "已下载的 PawnIO 安装包无法验证。请重新下载，或从本地选择官方安装包。";
            }
            catch (Exception ex)
            {
                App.Log("配置 PawnIO 失败: " + ex);
                return "未能配置温度组件。 " + ex.Message;
            }
            finally
            {
                if (setup != null)
                {
                    try { File.Delete(setup); }
                    catch (IOException ex) { App.Log("清理 PawnIO 安装包失败: " + ex.Message); }
                    catch (UnauthorizedAccessException ex) { App.Log("清理 PawnIO 安装包失败: " + ex.Message); }
                }
                Volatile.Write(ref _installing, 0);
            }
        }

        private static void CacheVerifiedInstaller(string source)
        {
            try
            {
                Directory.CreateDirectory(Path.GetDirectoryName(CachedInstaller));
                File.Copy(source, CachedInstaller, overwrite: true);
                File.SetLastWriteTimeUtc(CachedInstaller, DateTime.UtcNow);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                App.Log("缓存 PawnIO 安装包失败: " + ex.Message);
            }
        }

        private static async Task DownloadInstallerAsync(string destination, IProgress<string> progress,
            CancellationToken cancellation)
        {
            progress.Report("正在下载 PawnIO…");
            using var http = new HttpClient { Timeout = TimeSpan.FromSeconds(12), MaxResponseContentBufferSize = MaxInstallerBytes };
            http.DefaultRequestHeaders.UserAgent.ParseAdd("YukiDesk");
            byte[] data;
            try
            {
                data = await http.GetByteArrayAsync(InstallerUrl, cancellation).ConfigureAwait(false);
            }
            catch (Exception ex) when (!cancellation.IsCancellationRequested && ex is HttpRequestException or OperationCanceledException)
            {
                App.Log("PawnIO 应用内下载失败，改用 Windows HTTPS 下载: " + ex);
                progress.Report("连接不稳定，正在使用 Windows 下载…");
                var url = await FindVersionedInstallerAsync(http, cancellation).ConfigureAwait(false);
                await DownloadWithWindowsCurlAsync(destination, url, cancellation).ConfigureAwait(false);
                return;
            }

            ValidateInstallerSize(data.Length);
            await File.WriteAllBytesAsync(destination, data, cancellation).ConfigureAwait(false);
        }

        private static async Task<string> FindVersionedInstallerAsync(HttpClient http, CancellationToken cancellation)
        {
            using var requestTimeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
            requestTimeout.CancelAfter(TimeSpan.FromSeconds(5));
            try
            {
                using var release = JsonDocument.Parse(await http.GetByteArrayAsync(ReleaseApiUrl, requestTimeout.Token).ConfigureAwait(false));
                if (release.RootElement.TryGetProperty("assets", out var assets) && assets.ValueKind == JsonValueKind.Array)
                {
                    foreach (var asset in assets.EnumerateArray())
                    {
                        if (!asset.TryGetProperty("browser_download_url", out var download) || download.ValueKind != JsonValueKind.String)
                            continue;
                        if (Uri.TryCreate(download.GetString(), UriKind.Absolute, out var url) && url.Scheme == Uri.UriSchemeHttps
                            && url.Host == "github.com" && url.IsDefaultPort && string.IsNullOrEmpty(url.UserInfo)
                            && url.AbsolutePath.StartsWith("/namazso/PawnIO.Setup/releases/download/", StringComparison.Ordinal)
                            && url.AbsolutePath.EndsWith("/PawnIO_setup.exe", StringComparison.Ordinal))
                            return url.AbsoluteUri;
                    }
                }
            }
            catch (Exception ex) when (!cancellation.IsCancellationRequested
                && ex is HttpRequestException or OperationCanceledException or JsonException)
            {
                App.Log("查询 PawnIO 版本下载地址失败: " + ex.Message);
            }
            return InstallerUrl;
        }

        private static async Task DownloadWithWindowsCurlAsync(string destination, string url, CancellationToken cancellation)
        {
            string curl = Path.Combine(Environment.SystemDirectory, "curl.exe");
            if (!File.Exists(curl)) throw new HttpRequestException("系统没有内置 curl。");
            var start = new ProcessStartInfo(curl)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardError = true
            };
            // 使用系统自带程序，忽略 curl 用户配置；所有跳转都保持 HTTPS。
            string[] arguments = [
                "--disable", "--fail", "--silent", "--show-error", "--location", "--max-redirs", "5",
                "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "8", "--max-time", "30",
                "--max-filesize", MaxInstallerBytes.ToString(System.Globalization.CultureInfo.InvariantCulture),
                "--output", destination, url
            ];
            foreach (var argument in arguments) start.ArgumentList.Add(argument);
            cancellation.ThrowIfCancellationRequested();

            Process child;
            try { child = Process.Start(start) ?? throw new HttpRequestException("无法启动内置 curl。"); }
            catch (Win32Exception ex) { throw new HttpRequestException("无法启动内置 curl。", ex); }
            using var process = child;
            var error = process.StandardError.ReadToEndAsync();
            try
            {
                await process.WaitForExitAsync(cancellation).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
                throw;
            }
            if (process.ExitCode != 0)
                throw new HttpRequestException($"Windows curl 返回 {process.ExitCode}：{(await error.ConfigureAwait(false)).Trim()}");
        }

        private static async Task CopyInstallerAsync(string source, string destination, CancellationToken cancellation)
        {
            using var input = new FileStream(source, FileMode.Open, FileAccess.Read, FileShare.Read, 65536, useAsync: true);
            ValidateInstallerSize(input.Length);
            using var output = new FileStream(destination, FileMode.CreateNew, FileAccess.Write, FileShare.None, 65536, useAsync: true);
            await input.CopyToAsync(output, cancellation).ConfigureAwait(false);
        }

        private static void ValidateInstallerSize(long size)
        {
            if (size < 100 * 1024 || size > MaxInstallerBytes)
                throw new IOException("PawnIO 安装包大小异常，请重新下载官方安装包。");
        }

        private static void VerifyInstaller(string path)
        {
            if (!NativeMethods.VerifyAuthenticodeSignature(path))
                throw new IOException("无法验证 PawnIO 安装包的数字签名。");
            using var signer = X509Certificate.CreateFromSignedFile(path);
            using var certificate = new X509Certificate2(signer);
            if (!string.Equals(certificate.GetNameInfo(X509NameType.SimpleName, false), InstallerPublisher,
                StringComparison.OrdinalIgnoreCase))
                throw new IOException("这个安装包的签名发布者与 PawnIO 不符。请选择官方安装包。");
        }

        private static Task<int> RunTaskAsync(bool elevate, params string[] arguments)
        {
            var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "schtasks.exe"))
            {
                UseShellExecute = elevate,
                CreateNoWindow = !elevate,
                WindowStyle = ProcessWindowStyle.Hidden
            };
            if (elevate) start.Verb = "runas";
            foreach (var argument in arguments) start.ArgumentList.Add(argument);
            return RunAsync(start);
        }

        private static async Task<int> RunAsync(ProcessStartInfo start)
        {
            using var process = Process.Start(start) ?? throw new IOException("无法启动 " + Path.GetFileName(start.FileName));
            await process.WaitForExitAsync().ConfigureAwait(false);
            return process.ExitCode;
        }
    }
}
