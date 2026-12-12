using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;
using System.Windows.Media.Animation;
using DesktopBar.Services;
using DesktopBar.UI;
using Microsoft.Win32;

namespace DesktopBar
{
    public partial class SetupWizardWindow : Window
    {
        private enum Step { Welcome, Appearance, Folders, Modules, Desktop, Temperature, Review }

        private static readonly (string Title, string Description)[] StepsText =
        {
            ("认识你的桌面顶栏", "在下面悬停或点击胶囊，看看 YukiDesk 能做什么。"),
            ("外观与时钟", "选好设置配色、顶栏材质，以及平时想看到的时间信息。"),
            ("设置小文件夹", "把常用的位置放到桌面顶端，随时取用或整理文件。"),
            ("挑选顶栏模块", "决定顶栏放哪些功能。模块的位置和顺序可在设置里继续调整。"),
            ("让顶栏配合你的桌面", "设置何时唤出顶栏，以及它如何与 Windows 一起启动。"),
            ("检测温度组件", "检查这台电脑能否读取原生 CPU 温度。"),
            ("确认你的设置", "检查这次选好的项目，完成后统一应用。")
        };

        private static readonly (string Title, string Description)[] DemoText =
        {
            ("在顶栏取用文件", "悬停打开文件列表。把文件拖到对应胶囊即可整理，也可以给文件夹或常用项目排序。"),
            ("不用切换到播放器", "悬停音乐胶囊可以播放、暂停或切歌。在音量胶囊上滚动鼠标滚轮可调节音量，悬停则显示滑块。"),
            ("把常看的信息留在桌面", "悬停时钟可查看日历、开始专注或休息。悬停 CPU、GPU、内存和网络胶囊可查看详情。")
        };

        private sealed record PendingChange(Step Step, string Label, string Value, Action Apply, Action Revert);

        private readonly List<Func<PendingChange>> _choices = new();
        private readonly CancellationTokenSource _lifetime = new();
        private readonly string _initialRoot;
        private readonly ScrollViewer[] _layers;
        private Func<int> _previewTheme;
        private string _folderRoot;
        private Step _step = (Step)(-1);
        private int _transition;
        private bool _closed;
        private bool _installing;
        private bool _working;

        internal SetupWizardWindow()
        {
            InitializeComponent();
            BrandGlyph.Content = Ui.SnowflakeGlyph(21, "SettingsAccent");
            _layers = BuildPageLayers(new[] { WelcomePage, AppearancePage, FoldersPage, ModulesPage,
                DesktopPage, TemperaturePage, ReviewPage });
            var settings = App.Settings;
            _folderRoot = _initialRoot = settings.StorageRoot;
            FolderPath.Text = _folderRoot;
            BuildChoices();
            SettingsTheme.ApplyTo(Resources, _previewTheme());
            ShowDemo(0, animate: false);

            var work = SystemParameters.WorkArea;
            if (work.Width > 16) Width = Math.Min(Width, work.Width - 16);
            if (work.Height > 16) Height = Math.Min(Height, work.Height - 16);
            if (Width < 720)
            {
                SidebarColumn.Width = new GridLength(153);
                ClockSwitches.Columns = 2;
                if (Width < 640)
                {
                    DemoExample.Visibility = Visibility.Collapsed;
                    FolderSwitches.Columns = ModuleSwitches.Columns = PerformanceSwitches.Columns = 1;
                    RevealSwitches.Columns = DesktopSwitches.Columns = 1;
                }
            }

            ShowStep(Step.Welcome);
            Loaded += (_, _) =>
            {
                NextButton.Focus();
                if (!SystemParameters.ClientAreaAnimation) return;
                var offset = new TranslateTransform();
                WizardRoot.RenderTransform = offset;
                offset.BeginAnimation(TranslateTransform.YProperty, Motion(10, 0, 250));
                WizardRoot.BeginAnimation(OpacityProperty, Motion(0, 1, 230));
            };
            SystemEvents.UserPreferenceChanged += OnSystemThemeChanged;
        }

