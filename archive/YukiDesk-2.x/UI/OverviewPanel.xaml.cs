using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;
using DesktopBar.Models;
using DesktopBar.Services;

namespace DesktopBar.UI
{
    public partial class OverviewPanel : UserControl
    {
        internal sealed record Option(string Id, string Label, string Icon, string SettingLabel,
            Func<AppSettings, bool> Read, Action<AppSettings, bool> Write);

        internal static readonly Option[] Modules =
        {
            new("folders", "小文件夹", "folder", "小文件夹", s => s.ShowFolders, (s, v) => s.ShowFolders = v),
            new("favorites", "常用项", "\uE734", "显示「常用」胶囊", s => s.ShowFavorites, (s, v) => s.ShowFavorites = v),
            new("thispc", "此电脑", "\uE7F8", "此电脑", s => s.ShowThisPc, (s, v) => s.ShowThisPc = v),
            new("recycle", "回收站", "\uE74D", "回收站", s => s.ShowRecycleBin, (s, v) => s.ShowRecycleBin = v),
            new("music", "音乐", "\uE8D6", "音乐播放器", s => s.ShowMusic, (s, v) => s.ShowMusic = v),
            new("spectrum", "频谱", "\uE9D9", "音频频谱", s => s.ShowSpectrum, (s, v) => s.ShowSpectrum = v),
            new("volume", "音量", "\uE767", "音量按钮", s => s.ShowVolume, (s, v) => s.ShowVolume = v),
            new("power", "电源", "\uE7E8", "电源按钮", s => s.ShowPower, (s, v) => s.ShowPower = v),
            new("cpu", "CPU", "\uE950", "CPU 占用率", s => s.ShowMonitorCpu, (s, v) => s.ShowMonitorCpu = v),
            new("gpu", "GPU", "\uE7F4", "GPU 占用率", s => s.ShowMonitorGpu, (s, v) => s.ShowMonitorGpu = v),
            new("memory", "内存", "\uE964", "内存占用", s => s.ShowMonitorMemory, (s, v) => s.ShowMonitorMemory = v),
            new("network", "网络", "\uE968", "网络上下行", s => s.ShowMonitorNetwork, (s, v) => s.ShowMonitorNetwork = v)
        };

        private static readonly FontFamily Symbols = new("Segoe MDL2 Assets");
        private readonly Action<string, string> _open;
        private readonly Action _sync;
        private readonly List<HashSet<string>> _history = new();
        private int _index;
        private bool? _light;
        private TextBlock _clock;
        private readonly DispatcherTimer _minute = new(DispatcherPriority.Background);
        private static AppSettings S => App.Settings;

        internal OverviewPanel(Action<string, string> open, Action sync)
        {
            _open = open;
            _sync = sync;
            InitializeComponent();
            _minute.Tick += (_, _) => UpdateClock();
            Unloaded += (_, _) => _minute.Stop();
            Undo.Content = WithIcon("\uE7A7", "撤销");
            Redo.Content = WithIcon("\uE7A6", "重做");
            AddCombination("精简", "\uE767", "只开启音量", "volume");
            AddCombination("日常", "\uE80F", "文件和桌面工具", "folders", "favorites", "thispc", "recycle", "power", "volume");
            AddCombination("影音", "\uE768", "音乐、频谱和音量", "music", "spectrum", "volume");
            AddCombination("监测", "\uE9D9", "性能和网络速率", "cpu", "gpu", "memory", "network", "volume");
            foreach (var item in Modules)
            {
                var toggle = new ToggleButton
                {
                    Style = (Style)FindResource("ModuleToggle"),
                    Content = WithIcon(item.Icon, item.Label),
                    Tag = item,
                    ToolTip = item.Id switch
                    {
                        "folders" => "有可用目录时显示小文件夹",
                        "favorites" => "显示常用菜单，单独固定的项目不受影响",
                        "music" => "媒体播放时显示音乐胶囊",
                        _ => item.SettingLabel
                    }
                };
                AutomationProperties.SetName(toggle, item.Label);
                toggle.Click += (_, _) =>
                {
                    var selected = Selection();
                    if (toggle.IsChecked == true) selected.Add(item.Id);
                    else selected.Remove(item.Id);
                    Apply(selected);
                };
                Toggles.Children.Add(toggle);
            }
            AddLink("\uE823", "专注时长", "Time", "专注与倒计时");
            AddLink("\uEDA7", "顶栏唤出", "General", "顶栏唤出");
            AddLink("folder", "直连文件夹", "Folders", "直连文件夹");
            AddLink("\uE8F1", "我的预设", "Modules", "顶栏预设");
            AddLink("\uE896", "布局备份", "General", "布局和外观备份");
        }

