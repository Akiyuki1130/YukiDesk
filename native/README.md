# YukiDesk 3.1.1

使用 Rust、Win32、Direct2D、DirectWrite 与 DirectComposition / D3D11 HLSL 开发的 Windows 桌面顶栏。安装包内置程序本体，无需 .NET Desktop Runtime 或 WebView。设置和面板按显示器 DPI 重新绘制。

[下载 3.1.1 x64 安装包](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Setup-x64-3.1.1.exe) · [绿色便携版](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.1.1/YukiDesk-Portable-x64-3.1.1.zip) · [中英文项目介绍](../README.md) · [发行记录](https://github.com/Akiyuki1130/YukiDesk/releases)

![深色设置概览](../docs/native-dark.png)

## 安装和升级

1. 3.1.1 x64 安装包可直接覆盖 2.x 与 3.0.x / 3.1.0。首次安装的默认路径为 `%LocalAppData%\Programs\YukiDesk`。同时提供解压即用的绿色便携包 `YukiDesk-Portable-x64-3.1.1.zip`。
2. 安装完成后自动启动 YukiDesk。升级沿用原来的开机自启和小文件夹路径。已有 3.x 设置时优先读取 `%AppData%\YukiDesk\settings-v3.json`，否则从 2.x 导入。旧版的 `settings.json` 保留。默认目录下的独立预览版会在升级成功后卸载。静默部署如需暂缓启动，可加 `/NOLAUNCH`。
3. 小文件夹默认显示可滚动的竖向图标网格，每排最多 4 个。面板高度跟随文件和搜索结果的行数。面板右上角可切换到详细列表。网格和列表默认每格滚轮移动两行。可在设置或向导的「小文件夹 → 展开方式」改为每排 5 个的分页网格，每格翻一页。动画时长设为 0 时立即滚动。
4. **拖入默认移动原件**。按住 Ctrl 可复制，按住 Shift 可移动，也可以在「小文件夹 → 默认拖入操作」中改为复制。

## 主要入口

| 入口 | 操作 |
| --- | --- |
| 概览与设置向导 | 从山景预览跳转，切换四组模块组合，用 Ctrl+Z 和 Ctrl+Y 撤销或重做。Ctrl+F 支持名称和拼音首字母。右上角可跳过或重新打开向导。 |
| 通用与外观 | 触顶、全局快捷键、屏幕选择、桌面空间预留、遮挡节能、纯色、模糊与液态玻璃。打开选择页后可以按方向键选择、回车确认、Esc 返回。动画时长设为 0 可关闭设置窗口、页面及右键菜单的过渡。 |
| 小文件夹和回收站 | 悬停查看、搜索、排序、固定、筛选、预览和拖放，支持子目录、直连、收件箱、Ctrl+Alt+1 至 3 直达、还原与清空。 |
| 时钟 | 在「时间与监测」或「顶栏布局」中分别设置「显示时钟」和「时钟位置」。隐藏时钟会保留位置。展开后可查看月历（含切日/翻月动画）、农历、节气、法定节假日徽章、第二时区，使用 3/5/10/20/30 分与自定义倒计时以及真实环境音（附独立音量条）。 |
| 性能与电池 | CPU、GPU、内存和网络速率、近一分钟趋势、多显卡选择、合并显示。电池面板仅在有电池时出现。 |
| 音乐与声音 | 在音量胶囊或主音量区域滚动，每格调节 2 个百分点。应用混音列表可独立滚动。支持选择系统媒体会话、播放控制、封面和进度。顶栏频谱静音归零，连续无声 30 秒后显示待机动画。 |
| 常用项与预设 | 固定本地路径和网址，按前台应用套用不同布局，导出与导入配置。 |
| 电源与系统 | 关机、重启、睡眠、锁定、息屏、保持唤醒、此电脑和托盘菜单。右键点击此电脑，再选「属性」打开系统信息。 |

![浅色设置概览](../docs/native-light.png)

## 兼容性

- 当前验证覆盖 x64。ARM64 构建入口保留，尚未实机验证。NVIDIA 传感器、笔记本电池、混合 DPI 多屏和第三方媒体应用需要更多设备验证。
- 「时间与监测 → 原生 CPU 温度」可检测、下载或选择本地 PawnIO 官方安装包，安装前校验签名与发布者。部分 AMD 平台需要按会话授权温度工作进程。程序不会新建高权限登录任务。
- 顶栏、托盘和小文件夹使用 YukiDesk 自绘操作面板。文件菜单可伸出文件夹面板，靠近屏幕边缘时自动调整位置，按 Esc 可单独关闭菜单。「更多选项」显示可读取的 Shell 扩展命令。部分动态子菜单或仅提供图形的扩展需在资源管理器中使用。文件选择、属性和系统授权仍由 Windows 处理。
- 启动后，一个低优先级线程按置顶和排序规则预取本地小文件夹的图标，优先首屏，剩余额度用于下一屏。最多检查前 12 个本地盘符路径，每个目录最多读取 96 个条目，每轮最多预取 64 个图标。共享缓存最多保留 96 个图标，像素数据约 1.9 MiB。网络共享、仅在线文件和大图预览按需处理。
- 文件管理由 Windows Shell 执行。第三方预览处理程序运行缓慢时，文件面板的图标或预览可能延迟显示。
- 应用内检查更新只接受同架构、版本更高的正式安装包，下载和安装前核对 SHA-256。

## 从源码构建

在仓库根目录打开 PowerShell，使用 Windows Rust 工具链。已在 x86_64-pc-windows-gnu 上构建，需要 MinGW-w64 的 gcc 和 windres。MSVC 工具链需要对应的资源编译器。

```powershell
cargo test --locked --manifest-path native/Cargo.toml
cargo build --release --locked --manifest-path native/Cargo.toml
.\native\target\release\YukiDesk.exe --settings
```

安装 Inno Setup 6 后运行 `.\native\package.ps1 -Arch x64`。可通过 `-Compiler` 指定 ISCC.exe（亦自动识别仓库内 `.local-tools\inno-*\ISCC.exe`）。输出目录为 `native\installers`，同步产出安装包 `YukiDesk-Setup-x64-3.1.1.exe`、便携版 `YukiDesk-Portable-x64-3.1.1.zip` 与 `SHA256SUMS-3.1.1-x64.txt`。如仅需绿色便携版，可追加 `-PortableOnly`。

### 隔离检查

下面的命令在新的临时目录中测试设置、向导、预设和面板。运行完成后查看该目录中的 `render\passed.txt` 及 BMP 输出。该配置不会注册自启、全局热键或桌面空间预留。

```powershell
$env:YUKIDESK_PROFILE = Join-Path $env:TEMP ("YukiDesk-" + [guid]::NewGuid())
try {
    $p = Start-Process .\native\target\release\YukiDesk.exe -ArgumentList '--smoke' -PassThru -Wait -WindowStyle Hidden
    if ($p.ExitCode -ne 0) { throw 'Smoke test failed' }
    Get-Content (Join-Path $env:YUKIDESK_PROFILE 'render\passed.txt')
} finally {
    Remove-Item Env:YUKIDESK_PROFILE
}
```

依赖与许可见 [THIRD-PARTY.txt](THIRD-PARTY.txt)、[LGPL-2.1.txt](LGPL-2.1.txt) 和 [Unihan 许可](../Assets/Search/Unihan-LICENSE.txt)。