        protected override void OnClosed(EventArgs e)
        {
            _closed = true;
            SystemEvents.UserPreferenceChanged -= OnSystemThemeChanged;
            _lifetime.Cancel();
            _lifetime.Dispose();
            base.OnClosed(e);
        }

        private void OnSystemThemeChanged(object sender, UserPreferenceChangedEventArgs e)
        {
            if (Dispatcher.HasShutdownStarted) return;
            Dispatcher.BeginInvoke(new Action(() =>
            {
                if (!_closed && _previewTheme() == 0) SettingsTheme.ApplyTo(Resources, 0);
            }));
        }

        private ScrollViewer[] BuildPageLayers(StackPanel[] pages)
        {
            PageDeck.Children.Clear();
            var layers = new ScrollViewer[pages.Length];
            for (int i = 0; i < pages.Length; i++)
            {
                var title = new TextBlock
                {
                    Text = StepsText[i].Title, FontSize = 30, FontWeight = FontWeights.Bold,
                    TextWrapping = TextWrapping.Wrap
                };
                AutomationProperties.SetHeadingLevel(title, AutomationHeadingLevel.Level1);
                var description = new TextBlock
                {
                    Text = StepsText[i].Description, Margin = new Thickness(0, 5, 0, 17),
                    Style = (Style)FindResource("WizardCaption")
                };
                var content = new StackPanel { Margin = new Thickness(34, 3, 34, 16),
                    Children = { title, description, pages[i] } };
                var scroll = new ScrollViewer
                {
                    Content = content, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                    HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled, Focusable = false,
                    Visibility = Visibility.Collapsed, RenderTransform = new TranslateTransform()
                };
                layers[i] = scroll;
                PageDeck.Children.Add(scroll);
            }
            return layers;
        }