        private static StackPanel WithIcon(string glyph, string title)
        {
            var row = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            row.Children.Add(Icon(glyph));
            row.Children.Add(new TextBlock { Text = title, Margin = new Thickness(8, 0, 0, 0), VerticalAlignment = VerticalAlignment.Center });
            return row;
        }

        private static FrameworkElement Icon(string glyph)
        {
            if (glyph != "folder")
                return new TextBlock { Text = glyph, FontFamily = Symbols, FontSize = 15, VerticalAlignment = VerticalAlignment.Center };
            var folder = new System.Windows.Shapes.Path
            {
                Data = Geometry.Parse("M1,4 Q1,2 3,2 H6 L8,4 H13 Q15,4 15,6 V12 Q15,14 13,14 H3 Q1,14 1,12 Z"),
                Width = 16, Height = 16, StrokeThickness = 1.3, StrokeLineJoin = PenLineJoin.Round,
                VerticalAlignment = VerticalAlignment.Center
            };
            folder.SetBinding(System.Windows.Shapes.Shape.StrokeProperty, new System.Windows.Data.Binding("Foreground")
            {
                RelativeSource = new System.Windows.Data.RelativeSource(System.Windows.Data.RelativeSourceMode.FindAncestor, typeof(ButtonBase), 1)
            });
            return folder;
        }

        private void AddCombination(string title, string icon, string detail, params string[] ids)
        {
            var lines = new StackPanel();
            lines.Children.Add(WithIcon(icon, title));
            var sub = new TextBlock { Text = detail, FontSize = 13, Margin = new Thickness(0, 6, 0, 0), TextTrimming = TextTrimming.CharacterEllipsis };
            sub.SetResourceReference(ForegroundProperty, "SettingsSubTextBrush");
            lines.Children.Add(sub);
            var button = new ToggleButton
            {
                Content = lines, Style = (Style)FindResource("Combination"), Tag = ids,
                ToolTip = "开启 " + string.Join("、", Modules.Where(item => ids.Contains(item.Id)).Select(item => item.Label))
                    + "，关闭下方其他模块"
            };
            AutomationProperties.SetName(button, title + "组合");
            button.Click += (_, _) => Apply(ids.ToHashSet());
            Combinations.Children.Add(button);
        }

        private void AddLink(string glyph, string label, string page, string section)
        {
            var button = new Button { Content = WithIcon(glyph, label), Style = (Style)FindResource("Link"), Margin = new Thickness(0, 0, 10, 0) };
            AutomationProperties.SetName(button, label);
            button.Click += (_, _) => _open(page, section);
            Links.Children.Add(button);
        }

        private static HashSet<string> Selection() => Modules.Where(item => item.Read(S)).Select(item => item.Id).ToHashSet();

        internal void SetPresented(bool visible)
        {
            if (!visible) { _minute.Stop(); return; }
            Refresh();
        }

        private void UpdateClock()
        {
            var now = DateTime.Now;
            _clock.Text = now.ToString("HH:mm");
            _minute.Interval = TimeSpan.FromMilliseconds(60000 - now.Second * 1000 - now.Millisecond);
            _minute.Start();
        }

