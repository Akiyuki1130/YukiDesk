using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;
using DesktopBar.Services;

namespace DesktopBar
{
    public partial class SettingsWindow
    {
        private static readonly DependencyProperty SearchLabelProperty = DependencyProperty.RegisterAttached(
            "SearchLabel", typeof(string), typeof(SettingsWindow));
        private static readonly DependencyProperty SearchSectionProperty = DependencyProperty.RegisterAttached(
            "SearchSection", typeof(string), typeof(SettingsWindow));
        private static readonly DependencyProperty SearchAliasesProperty = DependencyProperty.RegisterAttached(
            "SearchAliases", typeof(string), typeof(SettingsWindow));
        // WPF can keep an inactive results view alive after the settings window closes.
        private sealed record SearchHit(string Page, string Label, string Context, WeakReference<FrameworkElement> Anchor)
        {
            public FrameworkElement Target => Anchor?.TryGetTarget(out var target) == true ? target : null;
        }
        private sealed record SearchEntry(SearchHit Hit, string Label, string[] Aliases);
        private readonly Dictionary<string, SearchEntry[]> _searchEntries = new(StringComparer.Ordinal);
        private DispatcherOperation _pendingSearchJump;
        private Action _clearSearchMark;

        private static readonly Dictionary<string, string> PageKeywords = new(StringComparer.Ordinal)
        {
            ["Overview"] = "概览 首页 总览 快捷设置 快速组合 精简 日常 影音 监测 模块开关 撤销 重做 overview home",
            ["Appearance"] = "外观 材质 胶囊 液态玻璃 磨砂 雾面 壁纸 幻灯片 透明度 主题 配色 颜色 边框 缩放 定格",
            ["Time"] = "时间 时钟 日期 星期 秒数 农历 时区 倒计时 居中 专注 休息 番茄钟",
            ["Folders"] = "小文件夹 文件 目录 存储 创建 排序 重命名 资源管理器 直连 收件箱 置顶 拼音",
            ["Modules"] = "模块显示 顶栏布局 常用项 固定 排列 预设 性能 监测 GPU CPU 内存 网络速率 音乐 音量 频谱 回收站",
            ["General"] = "通用 开机自启 启动 登录 动画 悬停关闭 桌面空间 顶栏唤出 鼠标触顶 置顶 全局快捷键 截图 录屏 远程控制 备份",
            ["About"] = "关于 版本 软件更新 检查更新 下载 GitHub 开发者 协助者 头像 Akiyuki1130 OneCat2015"
        };

        // 同义词只扩展实际存在的控件，避免在未启用玻璃或不支持原生温度的机器上提供无效入口。
        private static readonly Dictionary<string, string> SettingKeywords = new(StringComparer.Ordinal)
        {
            ["材质"] = "调整外观 毛玻璃 磨砂玻璃 glass",
            ["胶囊配色"] = "自动配色 跟随壁纸",
            ["缩放"] = "大小 尺寸 比例 放大 缩小 DPI",
            ["雾面强度"] = "磨砂 模糊度",
            ["更新节奏"] = "刷新率 帧率 省电 高刷 FPS",
            ["壁纸换图过渡"] = "幻灯片 壁纸切换",
            ["显示位置"] = "时钟位置",
            ["显示星期"] = "周几 星期几",
            ["展开页第二时区"] = "世界时钟 双时区",
            ["专注与倒计时"] = "定时器",
            ["存储路径"] = "根目录 存储目录 资源管理器",
            ["小文件夹顺序"] = "排序 重命名 改名 删除文件夹",
            ["直连文件夹"] = "连接文件夹 绑定目录 收件箱 发送到",
            ["小文件夹直达"] = "文件夹快捷键",
            ["模块位置和顺序"] = "排序与布局 模块排序 排列 拖动",
            ["常用项"] = "收藏 快捷方式 固定网址",
            ["记录从 YukiDesk 打开的项目"] = "最近使用 历史记录",
            ["顶栏预设"] = "我的预设",
            ["按应用使用预设"] = "自动切换 关联应用 场景",
            ["CPU 占用率"] = "处理器",
            ["GPU 占用率"] = "显卡 显卡占用",
            ["监测的 GPU"] = "多显卡 独显 核显",
            ["网络上下行"] = "网速 网络速率 上传 下载速度",
            ["原生 CPU 温度"] = "PawnIO AMD Tctl 温度监测 温度组件",
            ["开机自动启动"] = "开机自启 登录启动 自启动",
            ["设置向导"] = "新手引导 教程 初始化",
            ["鼠标触顶唤出"] = "触顶显示 顶边唤出",
            ["唤出快捷键"] = "快捷键 热键 组合键",
            ["唤出屏幕"] = "主屏 副屏 多显示器 跟随指针",
            ["布局和外观备份"] = "布局备份 导入备份 导出备份 恢复备份",
            ["项目主页"] = "GitHub 源码",
            ["软件更新"] = "更新 升级",
            ["排障信息"] = "诊断 故障排查 反馈"
        };

