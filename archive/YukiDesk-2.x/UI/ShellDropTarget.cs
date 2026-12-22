using System;
using System.Runtime.CompilerServices;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Media3D;
using System.Windows.Threading;
using DesktopBar.Interop;
using IDataObject = System.Runtime.InteropServices.ComTypes.IDataObject;

namespace DesktopBar.UI
{
    // 注册原生 OLE 目标，让 Windows Shell 收到完整的数据对象及其异步传输接口。
    internal sealed class ShellDropTarget : ShellFiles.IDropTarget
    {
        private sealed record Zone(string Path, Action<Action> RunDrop, Action<bool> SetActive, DropFeedback Feedback);

        private static readonly ConditionalWeakTable<HwndSource, ShellDropTarget> Windows = new();
        private static readonly DependencyProperty ZoneProperty = DependencyProperty.RegisterAttached(
            "Zone", typeof(Zone), typeof(ShellDropTarget));

        private readonly HwndSource _source;
        private readonly IntPtr _window;
        private IDataObject _data;
        private Zone _zone;
        private ShellFiles.DropSession _session;
        private bool _registered;
        private bool _dropping;
        private bool _rightDrag;

        private ShellDropTarget(HwndSource source)
        {
            _source = source;
            _window = source.Handle;
            ShellFiles.RegisterDropTarget(_window, this);
            _registered = true;
            _source.AddHook(WindowMessage);
            _source.Disposed += (_, _) => Unregister();
        }

        internal static void Wire(FrameworkElement element, string path, Action<Action> runDrop, Action<bool> setActive,
            FrameworkElement feedbackTarget)
        {
            bool alreadyWired = element.GetValue(ZoneProperty) is Zone;
            if (string.IsNullOrEmpty(path) && !alreadyWired) return;
            element.SetValue(ZoneProperty, new Zone(path, runDrop, setActive, new DropFeedback(feedbackTarget ?? element)));
            if (alreadyWired) return;
            element.Loaded += (_, _) => EnsureRegistered(element);
            PresentationSource.AddSourceChangedHandler(element, (_, _) => EnsureRegistered(element));
            EnsureRegistered(element);
        }

        private static void EnsureRegistered(FrameworkElement element)
        {
            if (PresentationSource.FromVisual(element) is not HwndSource source || source.IsDisposed) return;
            try { Windows.GetValue(source, value => new ShellDropTarget(value)); }
            catch (Exception ex) { App.Log("无法注册 Windows 文件拖放: " + ex.Message); }
        }

        private IntPtr WindowMessage(IntPtr hwnd, int message, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            const int Destroy = 0x02;
            if (message == Destroy) Unregister();
            return IntPtr.Zero;
        }

        private void Unregister()
        {
            if (!_registered) return;
            _registered = false;
            try { DragLeave(); }
            finally { ShellFiles.UnregisterDropTarget(_window); }
        }

        private Zone HitTest(ShellFiles.ScreenPoint point)
        {
            if (_source.RootVisual is not UIElement root || !root.IsVisible) return null;
            var local = root.PointFromScreen(new Point(point.X, point.Y));
            var element = root.InputHitTest(local) as DependencyObject;
            while (element != null)
            {
                if (element.GetValue(ZoneProperty) is Zone zone) return string.IsNullOrEmpty(zone.Path) ? null : zone;
                element = element switch
                {
                    Visual or Visual3D => VisualTreeHelper.GetParent(element),
                    FrameworkContentElement content => content.Parent,
                    _ => null
                };
            }
            return null;
        }

        // 只向 Shell 表达默认意图。保留数据源允许的操作、右键菜单和用户显式按下的修饰键。
        internal static uint FolderKeys(uint keys, uint effects, bool copy, bool rightDrag, string path)
        {
            const uint right = 2, shift = 4, control = 8, alt = 32;
            const uint canCopy = 1, canMove = 2;
            if (path == null || path == ShellFiles.RecycleBin || rightDrag || (keys & (right | shift | control | alt)) != 0)
                return keys;
            if ((effects & (copy ? canCopy : canMove)) == 0) return keys;
            return keys | (copy ? control : shift);
        }

        private uint EffectiveKeys(uint keys, uint effects, Zone zone)
            => FolderKeys(keys, effects, App.Settings.CopyOnFolderDrop, _rightDrag, zone?.Path);