        private void Refresh()
        {
            // 其他页面、向导或托盘预设也可能改动开关，旧历史不能覆盖外部改动。
            var selected = Selection();
            if (_history.Count == 0 || !_history[_index].SetEquals(selected))
            {
                _history.Clear();
                _history.Add(selected);
                _index = 0;
            }
            RefreshLandscape();
            Present(selected);
        }

        internal void RefreshLandscape()
        {
            bool light = SettingsTheme.IsLight(S.SettingsThemeMode);
            if (_light == light) return;
            _light = light;
            Landscape.Background = OverviewLandscape.Create(light);
        }

        internal void StepHistory(int delta)
        {
            int target = _index + delta;
            if (target >= 0 && target < _history.Count) Apply(_history[target], target);
        }

        private void Apply(HashSet<string> next, int? target = null)
        {
            var before = Selection();
            if (before.SetEquals(next)) { Present(before); return; }
            foreach (var item in Modules) item.Write(S, next.Contains(item.Id));
            if (!SettingsService.TrySave(S))
            {
                foreach (var item in Modules) item.Write(S, before.Contains(item.Id));
                Refresh();
                return;
            }

            if (target.HasValue) _index = target.Value;
            else
            {
                _history.RemoveRange(_index + 1, _history.Count - _index - 1);
                _history.Add(next);
                if (_history.Count > 31) _history.RemoveAt(0);
                _index = _history.Count - 1;
            }
            if (before.Contains("favorites") != next.Contains("favorites")) App.Bar?.RefreshFavorites();
            App.Bar?.ApplyModuleVisibility();
            _sync();
            Present(next, SystemParameters.ClientAreaAnimation ? before : null);
        }

        private void Present(HashSet<string> enabled, HashSet<string> previous = null)
        {
            Undo.IsEnabled = _index > 0;
            Redo.IsEnabled = _index + 1 < _history.Count;
            EnabledCount.Text = $"已开启 {enabled.Count} / {Modules.Length}";
            foreach (ToggleButton combo in Combinations.Children) combo.IsChecked = enabled.SetEquals((string[])combo.Tag);
            foreach (ToggleButton toggle in Toggles.Children)
            {
                string id = ((Option)toggle.Tag).Id;
                bool show = enabled.Contains(id);
                toggle.IsChecked = show;
                if (previous != null && previous.Contains(id) != show && toggle.IsLoaded
                    && toggle.Template.FindName("Shift", toggle) is TranslateTransform shift)
                    shift.BeginAnimation(TranslateTransform.XProperty, Motion(show ? -14 : 14, 0, 175));
            }
            Material.Text = S.PillMaterial switch
            {
                4 => "液态玻璃  ·  " + (S.GlassStyle switch { 0 => "清透", 1 => "柔雾", _ => "自定义" }),
                3 => "高斯模糊", 2 => "亚克力", 1 => "云母", _ => "纯色"
            };
            PreviewHint.Text = $"缩放 {S.Scale * 100:0}%    ·    点击预览图标前往对应设置";
            BuildStrip(enabled, previous != null);
        }

        private static DoubleAnimation Motion(double from, double to, int ms)
            => new(from, to, TimeSpan.FromMilliseconds(ms))
            { EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut }, FillBehavior = FillBehavior.Stop };