        private static string PageName(string page) => page switch
        {
            "Overview" => "概览",
            "Appearance" => "外观",
            "Time" => "时间",
            "Folders" => "小文件夹",
            "Modules" => "顶栏布局",
            "General" => "通用",
            "About" => "关于",
            _ => page
        };

        private void Search_TextChanged(object sender, TextChangedEventArgs e)
        {
            if (!_pagesReady) return;
            ClearSearchJump();
            string query = SettingsSearchBox.Text.Trim();
            bool searching = query.Length != 0;
            SearchPlaceholder.Visibility = SettingsSearchBox.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            ClearSettingsSearch.Visibility = SettingsSearchBox.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
            NavigationScroll.Visibility = searching ? Visibility.Collapsed : Visibility.Visible;
            SettingsSearchResults.Visibility = searching ? Visibility.Visible : Visibility.Collapsed;
            var hits = searching ? FindSettings(query) : Array.Empty<SearchHit>();
            SettingsSearchResults.ItemsSource = hits;
            SettingsSearchResults.SelectedIndex = hits.Length > 0 ? 0 : -1;
            if (hits.Length > 0) SettingsSearchResults.ScrollIntoView(hits[0]);
            SearchEmpty.Visibility = searching && hits.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        }

        private SearchHit[] FindSettings(string query)
        {
            var terms = query.Split((char[])null, StringSplitOptions.RemoveEmptyEntries)
                .Select(word => (Word: word, Initials: word.Length > 1 ? PinyinInitials.ParseTerm(word) : null)).ToArray();
            var candidates = new List<(SearchHit Hit, int Score)>();
            var theme = new SearchHit(_currentPage, "设置主题", "侧栏", new WeakReference<FrameworkElement>(SettingsThemeHost));
            int themeScore = MatchScore(new SearchEntry(theme, theme.Label,
                new[] { "深色模式", "浅色模式", "夜间模式", "跟随系统" }), terms);
            if (themeScore > 0) candidates.Add((theme, themeScore));
            foreach (var view in PagesGrid.Children.OfType<ScrollViewer>())
            {
                if (view.Tag is not string page || view.Content is not FrameworkElement root) continue;
                string pageName = PageName(page);
                bool hasAnchor = false;
                foreach (var entry in SearchEntries(page, root))
                {
                    int score = MatchScore(entry, terms);
                    if (score == 0 || !IsSearchAnchorAvailable(entry.Hit.Target, root)) continue;
                    // 同分时优先定位到可调整的设置行，再列出整节标题。
                    candidates.Add((entry.Hit, score + (entry.Hit.Target is Grid ? 1 : 0)));
                    hasAnchor = true;
                }
                if (pageName == query)
                    candidates.Add((new SearchHit(page, pageName, "设置页面", null), 110));
                else if (terms.Length == 1 && terms[0].Initials?.Length == pageName.Length
                    && PinyinInitials.Matches(pageName, terms[0].Initials))
                    candidates.Add((new SearchHit(page, pageName, "设置页面", null), 65));
                else if (!hasAnchor && PageKeywords.TryGetValue(page, out var keywords) && terms.All(
                    term => keywords.Contains(term.Word, StringComparison.OrdinalIgnoreCase)
                        || PinyinInitials.Matches(pageName, term.Initials)))
                    candidates.Add((new SearchHit(page, pageName, "设置页面", null), 10));
            }

            return candidates.OrderByDescending(candidate => candidate.Score).Select(candidate => candidate.Hit)
                .DistinctBy(hit => (hit.Page, hit.Context, hit.Label)).Take(35).ToArray();
        }

        private SearchEntry[] SearchEntries(string page, FrameworkElement root)
        {
            // 概览中的快捷控件与详细页重复；只提供整页入口，也不为搜索构建概览。
            if (page == "Overview") return Array.Empty<SearchEntry>();
            if (_searchEntries.TryGetValue(page, out var entries)) return entries;
            EnsurePageBuilt(page);
            string pageName = PageName(page);
            return _searchEntries[page] = SearchAnchors(root, null).Select(anchor =>
            {
                var (element, section) = anchor;
                string label = (string)element.GetValue(SearchLabelProperty);
                string context = string.IsNullOrEmpty(section) || section == label ? pageName : pageName + " · " + section;
                string aliases = SettingKeywords.GetValueOrDefault(label) + " " + element.GetValue(SearchAliasesProperty);
                // “液态玻璃”“靠右”等实际选项随设置行一起索引，避免维护另一份选项表。
                if (element is Grid row)
                    foreach (var option in RowChoices(row))
                        if (option.Content is string text) aliases += " " + text;
                var hit = new SearchHit(page, label, context, new WeakReference<FrameworkElement>(element));
                return new SearchEntry(hit, label.Replace(" ", ""), aliases.Split(' ', StringSplitOptions.RemoveEmptyEntries));
            }).ToArray();
        }

