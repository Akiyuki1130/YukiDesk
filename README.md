# YukiDesk

[中文](#中文) · [English](#english) · [下载 / Download](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0)

## 中文

YukiDesk 是一条 Windows 桌面顶栏。回到桌面，鼠标移上去就能翻项目文件夹、看时钟、切歌，或者瞄一眼 CPU 和网速。平时由窗口盖住。需要在当前窗口上方用它时，可以用快捷键或鼠标触顶唤出。

**[下载 YukiDesk 3.0.0 x64](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.0.0/YukiDesk-Setup-x64-3.0.0.exe)** · [发行说明与 SHA-256](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [个人主页](https://akiyuki.cn/post/yukidesk-desktop-bar)

![YukiDesk 3.0.0 顶栏。左侧是设置和小文件夹，中间是时钟，右侧是性能、音乐和音量](docs/screenshots/topbar.png)

[下载和安装](#下载和安装) · [外观展示](#外观展示) · [功能介绍](#功能介绍) · [使用教程](#使用教程) · [常见问题](#常见问题)

### 下载和安装

| 项目 | 说明 |
| --- | --- |
| 系统 | Windows 10 1809 及以上版本，或 Windows 11 |
| 安装包 | 3.0.0 正式包为 x64，按当前用户安装 |
| 运行环境 | 安装后可以直接启动，无需另装 .NET Desktop Runtime 或 WebView |
| 从旧版升级 | 2.x 和早期 3.0.0 可在原目录覆盖。升级会沿用小文件夹路径、开机自启状态和可迁移的设置 |

1. 下载 `YukiDesk-Setup-x64-3.0.0.exe`，双击并按提示完成安装。
2. 安装结束后 YukiDesk 会直接启动。回到桌面，在屏幕顶边找雪花按钮，点它打开设置。
3. 第一次使用时，可以在向导里选好主题、文件夹展开方式和顶栏模块。现在没空就在右上角跳过，以后在设置右上角还能重开。

**从 2.x 升级**。直接运行上面的安装包。新版用 `%AppData%\YukiDesk\settings-v3.json` 保存之后的设置，原来的 `settings.json` 会留在数据目录。如果安装器提示程序正在使用，先完成文件操作，再从托盘退出旧版。

### 外观展示

设置主题可以固定为浅色或深色，也可以跟随 Windows。主题和顶栏的胶囊材质分别设置。想换外观时，先试「外观 → 胶囊材质」里的纯色、高斯模糊和液态玻璃，再微调底色、边框、不透明度和缩放。

| 浅色概览 | 深色概览 |
| --- | --- |
| ![YukiDesk 浅色设置概览](docs/native-light.png) | ![YukiDesk 深色设置概览](docs/native-dark.png) |

![胶囊材质选择页，上方并排预览纯色、高斯模糊和液态玻璃](docs/screenshots/materials.png)

| 纵向图标网格 | 文件右键菜单 |
| --- | --- |
| ![小文件夹展开页，含搜索框和可滚动图标网格](docs/screenshots/folder-grid.png) | ![文件很少时，小文件夹面板保持一排，右键菜单可以伸到面板外](docs/screenshots/folder-menu.png) |

| 时钟 | 处理器监测 |
| --- | --- |
| ![月历、专注计时和秒表在同一个时钟面板](docs/screenshots/clock.png) | ![处理器占用趋势、温度和当前频率](docs/screenshots/performance.png) |

[打开设置向导截图](docs/screenshots/setup-guide.png) · [音乐来源](docs/screenshots/music-source.png)

### 功能介绍

#### 把手边的文件留在顶栏

「小文件夹」适合放正在用的目录。悬停就能看内容，双击胶囊能在资源管理器里打开。面板里可以搜名称或拼音首字母，也能预览、筛选、置顶和多选。文件少就只占几行，内容多了用滚轮往下翻。详细列表和分页网格都能在需要时切换。

「常用项」适合放几个固定入口。文件、快捷方式、文件夹和网址都能加进去。待处理的文件可以放进「临时收件箱」，按到达时间找最近放进去的内容。

#### 从桌面切歌、调音量

播放器向 Windows 注册媒体会话后，胶囊会显示歌名和封面。点一下切换播放和暂停，悬停可打开面板选上一首、下一首或切换来源。播放器提供进度时，可以在面板里拖动播放位置。

短歌名会收紧胶囊，长歌名放不下时自动滚动。没有媒体会话时，胶囊会显示「媒体控制」。音量胶囊滚一格调两个百分点，点一下静音。想单独调某个应用的音量，悬停打开混音器。音频频谱在连续无声 30 秒后会切换到待机动画。

#### 看时间、计时和性能

悬停时钟可看月历、农历、第二时区，或开一个专注计时。秒表支持记次。CPU、GPU、内存和网络速率可以分开摆，也能合在一个胶囊里。悬停性能胶囊可以看近一分钟的趋势。多显卡机器可以自己选要显示的显卡。

电源菜单里可以关机、重启、锁屏或临时保持唤醒。「此电脑」左键打开资源管理器，右键再选「属性」打开 Windows 系统信息。回收站可展开查看、还原文件或清空。

### 使用教程

#### 1. 加一个今天要用的文件夹

1. 打开「设置 → 小文件夹」。要挂一份已有的项目目录，选「直连文件夹」；需要一个新目录，选「新建小文件夹」。
2. 回到桌面，悬停新出现的胶囊。右上角可以切换为详细列表。想每次按页浏览，就在「展开方式」里选「分页」。
3. 要从键盘打开，在同一设置页给它绑定「小文件夹直达」。绑定后按 `Ctrl + Alt + 1`、`2` 或 `3`，即可打开对应的文件夹面板。

> **拖放会移动原文件。** 只想放一份副本时，按住 `Ctrl` 再松鼠标。经常需要复制的话，在「设置 → 小文件夹 → 默认拖入操作」改为「复制」。直连已有目录时，原文件仍留在原路径。

右键顶栏上的目录可以「设为收件箱」。之后在小文件夹设置里还能开启 Windows「发送到」入口，从资源管理器把文件送进收件箱。

#### 2. 打开网易云音乐的歌名和封面

1. 在网易云音乐里打开「设置 → 系统」，勾选「开启 SMTC」。
2. 播放一首歌，等顶栏显示歌名。若电脑上有几个播放器同时打开，进「设置 → 时间与监测 → 音乐来源」，选网易云音乐。
3. 切换播放器后，要让系统决定当前来源，可以回到同一页选「跟随系统」。找不到入口时，在 YukiDesk 设置里搜「网易云」或「SMTC」。

#### 3. 配一套顺手的顶栏

在「概览」先试精简、日常、影音、监测里最接近的一组。再到「顶栏布局」点模块名，挑左侧、中间或右侧，并调整顺序。界面太挤时，可以合并性能指标，或者给最常用的模块开「优先显示」。

在「通用」可以打开「鼠标触顶唤出」和「全局快捷键」。想让最大化窗口也给顶栏留位置，就打开「预留桌面空间」。如果只想让某些应用前台时换一套布局，到「预设与备份」先保存当前布局，再用「按应用切换预设」关联程序。

#### 4. 换电脑前备份一下

在「设置 → 预设与备份」选「导出布局和外观」。需要一起迁移目录路径、直达键和常用项时，选择包含这些内容的导出方式。到新电脑用「从备份导入」，然后检查直连目录对应的盘符是否还在。

备份记录的是设置和目录路径。项目文件仍放在 Windows 文件夹里，需要一并搬走时也要复制对应的目录。

### 快捷键

| 按键 | 用法 |
| --- | --- |
| `Ctrl + Alt + Y` | 开启全局快捷键后临时唤出顶栏。可在「通用」更换组合键 |
| `Ctrl + Alt + 1` / `2` / `3` | 打开已绑定的三个小文件夹 |
| `Ctrl + F` | 在设置页搜索选项，或在取得焦点的小文件夹里搜索文件 |
| `Ctrl + Z` / `Ctrl + Y` | 在设置概览撤销或重做模块开关的修改 |
| `Enter` / `Esc` | 在设置选择页确认或返回。Esc 也可关闭文件菜单 |

### 常见问题

**顶栏突然不见了。** 先回到桌面看看，再右键系统托盘里的 YukiDesk，检查是否处于隐藏状态。想在普通窗口上方临时叫出来，就去「通用」打开触顶唤出或全局快捷键。

**只能看到「媒体控制」，没有歌名。** 先确认播放器正在播放，并检查它的系统媒体控制选项。网易云的开关在「设置 → 系统 → 开启 SMTC」。如果「音乐来源」固定到了一个没开的播放器，改回「跟随系统」。

**小文件夹太长，或者常用目录没出现在顶栏。** 先看「小文件夹 → 展开方式」是不是自己习惯的视图。已有目录应通过「直连文件夹」添加。启用的模块太多时，靠右的「更多」里也可能收着文件夹。

**CPU 温度一栏空着。** 温度和处理器占用率取自不同来源。支持的 AMD 处理器可在「时间与监测 → 原生 CPU 温度」检查 PawnIO。检测或安装失败时，按页面提示处理，其他性能指标仍可使用。

**想少一些动画或模糊。** 可以切换为纯色胶囊，在「通用」开启「遮挡时节能」，或把设置里的动画时长改成 0。只觉得字太细或太小的话，先调整「外观 → 界面缩放」。

### 源码与反馈

3.0.0 使用 Rust、Win32、Direct2D 和 DirectWrite。遇到问题时，可以在 [GitHub Issues](https://github.com/Akiyuki1130/YukiDesk/issues) 附上 YukiDesk 版本、Windows 版本和复现步骤。日志可从「设置 → 关于 → 打开数据目录」找到。

[构建与打包说明](native/README.md) · [更新记录](release-notes.md) · [2.x WPF 源码归档](archive/YukiDesk-2.x)

---

## English

YukiDesk is a desktop bar for Windows. Return to the desktop and hover over a folder, check the time, change tracks, or see what your CPU and network are doing. Regular windows cover the bar. A configurable shortcut or the top edge of the screen can bring it forward.

**[Download YukiDesk 3.0.0 for x64](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.0.0/YukiDesk-Setup-x64-3.0.0.exe)** · [Release notes and SHA-256](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [Project homepage](https://akiyuki.cn/post/yukidesk-desktop-bar)

[Install and upgrade](#install-and-upgrade) · [Appearance](#appearance) · [Features](#features) · [User guide](#user-guide) · [Troubleshooting](#troubleshooting)

### Install and upgrade

| Item | Details |
| --- | --- |
| Windows version | Windows 10 version 1809 or later, or Windows 11 |
| Installer | The 3.0.0 release installer is x64 and installs for the current Windows user |
| Runtime | Runs after installation without a separate .NET Desktop Runtime or WebView installation |
| Upgrade | Installs over 2.x and early 3.0.0 builds in the existing location, keeping folder paths and the startup preference |

1. Run `YukiDesk-Setup-x64-3.0.0.exe`. YukiDesk opens when the installer finishes.
2. Return to the desktop and click the snowflake at the top to open Settings.
3. Use the wizard to pick a theme, a folder view, and the modules you want. You can skip it and reopen it from the top-right corner of Settings.

**Coming from 2.x?** Run the new installer over your existing copy. Version 3.0 saves the imported settings to `%AppData%\YukiDesk\settings-v3.json` and leaves the old `settings.json` in the data directory. If Setup reports that the app is in use, finish any file operation and quit the old copy from the tray.

### Appearance

Settings can follow the Windows theme or stay in light or dark mode. The capsules have their own appearance controls. Pick a solid fill, Gaussian blur, or liquid glass in Appearance, then adjust the color, opacity, borders, and scale.

[Light overview](docs/native-light.png) · [Dark overview](docs/native-dark.png) · [Capsule material picker](docs/screenshots/materials.png) · [Mini folder](docs/screenshots/folder-grid.png) · [File context menu](docs/screenshots/folder-menu.png) · [Setup wizard](docs/screenshots/setup-guide.png)

### Features

#### Work with files from the bar

Hover over a mini folder to browse it or double-click its capsule to open it in Explorer. You can search by name or pinyin initials, filter, preview, pin, and select multiple files. A short folder takes up a few rows. Larger folders scroll, and you can switch to a detailed list or a paged grid.

Favorites hold files, shortcuts, folders, and websites. A mini folder can also act as an inbox, with recently added items sorted by arrival time.

#### Control music and sound

When a player registers a Windows media session, YukiDesk shows its track title and artwork. Click the media capsule to play or pause. Hover for previous and next track controls, source selection, and seeking when the player provides a timeline.

Short titles take up less room, and long titles scroll when they run out of space. The capsule stays available between media sessions. Scroll over the volume capsule to change the level by two percentage points per notch, click to mute, or hover to open the per-app mixer. The spectrum starts its idle animation after 30 seconds of silence.

#### Check the time and system load

Hover over the clock for the calendar, lunar dates, a second time zone, the focus timer, and the stopwatch. CPU, GPU, memory, and network readings can use separate capsules or share one. Expand a reading to see its recent trend. Choose a GPU in Settings if your PC has more than one.

The power menu includes sleep, lock, shutdown, restart, and a keep-awake option. Left-click This PC to open Explorer. Right-click it and choose Properties to open Windows system information. The Recycle Bin panel supports browsing, restoring, and emptying items.

### User guide

The Chinese menu labels below are included so you can find them in the app.

#### 1. Pin a project folder

1. In Settings, open Mini folders (「小文件夹」). Choose 「直连文件夹」 to link an existing directory, or 「新建小文件夹」 to create a new one.
2. Hover over the new capsule. Use the view button in the panel to switch to a list, or choose the paged layout under 「展开方式」.
3. To open the folder from the keyboard, assign it to one of the three shortcuts in Mini folders. Press `Ctrl + Alt + 1`, `2`, or `3` to open the assigned panel.

> **A drop moves the original file by default.** Hold `Ctrl` for a one-off copy. To copy on every drop, change 「默认拖入操作」 in Mini folders. Linking a folder leaves the files in their existing location.

Right-click a folder capsule and choose 「设为收件箱」 to make it an inbox. You can then add it to Windows' **Send to** menu from the Mini folders settings.

#### 2. Set up NetEase Cloud Music

1. In NetEase Cloud Music, open Settings → System and tick 「开启 SMTC」.
2. Play a song. If another player appears in the capsule, open 「时间与监测 → 音乐来源」 in YukiDesk and choose NetEase Cloud Music.
3. To let Windows choose the active player, select 「跟随系统」 in the same picker. Search for `SMTC` in YukiDesk Settings to find it again.

#### 3. Arrange the bar around the way you use it

Start with one of the four presets in Overview. In 「顶栏布局」, select a module to move it left, center, or right, change its order, or give it priority when the bar is crowded. Merge the performance readings if you'd like them to take up less room.

Turn on edge reveal or the global shortcut under 「通用」. Use 「预留桌面空间」 if you want maximized windows to leave room for the bar. For a layout that applies only while a particular app is in front, save a preset under 「预设与备份」 and bind it with 「按应用切换预设」.

#### 4. Take your layout to another PC

Open 「预设与备份 → 导出布局和外观」. If you also need folder paths, shortcuts, and favorites, choose the more complete export. Use 「从备份导入」 on the new PC and check that linked directories still point to the right drives.

The export saves preferences and references to folders. Copy the files themselves separately if you want them on the new PC.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl + Alt + Y` | Reveal the bar once the global shortcut is enabled. The binding can be changed in General |
| `Ctrl + Alt + 1` / `2` / `3` | Open an assigned mini folder |
| `Ctrl + F` | Search Settings or search within the focused folder panel |
| `Ctrl + Z` / `Ctrl + Y` | Undo or redo module toggles on the Settings overview |
| `Enter` / `Esc` | Confirm or go back in settings pickers. Esc also closes an open file menu |

### Troubleshooting

**Where did the bar go?** Return to the desktop first. If it is still missing, right-click the YukiDesk tray icon and check whether the bar is hidden. Use edge reveal or a global shortcut to show it over another window.

**The media capsule has no title or artwork.** Check that the player is playing and has Windows media controls enabled. Make sure Music source is set to a running player or to 「跟随系统」.

**My folder is missing.** Link an existing directory through Mini folders and check that the module is enabled. A crowded bar can move folder capsules into the overflow menu.

**CPU temperature is blank.** CPU load and temperature use different data sources. On supported AMD processors, check PawnIO under 「时间与监测 → 原生 CPU 温度」. The other performance readings are available while temperature detection is being set up.

**The movement or blur is distracting.** Try solid capsule fills and set the animation duration to zero. If your concern is readability, adjust the interface scale in Appearance.

### Source and feedback

YukiDesk 3.0.0 uses Rust, Win32, Direct2D, and DirectWrite. When filing a [GitHub issue](https://github.com/Akiyuki1130/YukiDesk/issues), include your YukiDesk version, Windows version, and the steps that reproduce the problem. Open the data folder from the About page to find the local log.

[Build and packaging guide (Chinese)](native/README.md) · [Changelog (Chinese)](release-notes.md) · [Archived 2.x WPF source](archive/YukiDesk-2.x)