        // 预览按顶栏的实际区域和顺序排布。同类目录、固定项各用一个图标表示。
        private void BuildStrip(HashSet<string> enabled, bool animate)
        {
            var show = new HashSet<string>(enabled) { "clock", "settings" };
            if (S.ShowBattery && BatteryModule.Available) show.Add("battery");
            if (S.DesktopLinks.Any(link => link.OnBar)) show.Add("favorites");
            if (S.CombinePerfModules && show.RemoveWhere(id => id is "cpu" or "gpu" or "memory" or "network") > 0)
                show.Add("performance");
            var positions = BarLayoutPanel.Placements().Where(row => show.Contains(row.Id)).OrderBy(row => row.Zone).ToArray();
            Strip.Children.Clear();
            foreach (var entry in positions)
            {
                var option = Modules.FirstOrDefault(item => item.Id == entry.Id);
                string title = BarLayoutPanel.Rules.First(rule => rule.Id == entry.Id).Title;
                var (page, anchor) = entry.Id switch
                {
                    "settings" => ("General", "顶栏唤出"), "clock" => ("Time", "时间显示"),
                    "folders" => ("Folders", "小文件夹顺序"), "favorites" => ("Modules", "常用项"),
                    "performance" => ("Modules", "性能监测"), "battery" => ("Modules", "电池与供电"),
                    _ => ("Modules", option?.SettingLabel)
                };
                var button = new Button
                {
                    Style = (Style)FindResource("PreviewButton"), Tag = entry.Zone, ToolTip = title + " · 前往设置",
                    Padding = new Thickness(0), HorizontalAlignment = HorizontalAlignment.Left, Height = 31,
                    Content = entry.Id switch
                    {
                        "clock" => _clock = new TextBlock { FontSize = 13 },
                        "settings" => Ui.SnowflakeGlyph(17, "PreviewInk"),
                        _ => Icon(entry.Id switch { "battery" => "\uE83F", "performance" => "\uE9D9", _ => option?.Icon })
                    }
                };
                button.Resources["PreviewInk"] = Brushes.White;
                AutomationProperties.SetName(button, title + "设置");
                button.Click += (_, _) => _open(page, anchor);
                Strip.Children.Add(button);
            }
            UpdateClock();
            PositionStrip();
            if (!animate) return;
            var offset = new TranslateTransform();
            Strip.RenderTransform = offset;
            offset.BeginAnimation(TranslateTransform.YProperty, Motion(-5, 0, 195));
            Strip.BeginAnimation(OpacityProperty, Motion(.42, 1, 170));
        }

        private void PositionStrip()
        {
            double width = Strip.ActualWidth;
            if (width < 1 || Strip.Children.Count == 0) return;
            var buttons = Strip.Children.Cast<Button>().ToArray();
            double gap = width < 560 ? 3 : 5;
            double unit = Math.Min(36, (width + gap) / (buttons.Length + 1.1) - gap);
            double x = 0;
            foreach (var row in buttons.GroupBy(button => (int)button.Tag))
            {
                double total = row.Sum(WidthOf) + (row.Count() - 1) * gap;
                double tail = buttons.Where(b => (int)b.Tag > row.Key).Sum(b => WidthOf(b) + gap);
                if (row.Key == 1) x = Math.Max(x, Math.Min((width - total) / 2, width - total - tail));
                if (row.Key == 2) x = Math.Max(x, width - total);
                foreach (var button in row)
                {
                    button.Width = WidthOf(button);
                    button.Margin = new Thickness(x, 0, 0, 0);
                    x += button.Width + gap;
                }
            }
            double WidthOf(Button button) => Math.Max(1, ReferenceEquals(button.Content, _clock) ? 2 * unit + gap : unit);
        }

        private void Toggles_SizeChanged(object sender, SizeChangedEventArgs e)
        {
            double w = e.NewSize.Width;
            Toggles.Columns = w >= 590 ? 4 : w >= 440 ? 3 : w >= 280 ? 2 : 1;
            Combinations.Columns = w >= 500 ? 4 : w >= 280 ? 2 : 1;
            CombinationHint.Visibility = w > 400 ? Visibility.Visible : Visibility.Collapsed;
        }

        private void Strip_SizeChanged(object sender, SizeChangedEventArgs e) => PositionStrip();
        private void Undo_Click(object sender, RoutedEventArgs e) => StepHistory(-1);
        private void Redo_Click(object sender, RoutedEventArgs e) => StepHistory(1);
        private void Appearance_Click(object sender, RoutedEventArgs e) => _open("Appearance", "材质");
        private void Layout_Click(object sender, RoutedEventArgs e) => _open("Modules", "模块位置和顺序");
    }
}