        private static IEnumerable<RadioButton> RowChoices(Grid row) => row.Children.OfType<Panel>()
            .SelectMany(panel => panel.Children.OfType<RadioButton>());

        private static int MatchScore(SearchEntry entry, (string Word, uint[] Initials)[] terms)
        {
            const StringComparison comparison = StringComparison.OrdinalIgnoreCase;
            int score = 0;
            foreach (var (word, initials) in terms)
            {
                int weight = entry.Label.Equals(word, comparison) ? 100
                    : Array.Exists(entry.Aliases, alias => alias.Equals(word, comparison)) ? 90
                    : entry.Label.StartsWith(word, comparison) ? 80
                    : entry.Label.Contains(word, comparison) ? 70
                    : Array.Exists(entry.Aliases, alias => alias.Contains(word, comparison)) ? 60
                    : PinyinInitials.Matches(entry.Label, initials) ? 45
                    : initials != null && Array.Exists(entry.Aliases, alias => PinyinInitials.Matches(alias, initials)) ? 30 : 0;
                // 允许“通用 动画”等组合，但仅命中页名或分组时不列出其全部子项。
                if (weight == 0 && !entry.Hit.Context.Contains(word, comparison)
                    && !PinyinInitials.Matches(entry.Hit.Context, initials)) return 0;
                score += weight;
            }
            return score;
        }

        private static bool IsSearchAnchorAvailable(FrameworkElement target, FrameworkElement root)
        {
            // 页面本身可能未选中。只看控件到页面内容根节点之间的显示条件。
            for (DependencyObject node = target; node is FrameworkElement element; node = LogicalTreeHelper.GetParent(node))
            {
                if (element.Visibility != Visibility.Visible) return false;
                if (ReferenceEquals(element, root)) return true;
            }
            return false;
        }

        private static IEnumerable<(FrameworkElement Element, string Section)> SearchAnchors(FrameworkElement node, string section)
        {
            section = node.GetValue(SearchSectionProperty) as string ?? section;
            if (node.GetValue(SearchLabelProperty) is string) yield return (node, section);
            // 折叠的 Expander 仍拥有逻辑子树。搜索结果打开时再展开它。
            foreach (var child in LogicalTreeHelper.GetChildren(node).OfType<FrameworkElement>())
                foreach (var anchor in SearchAnchors(child, section)) yield return anchor;
        }

        private bool HandleSearchKeys(KeyEventArgs e)
        {
            if (e.Key == Key.F && Keyboard.Modifiers == ModifierKeys.Control)
            {
                SettingsSearchBox.Focus();
                SettingsSearchBox.SelectAll();
                return true;
            }
            bool inSearch = SettingsSearchBox.IsKeyboardFocusWithin || SettingsSearchResults.IsKeyboardFocusWithin
                || ClearSettingsSearch.IsKeyboardFocusWithin;
            if (!inSearch) return false;

            if (e.Key == Key.Escape && SettingsSearchBox.Text.Length > 0)
            {
                ClearSearch_Click(this, e);
                return true;
            }
            if (ClearSettingsSearch.IsKeyboardFocusWithin) return false;
            if (e.Key is Key.Down or Key.Up && Keyboard.Modifiers == ModifierKeys.None
                && SettingsSearchResults.Items.Count > 0)
            {
                // 结果列表只移动选中项，保留输入框焦点和插入位置，方便继续修改关键词。
                int index = SettingsSearchResults.SelectedIndex + (e.Key == Key.Down ? 1 : -1);
                SettingsSearchResults.SelectedIndex = Math.Clamp(index, 0, SettingsSearchResults.Items.Count - 1);
                SettingsSearchResults.ScrollIntoView(SettingsSearchResults.SelectedItem);
                if (!SettingsSearchBox.IsKeyboardFocusWithin) SettingsSearchBox.Focus();
                return true;
            }
            if (e.Key != Key.Enter || SettingsSearchResults.SelectedItem is not SearchHit hit) return false;
            OpenSearchHit(hit);
            return true;
        }

        private void ClearSearch_Click(object sender, RoutedEventArgs e)
        {
            SettingsSearchBox.Clear();
            SettingsSearchBox.Focus();
        }

