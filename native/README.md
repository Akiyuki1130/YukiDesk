# YukiDesk 3.0.0 原生预览版

使用 Rust、Win32、Direct2D 和 DirectWrite 开发的 Windows 桌面顶栏。安装包内置程序本体，无需 .NET Desktop Runtime 或 WebView。设置和面板按显示器 DPI 重新绘制。

[下载 x64 安装包](https://github.com/Akiyuki1130/YukiDesk/releases/download/v3.0.0/YukiDesk-Setup-x64-native-3.0.0.0.exe) · [发行说明与 SHA-256](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [2.x 稳定版](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v2.4.1)

![深色设置概览](../docs/native-dark.png)

## 试用和回退

1. 在托盘退出正在运行的 YukiDesk。两个版本共用单实例锁。
2. 安装原生版，默认目录为 `%LocalAppData%\Programs\YukiDesk Native`。首次运行从 2.x 设置导入布局、目录、主题和快捷键，在 `%AppData%\YukiDesk` 另存为 `settings-v3.json`，保留上次保存的 `settings-v3.backup.json`。
3. 两版共用小文件夹指向的实际文件。**拖入默认移动原件**。按住 Ctrl 可复制，按住 Shift 可移动，也可以在「设置 → 小文件夹 → 默认拖入操作」中改为复制。只允许复制的来源仍会复制。
4. 试用结束后，从托盘退出原生版并重新打开 2.x 即可回退。两版的登录启动项独立。原生版首次导入时不自动接管旧版启动项，请只开启其中一个。

## 主要入口

| 入口 | 操作 |
| --- | --- |
| 概览与设置向导 | 从山景预览跳转，切换四组模块组合，用 Ctrl+Z 和 Ctrl+Y 撤销或重做。Ctrl+F 支持名称和拼音首字母。右上角可跳过或重新打开向导。 |
| 通用与外观 | 触顶、全局快捷键、屏幕选择、桌面空间预留、遮挡节能、纯色、模糊与液态玻璃。玻璃支持逐窗口合成和仅壁纸取景。 |
| 小文件夹和回收站 | 悬停查看、搜索、排序、固定、筛选、预览和拖放，支持子目录、直连、收件箱、Ctrl+Alt+1 至 3 直达、还原与清空。 |
| 时钟 | 月历、农历、节气、第二时区、专注和休息、自定义计时、今日专注统计与秒表记次。 |
| 性能与电池 | CPU、GPU、内存和网络速率、近一分钟趋势、多显卡选择、合并显示。电池面板仅在有电池时出现。 |
| 音乐与声音 | 选择系统媒体会话、播放控制、封面和进度、默认输出音量、应用混音、系统音频频谱与定格。 |
| 常用项与预设 | 固定本地路径和网址，按前台应用套用不同布局，导出与导入配置。 |
| 电源与系统 | 关机、重启、睡眠、锁定、息屏、保持唤醒、此电脑和托盘菜单。 |

![浅色设置概览](../docs/native-light.png)

## 兼容性

- 本次提供 x64 预览包。ARM64 构建入口保留，尚未实机验证。NVIDIA 传感器、笔记本电池、混合 DPI 多屏和第三方媒体应用需要更多设备验证。
- 「时间与监测 → 原生 CPU 温度」可检测、下载或选择本地 PawnIO 官方安装包，安装前校验签名与发布者。部分 AMD 平台需要按会话授权温度工作进程。原生版不会新建高权限登录任务。
- 文件管理由 Windows Shell 执行。第三方预览处理程序运行缓慢时，文件面板的图标或预览可能延迟显示。
- 本版本使用独立配置和更新包。应用内检查更新只接受同架构、版本更高的原生正式版，下载和安装前核对 SHA-256。

## 从源码构建

在仓库根目录打开 PowerShell，使用 Windows Rust 工具链。已在 x86_64-pc-windows-gnu 上构建，需要 MinGW-w64 的 gcc 和 windres。MSVC 工具链需要对应的资源编译器。

```powershell
cargo test --locked --manifest-path native/Cargo.toml
cargo build --release --locked --manifest-path native/Cargo.toml
.\native\target\release\YukiDesk.exe --settings
```

安装 Inno Setup 6 后运行 `.\native\package.ps1 -Arch x64`。可通过 `-Compiler` 指定 ISCC.exe。输出目录为 `native\installers`。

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
