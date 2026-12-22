# YukiDesk

YukiDesk 是 Windows 桌面上的可自定义顶栏，提供小文件夹、时钟、媒体控制、音频频谱和性能监测。

[下载 YukiDesk 3.0.0](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v3.0.0) · [使用与构建说明](native/README.md) · [发行说明](release-notes.md)

## 安装与升级

运行 x64 安装包即可安装。已有 YukiDesk 2.x 或 3.0.0 预览版时，安装包支持覆盖升级，并在安装完成后启动新版。升级保留小文件夹路径和原有开机自启状态。新版首次读取旧配置后，会把后续设置保存到自己的配置文件。

## 源码

当前版本使用 Rust、Win32、Direct2D 和 DirectWrite。源码位于 [native](native)。旧版 WPF 项目已完整归档到 [archive/YukiDesk-2.x](archive/YukiDesk-2.x)，对应 [v2.4.1](https://github.com/Akiyuki1130/YukiDesk/releases/tag/v2.4.1)。
