# YukiDesk

[中文](#中文) · [English](#english)

## 中文

**YukiDesk 是一条 Windows 桌面顶栏。** 回到桌面就能打开常用文件、看一眼系统负载、切歌或开始专注计时。普通窗口会盖住顶栏，也可以用快捷键或触碰屏幕顶部临时唤出。

[下载 YukiDesk 3.0.0 x64](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.0.0/YukiDesk-Setup-x64-3.0.0.exe) · [发行说明与校验文件](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [个人主页](https://akiyuki.cn/post/yukidesk-desktop-bar)

![YukiDesk 3.0.0 桌面顶栏与媒体胶囊](docs/screenshots/topbar.png)

### 可以做什么

- **小文件夹**。悬停展开，搜索、筛选、预览和多选文件。文件少时面板随内容收短，文件多时可在网格或列表中平滑滚动，也可以切到分页视图。启动后会优先预加载本地小文件夹首屏图标。
- **音乐与音量**。在顶栏查看歌名和封面，播放、暂停或切歌。短歌名会收紧胶囊，长歌名到达宽度上限后会滚动。音量滚轮每格调节 2%，频谱在连续无声 30 秒后播放待机动画。
- **时钟与监测**。从时钟打开月历、第二时区、专注计时和秒表。CPU、GPU、内存和网络速率可分开或合并显示。
- **布局与外观**。设置页提供模块开关、分区位置、四组组合和浅色、深色主题。胶囊支持纯色、模糊和液态玻璃。设置向导可跳过，也可在设置页重新打开。

### 界面截图

| 浅色设置概览 | 深色设置概览 |
| --- | --- |
| ![YukiDesk 浅色设置概览与模块开关](docs/native-light.png) | ![YukiDesk 深色设置概览与模块开关](docs/native-dark.png) |

| 小文件夹 | 文件操作菜单 |
| --- | --- |
| ![小文件夹的可滚动图标网格](docs/screenshots/folder-grid.png) | ![右键菜单延伸到小文件夹外](docs/screenshots/folder-menu.png) |

[设置向导](docs/screenshots/setup-guide.png) · [音乐来源](docs/screenshots/music-source.png) · [时钟面板](docs/screenshots/clock.png)

### 安装与上手

运行 x64 安装包，适用于 Windows 10 1809 及以上版本和 Windows 11。安装按当前用户进行，无需另外安装 .NET Desktop Runtime。

- **从 2.x 或早期 3.0.0 升级**。直接运行安装包覆盖，完成后会自动启动新版。安装会沿用小文件夹路径和开机自启状态。首次导入后，新版设置保存到 `%AppData%\YukiDesk\settings-v3.json`。
- **拖入文件**。默认移动原文件。按住 Ctrl 可临时复制，也可在「设置 → 小文件夹 → 默认拖入操作」切换。
- **网易云音乐**。到「网易云音乐 → 设置 → 系统」勾选「开启 SMTC」，再播放一首歌。YukiDesk 会在系统提供媒体会话后显示歌名和封面。

### 开发

3.0.0 使用 Rust、Win32、Direct2D 和 DirectWrite。[构建与打包说明](native/README.md) · [更新记录](release-notes.md) · [2.x WPF 源码归档](archive/YukiDesk-2.x)

---

## English

**YukiDesk is a customizable desktop bar for Windows.** Use it to reach frequently used files, check system activity, control music, or start a focus timer. Regular windows cover the bar. A keyboard shortcut or the top edge of the screen can bring it back into view.

[Download YukiDesk 3.0.0 for x64](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.0.0/YukiDesk-Setup-x64-3.0.0.exe) · [Release notes and checksums](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [Project homepage](https://akiyuki.cn/post/yukidesk-desktop-bar)

### Features

- **Mini folders.** Hover to open a folder, then search, filter, preview, or select files. Panels fit small folders and scroll smoothly through larger ones. Choose a grid, list, or paged view. Local folder icons load in the background, starting with the first screen.
- **Media and volume.** See track titles and album art, play or pause, and skip tracks. The media capsule shrinks for short titles and scrolls long ones. The volume wheel adjusts by two percentage points per notch. The spectrum switches to its idle animation after 30 seconds of silence.
- **Clock and system monitoring.** Open the calendar, second time zone, focus timer, or stopwatch from the clock. Show CPU, GPU, memory, and network readings separately or in a combined capsule.
- **Layout and appearance.** Toggle and move modules, choose from four configurations, and switch between light and dark themes. Capsules offer solid, blurred, and liquid-glass styles. The setup wizard can be skipped and reopened from Settings.

### Screenshots

[Dark settings overview](docs/native-dark.png) · [Light settings overview](docs/native-light.png) · [Mini folder grid](docs/screenshots/folder-grid.png) · [File context menu](docs/screenshots/folder-menu.png) · [Setup wizard](docs/screenshots/setup-guide.png) · [Music sources](docs/screenshots/music-source.png)

### Installation and first steps

Run the x64 installer on Windows 10 version 1809 or later, or on Windows 11. The installer runs per user and includes everything YukiDesk needs to start.

- **Upgrading from 2.x or an early 3.0.0 build.** Run the installer over your existing copy. YukiDesk launches when installation finishes and keeps your folder paths and startup preference. After importing older settings, 3.0 stores its settings in `%AppData%\YukiDesk\settings-v3.json`.
- **Dropping files.** A drop moves the original file by default. Hold Ctrl to copy for that drop, or change the default in the mini folder settings.
- **NetEase Cloud Music.** In NetEase Cloud Music, open Settings → System, enable SMTC, and then play a track. The bar displays titles and artwork once Windows sees a media session.

### Development

YukiDesk 3.0.0 uses Rust, Win32, Direct2D, and DirectWrite. [Build and packaging guide (Chinese)](native/README.md) · [Changelog (Chinese)](release-notes.md) · [Archived 2.x WPF source](archive/YukiDesk-2.x)
