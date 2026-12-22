using System;
using System.Globalization;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Shapes;
using System.Windows.Threading;
using DesktopBar.Interop;

namespace DesktopBar.UI
{
    internal sealed class ClockTools : StackPanel
    {
        private const string CopyDateTimeLabel = "复制日期时间";
        private readonly TextBlock _zone;
        private readonly TextBlock _monthTitle;
        private readonly TextBlock _timerTitle, _remaining;
        private readonly Button _startFocus, _startBreak;
        private readonly Button _pauseTimer, _extendTimer, _nextTimer, _customTimer, _copyDate, _calendarToggle;
        private readonly AnimatedPanelSection _calendar;
        private readonly ScrollViewer _calendarViewport;
        private readonly Func<double> _extraHeight;
        private readonly UniformGrid _timerPresets, _timerActions, _timerDone;
        private readonly Ellipse _progress;
        private readonly Path _statusIcon;
        private readonly Grid _days;
        private TimeZoneInfo _secondZone;
        private string _zoneId;
        private DateTime _month;
        private DateTime _renderedDate;
        private bool _copyingDate;
        private enum TimerKind { Custom, Focus, Break }
        private const long MaxRemainingMs = 720 * 60000;
        private static int FocusMinutes => Math.Clamp(App.Settings.FocusMinutes, 1, 120);
        private static int BreakMinutes => Math.Clamp(App.Settings.BreakMinutes, 1, 60);
        private (TimerKind Kind, bool Active, bool Paused, bool Done, int Focus, int Break) _timerView;
        // 计时归应用持有。重建模块、隐藏顶栏或切换预设时不丢失本轮进度。
        private static TimerKind _kind;
        private static long _initialMs, _totalMs;
        private static long _timerDeadline;
        private static long _pausedRemaining;
        private static bool _finished;
        private static DispatcherTimer _countdown;
        internal static event Action CountdownChanged;

        private static long RemainingMs => _pausedRemaining > 0 ? _pausedRemaining : Math.Max(0, _timerDeadline - Environment.TickCount64);
        private static bool HasCountdown => _timerDeadline != 0 || _pausedRemaining > 0;
        private static string TimerName => _kind switch { TimerKind.Focus => "专注", TimerKind.Break => "休息", _ => "倒计时" };
        internal static string CapsuleCountdown => HasCountdown
            ? (_pausedRemaining > 0 ? "暂停 " : _kind == TimerKind.Custom ? "" : TimerName + " ") + FormatRemaining(RemainingMs)
            : _finished ? TimerName + "结束" : null;
        internal static int UntilCountdownUpdate
        {
            get
            {
                long remaining = RemainingMs;
                return _timerDeadline != 0 && remaining > 0 ? (int)((remaining - 1) % 1000) + 1 : int.MaxValue;
            }
        }