        private void SearchResult_MouseUp(object sender, MouseButtonEventArgs e)
        {
            if (e.OriginalSource is not DependencyObject source
                || ItemsControl.ContainerFromElement(SettingsSearchResults, source) is not ListBoxItem { DataContext: SearchHit hit }) return;
            e.Handled = true;
            OpenSearchHit(hit);
        }

        private void OpenSearchHit(SearchHit hit)
        {
            if (ReferenceEquals(hit.Target, SettingsThemeHost))
            {
                SettingsSearchBox.Clear();
                if (SettingsThemeHost.Content is Panel choices)
                    choices.Children.OfType<RadioButton>().FirstOrDefault(button => button.IsChecked == true)?.Focus();
                MarkSearchTarget(SettingsThemeHost);
                return;
            }
            NavigateTo(hit.Page);
            RevealSetting(hit.Page, hit.Target);
        }

        private void NavigateToSetting(string page, string label)
        {
            NavigateTo(page);
            if (FindPage(page)?.Content is not FrameworkElement root) return;
            var entry = SearchEntries(page, root).FirstOrDefault(item =>
                item.Hit.Label == label && IsSearchAnchorAvailable(item.Hit.Target, root));
            RevealSetting(page, entry?.Hit.Target);
        }

        private void ClearSearchJump()
        {
            _pendingSearchJump?.Abort();
            _pendingSearchJump = null;
            _clearSearchMark?.Invoke();
        }

        private void RevealSetting(string page, FrameworkElement target)
        {
            ClearSearchJump();
            var view = FindPage(page);
            if (view == null || page != _currentPage) return;
            if (target == null)
            {
                view.ScrollToTop();
                view.Focus();
                return;
            }
            for (var ancestor = LogicalTreeHelper.GetParent(target); ancestor != null && ancestor != view;
                 ancestor = LogicalTreeHelper.GetParent(ancestor))
                if (ancestor is Expander expander) expander.IsExpanded = true;

            _pendingSearchJump = Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
            {
                _pendingSearchJump = null;
                if (_currentPage != page || !target.IsVisible || !view.IsAncestorOf(target)) return;
                // 长卡片只定位到标题；整块 BringIntoView 可能把标题卷出视口。
                var anchor = target is Border { Child: StackPanel body } && body.Children.Count > 0
                    && body.Children[0] is TextBlock heading ? (FrameworkElement)heading : target;
                if (target is Grid row)
                {
                    var selected = RowChoices(row).FirstOrDefault(button => button.IsChecked == true);
                    if (selected != null) selected.Focus();
                    else if (!row.MoveFocus(new TraversalRequest(FocusNavigationDirection.First))) view.Focus();
                }
                else view.Focus();
                double margin = target is Border ? 24 : Math.Min(156, view.ViewportHeight * .3);
                view.ScrollToVerticalOffset(view.VerticalOffset + anchor.TranslatePoint(new Point(), view).Y - margin);
                MarkSearchTarget(anchor);
            }));
        }

        private void MarkSearchTarget(FrameworkElement target)
        {
            var layer = AdornerLayer.GetAdornerLayer(target);
            if (layer == null) return;
            var mark = new SearchMark(target);
            layer.Add(mark);
            var expiry = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(1500) };
            void Clear()
            {
                expiry.Stop();
                target.IsVisibleChanged -= OnVisibilityChanged;
                layer.Remove(mark);
                _clearSearchMark = null;
            }
            void OnVisibilityChanged(object sender, DependencyPropertyChangedEventArgs args) => Clear();
            _clearSearchMark = Clear;
            target.IsVisibleChanged += OnVisibilityChanged;
            expiry.Tick += (_, _) => Clear();
            expiry.Start();
            if (SystemParameters.ClientAreaAnimation)
                mark.BeginAnimation(OpacityProperty, new DoubleAnimation(1, 0, TimeSpan.FromMilliseconds(360))
                {
                    BeginTime = TimeSpan.FromMilliseconds(1080),
                    EasingFunction = new CubicEase { EasingMode = EasingMode.EaseInOut }
                });
        }

        // 独立装饰层不截获鼠标，不改写控件的背景、透明度或焦点样式。
        private sealed class SearchMark : Adorner
        {
            public SearchMark(FrameworkElement target) : base(target) => IsHitTestVisible = false;

            protected override void OnRender(DrawingContext dc)
            {
                var accent = (Brush)FindResource("SettingsAccent");
                double h = RenderSize.Height;
                dc.PushOpacity(.10);
                dc.DrawRoundedRectangle(accent, null, new Rect(-10, -3, RenderSize.Width + 20, h + 6), 9, 9);
                dc.Pop();
                double barHeight = Math.Min(h, 22);
                dc.DrawRoundedRectangle(accent, null, new Rect(-10, (h - barHeight) / 2, 3, barHeight), 1.5, 1.5);
            }
        }
    }
}
