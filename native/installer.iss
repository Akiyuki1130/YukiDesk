; 使用 package.ps1 从本轮 Cargo 构建结果打包，避免残留文件混入。
#ifndef ARCH
  #error ARCH is required
#endif
#ifndef NativeExe
  #error NativeExe is required
#endif
#if (ARCH != "x64") && (ARCH != "arm64")
  #error ARCH must be x64 or arm64
#endif
#define Version GetVersionNumbersString(NativeExe)
#define Title "YukiDesk Native Preview"

[Setup]
AppId={{B351E460-9541-47EA-B3F9-59722A52330B}
AppName={#Title}
AppVersion={#Version}
AppPublisher=Akiyuki1130
AppPublisherURL=https://github.com/Akiyuki1130/YukiDesk
AppUpdatesURL=https://github.com/Akiyuki1130/YukiDesk/releases
VersionInfoVersion={#Version}
VersionInfoProductName=YukiDesk
VersionInfoDescription={#Title} Setup
DefaultDirName={localappdata}\Programs\YukiDesk Native
DefaultGroupName={#Title}
DisableProgramGroupPage=yes
DisableDirPage=yes
UninstallDisplayName={#Title} ({#ARCH})
UninstallDisplayIcon={app}\YukiDesk.exe
OutputDir=installers
OutputBaseFileName=YukiDesk-Setup-{#ARCH}-native-{#Version}
SetupIconFile=..\Assets\YukiDesk.ico
PrivilegesRequired=lowest
MinVersion=10.0.17763
#if ARCH == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "..\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#NativeExe}"; DestDir: "{app}"; DestName: "YukiDesk.exe"; Flags: ignoreversion
Source: "..\Assets\Search\Unihan-LICENSE.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion
Source: "THIRD-PARTY.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion
Source: "LGPL-2.1.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion

[Icons]
Name: "{group}\{#Title}"; Filename: "{app}\YukiDesk.exe"; AppUserModelID: "Akiyuki1130.YukiDesk.Native"
Name: "{autodesktop}\{#Title}"; Filename: "{app}\YukiDesk.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\YukiDesk.exe"; Description: "{cm:LaunchProgram,{#Title}}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Dir: String;
begin
  Result := '';
  Dir := RemoveBackslashUnlessRoot(ExpandFileName(ExpandConstant('{app}')));
  if (CompareText(Dir, ExpandConstant('{localappdata}\Programs\YukiDesk')) = 0)
    or FileExists(AddBackslash(Dir) + 'YukiDesk.dll') then
    Result := '请将原生预览版安装在单独的目录中，保留已有的 YukiDesk 安装。';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
  RunKey: String;
begin
  if CurUninstallStep <> usUninstall then Exit;
  RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
  if RegQueryStringValue(HKCU, RunKey, 'YukiDesk.Native', Command)
    and (CompareText(Command, ExpandConstant('"{app}\YukiDesk.exe"')) = 0) then
    RegDeleteValue(HKCU, RunKey, 'YukiDesk.Native');
end;