        internal ClockTools(Func<double> extraHeight)
        {
            _extraHeight = extraHeight;
            Width = Math.Max(201, 228 * Ui.Scale);
            Margin = new Thickness(1, 7, 1, 2);
            _zone = Label("");
            _zone.TextWrapping = TextWrapping.Wrap;
            _zone.TextAlignment = TextAlignment.Center;
            Children.Add(_zone);
            UpdateTimeZone();
            _monthTitle = Label("");
            _monthTitle.HorizontalAlignment = HorizontalAlignment.Center;
            _monthTitle.VerticalAlignment = VerticalAlignment.Center;
            var nav = new DockPanel { Margin = new Thickness(0, 5, 0, 3) };
            var previous = MonthButton("‹", "上个月", -1);
            var next = MonthButton("›", "下个月", 1);
            DockPanel.SetDock(previous, Dock.Left);
            DockPanel.SetDock(next, Dock.Right);
            nav.Children.Add(previous);
            nav.Children.Add(next);
            var currentMonth = PanelControls.GlassButton("", ShowCurrentMonth, compact: true);
            currentMonth.Content = _monthTitle;
            currentMonth.ToolTip = "回到本月";
            currentMonth.HorizontalAlignment = HorizontalAlignment.Center;
            currentMonth.Margin = new Thickness(0);
            System.Windows.Automation.AutomationProperties.SetName(currentMonth, "回到本月");
            nav.Children.Add(currentMonth);
            _days = new Grid();
            for (int column = 0; column < 7; column++) _days.ColumnDefinitions.Add(new ColumnDefinition());
            for (int row = 0; row < 7; row++) _days.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            _calendar = new AnimatedPanelSection();
            _calendarToggle = ActionButton("日历", ToggleCalendar);
            _copyDate = ActionButton(CopyDateTimeLabel, () => _ = CopyDateAsync());
            Children.Add(ActionRow(_calendarToggle, _copyDate));
            var calendar = new StackPanel { Margin = new Thickness(3 * Ui.Scale, 6 * Ui.Scale, 3 * Ui.Scale, 0) };
            calendar.Children.Add(nav);
            calendar.Children.Add(_days);
            _calendarViewport = new ScrollViewer { Content = calendar, Focusable = false,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
            _calendar.Content = _calendarViewport;
            Children.Add(_calendar);
            double scale = Ui.Scale;
            var divider = new Border { Height = 1, Margin = new Thickness(2, 12 * scale, 2, 9 * scale) };
            divider.SetResourceReference(Border.BackgroundProperty, "ThemePanelHover");
            Children.Add(divider);
            var header = new DockPanel { Margin = new Thickness(5 * scale, 0, 2 * scale, 0), Height = 26 * scale };
            _customTimer = ActionButton("自定义…", StartCustomTimer);
            _customTimer.Margin = new Thickness(0);
            _customTimer.ToolTip = "输入分钟和秒数";
            DockPanel.SetDock(_customTimer, Dock.Right);
            header.Children.Add(_customTimer);
            _remaining = PanelControls.Text("");
            _remaining.FontWeight = FontWeights.Normal;
            _remaining.FontSize = 17 * scale;
            _remaining.Margin = new Thickness(0, 0, 4 * scale, 0);
            _remaining.VerticalAlignment = VerticalAlignment.Center;
            DockPanel.SetDock(_remaining, Dock.Right);
            header.Children.Add(_remaining);
            header.Children.Add(BuildDial(out _progress, out _statusIcon));
            _timerTitle = PanelControls.Text("");
            _timerTitle.FontWeight = FontWeights.Bold;
            _timerTitle.FontSize = Math.Max(12, 13 * scale);
            _timerTitle.VerticalAlignment = VerticalAlignment.Center;
            header.Children.Add(_timerTitle);
            Children.Add(header);
            _startFocus = ActionButton("", StartFocus);
            _startBreak = ActionButton("", StartBreak);
            _timerPresets = ActionRow(_startFocus, _startBreak);
            _pauseTimer = ActionButton("暂停", TogglePause);
            _extendTimer = ActionButton("+1 分钟", ExtendTimer);
            _timerActions = ActionRow(_pauseTimer, _extendTimer, ActionButton("停止", StopTimer));
            _nextTimer = ActionButton("", () => { if (_kind == TimerKind.Break) StartFocus(); else StartBreak(); });
            _nextTimer.Padding = new Thickness(2 * scale, 0, 2 * scale, 0);
            _timerDone = ActionRow(ActionButton("再来一轮", () => StartTimer(_kind, _initialMs)), _nextTimer, ActionButton("完成", StopTimer));
            Children.Add(_timerPresets);
            Children.Add(_timerActions);
            Children.Add(_timerDone);
            _month = new DateTime(DateTime.Today.Year, DateTime.Today.Month, 1);
            Refresh(DateTime.Now);
        }

        // 固定 22 × 22 设计网格，环的中心线直径为线宽的 10 倍。
        private const double Circumference = Math.PI * 10;
        private static readonly Geometry ClockHands = Geometry.Parse("M11,5.8 V11 L14.5,13.3");
        private static readonly Geometry PauseMark = Geometry.Parse("M9,8 V14 M13,8 V14");
        private static readonly Geometry CheckMark = Geometry.Parse("M6.8,11 L9.8,14 L15.5,8");

        private static Viewbox BuildDial(out Ellipse progress, out Path icon)
        {
            var dial = new Grid { Width = 22, Height = 22 };
            var track = new Ellipse { StrokeThickness = 2 };
            track.SetResourceReference(Shape.StrokeProperty, "ThemePanelSelected");
            progress = new Ellipse
            {
                StrokeThickness = 2, StrokeDashArray = new DoubleCollection { Circumference, Circumference },
                RenderTransform = new RotateTransform(-90, 11, 11)
            };
            progress.SetResourceReference(Shape.StrokeProperty, "ThemePanelText");
            icon = new Path { StrokeThickness = 1.8, StrokeLineJoin = PenLineJoin.Round,
                StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
            icon.SetResourceReference(Shape.StrokeProperty, "ThemePanelText");
            dial.Children.Add(track);
            dial.Children.Add(progress);
            dial.Children.Add(icon);
            return new Viewbox { Width = 20 * Ui.Scale, Height = 20 * Ui.Scale, Child = dial,
                Margin = new Thickness(0, 0, 7 * Ui.Scale, 0) };
        }

        private static UniformGrid ActionRow(params Button[] actions)
        {
            var row = new UniformGrid { Rows = 1, Margin = new Thickness(0, 7 * Ui.Scale, 0, 0) };
            foreach (var button in actions) row.Children.Add(button);
            return row;
        }

        private static TextBlock Label(string value)
        {
            var label = PanelControls.Text(value);
            label.FontSize = Math.Max(11, label.FontSize);
            return label;
        }

        private static Button ActionButton(string title, Action click)
        {
            var button = PanelControls.GlassButton(title, click, compact: true);
            button.FontSize = Math.Max(11, button.FontSize);
            button.Margin = new Thickness(2 * Ui.Scale, 0, 2 * Ui.Scale, 0);
            button.Padding = new Thickness(7 * Ui.Scale, 2 * Ui.Scale, 7 * Ui.Scale, 2 * Ui.Scale);
            return button;
        }

        private Button MonthButton(string glyph, string name, int direction)
        {
            var button = PanelControls.GlassButton(glyph, () => ChangeMonth(direction), compact: true);
            button.Width = button.Height = 26 * Ui.Scale;
            button.MinWidth = 0;
            button.Padding = button.Margin = new Thickness(0);
            button.FontSize = 17 * Ui.Scale;
            button.ToolTip = name;
            System.Windows.Automation.AutomationProperties.SetName(button, name);
            return button;
        }

        private void ToggleCalendar()
        {
            bool expanded = !_calendar.Expanded;
            if (expanded)
            {
                if (_renderedDate != DateTime.Today) RenderCalendar(DateTime.Today);
                // 小屏或大缩放时只滚动日历，保持日期和倒计时操作可见。
                double room = _extraHeight() + (_calendar.Visibility == Visibility.Visible ? _calendar.ActualHeight : 0);
                _calendarViewport.MaxHeight = Math.Max(32, room - 8 * Ui.Scale);
                _calendarViewport.ScrollToTop();
            }
            _calendar.SetExpanded(expanded);
            _calendarToggle.Content = expanded ? "收起日历" : "日历";
        }

        private void ShowCurrentMonth()
        {
            var today = DateTime.Today;
            if (_month.Year == today.Year && _month.Month == today.Month) return;
            _month = new DateTime(today.Year, today.Month, 1);
            RenderCalendar(today);
        }

        internal void UpdateTimeZone()
        {
            string id = App.Settings.SecondTimeZoneId ?? "";
            if (_zoneId == id) return;
            _zoneId = id;
            _secondZone = null;
            try { if (id.Length > 0) _secondZone = TimeZoneInfo.FindSystemTimeZoneById(id); }
            catch (TimeZoneNotFoundException) { }
            catch (InvalidTimeZoneException) { }
            _zone.Visibility = _secondZone == null ? Visibility.Collapsed : Visibility.Visible;
        }

        internal void CloseCalendar()
        {
            DateTime today = DateTime.Today;
            _month = new DateTime(today.Year, today.Month, 1);
            _renderedDate = default;
            _calendar.SetExpanded(false, animate: false);
            _calendarToggle.Content = "日历";
        }

        internal void Refresh(DateTime now)
        {
            if (_secondZone != null)
            {
                var other = TimeZoneInfo.ConvertTime(now, _secondZone);
                string text = _secondZone.StandardName + "  " + other.ToString("M/d HH:mm", CultureInfo.CurrentCulture);
                if (_zone.Text != text) _zone.Text = text;
            }
            if (_calendar.Expanded && _renderedDate != now.Date) RenderCalendar(now.Date);
            RefreshTimer();
        }

        private void RefreshTimer()
        {
            bool paused = _pausedRemaining > 0;
            long remaining = RemainingMs;
            var state = (_kind, HasCountdown, paused, _finished, FocusMinutes, BreakMinutes);
            if (_timerView != state)
            {
                _timerView = state;
                _startFocus.Content = $"专注 {FocusMinutes} 分钟";
                _startBreak.Content = $"休息 {BreakMinutes} 分钟";
                _nextTimer.Content = _kind == TimerKind.Break ? $"专注 {FocusMinutes} 分" : $"休息 {BreakMinutes} 分";
                _timerTitle.Text = _finished ? TimerName + "结束" : paused ? TimerName + "已暂停"
                    : HasCountdown ? TimerName + "中" : "倒计时";
                _customTimer.Visibility = HasCountdown || _finished ? Visibility.Collapsed : Visibility.Visible;
                _remaining.Visibility = HasCountdown || _finished ? Visibility.Visible : Visibility.Collapsed;
                _pauseTimer.Content = paused ? "继续" : "暂停";
                _statusIcon.Data = _finished ? CheckMark : paused ? PauseMark : ClockHands;
                var next = HasCountdown ? _timerActions : _finished ? _timerDone : _timerPresets;
                _timerPresets.Visibility = _timerActions.Visibility = _timerDone.Visibility = Visibility.Collapsed;
                next.Visibility = Visibility.Visible;
                if (IsVisible && SystemParameters.ClientAreaAnimation)
                    next.BeginAnimation(OpacityProperty, new DoubleAnimation(.35, 1, TimeSpan.FromMilliseconds(165))
                        { FillBehavior = FillBehavior.Stop });
            }
            _extendTimer.IsEnabled = remaining < MaxRemainingMs;
            string value = HasCountdown ? FormatRemaining(remaining) : _finished ? FormatRemaining(_totalMs) : "";
            if (_remaining.Text != value) _remaining.Text = value;
            // 仅在可见面板随读数更新，暂停和隐藏时无需动画时钟。
            _progress.StrokeDashOffset = HasCountdown ? Circumference * (1 - remaining / (double)_totalMs) : 0;
        }

        private static string FormatRemaining(long milliseconds)
        {
            var remaining = TimeSpan.FromSeconds(Math.Ceiling(milliseconds / 1000.0));
            return remaining.TotalHours >= 1 ? remaining.ToString(@"hh\:mm\:ss") : remaining.ToString(@"mm\:ss");
        }

        private void ChangeMonth(int direction)
        {
            if (Math.Abs((_month - DateTime.Today).TotalDays) > 3650 && Math.Sign((_month - DateTime.Today).TotalDays) == direction) return;
            _month = _month.AddMonths(direction);
            RenderCalendar(DateTime.Today);
        }

        private void RenderCalendar(DateTime today)
        {
            _renderedDate = today;
            _monthTitle.Text = _month.ToString("yyyy 年 M 月");
            _days.Children.Clear();
            const string week = "一二三四五六日";
            for (int day = 0; day < 7; day++) Add(0, day, week[day].ToString(), false);
            int start = ((int)_month.DayOfWeek + 6) % 7;
            for (int day = 1; day <= DateTime.DaysInMonth(_month.Year, _month.Month); day++)
            {
                int position = start + day - 1;
                Add(position / 7 + 1, position % 7, day.ToString(), today == _month.AddDays(day - 1));
            }

            void Add(int row, int column, string text, bool isToday)
            {
                var label = Label(text);
                label.TextAlignment = TextAlignment.Center;
                label.VerticalAlignment = VerticalAlignment.Center;
                label.FontWeight = isToday ? FontWeights.Bold : FontWeights.Normal;
                label.Opacity = row == 0 ? 0.66 : 1;
                var cell = new Border { Height = 22 * Ui.Scale, CornerRadius = new CornerRadius(11 * Ui.Scale), Child = label };
                if (isToday) cell.SetResourceReference(Border.BackgroundProperty, "ThemePanelSelected");
                Grid.SetRow(cell, row);
                Grid.SetColumn(cell, column);
                _days.Children.Add(cell);
            }
        }

        private async Task CopyDateAsync()
        {
            var source = PresentationSource.FromVisual(this) as HwndSource;
            if (source == null || _copyingDate) return;
            string date = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss", CultureInfo.InvariantCulture);
            _copyingDate = true;
            bool copied = false;
            for (int attempt = 0; attempt < 6 && !source.IsDisposed; attempt++)
            {
                copied = TextClipboard.TrySet(source.Handle, date);
                if (copied) break;
                if (attempt < 5) await Task.Delay(40);
            }
            _copyDate.Content = copied ? "已复制" : "复制失败";
            await Task.Delay(950);
            _copyDate.Content = CopyDateTimeLabel;
            _copyingDate = false;
        }

        private void StartCustomTimer()
        {
            if (Prompt.ShowCountdown() is TimeSpan duration)
                StartTimer(TimerKind.Custom, (long)duration.TotalMilliseconds);
        }

        private void StartFocus() => StartTimer(TimerKind.Focus, FocusMinutes * 60000L);
        private void StartBreak() => StartTimer(TimerKind.Break, BreakMinutes * 60000L);

        private void StartTimer(TimerKind kind, long durationMs)
        {
            StopCountdown();
            _kind = kind;
            _initialMs = _totalMs = durationMs;
            _timerDeadline = Environment.TickCount64 + durationMs;
            ArmCountdown();
            RefreshCountdown();
        }

        private static void ArmCountdown()
        {
            if (_countdown == null)
            {
                _countdown = new DispatcherTimer(DispatcherPriority.Background);
                _countdown.Tick += OnCountdownDeadline;
            }
            _countdown.Stop();
            _countdown.Interval = TimeSpan.FromMilliseconds(Math.Max(1, RemainingMs));
            _countdown.Start();
        }

        private static void OnCountdownDeadline(object sender, EventArgs e)
        {
            _countdown.Stop();
            if (_timerDeadline == 0) return;
            if (RemainingMs > 0)
            {
                ArmCountdown();
                return;
            }
            StopCountdown();
            _finished = true;
            App.NotifyTimerDone();
            CountdownChanged?.Invoke();
        }

        private void StopTimer() { StopCountdown(); RefreshCountdown(); }

        private void TogglePause()
        {
            long remaining = RemainingMs;
            if (_pausedRemaining > 0)
            {
                _timerDeadline = Environment.TickCount64 + _pausedRemaining;
                _pausedRemaining = 0;
                ArmCountdown();
            }
            else if (_timerDeadline != 0 && remaining > 0)
            {
                _pausedRemaining = remaining;
                _timerDeadline = 0;
                _countdown?.Stop();
            }
            RefreshCountdown();
        }

        private void ExtendTimer()
        {
            long remaining = RemainingMs;
            if (remaining <= 0) return;
            long increase = Math.Min(60000, MaxRemainingMs - remaining);
            _totalMs += increase;
            if (_pausedRemaining > 0) _pausedRemaining += increase;
            else
            {
                _timerDeadline += increase;
                ArmCountdown();
            }
            RefreshCountdown();
        }

        private void RefreshCountdown()
        {
            Refresh(DateTime.Now);
            CountdownChanged?.Invoke();
        }

        private static void StopCountdown()
        {
            _timerDeadline = 0;
            _pausedRemaining = 0;
            _finished = false;
            _countdown?.Stop();
        }
    }
}