        private void BuildChoices()
        {
            var s = App.Settings;
            _previewTheme = AddChoices(ThemeChoices, "设置配色", () => s.SettingsThemeMode, value => s.SettingsThemeMode = value,
                new[] { ("跟随系统", 0), ("浅色", 1), ("深色", 2) }, mode => SettingsTheme.ApplyTo(Resources, mode));
            var material = AddChoices(MaterialChoices, "顶栏材质", () => s.PillMaterial, value => s.PillMaterial = value,
                new[] { ("纯色", 0), ("高斯模糊", 3), ("液态玻璃", 4) }, DescribeMaterial);
            DescribeMaterial(material());

            var seconds = AddSwitch(ClockSwitches, Step.Appearance, "秒数", () => s.ShowSeconds, v => s.ShowSeconds = v);
            var date = AddSwitch(ClockSwitches, Step.Appearance, "日期", () => s.ShowDate, v => s.ShowDate = v);
            var weekday = AddSwitch(ClockSwitches, Step.Appearance, "星期", () => s.ShowWeekday, v => s.ShowWeekday = v);
            void ShowClock()
            {
                var now = DateTime.Now;
                var parts = new List<string> { now.ToString(seconds.IsChecked == true ? "HH:mm:ss" : "HH:mm") };
                if (date.IsChecked == true) parts.Add(now.ToString("M月d日"));
                if (weekday.IsChecked == true) parts.Add("星期" + "日一二三四五六"[(int)now.DayOfWeek]);
                ClockPreview.Text = string.Join("  ", parts);
            }
            foreach (var toggle in new[] { seconds, date, weekday })
            {
                toggle.Checked += (_, _) => ShowClock();
                toggle.Unchecked += (_, _) => ShowClock();
            }
            ShowClock();

            AddSwitch(FolderSwitches, Step.Folders, "显示小文件夹", () => s.ShowFolders, v => s.ShowFolders = v);
            AddSwitch(FolderSwitches, Step.Folders, "显示「常用」", () => s.ShowFavorites, v => s.ShowFavorites = v);
            AddSwitch(ModuleSwitches, Step.Modules, "此电脑", () => s.ShowThisPc, v => s.ShowThisPc = v);
            AddSwitch(ModuleSwitches, Step.Modules, "回收站", () => s.ShowRecycleBin, v => s.ShowRecycleBin = v);
            AddSwitch(ModuleSwitches, Step.Modules, "音乐播放器", () => s.ShowMusic, v => s.ShowMusic = v);
            AddSwitch(ModuleSwitches, Step.Modules, "音量按钮", () => s.ShowVolume, v => s.ShowVolume = v);
            AddSwitch(ModuleSwitches, Step.Modules, "音频频谱", () => s.ShowSpectrum, v => s.ShowSpectrum = v);
            AddSwitch(ModuleSwitches, Step.Modules, "电源按钮", () => s.ShowPower, v => s.ShowPower = v);
            if (BatteryModule.Available)
                AddSwitch(ModuleSwitches, Step.Modules, "电池与供电", () => s.ShowBattery, v => s.ShowBattery = v);

            AddSwitch(PerformanceSwitches, Step.Modules, "CPU 监测", () => s.ShowMonitorCpu, v => s.ShowMonitorCpu = v);
            AddSwitch(PerformanceSwitches, Step.Modules, "GPU 监测", () => s.ShowMonitorGpu, v => s.ShowMonitorGpu = v);
            AddSwitch(PerformanceSwitches, Step.Modules, "内存占用", () => s.ShowMonitorMemory, v => s.ShowMonitorMemory = v);
            AddSwitch(PerformanceSwitches, Step.Modules, "网络速度", () => s.ShowMonitorNetwork, v => s.ShowMonitorNetwork = v);
            AddSwitch(PerformanceSwitches, Step.Modules, "合并性能胶囊", () => s.CombinePerfModules, v => s.CombinePerfModules = v);

            AddSwitch(RevealSwitches, Step.Desktop, "鼠标触顶唤出", () => s.RevealOnTopEdge, v => s.RevealOnTopEdge = v);
            AddSwitch(RevealSwitches, Step.Desktop, "快捷键唤出", () => s.RevealWithHotkey, v => s.RevealWithHotkey = v);
            RevealHint.Text = $"把鼠标停在屏幕顶边，或按 {BarHotkey.FromSettings(s).Display}，可以唤出被其他窗口盖住的顶栏。";
            AddSwitch(DesktopSwitches, Step.Desktop, "登录时启动", () => s.AutoStart, v => s.AutoStart = v);
            AddSwitch(DesktopSwitches, Step.Desktop, "为顶栏预留桌面空间", () => s.ReserveDesktopSpace, v => s.ReserveDesktopSpace = v);
            AddSwitch(DesktopSwitches, Step.Desktop, "自动检查更新", () => s.AutoCheckUpdate, v => s.AutoCheckUpdate = v);
        }

        private void DescribeMaterial(int mode) => MaterialHint.Text = mode switch
        {
            0 => "使用纯色胶囊，画面变化时保持稳定。",
            3 => "模糊胶囊背后的内容，保留柔和的背景色。",
            4 => "在胶囊边缘折射背景，呈现透明玻璃质感。",
            _ => "当前使用旧版材质，可以保留，也可以选择一种新材质。"
        };

        private Func<int> AddChoices(Panel host, string label, Func<int> read, Action<int> write,
            (string Text, int Value)[] values, Action<int> selectedChanged)
        {
            int selected = read();
            foreach (var (text, value) in values)
            {
                var radio = new RadioButton
                {
                    Content = text, GroupName = label, IsChecked = selected == value,
                    Margin = new Thickness(0, 0, 7, 5), MinWidth = 70,
                    Style = (Style)FindResource("WizardChoice")
                };
                radio.Checked += (_, _) =>
                {
                    selected = value;
                    selectedChanged(value);
                };
                host.Children.Add(radio);
            }
            StageChoice(Step.Appearance, label, read, write, () => selected,
                value => values.First(choice => choice.Value == value).Text);
            return () => selected;
        }

