using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

namespace AsystentUcznia
{
    internal static class NativeMethods
    {
        public const int WS_EX_TRANSPARENT = 0x00000020;
        public const int WS_EX_LAYERED = 0x00080000;
        public const int WS_EX_TOOLWINDOW = 0x00000080;
        public const int WS_EX_TOPMOST = 0x00000008;
        public const int WS_EX_NOACTIVATE = 0x08000000;

        [StructLayout(LayoutKind.Sequential)]
        public struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [DllImport("user32.dll")]
        public static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool SetProcessDPIAware();
    }

    internal sealed class HighlightOverlayForm : Form
    {
        private readonly System.Windows.Forms.Timer _animTimer;
        private int _elapsedMs;
        private const int DurationMs = 4000;
        private Point _targetCenter;
        private string _targetLabel = string.Empty;
        private double _phase;

        public HighlightOverlayForm()
        {
            FormBorderStyle = FormBorderStyle.None;
            ShowInTaskbar = false;
            TopMost = true;
            StartPosition = FormStartPosition.Manual;
            BackColor = Color.Magenta;
            TransparencyKey = Color.Magenta;
            DoubleBuffered = true;
            Bounds = SystemInformation.VirtualScreen;

            _animTimer = new System.Windows.Forms.Timer();
            _animTimer.Interval = 33;
            _animTimer.Tick += OnAnimTick;
        }

        protected override CreateParams CreateParams
        {
            get
            {
                CreateParams cp = base.CreateParams;
                cp.ExStyle |= NativeMethods.WS_EX_TRANSPARENT
                            | NativeMethods.WS_EX_LAYERED
                            | NativeMethods.WS_EX_TOOLWINDOW
                            | NativeMethods.WS_EX_TOPMOST
                            | NativeMethods.WS_EX_NOACTIVATE;
                return cp;
            }
        }

        protected override bool ShowWithoutActivation
        {
            get { return true; }
        }

        public void ShowTarget(Point screenPoint, string label)
        {
            Bounds = SystemInformation.VirtualScreen;
            _targetCenter = screenPoint;
            _targetLabel = label ?? string.Empty;
            _elapsedMs = 0;
            _phase = 0;

            if (!Visible)
            {
                Show();
            }
            _animTimer.Start();
            Invalidate();
        }

        private void OnAnimTick(object sender, EventArgs e)
        {
            _elapsedMs += _animTimer.Interval;
            _phase += 0.22;
            if (_elapsedMs >= DurationMs)
            {
                _animTimer.Stop();
                Hide();
                return;
            }
            Invalidate();
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_elapsedMs >= DurationMs) return;

            Graphics g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;

            int localX = _targetCenter.X - Bounds.Left;
            int localY = _targetCenter.Y - Bounds.Top;

            double pulse = (Math.Sin(_phase) + 1.0) * 0.5;
            float outerRadius = (float)(26.0 + pulse * 16.0);
            float innerRadius = (float)(16.0 + pulse * 5.0);

            int alphaOuter = (int)(110 + pulse * 70);
            int alphaRing = (int)(200 + pulse * 55);

            using (SolidBrush fillBrush = new SolidBrush(Color.FromArgb(alphaOuter, 239, 68, 68)))
            {
                g.FillEllipse(fillBrush, localX - outerRadius, localY - outerRadius, outerRadius * 2f, outerRadius * 2f);
            }

            using (Pen outerPen = new Pen(Color.FromArgb(alphaRing, 220, 38, 38), 4.5f))
            {
                g.DrawEllipse(outerPen, localX - outerRadius, localY - outerRadius, outerRadius * 2f, outerRadius * 2f);
            }

            using (Pen innerPen = new Pen(Color.FromArgb(245, 255, 255, 255), 2.5f))
            {
                g.DrawEllipse(innerPen, localX - innerRadius, localY - innerRadius, innerRadius * 2f, innerRadius * 2f);
            }

