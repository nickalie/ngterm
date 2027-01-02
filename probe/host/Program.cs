// PROBE 2940: two WebView2 controls in one window, with no ngterm and no wry. Text goes into the one that stays while
// the other one goes. host.exe OUT ROUNDS SECONDS
using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

static class Host
{
    const string Page = "<!doctype html><title>p</title><body style='margin:0'><textarea id=f style='width:100%;height:90vh'></textarea><script>"
        + "const say=()=>chrome.webview.postMessage(JSON.stringify({text:f.value,focused:document.hasFocus()}));"
        + "addEventListener('focus',say);addEventListener('input',say);f.focus();say();</script>";

    [StructLayout(LayoutKind.Sequential)]
    struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)]
    struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)]
    struct Union { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)]
    struct INPUT { public uint type; public Union u; }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint period);

    static INPUT Key(ushort vk, ushort scan, uint flags) =>
        new() { type = 1, u = new Union { ki = new KEYBDINPUT { wVk = vk, wScan = scan, dwFlags = flags } } };

    static void Type(string text, bool packets)
    {
        var inputs = new List<INPUT>();
        foreach (var c in text)
            foreach (var up in new uint[] { 0, 2 })
                inputs.Add(packets ? Key(0, c, 4 | up) : Key(char.ToUpperInvariant(c), 0, up));
        if (SendInput((uint)inputs.Count, inputs.ToArray(), Marshal.SizeOf<INPUT>()) != inputs.Count)
            throw new Exception($"SendInput {Marshal.GetLastWin32Error()}");
    }

    sealed class Web
    {
        public WebView2 View;
        public volatile string Text = "";
        public volatile bool Focused;
    }

    static async Task<Web> Open(Form form, CoreWebView2Environment environment, int left)
    {
        var web = new Web { View = new WebView2 { Left = left, Top = 0, Width = 380, Height = 400 } };
        form.Controls.Add(web.View);
        await web.View.EnsureCoreWebView2Async(environment);
        web.View.CoreWebView2.WebMessageReceived += (_, e) =>
        {
            using var state = JsonDocument.Parse(e.TryGetWebMessageAsString());
            web.Focused = state.RootElement.GetProperty("focused").GetBoolean();
            web.Text = state.RootElement.GetProperty("text").GetString();
        };
        web.View.CoreWebView2.NavigateToString(Page);
        return web;
    }

    static bool Until(Func<bool> check, int milliseconds)
    {
        var end = Environment.TickCount64 + milliseconds;
        while (!check()) { if (Environment.TickCount64 > end) return false; Thread.Sleep(5); }
        return true;
    }

    static void Rounds(Form form, CoreWebView2Environment environment, string path, int rounds, int seconds)
    {
        T On<T>(Func<T> work) => (T)form.Invoke(work);
        void Focus(Web web)
        {
            On(() => web.View.Focus());
            if (!Until(() => web.Focused, 5000)) throw new Exception("no focus");
        }
        form.Invoke(() => { SetForegroundWindow(form.Handle); });
        foreach (var (closes, packets) in new[] { (true, true), (true, false), (false, true) })
        {
            var name = $"host-{(closes ? "closes" : "stays")}-{(packets ? "packets" : "keys")}";
            var end = Environment.TickCount64 + seconds * 1000L;
            int wrong = 0, done = 0;
            for (; done < rounds && Environment.TickCount64 < end; done++)
            {
                Web staying = null, closing = null;
                string typed = "", got = "", error = null;
                try
                {
                    staying = On(() => Open(form, environment, 0)).GetAwaiter().GetResult();
                    closing = On(() => Open(form, environment, 390)).GetAwaiter().GetResult();
                    Thread.Sleep(150);
                    Focus(closing);
                    Type("abc", packets);
                    Until(() => closing.Text == "abc", 3000);
                    closing.Focused = false;
                    Focus(staying);
                    var word = "t" + Guid.NewGuid().ToString("N")[..7] + "x";
                    typed = word + "0123456789abkjh";
                    var view = closing.View;
                    Type(word, packets);
                    if (closes) form.BeginInvoke(() => { form.Controls.Remove(view); view.Dispose(); });
                    Thread.Sleep(3);
                    foreach (var c in typed[word.Length..]) { Type(c.ToString(), packets); Thread.Sleep(2); }
                    Until(() => staying.Text.Length >= typed.Length, 4000);
                    got = staying.Text;
                    if (got != typed) error = string.Concat(got.Order()) == string.Concat(typed.Order()) ? "order" : "other";
                }
                catch (Exception exception) { error = exception.GetType().Name + " " + exception.Message; }
                if (error != null) wrong++;
                File.AppendAllText(path, JsonSerializer.Serialize(new { @case = name, round = done, ok = error == null, want = typed,
                    error = error == null ? null : $"{error}: got '{got}'", logs = new { foreground = GetForegroundWindow() == On(() => form.Handle) } }) + "\n");
                form.Invoke(() =>
                {
                    foreach (var web in new[] { staying, closing })
                        if (web != null) { form.Controls.Remove(web.View); web.View.Dispose(); }
                });
            }
            Console.WriteLine($"{name}: {wrong} of {done} wrong");
        }
    }

    [STAThread]
    static int Main(string[] args)
    {
        timeBeginPeriod(1);
        var code = 0;
        var form = new Form { Width = 800, Height = 500, Text = "host", TopMost = true };
        form.Shown += async (_, _) =>
        {
            try
            {
                var environment = await CoreWebView2Environment.CreateAsync(null, Directory.CreateTempSubdirectory().FullName);
                await Task.Run(() => Rounds(form, environment, args[0], int.Parse(args[1]), int.Parse(args[2])));
            }
            catch (Exception exception) { Console.WriteLine(exception); code = 1; }
            form.Close();
        };
        Application.Run(form);
        return code;
    }
}