        private ToggleButton AddSwitch(Panel host, Step step, string label, Func<bool> read, Action<bool> write)
        {
            var toggle = new ToggleButton
            {
                Style = (Style)FindResource("Switch"),
                IsChecked = read(), Margin = new Thickness(7, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            AutomationProperties.SetName(toggle, label);
            var heading = new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center,
                TextWrapping = TextWrapping.Wrap };
            var row = new DockPanel { MinHeight = 40, Margin = new Thickness(0, 0, 12, 3),
                Children = { toggle, heading } };
            DockPanel.SetDock(toggle, Dock.Right);
            host.Children.Add(row);
            StageChoice(step, label, read, write, () => toggle.IsChecked == true, value => value ? "开启" : "关闭");
            return toggle;
        }

        private void StageChoice<T>(Step step, string label, Func<T> read, Action<T> write, Func<T> select,
            Func<T, string> describe)
        {
            var baseline = read();
            var comparer = EqualityComparer<T>.Default;
            _choices.Add(() =>
            {
                var before = read();
                var after = select();
                return comparer.Equals(baseline, after) || comparer.Equals(before, after) ? null
                    : new PendingChange(step, label, describe(after), () => write(after), () => write(before));
            });
        }

        private PendingChange[] Changes() => _choices.Select(read => read()).Where(change => change != null).ToArray();

        private void Steps_SelectionChanged(object sender, SelectionChangedEventArgs e)
        {
            if (_layers == null || Steps.SelectedIndex < 0 || _working) return;
            ShowStep((Step)Steps.SelectedIndex);
        }

        private void ShowStep(Step step)
        {
            if (step == _step) return;
            int index = (int)step;
            int previous = (int)_step;
            bool animate = previous >= 0 && IsLoaded && SystemParameters.ClientAreaAnimation;
            _step = step;
            Steps.SelectedIndex = index;

            if (step == Step.Temperature && !_installing) RefreshTemperature();
            if (step == Step.Review) BuildReview();
            if (previous >= 0 && _layers[previous].IsKeyboardFocusWithin) NextButton.Focus();
            OpenPage(index, previous, animate);
            StepCounter.Text = $"第 {index + 1} 步 / {_layers.Length}";
            double previousWidth = ProgressFill.Width;
            double width = ProgressTrack.Width * (index + 1) / _layers.Length;
            ProgressFill.BeginAnimation(WidthProperty, null);
            ProgressFill.Width = width;
            if (animate) ProgressFill.BeginAnimation(WidthProperty, Motion(previousWidth, width, 270));

            BackButton.Visibility = step == Step.Welcome ? Visibility.Collapsed : Visibility.Visible;
            NextButton.Content = step switch
            {
                Step.Welcome => "开始设置",
                Step.Review => "保存并完成",
                _ => "下一步"
            };
            FooterStatus.Text = step is Step.Welcome or Step.Temperature ? "" : "选择会在最后一起应用。";
            UpdateButtons();
        }

        private void OpenPage(int index, int previous, bool animate)
        {
            int generation = ++_transition;
            double outgoingOpacity = previous >= 0 ? _layers[previous].Opacity : 1;
            double outgoingX = previous >= 0 ? ((TranslateTransform)_layers[previous].RenderTransform).X : 0;

            for (int i = 0; i < _layers.Length; i++)
            {
                var layer = _layers[i];
                layer.BeginAnimation(OpacityProperty, null);
                ((TranslateTransform)layer.RenderTransform).BeginAnimation(TranslateTransform.XProperty, null);
                layer.IsHitTestVisible = i == index;
                layer.Visibility = i == index || (animate && i == previous) ? Visibility.Visible : Visibility.Collapsed;
            }
            var incoming = _layers[index];
            Panel.SetZIndex(incoming, 1);
            if (!animate) return;

            var outgoing = _layers[previous];
            Panel.SetZIndex(outgoing, 0);
            int direction = Math.Sign(index - previous);
            incoming.BeginAnimation(OpacityProperty, Motion(0, 1, 265));
            ((TranslateTransform)incoming.RenderTransform).BeginAnimation(TranslateTransform.XProperty,
                Motion(48 * direction, 0, 300));
            ((TranslateTransform)outgoing.RenderTransform).BeginAnimation(TranslateTransform.XProperty,
                Motion(outgoingX, -28 * direction, 215));
            var fade = Motion(outgoingOpacity, 0, 170);
            fade.Completed += (_, _) =>
            {
                if (_transition == generation) outgoing.Visibility = Visibility.Collapsed;
            };
            outgoing.BeginAnimation(OpacityProperty, fade);
        }

        private static DoubleAnimation Motion(double from, double to, int milliseconds) =>
            new DoubleAnimation(from, to, TimeSpan.FromMilliseconds(milliseconds))
            {
                EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
                FillBehavior = FillBehavior.Stop
            };

        private void Demo_Checked(object sender, RoutedEventArgs e)
        {
            if (DemoPanel != null) ShowDemo(int.Parse((string)((RadioButton)sender).Tag), IsLoaded);
        }

        private void Demo_MouseEnter(object sender, System.Windows.Input.MouseEventArgs e) =>
            ((RadioButton)sender).IsChecked = true;

        private void ShowDemo(int index, bool animate)
        {
            DemoTitle.Text = DemoText[index].Title;
            DemoDescription.Text = DemoText[index].Description;
            FolderExample.Visibility = index == 0 ? Visibility.Visible : Visibility.Collapsed;
            MusicExample.Visibility = index == 1 ? Visibility.Visible : Visibility.Collapsed;
            PerformanceExample.Visibility = index == 2 ? Visibility.Visible : Visibility.Collapsed;
            if (!animate || !SystemParameters.ClientAreaAnimation) return;
            var offset = new TranslateTransform();
            DemoPanel.RenderTransform = offset;
            offset.BeginAnimation(TranslateTransform.YProperty, Motion(7, 0, 205));
            DemoPanel.BeginAnimation(OpacityProperty, Motion(.25, 1, 175));
        }

        private void BuildReview()
        {
            var changes = Changes();
            bool folderChanged = FolderChangeRequested();
            int count = changes.Length + (folderChanged ? 1 : 0);
            ReviewHeading.Text = count == 0 ? "使用你当前的设置" : $"将应用 {count} 项更改";
            ReviewDescription.Text = count == 0
                ? "你可以直接完成，或从左侧返回任一步继续设置。"
                : "点左侧步骤可以返回修改，保存后立即应用到顶栏。";
            ReviewChanges.Children.Clear();
            var summary = changes.Select(change => (change.Step, change.Label, change.Value)).ToList();
            if (folderChanged) summary.Add((Step.Folders, "存储目录", _folderRoot));
            foreach (var group in summary.GroupBy(change => change.Step).OrderBy(group => group.Key))
            {
                var heading = new TextBlock
                {
                    Text = ((ListBoxItem)Steps.Items[(int)group.Key]).Content.ToString(),
                    Style = (Style)FindResource("WizardHeading"), FontSize = 14
                };
                var detail = new TextBlock
                {
                    Text = string.Join("  ·  ", group.Select(change => $"{change.Label}：{change.Value}")),
                    Style = (Style)FindResource("WizardCaption"), Margin = new Thickness(0, 3, 0, 0)
                };
                ReviewChanges.Children.Add(new Border
                {
                    Style = (Style)FindResource("WizardCard"), Margin = new Thickness(0, 0, 0, 7),
                    Padding = new Thickness(13, 9, 13, 9), Child = new StackPanel { Children = { heading, detail } }
                });
            }
        }

        private void Back_Click(object sender, RoutedEventArgs e) => ShowStep(_step - 1);

        private void Skip_Click(object sender, RoutedEventArgs e) => Close();

        private async void Next_Click(object sender, RoutedEventArgs e)
        {
            if (_working) return;
            if (_step != Step.Review)
            {
                ShowStep(_step + 1);
                return;
            }
            if (_installing) return;

            SetWorking(true);
            try
            {
                if (await SaveChoicesAsync() && !_closed) Close();
            }
            finally { if (!_closed) SetWorking(false); }
        }

        private async void BrowseFolder_Click(object sender, RoutedEventArgs e)
        {
            var picker = new OpenFolderDialog { Title = "选择小文件夹存储目录", InitialDirectory = _folderRoot };
            if (picker.ShowDialog(this) != true) return;
            SetWorking(true);
            FolderStatus.Text = "正在读取目录…";
            try
            {
                string path = picker.FolderName;
                var names = await Task.Run(() => MiniFolderCatalog.ReadNames(path));
                if (_closed) return;
                _folderRoot = path;
                FolderPath.Text = path;
                FolderStatus.Text = names.Length == 0
                    ? "此目录还没有子文件夹，可以稍后在资源管理器里新建。"
                    : $"选中的目录里有 {names.Length} 个子文件夹。";
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException)
            {
                if (!_closed) FolderStatus.Text = "无法读取选中的目录，请检查权限或重新选择。";
            }
            finally { if (!_closed) SetWorking(false); }
        }

        private void SetWorking(bool working)
        {
            _working = working;
            PageDeck.IsEnabled = Steps.IsEnabled = BackButton.IsEnabled = !working;
            UpdateButtons();
        }

        private void UpdateButtons()
        {
            NextButton.IsEnabled = !_working && !(_installing && _step == Step.Review);
            if (_installing && _step == Step.Review) FooterStatus.Text = "温度组件正在设置…";
        }

        private bool FolderChangeRequested() => !SamePath(_folderRoot, _initialRoot)
            && !SamePath(_folderRoot, App.Settings.StorageRoot);

        private static bool SamePath(string left, string right) =>
            string.Equals(left, right, StringComparison.OrdinalIgnoreCase);

        private async Task<bool> SaveChoicesAsync()
        {
            var settings = App.Settings;
            string[] names = null;
            if (FolderChangeRequested())
            {
                FooterStatus.Text = "正在检查小文件夹目录…";
                try { names = await Task.Run(() => MiniFolderCatalog.ReadNames(_folderRoot)); }
                catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException)
                {
                    if (_closed) return false;
                    _folderRoot = settings.StorageRoot;
                    FolderPath.Text = _folderRoot;
                    ShowStep(Step.Folders);
                    FolderStatus.Text = "所选目录已无法读取。请重新选择，或继续使用当前目录。";
                    return false;
                }
                if (_closed) return false;
            }

            bool folderChanged = names != null && FolderChangeRequested();
            var changes = Changes();
            if (!folderChanged && changes.Length == 0) return true;

            var previous = settings.CloneForScene();
            if (folderChanged)
            {
                settings.StorageRoot = _folderRoot;
                settings.Folders = MiniFolderCatalog.Reconcile(settings.Folders, names);
            }
            foreach (var change in changes) change.Apply();

            var bar = App.Bar;
            bool changeHotkey = bar != null && settings.RevealWithHotkey != previous.RevealWithHotkey;
            bool changeAutoStart = bar != null && settings.AutoStart != previous.AutoStart;
            bool oldAutoStart = changeAutoStart && AutoStartService.IsEnabled();

            if (changeHotkey && !bar.TrySetRevealHotkey(settings.RevealWithHotkey, BarHotkey.FromSettings(settings)))
            {
                RestoreChoices();
                ShowStep(Step.Desktop);
                FooterStatus.Text = "快捷键已被占用。关闭「快捷键唤出」后重试。";
                return false;
            }
            if (changeAutoStart && !AutoStartService.Set(settings.AutoStart))
            {
                AutoStartService.Set(oldAutoStart);
                RestoreHotkey();
                RestoreChoices();
                ShowStep(Step.Desktop);
                FooterStatus.Text = "Windows 未能更新启动项。请调整「登录时启动」后重试。";
                return false;
            }
            if (!SettingsService.TrySave(settings))
            {
                if (changeAutoStart) AutoStartService.Set(oldAutoStart);
                RestoreHotkey();
                RestoreChoices();
                FooterStatus.Text = "保存失败，可以重试。";
                return false;
            }

            SettingsTheme.Apply(settings.SettingsThemeMode);
            bar?.ApplyPresetVisuals(previous, importedAppearance: folderChanged);
            if (!folderChanged && (previous.ShowDate != settings.ShowDate || previous.ShowSeconds != settings.ShowSeconds ||
                previous.ShowWeekday != settings.ShowWeekday))
                bar?.RefreshClockDisplay();
            App.RefreshOpenSettings();
            return true;

            void RestoreChoices()
            {
                if (folderChanged)
                {
                    settings.StorageRoot = previous.StorageRoot;
                    settings.Folders = previous.Folders;
                }
                foreach (var change in changes) change.Revert();
            }

            void RestoreHotkey()
            {
                if (changeHotkey) bar.TrySetRevealHotkey(previous.RevealWithHotkey, BarHotkey.FromSettings(previous));
            }
        }

