# YukiDesk

[中文](#中文) · [English](#english) · [下载 / Download](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.1.1)

## 中文

YukiDesk 是 Windows 桌面顶栏，提供文件夹、常用项、时钟、媒体控制、性能监测与轻量生产力套件（Spotlight 全局搜索、QuickLook 快速预览、原生剪贴板历史、Drop Shelf 虚拟暂存架）。顶栏位于普通窗口下方，可通过全局快捷键或鼠标触顶临时唤出。

**[下载 YukiDesk 3.1.1 x64 安装包](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Setup-x64-3.1.1.exe)** · [绿色便携版 (ZIP)](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Portable-x64-3.1.1.zip) · [发行说明与 SHA-256](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.1.1) · [个人主页](https://akiyuki.cn/post/yukidesk-desktop-bar)

![YukiDesk 3.0.0 顶栏。左侧是设置和小文件夹，中间是时钟，右侧是性能、音乐和音量](docs/screenshots/topbar.png)

[下载和安装](#下载和安装) · [外观展示](#外观展示) · [功能介绍](#功能介绍) · [使用教程](#使用教程) · [常见问题](#常见问题)

### 下载和安装

| 项目 | 说明 |
| --- | --- |
| 系统 | Windows 10 1809 及以上版本，或 Windows 11 |
| 安装包 | 3.1.1 正式版提供 x64 安装包与免安装绿色便携包，按当前用户安装 |
| 运行环境 | 安装后可以直接启动，无需另装 .NET Desktop Runtime 或 WebView |
| 从旧版升级 | 2.x 和 3.0.x / 3.1.0 可在原目录覆盖。升级会沿用小文件夹路径、开机自启状态和可迁移的设置 |

1. 下载 `YukiDesk-Setup-x64-3.1.1.exe`，双击并按提示完成安装（或解压便携版 `YukiDesk-Portable-x64-3.1.1.zip` 直接运行）。
2. 安装完成后，YukiDesk 自动启动。点击桌面顶栏左侧的雪花打开设置。
3. 设置向导包含主题、文件夹展开方式和顶栏模块。右上角可跳过向导，也可从设置页重新打开。

**从 2.x 升级**。直接运行上面的安装包。新版用 `%AppData%\YukiDesk\settings-v3.json` 保存之后的设置，原来的 `settings.json` 会留在数据目录。如果安装器提示程序正在使用，先完成文件操作，再从托盘退出旧版。

### 外观展示

「外观 → 设置主题」可选择浅色、深色或跟随 Windows。「外观 → 胶囊材质」提供纯色、高斯模糊和液态玻璃。底色、边框、不透明度和界面缩放可单独调整。

| 浅色概览 | 深色概览 |
| --- | --- |
| ![YukiDesk 浅色设置概览](docs/native-light.png) | ![YukiDesk 深色设置概览](docs/native-dark.png) |

![胶囊材质选择页，上方并排预览纯色、高斯模糊和液态玻璃](docs/screenshots/materials.png)

| 纵向图标网格 | 文件右键菜单 |
| --- | --- |
| ![小文件夹展开页，含搜索框和可滚动图标网格](docs/screenshots/folder-grid.png) | ![文件很少时，小文件夹面板保持一排，右键菜单可以伸到面板外](docs/screenshots/folder-menu.png) |

| 时钟 | 处理器监测 |
| --- | --- |
| ![月历、快捷倒计时与环境音在同一个时钟面板](docs/screenshots/clock.png) | ![处理器占用趋势、温度和当前频率](docs/screenshots/performance.png) |

[设置向导](docs/screenshots/setup-guide.png) · [音乐来源](docs/screenshots/music-source.png)

### 功能介绍

#### 小文件夹与常用项

悬停小文件夹可展开面板，双击可在资源管理器中打开目录。面板支持按名称或拼音首字母搜索，以及筛选、预览、置顶和多选。展开高度随内容变化。可以用滚轮浏览，也可以切换到详细列表或分页网格。

「常用项」支持文件、快捷方式、文件夹和网址。「临时收件箱」可按到达时间排序。

#### 媒体控制与音量

播放器向 Windows 注册媒体会话后，胶囊显示歌名和封面。单击切换播放或暂停，悬停展开切歌和来源选择。播放器支持定位时，面板可拖动播放进度。

媒体胶囊按歌名宽度调整，超过显示上限的歌名会滚动。没有媒体会话时显示「媒体控制」。音量胶囊每格滚轮调节两个百分点，单击可切换静音，悬停可打开应用混音器。音频频谱连续无声 30 秒后进入待机动画。

#### 时钟与性能监测

时钟面板包含月历（支持切日滑行与翻月动画）、农历、法定节假日休/班徽章与假期倒计时、第二时区、快捷倒计时（3/5/10/20/30 分钟及自定义）与真实环境音（雨声、暖炉、溪流、棕噪，附独立音量条）。CPU、GPU、内存和网络速率可单独显示或合并显示，支持 Top 进程、磁盘占用、CPU 高温预警与电池电源计划切换。性能面板显示最近 60 秒的趋势，「监测显卡」可选择要显示的 GPU。

#### 电源、此电脑与回收站

电源菜单包含关机、重启、锁屏和保持唤醒。左键点击「此电脑」打开资源管理器，右键选择「属性」打开 Windows 系统信息。回收站面板支持查看、还原和清空。

### 使用教程

#### 1. 添加小文件夹

1. 打开「设置 → 小文件夹」。「直连文件夹」用于添加已有目录，「新建小文件夹」会在存储目录下创建目录。
2. 悬停顶栏中的文件夹胶囊。面板右上角可切换详细列表，「展开方式」可切换为分页。
3. 在「小文件夹直达」绑定目录后，可用 `Ctrl + Alt + 1`、`Ctrl + Alt + 2` 或 `Ctrl + Alt + 3` 打开对应面板。

> **拖入默认移动原文件。** 按住 `Ctrl` 拖入可临时复制。「设置 → 小文件夹 → 默认拖入操作」可将默认行为改为复制。直连目录会保留原路径。

右键目录胶囊并选择「设为收件箱」。设置后可在「小文件夹」中启用「加入 Windows『发送到』」，从资源管理器发送文件。

#### 2. 网易云音乐设置

1. 在网易云音乐里打开「设置 → 系统」，勾选「开启 SMTC」。
2. 开始播放。可在「设置 → 时间与监测 → 音乐来源」指定网易云音乐。
3. 选择「跟随系统」可使用 Windows 当前的媒体会话。在 YukiDesk 设置中搜索「网易云」或「SMTC」可定位音乐来源。

#### 3. 顶栏布局

在「概览」可应用精简、日常、影音或监测组合。在「顶栏布局」点击模块名，可选择左侧、中间或右侧，并调整顺序。开启「优先显示」的模块会优先保留在顶栏。CPU、GPU、内存和网络可合并为一个胶囊。

「通用」包含「鼠标触顶唤出」「全局快捷键」和「预留桌面空间」。启用空间预留后，最大化窗口会为顶栏留出高度。「预设与备份 → 保存当前布局」可保存预设，再通过「按应用切换预设」关联前台应用。

#### 4. 配置备份

在「设置 → 预设与备份」选择「导出布局和外观」。导出时可选择包含直连路径、直达键和常用项。恢复配置时选择「从备份导入」，并检查直连目录是否可用。

备份包含设置和目录路径。文件内容需另行备份。

### 快捷键

| 按键 | 用法 |
| --- | --- |
| `Ctrl + Alt + Y` | 开启全局快捷键后临时唤出顶栏。可在「通用」更换组合键 |
| `Alt + Space` | 打开 Yuki Spotlight 全局命令面板（搜应用/文件/窗口/计算器/换算/剪贴板） |
| `Alt + V` | 打开原生剪贴板历史面板，支持文本、图片、文件与一键自动粘贴 |
| `Ctrl + Shift + M` | 全局一键静音/取消静音麦克风（可在「通用」开关） |
| `Ctrl + Alt + 1` / `2` / `3` | 打开已绑定的三个小文件夹 |
| `Ctrl + F` | 在设置页搜索选项，或在取得焦点的小文件夹里搜索文件 |
| `Ctrl + Z` / `Ctrl + Y` | 在设置页撤销或重做修改 |
| `Enter` / `Esc` | 在设置选择页确认或返回。Esc 也可关闭弹窗与文件菜单 |

### 常见问题

**顶栏未显示。** 检查桌面顶边。若顶栏处于隐藏状态，右键托盘图标并选择「显示顶栏」。「通用」可启用触顶唤出或全局快捷键。

**媒体胶囊未显示歌名。** 确认播放器正在播放并启用了系统媒体控制。网易云的开关在「设置 → 系统 → 开启 SMTC」。「音乐来源」应选择正在运行的播放器或「跟随系统」。

**小文件夹视图或入口。** 在「小文件夹 → 展开方式」切换视图。已有目录通过「直连文件夹」添加。顶栏空间不足时，可在「更多」中查找已折叠的文件夹。

**CPU 温度未显示。** 支持的 AMD 处理器可在「时间与监测 → 原生 CPU 温度」检查 PawnIO。CPU 占用率可独立显示。

**动画、模糊和字号。** 动画时长设为 0 可关闭过渡。「外观」可选择纯色胶囊并调整界面缩放。「通用」可启用遮挡时节能。

### 源码与反馈

3.0.0 使用 Rust、Win32、Direct2D 和 DirectWrite。遇到问题时，可以在 [GitHub Issues](https://github.com/Akiyuki1130/YukiDesk/issues) 附上 YukiDesk 版本、Windows 版本和复现步骤。日志可从「设置 → 关于 → 打开数据目录」找到。

[构建与打包说明](native/README.md) · [更新记录](release-notes.md) · [2.x WPF 源码归档](archive/YukiDesk-2.x)

---

## English

YukiDesk is a Windows desktop bar for folders, favorites, clocks, media controls, and system monitoring. It sits behind regular windows. Use a global shortcut or the top edge of the screen to reveal it.

**[Download YukiDesk 3.1.1 for x64](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Setup-x64-3.1.1.exe)** · [Portable ZIP](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Portable-x64-3.1.1.zip) · [Release notes and SHA-256](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.1.1) · [Project homepage](https://akiyuki.cn/post/yukidesk-desktop-bar)

[Install and upgrade](#install-and-upgrade) · [Appearance](#appearance) · [Features](#features) · [User guide](#user-guide) · [Troubleshooting](#troubleshooting)

### Install and upgrade

| Item | Details |
| --- | --- |
| Windows version | Windows 10 version 1809 or later, or Windows 11 |
| Installer | The 3.1.1 release offers an x64 installer and a portable ZIP archive |
| Runtime | No separate .NET Desktop Runtime or WebView installation required |
| Upgrade | Installs over 2.x and 3.0.x / 3.1.0 in the existing location, keeping folder paths and the startup preference |

1. Run `YukiDesk-Setup-x64-3.1.1.exe` (or extract `YukiDesk-Portable-x64-3.1.1.zip`). YukiDesk opens when the installer finishes.
2. Click the snowflake on the desktop bar to open Settings.
3. The setup wizard covers the theme, folder view, and enabled modules. Use the top-right button to skip it or to reopen it from Settings.

**Upgrading from 2.x.** Run the installer over the existing copy. Version 3.0 saves imported settings to `%AppData%\YukiDesk\settings-v3.json` and keeps `settings.json`. If Setup reports that YukiDesk is in use, finish any file operations and quit it from the tray.

### Appearance

Settings offers light, dark, and Windows themes. Appearance also controls capsule materials, including solid fill, Gaussian blur, and liquid glass. Color, opacity, borders, and scale have separate controls.

[Light overview](docs/native-light.png) · [Dark overview](docs/native-dark.png) · [Capsule material picker](docs/screenshots/materials.png) · [Mini folder](docs/screenshots/folder-grid.png) · [File context menu](docs/screenshots/folder-menu.png) · [Setup wizard](docs/screenshots/setup-guide.png)

### Features

#### Mini folders and favorites

Hover over a mini folder to open its panel, or double-click the capsule to open it in Explorer. The panel supports search by name or pinyin initials, filtering, preview, pinning, and multiple selection. It resizes with its contents and supports scrolling, a detailed list, and a paged grid.

Favorites hold files, shortcuts, folders, and websites. A mini folder set as the inbox can sort items by arrival time.

#### Media and volume

YukiDesk shows titles and artwork from Windows media sessions. Click the capsule to play or pause. Hover for track controls and source selection. Seeking is available when the player supports it.

The capsule width follows the title up to its width limit. Longer titles scroll. With no media session, the capsule shows Media controls. On the volume capsule, scroll to adjust by two percentage points per notch, click to toggle mute, or hover to open the app mixer. The spectrum switches to its idle animation after 30 seconds of silence.

#### Clock and monitoring

The clock panel includes an animated calendar, lunar dates, public holiday badges, a second time zone, quick countdown presets (3/5/10/20/30 min & custom), and real ambient sounds (rain, fireplace, stream, brown noise) with a dedicated volume bar. CPU, GPU, memory, and network readings can appear separately or in one capsule with 60-second charts, top processes, disk usage, CPU temperature alerts, and battery power-plan switching. Select the GPU under 「监测显卡」.

#### Power, This PC, and Recycle Bin

The power menu includes sleep, lock, shutdown, restart, and a keep-awake option. Left-click This PC to open Explorer. Right-click it and choose Properties to open Windows system information. The Recycle Bin panel supports browsing, restoring, and emptying items.

### User guide

#### 1. Add a mini folder

1. In Settings, open Mini folders (「小文件夹」). Choose 「直连文件夹」 to link an existing directory, or 「新建小文件夹」 to create a new one.
2. Hover over the capsule. Use the panel's view button for the detailed list or choose the paged grid under 「展开方式」.
3. Assign the folder under 「小文件夹直达」. Use `Ctrl + Alt + 1`, `Ctrl + Alt + 2`, or `Ctrl + Alt + 3` to open the assigned panel.

> **Dropping a file moves it by default.** Hold `Ctrl` while dropping to copy it. To change the default, use 「默认拖入操作」. Linking a directory keeps its original path.

Right-click a folder capsule and choose 「设为收件箱」. Enable 「加入 Windows『发送到』」 under Mini folders to add the inbox to Explorer's **Send to** menu.

#### 2. NetEase Cloud Music

1. In NetEase Cloud Music, open Settings → System and tick 「开启 SMTC」.
2. Start playback. To select NetEase Cloud Music as the source, open 「时间与监测 → 音乐来源」 in YukiDesk.
3. Choose 「跟随系统」 to follow the current Windows media session. Search Settings for `SMTC` to find the source option.

#### 3. Bar layout

Overview offers four module presets. In 「顶栏布局」, select a module to set its left, center, or right position, change its order, or give it priority. CPU, GPU, memory, and network readings can share one capsule.

「通用」 contains edge reveal, the global shortcut, and desktop space reservation. Reservation leaves room for the bar when windows are maximized. Save a layout under 「预设与备份」 and use 「按应用切换预设」 to apply it while a selected app is in the foreground.

#### 4. Configuration backup

Use 「预设与备份 → 导出布局和外观」 to export settings. The export can include linked paths, shortcuts, and favorites. Use 「从备份导入」 to restore settings, then check that linked directories are available.

The export stores settings and paths. Back up file contents separately.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl + Alt + Y` | Reveal the bar once the global shortcut is enabled. The binding can be changed in General |
| `Alt + Space` | Open Yuki Spotlight global launcher (apps, files, windows, math, conversions, clipboard) |
| `Alt + V` | Open the native clipboard history panel with auto-paste |
| `Ctrl + Shift + M` | Toggle global microphone mute |
| `Ctrl + Alt + 1` / `2` / `3` | Open an assigned mini folder |
| `Ctrl + F` | Search Settings or search within the focused folder panel |
| `Ctrl + Z` / `Ctrl + Y` | Undo or redo changes in Settings |
| `Enter` / `Esc` | Confirm or go back in settings pickers. Esc also closes popups and file menus |

### Troubleshooting

**Bar hidden.** Check the desktop. To show a hidden bar, right-click the tray icon and select 「显示顶栏」. Enable edge reveal or a global shortcut under 「通用」 to show the bar over another window.

**Track title or artwork missing.** Start playback and enable the player's Windows media controls. Set Music source to a running player or choose 「跟随系统」.

**Mini folder missing.** Link the directory in Mini folders, check that the module is enabled, and check the overflow menu.

**CPU temperature unavailable.** On supported AMD processors, check PawnIO under 「时间与监测 → 原生 CPU 温度」. CPU load is available independently.

**Animation, blur, and text size.** Set the animation duration to zero to turn off transitions. Appearance provides solid capsule fills and an interface scale setting.

### Source and feedback

YukiDesk 3.0.0 uses Rust, Win32, Direct2D, and DirectWrite. When filing a [GitHub issue](https://github.com/Akiyuki1130/YukiDesk/issues), include your YukiDesk version, Windows version, and the steps that reproduce the problem. Open the data folder from the About page to find the local log.

[Build and packaging guide (Chinese)](native/README.md) · [Changelog (Chinese)](release-notes.md) · [Archived 2.x WPF source](archive/YukiDesk-2.x)