        private uint UpdateTarget(uint keys, ShellFiles.ScreenPoint point, uint effects)
        {
            var zone = _data != null ? HitTest(point) : null;
            keys = EffectiveKeys(keys, effects, zone);
            if (ReferenceEquals(zone, _zone))
                return _session?.Over(keys, point, effects) ?? 0;

            EndSession();
            _zone = zone;
            if (zone == null) return 0;
            _session = ShellFiles.DropSession.Create(_window, zone.Path, _data);
            zone.SetActive(true);
            return _session.Enter(keys, point, effects);
        }

        private void EndSession()
        {
            var session = _session;
            var zone = _zone;
            _session = null;
            _zone = null;
            zone?.Feedback.Clear();
            if (session == null) return;
            try { session.Dispose(); }
            finally { zone.SetActive(false); }
        }

        public int DragEnter(IDataObject data, uint keys, ShellFiles.ScreenPoint point, ref uint effects)
        {
            if (_dropping)
            {
                effects = 0;
                return 0;
            }
            DragLeave();
            _data = data;
            _rightDrag = (keys & 2) != 0;
            return DragOver(keys, point, ref effects);
        }

        public int DragOver(uint keys, ShellFiles.ScreenPoint point, ref uint effects)
        {
            if (_dropping)
            {
                effects = 0;
                return 0;
            }
            try
            {
                effects = UpdateTarget(keys, point, effects);
                _zone?.Feedback.Highlight(effects);
            }
            catch (Exception ex)
            {
                effects = 0;
                var failed = _zone;
                try { EndSession(); }
                catch (Exception cleanup) { App.Log("Windows 无法结束拖动: " + cleanup.Message); }
                _zone = failed;
                failed?.Feedback.Highlight(0);
                App.Log("Windows 无法接收拖动内容: " + ex.Message);
            }
            return 0;
        }

        public int DragLeave()
        {
            _data = null;
            _zone?.Feedback.Clear();
            try { EndSession(); }
            catch (Exception ex) { App.Log("Windows 无法结束拖动: " + ex.Message); }
            return 0;
        }

        public int Drop(IDataObject data, uint keys, ShellFiles.ScreenPoint point, ref uint effects)
        {
            uint allowed = effects;
            effects = 0;
            if (_dropping) return 0;
            Zone target = null;
            try
            {
                _data = data;
                if (!ReferenceEquals(HitTest(point), _zone))
                    UpdateTarget(keys, point, allowed);
                var zone = target = _zone;
                using var session = _session;
                _session = null;
                _zone = null;
                if (session == null) return 0;

                keys = EffectiveKeys(keys, allowed, zone);
                ShellFiles.DropResult performed = default;
                _dropping = true;
                try { zone.RunDrop(() => performed = CompleteDrop(session, _window, zone.Path, keys, point, allowed)); }
                finally
                {
                    _dropping = false;
                    zone.SetActive(false);
                }
                effects = performed.SourceEffect;
                zone.Feedback.Finish(performed.FeedbackEffect, false);
            }
            catch (Exception ex)
            {
                target?.Feedback.Finish(0, true);
                App.Log("Windows 无法完成拖放: " + ex.Message);
            }
            finally { DragLeave(); }
            return 0;
        }

        private static ShellFiles.DropResult CompleteDrop(ShellFiles.DropSession session, IntPtr owner, string path, uint keys,
            ShellFiles.ScreenPoint point, uint allowed)
        {
            using var payload = session.MarshalData();
            if (payload == null) return session.Drop(keys, point, allowed);
            session.Leave();
            var completion = payload.DropAsync(owner, path, session.EnterKeys, keys, point, allowed);
            if (!completion.IsCompleted)
            {
                // OLE still needs the source effect. Pump WPF while the worker waits for the Shell.
                var frame = new DispatcherFrame(exitWhenRequested: false);
                _ = completion.ContinueWith(_ => frame.Continue = false,
                    System.Threading.CancellationToken.None, System.Threading.Tasks.TaskContinuationOptions.ExecuteSynchronously,
                    System.Threading.Tasks.TaskScheduler.Default);
                Dispatcher.PushFrame(frame);
            }
            return completion.GetAwaiter().GetResult();
        }
    }
}