        private void RefreshTemperature(string note = null)
        {
            bool supported = PerfService.CpuIsAmd;
            bool ready = supported && NativeTemperatureSetup.HasReading;
            bool installed = supported && NativeTemperatureSetup.IsInstalled;
            TemperatureActions.Visibility = supported ? Visibility.Visible : Visibility.Collapsed;
            InstallTemperature.Visibility = supported && !ready ? Visibility.Visible : Visibility.Collapsed;
            InstallTemperatureFromFile.Visibility = supported && !ready && !installed ? Visibility.Visible : Visibility.Collapsed;
            bool cached = !installed && NativeTemperatureSetup.HasCachedInstaller;
            InstallTemperature.Content = installed ? "启用温度监测…"
                : cached ? "安装已下载的 PawnIO…" : "下载并安装 PawnIO…";
            TemperatureStatus.Text = ready ? "已检测到原生 CPU 温度读数" : note ??
                (!supported ? "此设备无需安装 PawnIO。"
                : installed ? "已安装 PawnIO，暂未检测到原生 CPU 温度读数。"
                : cached ? "已下载 PawnIO 安装包，可以开始安装。" : "尚未安装 PawnIO。");
            TemperatureHint.Text = !supported
                ? "有可用的系统温度读数时，会显示在 CPU 监测的展开面板里。"
                : ready ? "启用 CPU 监测后，在展开面板里可查看温度。"
                : "PawnIO 可在支持的 AMD 处理器上读取原生温度。Windows 可能请求管理员授权。";
        }