            if (!string.IsNullOrEmpty(_targetLabel))
            {
                using (Font font = new Font("Segoe UI", 10f, FontStyle.Bold))
                {
                    SizeF textSize = g.MeasureString(_targetLabel, font);
                    float boxW = textSize.Width + 16f;
                    float boxH = textSize.Height + 8f;
                    float boxX = Math.Max(8f, Math.Min(Bounds.Width - boxW - 8f, localX - boxW / 2f));
                    float boxY = localY + outerRadius + 8f;
                    if (boxY + boxH > Bounds.Height - 8f)
                    {
                        boxY = Math.Max(8f, localY - outerRadius - boxH - 8f);
                    }

                    using (SolidBrush bgBrush = new SolidBrush(Color.FromArgb(230, 185, 28, 28)))
                    using (SolidBrush txtBrush = new SolidBrush(Color.White))
                    {
                        g.FillRectangle(bgBrush, boxX, boxY, boxW, boxH);
                        g.DrawString(_targetLabel, font, txtBrush, boxX + 8f, boxY + 4f);
                    }
                }
            }
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                _animTimer.Stop();
                _animTimer.Dispose();
            }
            base.Dispose(disposing);
        }
    }

    internal sealed class AssistantContext : ApplicationContext
    {
        private readonly HighlightOverlayForm _overlay;
        private readonly NotifyIcon _trayIcon;
        private readonly TcpListener _listener;
        private readonly Thread _serverThread;
        private volatile bool _running = true;
        private readonly int _listenPort = 48123;

        public AssistantContext()
        {
            _overlay = new HighlightOverlayForm();

            ContextMenuStrip menu = new ContextMenuStrip();
            menu.Items.Add("Testuj wskazanie (Plik)", null, delegate { TriggerPoint("plik"); });
            menu.Items.Add("Zakończ Asystenta", null, delegate { ExitApp(); });

            _trayIcon = new NotifyIcon();
            _trayIcon.Icon = SystemIcons.Information;
            _trayIcon.Text = "Asystent Ucznia (Wizualne Pogotowie :48123)";
            _trayIcon.ContextMenuStrip = menu;
            _trayIcon.Visible = true;

            _listener = new TcpListener(IPAddress.Loopback, _listenPort);
            _listener.Start();

            _serverThread = new Thread(ServerLoop);
            _serverThread.IsBackground = true;
            _serverThread.Start();
        }

        private void ExitApp()
        {
            _running = false;
            try { _listener.Stop(); } catch { }
            _trayIcon.Visible = false;
            _trayIcon.Dispose();
            _overlay.Dispose();
            ExitThread();
        }

        private void ServerLoop()
        {
            while (_running)
            {
                try
                {
                    TcpClient client = _listener.AcceptTcpClient();
                    ThreadPool.QueueUserWorkItem(HandleClient, client);
                }
                catch (SocketException)
                {
                    if (!_running) break;
                }
                catch
                {
                    if (!_running) break;
                }
            }
        }

        private void HandleClient(object state)
        {
            TcpClient client = state as TcpClient;
            if (client == null) return;

            try
            {
                client.ReceiveTimeout = 2000;
                client.SendTimeout = 2000;
                using (NetworkStream stream = client.GetStream())
                {
                    byte[] buffer = new byte[4096];
                    int read = stream.Read(buffer, 0, buffer.Length);
                    if (read <= 0) return;

                    string rawReq = Encoding.UTF8.GetString(buffer, 0, read);
                    string[] lines = rawReq.Split(new[] { "\r\n", "\n" }, StringSplitOptions.None);
                    string requestLine = lines.Length > 0 ? lines[0] : string.Empty;
                    string[] parts = requestLine.Split(' ');
                    string method = parts.Length > 0 ? parts[0].ToUpperInvariant() : "GET";
                    string rawTarget = parts.Length > 1 ? parts[1] : "/";

                    if (method == "OPTIONS")
                    {
                        WriteResponse(stream, 204, "text/plain; charset=utf-8", "");
                        return;
                    }

                    string path = rawTarget;
                    string query = string.Empty;
                    int qIdx = rawTarget.IndexOf('?');
                    if (qIdx >= 0)
                    {
                        path = rawTarget.Substring(0, qIdx);
                        query = rawTarget.Substring(qIdx + 1);
                    }

                    if (path.Equals("/health", StringComparison.OrdinalIgnoreCase))
                    {
                        WriteResponse(stream, 200, "application/json; charset=utf-8", "{\"ok\":true,\"service\":\"AsystentUcznia\",\"port\":48123}");
                        return;
                    }

                    if (path.Equals("/wskaz", StringComparison.OrdinalIgnoreCase))
                    {
                        Dictionary<string, string> qs = ParseQueryString(query);
                        string cel;
                        if (!qs.TryGetValue("cel", out cel) || string.IsNullOrWhiteSpace(cel))
                        {
                            cel = "plik";
                        }
                        TriggerPoint(cel);
                        string safeCel = cel.Replace("\\", "\\\\").Replace("\"", "\\\"");
                        WriteResponse(stream, 200, "application/json; charset=utf-8", "{\"ok\":true,\"cel\":\"" + safeCel + "\"}");
                        return;
                    }

                    WriteResponse(stream, 404, "application/json; charset=utf-8", "{\"ok\":false,\"error\":\"Not Found\"}");
                }
            }
            catch
            {
                // Ignoruj zerwane połączenia lokalne
            }
            finally
            {
                try { client.Close(); } catch { }
            }
        }

        private static Dictionary<string, string> ParseQueryString(string query)
        {
            Dictionary<string, string> result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            if (string.IsNullOrEmpty(query)) return result;

            foreach (string pair in query.Split('&'))
            {
                if (string.IsNullOrEmpty(pair)) continue;
                int eq = pair.IndexOf('=');
                if (eq < 0)
                {
                    result[Uri.UnescapeDataString(pair.Replace('+', ' '))] = string.Empty;
                }
                else
                {
                    string k = Uri.UnescapeDataString(pair.Substring(0, eq).Replace('+', ' '));
                    string v = Uri.UnescapeDataString(pair.Substring(eq + 1).Replace('+', ' '));
                    result[k] = v;
                }
            }
            return result;
        }

        private static void WriteResponse(NetworkStream stream, int statusCode, string contentType, string body)
        {
            string statusText = statusCode == 200 ? "OK" : (statusCode == 204 ? "No Content" : "Not Found");
            byte[] bodyBytes = Encoding.UTF8.GetBytes(body ?? string.Empty);
            string headers =
                "HTTP/1.1 " + statusCode + " " + statusText + "\r\n" +
                "Access-Control-Allow-Origin: *\r\n" +
                "Access-Control-Allow-Methods: GET, OPTIONS\r\n" +
                "Access-Control-Allow-Headers: *\r\n" +
                "Content-Type: " + contentType + "\r\n" +
                "Content-Length: " + bodyBytes.Length + "\r\n" +
                "Connection: close\r\n\r\n";
            byte[] headerBytes = Encoding.ASCII.GetBytes(headers);
            stream.Write(headerBytes, 0, headerBytes.Length);
            if (bodyBytes.Length > 0)
            {
                stream.Write(bodyBytes, 0, bodyBytes.Length);
            }
            stream.Flush();
        }

        private void TriggerPoint(string cel)
        {
            if (_overlay.IsDisposed) return;

            if (_overlay.InvokeRequired)
            {
                try
                {
                    _overlay.BeginInvoke(new Action<string>(TriggerPoint), cel);
                }
                catch { }
                return;
            }

            Point pt;
            string label;
            ResolveTargetPoint(cel, out pt, out label);
            _overlay.ShowTarget(pt, label);
        }

        private static void ResolveTargetPoint(string cel, out Point point, out string label)
        {
            string norm = (cel ?? string.Empty).Trim().ToLowerInvariant();

            NativeMethods.RECT fgRect = new NativeMethods.RECT();
            IntPtr fgHwnd = NativeMethods.GetForegroundWindow();
            bool hasFg = fgHwnd != IntPtr.Zero && NativeMethods.GetWindowRect(fgHwnd, out fgRect)
                         && (fgRect.Right - fgRect.Left) > 80 && (fgRect.Bottom - fgRect.Top) > 80;

            Rectangle screen = Screen.PrimaryScreen != null
                ? Screen.PrimaryScreen.Bounds
                : new Rectangle(0, 0, 1920, 1080);

            if (!hasFg)
            {
                fgRect = new NativeMethods.RECT
                {
                    Left = screen.Left,
                    Top = screen.Top,
                    Right = screen.Right,
                    Bottom = screen.Bottom
                };
            }

            if (norm == "plik" || norm == "zapisz" || norm == "save" || norm == "zapisz_plik")
            {
                point = new Point(fgRect.Left + 34, fgRect.Top + 48);
                label = "Menu Plik / Zapisz";
                return;
            }
            if (norm == "cofnij" || norm == "undo" || norm == "cofnij_blad")
            {
                point = new Point(fgRect.Left + 104, fgRect.Top + 22);
                label = "Cofnij (Ctrl + Z)";
                return;
            }
            if (norm == "pasek_zadan" || norm == "pasek zadań" || norm == "taskbar" || norm == "zniknelo_okno" || norm == "okno")
            {
                point = new Point(screen.Left + screen.Width / 2, screen.Bottom - 24);
                label = "Pasek zadań (kliknij ikonę programu)";
                return;
            }
            if (norm == "polskie_znaki" || norm == "jezyk" || norm == "klawiatura")
            {
                point = new Point(screen.Right - 135, screen.Bottom - 24);
                label = "Układ klawiatury (POL)";
                return;
            }
            if (norm == "caps_lock" || norm == "wielkie_litery")
            {
                point = new Point(fgRect.Left + (fgRect.Right - fgRect.Left) / 2, fgRect.Top + 96);
                label = "Sprawdź Caps Lock";
                return;
            }

            point = new Point(fgRect.Left + 64, fgRect.Top + 64);
            label = string.IsNullOrWhiteSpace(cel) ? "Wskazany punkt" : cel;
        }
    }

    internal static class Program
    {
        private const string MutexName = @"Local\TablicaAsystentUcznia_v1";
        private const string RunRegPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
        private const string RunValueName = "AsystentUcznia";

        [STAThread]
        private static void Main(string[] args)
        {
            NativeMethods.SetProcessDPIAware();

            bool isAutostart = false;
            foreach (string arg in args)
            {
                if (string.Equals(arg, "--autostart", StringComparison.OrdinalIgnoreCase))
                {
                    isAutostart = true;
                }
            }

            if (!isAutostart)
            {
                try
                {
                    if (EnsureInstalledAndRegistered())
                    {
                        return;
                    }
                }
                catch
                {
                    // W razie błędu instalacji kontynuuj z bieżącej lokalizacji
                }
            }
            else
            {
                RegisterAutostart(Application.ExecutablePath);
            }

            bool createdNew;
            using (Mutex mutex = new Mutex(true, MutexName, out createdNew))
            {
                if (!createdNew)
                {
                    return;
                }

                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                Application.Run(new AssistantContext());
            }
        }

        private static bool EnsureInstalledAndRegistered()
        {
            string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (string.IsNullOrEmpty(localAppData)) return false;

            string targetDir = Path.Combine(localAppData, "AsystentUcznia");
            string targetExe = Path.Combine(targetDir, "AsystentUcznia.exe");
            string currentExe = Application.ExecutablePath;

            RegisterAutostart(targetExe);

            if (string.Equals(Path.GetFullPath(currentExe), Path.GetFullPath(targetExe), StringComparison.OrdinalIgnoreCase))
            {
                return false;
            }

            Directory.CreateDirectory(targetDir);
            try
            {
                File.Copy(currentExe, targetExe, true);
            }
            catch
            {
                // Jeśli kopia już działa w tle, uruchomione okno i tak pozostaje aktywne
                return false;
            }

            ProcessStartInfo psi = new ProcessStartInfo(targetExe, "--autostart");
            psi.UseShellExecute = false;
            Process.Start(psi);
            return true;
        }

        private static void RegisterAutostart(string exePath)
        {
            try
            {
                using (RegistryKey key = Registry.CurrentUser.CreateSubKey(RunRegPath))
                {
                    if (key != null)
                    {
                        key.SetValue(RunValueName, "\"" + exePath + "\" --autostart", RegistryValueKind.String);
                    }
                }
            }
            catch
            {
                // Ignoruj ewentualną blokadę rejestru
            }
        }
    }
}