        private void CheckTemperature_Click(object sender, RoutedEventArgs e) => RefreshTemperature();

        private async void InstallTemperature_Click(object sender, RoutedEventArgs e)
            => await ConfigureTemperatureAsync();

        private async void InstallTemperatureFromFile_Click(object sender, RoutedEventArgs e)
        {
            var picker = new OpenFileDialog { Title = "选择官方 PawnIO 安装包", Filter = "安装包 (*.exe)|*.exe" };
            if (picker.ShowDialog(this) == true)
                await ConfigureTemperatureAsync(picker.FileName);
        }

        private async Task ConfigureTemperatureAsync(string localInstaller = null)
        {
            if (_installing) return;
            _installing = true;
            UpdateButtons();
            InstallTemperature.IsEnabled = InstallTemperatureFromFile.IsEnabled = CheckTemperature.IsEnabled = false;
            TemperatureProgress.Visibility = Visibility.Visible;
            TemperatureProgress.IsIndeterminate = SystemParameters.ClientAreaAnimation;
            try
            {
                string note = await NativeTemperatureSetup.EnableAsync(new Progress<string>(status =>
                {
                    if (!_closed && _installing) TemperatureStatus.Text = status;
                }), _lifetime.Token, localInstaller);
                if (!_closed) RefreshTemperature(note);
            }
            finally
            {
                _installing = false;
                if (!_closed)
                {
                    InstallTemperature.IsEnabled = InstallTemperatureFromFile.IsEnabled = CheckTemperature.IsEnabled = true;
                    TemperatureProgress.Visibility = Visibility.Collapsed;
                    TemperatureProgress.IsIndeterminate = false;
                    if (_step == Step.Review)
                        FooterStatus.Text = NativeTemperatureSetup.HasReading
                            ? "已检测到原生 CPU 温度读数。" : "可以返回温度组件查看检测结果。";
                    UpdateButtons();
                }
            }
        }
    }
}
